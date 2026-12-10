//! Write-back orchestration: dry-run previews and execute passes
//! (ADR-019 decision four).
//!
//! This module owns the **data-plane** mechanics — building the wire request,
//! stamping the pass kind, and mapping the host response onto the control
//! plane's [`RowImpact`]. It deliberately does **not** decide *whether*
//! a pass is allowed to write: the `activity_kind` stamp is handed in by the
//! caller (the control plane), which is the only place that knows whether
//! the current task actually carries a deliver plan (ADR-028: write access
//! is an activity-kind property, never inferred from the request's
//! existence).

use std::path::Path;

use ledger_connector_protocol::{DeliverMode, DeliverRequest, DeliverResponse};
use ledger_types::{ActivityKind, Connection, DeliverPlan, RowImpact, ScalarValue};
use sha2::{Digest, Sha256};

use crate::error::{workspace_error, ErrorCode, WorkspaceError};
use ledger_connector_client::ConnectorClient;
#[cfg(test)]
use ledger_connector_client::{ConnectorClientError, HostHealth};

/// Everything the data plane needs to run one deliver pass (ADR-031).
/// Shared by `dry_run` and `execute`; dry-run-only options live in [`DryRunOptions`].
pub struct DeliverContext<'a> {
    /// The target connection the plan writes to (already resolved).
    pub connection: &'a Connection,
    /// Resolved credential material for the connector call.
    pub auth: &'a str,
    /// The logical plan (dialect-independent).
    pub plan: &'a DeliverPlan,
    /// Absolute directory holding the Parquet rows to write into the target.
    pub rows_dir: &'a Path,
    /// Project root: used to locate ledger.db when persisting a backup row
    /// during dry-run (ADR-032).
    pub project_dir: &'a Path,
}

/// Dry-run-only options (ADR-031). `execute` does not take this; backup is
/// captured during dry-run and reused at execute time.
pub struct DryRunOptions {
    /// Whether to back up the target rows about to be changed before the
    /// deliver. The control plane supplies the absolute project blob directory
    /// on the wire (ADR-032).
    pub should_backup: bool,
}

/// Runs one dry-run pass and returns the approval basis (ADR-019 decision
/// four, first gate). The caller is responsible for the `ActivityKind::Deliver`
/// stamp — the data plane trusts it because only the control plane can
/// produce it.
pub async fn dry_run(
    client: &dyn ConnectorClient,
    context: &DeliverContext<'_>,
    options: &DryRunOptions,
) -> Result<RowImpact, WorkspaceError> {
    // The real backup window is the dry-run read itself: pulling the target
    // table (up to ~1 GB) from the customer DB and streaming it into the
    // content-addressed blob store. Stamp the window around `send`, not around
    // the DB metadata insert in `persist_backup`.
    let started_at = crate::store::now();
    let input_hash = file_sha256(context.rows_dir)?;
    let response = send(
        client,
        ActivityKind::Deliver,
        DeliverMode::DryRun,
        context,
        Some(options),
    )
    .await?;
    if file_sha256(context.rows_dir)? != input_hash {
        return Err(workspace_error(
            ErrorCode::InputChanged,
            "deliver input changed during the dry run",
        ));
    }
    let finished_at = crate::store::now();
    // ADR-032: the host returned a content-addressed backup path
    // (`.ledger/parquet/<hash>.parquet`). Persist a backup row keyed by a new
    // backup id and rewrite preview.backup_id from the raw path into that id
    // (the table PK, not a path string). task_run_id stays NULL until the
    // run finalizes — a dry-run backup may never be approved.
    let (backup_id, backup_hash) = match response.backup_id {
        Some(path) => {
            let (backup_id, backup_hash) =
                persist_backup(context, &path, &started_at, &finished_at)?;
            (Some(backup_id), Some(backup_hash))
        }
        None => (None, None),
    };
    Ok(RowImpact {
        affected_rows: response.affected_rows,
        inserted_rows: response.inserted_rows,
        updated_rows: response.updated_rows,
        deleted_rows: response.deleted_rows,
        backup_id,
        backup_hash,
        input_hash,
        taken_at: crate::store::now(),
    })
}

/// Validates a content-addressed backup produced in this project's blob
/// directory, registers its bytes and metadata, and returns its id and hash.
/// No id escapes unless both the blob index and backup row were persisted.
fn persist_backup(
    context: &DeliverContext<'_>,
    backup_path: &str,
    started_at: &str,
    finished_at: &str,
) -> Result<(String, String), WorkspaceError> {
    let path = Path::new(backup_path);
    let staging_root = ledger_parquet_catalog::tmp_root(context.project_dir).join("backups");
    if !path.is_absolute() || path.parent() != Some(staging_root.as_path()) {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!("backup path `{backup_path}` is outside Parquet staging"),
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| {
        workspace_error(
            ErrorCode::ResourceNotFound,
            format!("cannot read backup blob `{backup_path}`: {error}"),
        )
    })?;
    let hash = ledger_types::sha256_hex(&bytes);
    if path.file_name().and_then(|name| name.to_str()) != Some(format!("{hash}.parquet").as_str()) {
        return Err(workspace_error(
            ErrorCode::InputChanged,
            "backup blob name does not match its content hash",
        ));
    }

    let backup_id = ledger_parquet_catalog::new_record_id();
    let backup_hash = hash.clone();
    let row = ledger_db::BackupRow {
        backup_id: backup_id.clone(),
        file_hash: hash.clone(),
        rows_hash: None,
        task_run_id: None,
        connection_id: Some(context.connection.connection_id.clone()),
        target_table: context.plan.target_table.clone(),
        started_at: started_at.to_string(),
        finished_at: finished_at.to_string(),
    };
    let row_count = ledger_parquet_io::num_rows(path)
        .ok()
        .map(|count| count as i64);
    ledger_parquet_catalog::commit_file(context.project_dir, path, &hash, row_count)?;
    let project_dir = context.project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir, move |pool| {
        let row = row.clone();
        Box::pin(async move {
            ledger_db::insert_backup(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|error| {
        workspace_error(
            ErrorCode::Internal,
            format!("cannot persist backup metadata: {error}"),
        )
    })?;
    Ok((backup_id, backup_hash))
}

/// Runs one execute pass after the second gate (N == M) has been cleared.
/// Returns the persisted row count; the before-image path from the matching
/// dry-run is kept by the caller for restore points, not re-read here.
pub async fn execute(
    client: &dyn ConnectorClient,
    context: &DeliverContext<'_>,
) -> Result<u64, WorkspaceError> {
    let response = send(
        client,
        ActivityKind::Deliver,
        DeliverMode::Execute,
        context,
        None,
    )
    .await?;
    Ok(response.written_rows)
}

pub(crate) fn file_sha256(path: &Path) -> Result<String, WorkspaceError> {
    use std::io::Read;

    let mut file = std::fs::File::open(path).map_err(|error| {
        workspace_error(
            ErrorCode::ResourceNotFound,
            format!("cannot open deliver input `{path:?}`: {error}"),
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| {
            workspace_error(
                ErrorCode::Internal,
                format!("cannot read deliver input `{path:?}`: {error}"),
            )
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// The approved backup id is a durable restore-point identity. Re-measurement
/// may allocate another id for identical bytes, but the approved row and blob
/// must still resolve to the content hash the user approved.
fn validate_approved_backup(
    context: &DeliverContext<'_>,
    approved: &RowImpact,
) -> Result<(), WorkspaceError> {
    let (backup_id, expected_hash) = match (&approved.backup_id, &approved.backup_hash) {
        (None, None) => return Ok(()),
        (Some(backup_id), Some(expected_hash)) => (backup_id, expected_hash),
        _ => {
            return Err(workspace_error(
                ErrorCode::InputChanged,
                "approved backup identity is incomplete; preview again",
            ));
        }
    };
    let backup_id = backup_id.clone();
    let backup = ledger_db::run_sync(context.project_dir, move |pool| {
        Box::pin(async move { ledger_db::get_backup(&pool, &backup_id).await })
    })
    .map_err(|error| {
        workspace_error(
            ErrorCode::Internal,
            format!("cannot load approved backup: {error}"),
        )
    })?
    .ok_or_else(|| {
        workspace_error(
            ErrorCode::InputChanged,
            "approved backup no longer exists; preview again",
        )
    })?;
    if &backup.file_hash != expected_hash {
        return Err(workspace_error(
            ErrorCode::InputChanged,
            "approved backup identity now references different content",
        ));
    }
    let path = ledger_parquet_catalog::parquet_file(context.project_dir, expected_hash).map_err(
        |error| {
            workspace_error(
                ErrorCode::InputChanged,
                format!("invalid backup hash: {error}"),
            )
        },
    )?;
    if file_sha256(&path)? != *expected_hash {
        return Err(workspace_error(
            ErrorCode::InputChanged,
            "approved backup content no longer matches its approved hash",
        ));
    }
    Ok(())
}

/// The second gate (ADR-019 decision four): compare the approved row impact's
/// row breakdown against the rows the rerun dry-run just measured. The gate
/// passes only when every computable field matches — a sum-level equality can
/// mask a swap (e.g. approved `(10, 5, 2)` vs rerun `(8, 7, 2)` sums to 17
/// both, but the target already drifted).
///
/// `None` fields are strategies that cannot split insert from update; both
/// sides must agree on `None` vs `Some(_)`. The exact input and backup bytes
/// are also bound to approval. Backup ids and timestamps are measurement
/// identities, so a rerun may renew them when the underlying bytes match.
pub fn second_gate_passes(approved: &RowImpact, rerun: &RowImpact) -> bool {
    approved.inserted_rows == rerun.inserted_rows
        && approved.updated_rows == rerun.updated_rows
        && approved.deleted_rows == rerun.deleted_rows
        && approved.input_hash == rerun.input_hash
        && approved.backup_hash == rerun.backup_hash
        && approved.backup_id.is_some() == rerun.backup_id.is_some()
}

/// Runs the full second-gate sequence: re-run the dry-run, compare against the
/// approved row impact's breakdown, and only then execute. Returns the written
/// row count when the gate passes; returns `Ok(None)` when the gate blocks
/// (drift), so the caller can surface the per-field divergence to the user
/// instead of treating it as a hard error.
pub async fn execute_with_second_gate(
    client: &dyn ConnectorClient,
    context: &DeliverContext<'_>,
    options: &DryRunOptions,
    approved: &RowImpact,
) -> Result<SecondGateOutcome, WorkspaceError> {
    validate_approved_backup(context, approved)?;
    let rerun = dry_run(client, context, options).await?;
    if !second_gate_passes(approved, &rerun) {
        let drifted_fields: Vec<&'static str> = [
            ("inserted", approved.inserted_rows != rerun.inserted_rows),
            ("updated", approved.updated_rows != rerun.updated_rows),
            ("deleted", approved.deleted_rows != rerun.deleted_rows),
            ("input", approved.input_hash != rerun.input_hash),
            (
                "backup",
                approved.backup_hash != rerun.backup_hash
                    || approved.backup_id.is_some() != rerun.backup_id.is_some(),
            ),
        ]
        .into_iter()
        .filter(|(_, drifted)| *drifted)
        .map(|(field, _)| field)
        .collect();
        return Ok(SecondGateOutcome::Blocked {
            approved: approved.clone(),
            rerun,
            drifted_fields,
        });
    }
    let written = execute(client, context).await?;
    Ok(SecondGateOutcome::Executed {
        written_rows: written,
        rerun_row_impact: rerun,
    })
}

/// Outcome of [`execute_with_second_gate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecondGateOutcome {
    /// The target drifted on one or more breakdown fields; execute did not run.
    Blocked {
        approved: RowImpact,
        rerun: RowImpact,
        /// Which approval fields drifted; each is one of `"inserted"`,
        /// `"updated"`, `"deleted"`, `"input"`, or `"backup"`. Computed by
        /// the orchestration layer so the tool adapter only formats the response.
        drifted_fields: Vec<&'static str>,
    },
    /// The gate passed and the plan was applied. Carries the rerun row impact
    /// so the caller can persist the actual gate-time measurement rather than
    /// cloning the approved row impact.
    Executed {
        written_rows: u64,
        rerun_row_impact: RowImpact,
    },
}

/// Post-execution reconciliation (ADR-019 decision four, final step): after
/// the plan is applied, re-read the target table's row count and confirm it
/// matches the rows the host reported writing.
///
/// This is deliberately a **control-plane step**, not an ADR-009 check: the
/// existing checks mechanism evaluates project_dir files synchronously and
/// cannot reach an external connection. The reconciliation query goes through
/// the same connector client, so it uses the same transport and credentials —
/// including MCP connections, whose SQL tool serves the count query.
///
/// The host writes the result set as Parquet, so the count is read back from
/// that file: `QueryResponse::row_count()` is the number of result **rows**
/// (one), not the value inside the single `COUNT(*)` row.
pub async fn reconcile_target_row_count(
    client: &dyn ConnectorClient,
    connection: &Connection,
    auth: &str,
    target_table: &str,
    written_rows: u64,
) -> Result<ReconciliationOutcome, WorkspaceError> {
    // A unique temp file keeps concurrent reconciliations from reading each
    // other's count; it is removed as soon as the value is read.
    let path = std::env::temp_dir().join(format!(
        "ledger-reconcile-{}.parquet",
        ledger_parquet_catalog::new_record_id()
    ));
    let request = ledger_connector_protocol::QueryRequest {
        connection: connection.clone(),
        auth: if auth.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::String(auth.to_string())
        },
        sql: format!(
            "SELECT COUNT(*) AS row_count FROM {}",
            quote_target_table(target_table)?
        ),
        params: vec![],
        output: ledger_connector_protocol::QueryOutput::Preview {
            path: path.to_string_lossy().into_owned(),
            max_rows: 1,
        },
    };
    let actual = match client.query(&request).await {
        Ok(_) => read_count(&path),
        Err(error) => Err(error.into()),
    };
    let _ = std::fs::remove_file(&path);
    let actual = actual?;

    Ok(if actual == written_rows {
        ReconciliationOutcome::Matched {
            target_table: target_table.to_string(),
            expected: written_rows,
            actual,
        }
    } else {
        ReconciliationOutcome::Diverged {
            target_table: target_table.to_string(),
            expected: written_rows,
            actual,
        }
    })
}

/// Renders the target table as a quoted, dotted identifier.
///
/// The count must read the exact table the write path addressed: MCP writes
/// quote every part (`"schema"."table"`), so an unquoted `COUNT(*)` would fold
/// to a different name on case-sensitive engines and could also smuggle SQL
/// through the approved plan's table name. An empty or over-long name fails
/// closed instead of being guessed at.
fn quote_target_table(table: &str) -> Result<String, WorkspaceError> {
    let parts: Vec<&str> = table.split('.').map(str::trim).collect();
    if parts.iter().any(|part| part.is_empty()) || parts.len() > 3 {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "target table `{table}` must be `table`, `schema.table` or `database.schema.table`"
            ),
        ));
    }
    Ok(parts
        .iter()
        .map(|part| format!("\"{}\"", part.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join("."))
}

/// Reads the single numeric cell of a `SELECT COUNT(*)` result set.
fn read_count(path: &Path) -> Result<u64, WorkspaceError> {
    let (_, rows) = ledger_parquet_io::read_table(path).map_err(|error| {
        workspace_error(
            ErrorCode::Internal,
            format!("cannot read the reconciliation result: {error}"),
        )
    })?;
    let value = rows
        .first()
        .and_then(|row| row.first())
        .and_then(Option::as_ref)
        .ok_or_else(|| {
            workspace_error(
                ErrorCode::Internal,
                "the reconciliation query returned no count",
            )
        })?;
    match value {
        ScalarValue::Int64(count) => Ok((*count).max(0) as u64),
        ScalarValue::Double(count) => Ok(count.max(0.0) as u64),
        ScalarValue::Decimal { unscaled, scale } => Ok(decimal_count(*unscaled, *scale)),
        other => Err(workspace_error(
            ErrorCode::Internal,
            format!("the reconciliation count is not numeric: {other:?}"),
        )),
    }
}

/// Truncates a fixed-point count toward zero.
fn decimal_count(unscaled: i128, scale: i32) -> u64 {
    let value = if scale <= 0 {
        unscaled.saturating_mul(10i128.saturating_pow(scale.unsigned_abs()))
    } else {
        unscaled / 10i128.pow(scale as u32)
    };
    value.max(0) as u64
}

/// Outcome of [`reconcile_target_row_count`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconciliationOutcome {
    /// The target row count matches the rows written.
    Matched {
        target_table: String,
        expected: u64,
        actual: u64,
    },
    /// The target row count does not match the rows written; the run record
    /// should flag this for manual review.
    Diverged {
        target_table: String,
        expected: u64,
        actual: u64,
    },
}

/// Shared send: stamps the pass, builds the wire request, maps the response.
/// Validates the draft plan shape before sending it to the connector.
///
/// Contract validation used to live inside each connector's dispatch; it is
/// the control plane's responsibility now — the connector trusts the request
/// shape and only implements the dialect execution primitives.
fn validate_plan_shape(plan: &DeliverPlan) -> Result<(), WorkspaceError> {
    if plan.match_keys.is_empty() {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            "deliver plan requires at least one match key",
        ));
    }
    if plan.column_map.is_empty() {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            "deliver plan requires at least one column mapping",
        ));
    }
    Ok(())
}

async fn send(
    client: &dyn ConnectorClient,
    activity_kind: ActivityKind,
    mode: DeliverMode,
    context: &DeliverContext<'_>,
    options: Option<&DryRunOptions>,
) -> Result<DeliverResponse, WorkspaceError> {
    // The stamp is non-negotiable: a pass that arrives without Deliver is
    // rejected by the host anyway, but stamping it here — never defaulting —
    // keeps the fail-closed invariant visible at the call site too.
    if activity_kind != ActivityKind::Deliver {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            "a deliver pass must be stamped Deliver; read runs cannot open a writable connection",
        ));
    }
    validate_plan_shape(context.plan)?;
    let backup_dir = if options.is_some_and(|options| options.should_backup) {
        let path = ledger_parquet_catalog::tmp_root(context.project_dir).join("backups");
        std::fs::create_dir_all(&path)?;
        Some(path.to_string_lossy().into_owned())
    } else {
        None
    };
    let request = DeliverRequest {
        connection: context.connection.clone(),
        auth: if context.auth.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::String(context.auth.to_string())
        },
        plan: context.plan.clone(),
        mode,
        activity_kind,
        rows_dir: context.rows_dir.to_string_lossy().to_string(),
        should_backup: options.map(|o| o.should_backup).unwrap_or(false),
        backup_dir,
    };
    client.deliver(&request).await.map_err(Into::into)
}

/// Verifies a content-addressed snapshot still matches its hash prefix
/// (ADR-028 decision four: pre-execution validation).
///
/// Snapshots live at `.ledger/snapshots/<first 12 hex chars of sha256>.parquet`. Before a
/// restore (or any pass that reads a snapshot) runs, re-read the file,
/// recompute its sha256, and confirm the first 12 hex chars still match the
/// filename. A mismatch means the file was overwritten, tampered, or replaced
/// — fail-closed rather than silently restoring to wrong data.
///
/// Returns `Ok(())` when the hash matches; returns `Err` when the file is
/// missing or the hash prefix diverges.
pub fn verify_snapshot_hash(snapshot_path: &Path) -> Result<(), WorkspaceError> {
    let file_name = snapshot_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            workspace_error(ErrorCode::InvalidRequest, "snapshot path has no file name")
        })?;
    // Expected hash prefix = the file name's first 12 chars (before `.parquet`).
    let expected_prefix = file_name.trim_end_matches(".parquet");
    if expected_prefix.len() != 12 {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "snapshot file name `{file_name}` is not content-addressed (expected 12-char hash prefix)"
            ),
        ));
    }

    let bytes = std::fs::read(snapshot_path).map_err(|error| {
        workspace_error(
            ErrorCode::ResourceNotFound,
            format!("cannot read snapshot `{snapshot_path:?}`: {error}"),
        )
    })?;
    let actual_hash = ledger_types::sha256_hex(&bytes);
    let actual_prefix = &actual_hash[..12];
    if actual_prefix != expected_prefix {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "snapshot `{snapshot_path:?}` hash mismatch: filename says `{expected_prefix}` but content hashes to `{actual_prefix}`"
            ),
        ));
    }
    Ok(())
}

/// Everything the control plane needs to persist one finished execute pass
/// (ADR-023: record construction + persistence live in the ledger-workspace
/// layer, not the tool adapter).
///
/// Runs post-execution reconciliation, folds the whole two-gate chain into a
/// [`DeliverRecord`], and stamps the sink's `task_run_deliverable` row in
/// ledger.db (ADR-029 2026-12-01 revision; one row per load node, so a
/// multi-sink run records each write independently). A reconciliation failure
/// is reported beside the record (the write already happened) — it does not
/// turn a successful deliver into an error.
#[allow(clippy::too_many_arguments)]
pub async fn finalize_execute(
    client: &dyn ConnectorClient,
    context: &DeliverContext<'_>,
    task_run_id: &str,
    node_id: &str,
    written_rows: u64,
    approved_row_impact: &RowImpact,
    rerun_row_impact: RowImpact,
    project_dir: &Path,
) -> Result<ledger_types::DeliverRecord, WorkspaceError> {
    let reconciliation = match reconcile_target_row_count(
        client,
        context.connection,
        context.auth,
        &context.plan.target_table,
        written_rows,
    )
    .await
    {
        Ok(ReconciliationOutcome::Matched {
            target_table,
            expected,
            actual,
        }) => Some(ledger_types::DeliverReconciliation {
            target_table,
            expected,
            actual,
            matched: true,
        }),
        Ok(ReconciliationOutcome::Diverged {
            target_table,
            expected,
            actual,
        }) => Some(ledger_types::DeliverReconciliation {
            target_table,
            expected,
            actual,
            matched: false,
        }),
        Err(error) => {
            eprintln!("deliver reconciliation failed for task_run `{task_run_id}`: {error}");
            None
        }
    };

    let record = ledger_types::DeliverRecord {
        plan: context.plan.clone(),
        approved_row_impact: approved_row_impact.clone(),
        rerun_row_impact: Some(rerun_row_impact),
        second_gate_passed: Some(true),
        written_rows: Some(written_rows),
        reconciliation,
    };

    // ADR-029 2026-12-01 revision: stamp this sink's deliverable row
    // `completed`. Failure here is fatal — finalize does not commit without it.
    mirror_execute_to_db(project_dir, task_run_id, node_id, written_rows, &record)?;

    Ok(record)
}

/// ADR-029 2026-12-01 revision: fold the two-gate outcome into this sink's
/// `task_run_deliverable` row (`approved` → `completed`).
///
/// The enclosing run's status is not touched here: it is the aggregate of all
/// sinks, so the graph runner decides it once every load node has finished.
fn mirror_execute_to_db(
    project_dir: &Path,
    task_run_id: &str,
    node_id: &str,
    written_rows: u64,
    record: &ledger_types::DeliverRecord,
) -> Result<(), WorkspaceError> {
    let record = record.clone();
    let task_run_id = task_run_id.to_string();
    let node_id = node_id.to_string();
    let project_dir_owned = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let record = record.clone();
        let task_run_id = task_run_id.clone();
        let node_id = node_id.clone();
        Box::pin(async move {
            let approved = serde_json::to_value(&record.approved_row_impact)
                .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?;
            let rerun = record
                .rerun_row_impact
                .as_ref()
                .and_then(|p| serde_json::to_value(p).ok());
            let reconciliation = record
                .reconciliation
                .as_ref()
                .and_then(|r| serde_json::to_value(r).ok());
            ledger_db::stamp_deliverable_executed(
                &pool,
                &task_run_id,
                &node_id,
                written_rows as i64,
                &approved,
                rerun.as_ref(),
                reconciliation.as_ref(),
                &crate::store::now(),
            )
            .await
            .map_err(|e| ledger_db::DbError::Sql(e.to_string()))?;
            // Both the approved dry-run and the second-gate rerun capture a
            // before-image. Attach exactly those ids; backups from other runs
            // or from unapproved previews must remain untouched.
            let backup_ids = [
                record.approved_row_impact.backup_id.as_deref(),
                record
                    .rerun_row_impact
                    .as_ref()
                    .and_then(|impact| impact.backup_id.as_deref()),
            ];
            for backup_id in backup_ids.into_iter().flatten() {
                ledger_db::attach_run(&pool, backup_id, &task_run_id)
                    .await
                    .map_err(|e| ledger_db::DbError::Sql(e.to_string()))?;
            }
            Ok(())
        })
    })
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

// ---------------------------------------------------------------------------
// Draft plan derivation (ADR-023 relocation: moved down from ledger-agent-tools)
// ---------------------------------------------------------------------------
//
// These helpers turn a raw tool input (source batch, target connection,
// target table) into an unverified draft `DeliverPlan`. The plan is a
// *draft* — the approval card edits match keys / column maps before any
// dry-run (ADR-019: the plan is not auto-executed truth).

use ledger_types::{ColumnSchema, DatasetRef, DeliverColumnMap, WriteStrategy};

/// Resolves the source batch's declared columns. Only an extraction batch
/// or a backup can be a deliver source today.
pub fn source_schema(
    project_dir: &Path,
    source: &DatasetRef,
) -> Result<Vec<ColumnSchema>, WorkspaceError> {
    match source {
        DatasetRef::ExtractionBatch { extraction_id, .. } => {
            // ADR-029: schema source of truth is ledger.db. No manifest.json.
            let record = crate::extraction::load_blocking(project_dir, extraction_id)?;
            Ok(record.schema)
        }
        DatasetRef::Backup { .. } | DatasetRef::TransformResult { .. } => {
            // ADR-032 / ADR-038: the source is a content-addressed parquet
            // blob or a transform product; read its schema from the file.
            let path = ledger_parquet_catalog::resolve_dataset_ref(project_dir, source).map_err(
                |error| WorkspaceError::InvalidRequest(format!("deliver source: {error}")),
            )?;
            ledger_parquet_io::read_schema(&path)
                .map_err(|error| WorkspaceError::InvalidRequest(format!("source schema: {error}")))
        }
        DatasetRef::ProjectFile { .. } | DatasetRef::ImportedFile { .. } => {
            Err(WorkspaceError::InvalidRequest(
                "only an extraction batch, a transform result or a backup can be the deliver source today".to_string(),
            ))
        }
    }
}

/// Resolves the target table's declared columns from the connection's catalog.
pub fn target_schema(
    project_dir: &Path,
    connection_id: &str,
    target_table: &str,
) -> Result<Vec<ColumnSchema>, WorkspaceError> {
    let resource = ledger_connector_client::access::catalog_resource(
        project_dir,
        connection_id,
        target_table,
    )?;
    resource.schema.ok_or_else(|| {
        WorkspaceError::InvalidRequest(format!(
            "target table `{target_table}` declares no schema; discover it with its columns first"
        ))
    })
}

/// Builds the draft column map. Same-named columns on both sides are the
/// natural correspondence; everything else is left for the user to correct
/// in the approval card.
pub fn draft_column_map(source: &[ColumnSchema], target: &[ColumnSchema]) -> Vec<DeliverColumnMap> {
    target
        .iter()
        .filter_map(|target_column| {
            source
                .iter()
                .find(|source_column| source_column.name == target_column.name)
                .map(|source_column| DeliverColumnMap {
                    source: source_column.name.clone(),
                    target: target_column.name.clone(),
                })
        })
        .collect()
}

/// Chooses the draft match keys. The target table's primary key is the
/// natural join; without one the draft stays empty for the user to fill.
pub fn draft_match_keys(target: &ledger_types::Resource) -> Vec<String> {
    target.primary_key.clone()
}

/// Builds the draft logical plan shared by both passes.
/// Returns `(plan, source_schema, target_schema)`.
pub fn build_plan(
    project_dir: &Path,
    source: &DatasetRef,
    connection_id: &str,
    target_table: &str,
) -> Result<(DeliverPlan, Vec<ColumnSchema>, Vec<ColumnSchema>), WorkspaceError> {
    let source = source_schema(project_dir, source)?;
    let target_resource = ledger_connector_client::access::catalog_resource(
        project_dir,
        connection_id,
        target_table,
    )?;
    let target = target_schema(project_dir, connection_id, target_table)?;

    // Default to UpdateListed (repair deliver) until the approval card
    // lets the user pick from the full WriteStrategy enum.
    let strategy = WriteStrategy::UpdateListed;
    let column_map = draft_column_map(&source, &target);
    let match_keys = draft_match_keys(&target_resource);

    let plan = DeliverPlan {
        connection_id: connection_id.to_string(),
        target_table: target_table.to_string(),
        strategy,
        match_keys,
        column_map,
    };
    Ok((plan, source, target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use async_trait::async_trait;
    use ledger_connector_protocol::{
        CallToolRequest, CallToolResponse, ExtractRequest, ExtractResponse, QueryRequest,
        QueryResponse,
    };
    use ledger_types::{Catalog, Connection, ConnectionKind};

    fn coded(code: ErrorCode, message: impl Into<String>) -> ConnectorClientError {
        ConnectorClientError::Coded {
            code,
            message: message.into(),
        }
    }

    /// Writes the one-cell result set a reconciliation query produces.
    fn write_count_parquet(path: &str, count: i64) {
        let columns = vec![ledger_types::ColumnSchema {
            name: String::from("row_count"),
            logical_type: ledger_types::LogicalType::Int64,
            nullable: false,
        }];
        let mut sink = ledger_parquet_io::BatchSink::create(std::path::Path::new(path), &columns)
            .expect("count sink");
        let batch =
            ledger_parquet_io::record_batch(&columns, &[vec![Some(ScalarValue::Int64(count))]])
                .expect("count batch");
        sink.write(&batch).expect("count write");
        sink.finish().expect("count finish");
    }

    /// Captures the stamped request and replays a fixed dry-run outcome.
    struct StubClient {
        response: DeliverResponse,
        /// When set, the *first* apply call returns this instead, so a
        /// second-gate test can simulate drift between the approval dry-run and
        /// the execution-time rerun.
        second_response: Option<DeliverResponse>,
        /// When set, the query call returns this row count (for reconciliation
        /// tests).
        query_row_count: Option<u64>,
        calls: std::sync::Mutex<u32>,
        /// Every apply request captured, in call order.
        requests: std::sync::Mutex<Vec<DeliverRequest>>,
        /// Every query statement captured, in call order.
        query_sql: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ConnectorClient for StubClient {
        fn health(&self) -> HostHealth {
            HostHealth::default()
        }
        async fn discover(&self, _: &Connection, _: &str) -> Result<Catalog, ConnectorClientError> {
            Err(coded(ErrorCode::Internal, "stub"))
        }
        async fn extract(
            &self,
            _: &ExtractRequest,
        ) -> Result<ExtractResponse, ConnectorClientError> {
            Err(coded(ErrorCode::Internal, "stub"))
        }
        async fn query(
            &self,
            request: &QueryRequest,
        ) -> Result<QueryResponse, ConnectorClientError> {
            self.query_sql.lock().unwrap().push(request.sql.clone());
            match self.query_row_count {
                Some(count) => {
                    let ledger_connector_protocol::QueryOutput::Preview { path, .. } =
                        &request.output
                    else {
                        return Err(coded(ErrorCode::InvalidRequest, "stub expects a preview"));
                    };
                    write_count_parquet(path, count as i64);
                    Ok(QueryResponse::Preview {
                        columns: vec![],
                        // The result set holds one row whatever the count is.
                        row_count: 1,
                        bytes: 0,
                        truncated: false,
                        sha256: String::new(),
                    })
                }
                None => Err(coded(ErrorCode::Internal, "stub")),
            }
        }
        async fn call_tool(
            &self,
            _: &CallToolRequest,
        ) -> Result<CallToolResponse, ConnectorClientError> {
            Err(coded(ErrorCode::Internal, "stub"))
        }
        async fn deliver(
            &self,
            request: &DeliverRequest,
        ) -> Result<DeliverResponse, ConnectorClientError> {
            let mut calls = self.calls.lock().unwrap();
            *calls += 1;
            let call_number = *calls;
            self.requests.lock().unwrap().push(request.clone());
            let response = if call_number == 1 {
                self.second_response
                    .clone()
                    .unwrap_or_else(|| self.response.clone())
            } else {
                self.response.clone()
            };
            if let Some(path) = response.backup_id.as_deref() {
                let path = Path::new(path);
                let expected_name = format!(
                    "{}.parquet",
                    ledger_types::sha256_hex(b"backup-before-image")
                );
                if path.file_name().and_then(|name| name.to_str()) == Some(&expected_name)
                    && !path.exists()
                {
                    std::fs::create_dir_all(path.parent().expect("backup parent"))
                        .expect("backup staging dir");
                    std::fs::write(path, b"backup-before-image").expect("backup blob");
                }
            }
            Ok(response)
        }
    }

    fn plan() -> DeliverPlan {
        DeliverPlan {
            connection_id: String::from("conn"),
            target_table: String::from("public.customers"),
            strategy: ledger_types::WriteStrategy::UpdateListed,
            match_keys: vec![String::from("id")],
            column_map: vec![ledger_types::DeliverColumnMap {
                source: String::from("name"),
                target: String::from("name"),
            }],
        }
    }

    fn params(
        client_response: DeliverResponse,
    ) -> (StubClient, DeliverContext<'static>, DryRunOptions) {
        params_with_second(client_response, None)
    }

    fn params_with_second(
        mut client_response: DeliverResponse,
        second_response: Option<DeliverResponse>,
    ) -> (StubClient, DeliverContext<'static>, DryRunOptions) {
        let project_dir = Box::leak(Box::new(std::env::temp_dir().join(format!(
            "ledger-deliver-test-{}",
            ledger_parquet_catalog::new_record_id()
        ))));
        std::fs::create_dir_all(&*project_dir).expect("project dir");
        if client_response.backup_id.is_some() {
            let bytes = b"backup-before-image";
            let hash = ledger_types::sha256_hex(bytes);
            let blob_dir = ledger_parquet_catalog::tmp_root(project_dir).join("backups");
            std::fs::create_dir_all(&blob_dir).expect("backup staging dir");
            let path = blob_dir.join(format!("{hash}.parquet"));
            std::fs::write(&path, bytes).expect("backup blob");
            client_response.backup_id = Some(path.to_string_lossy().into_owned());
        }
        let client = StubClient {
            response: client_response,
            second_response,
            query_row_count: None,
            calls: std::sync::Mutex::new(0),
            requests: std::sync::Mutex::new(Vec::new()),
            query_sql: std::sync::Mutex::new(Vec::new()),
        };
        let connection = Connection {
            connection_id: String::from("conn"),
            label: String::from("t"),
            kind: ConnectionKind::Postgres,
            endpoint: String::new(),
            credential_ref: String::new(),
            transport: Default::default(),
        };
        // Leaked for the 'static lifetime; tests are short-lived.
        let connection = Box::leak(Box::new(connection));
        let plan = Box::leak(Box::new(plan()));
        let rows_dir = Box::leak(Box::new(project_dir.join("rows.parquet")));
        std::fs::write(&*rows_dir, b"deliver-input").expect("deliver input");
        let context = DeliverContext {
            connection,
            auth: "",
            plan,
            rows_dir,
            project_dir,
        };
        let options = DryRunOptions {
            should_backup: true,
        };
        (client, context, options)
    }

    #[tokio::test]
    async fn dry_run_maps_response_into_row_impact_and_stamps_deliver() {
        let (client, context, options) = params(DeliverResponse {
            mode: DeliverMode::DryRun,
            affected_rows: 42,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            backup_id: Some(String::from(".ledger/snapshots/wb-1/before.parquet")),
        });
        let impact = dry_run(&client, &context, &options).await.expect("dry run");
        assert_eq!(impact.affected_rows, 42);
        // ADR-032: the returned id resolves through the persisted backup row
        // and registered content-addressed blob.
        let backup_id = impact.backup_id.clone().expect("backup id");
        let project_dir = context.project_dir.to_path_buf();
        let backup_id_for_db = backup_id.clone();
        let backup = ledger_db::run_sync(&project_dir, move |pool| {
            let backup_id = backup_id_for_db.clone();
            Box::pin(async move {
                ledger_db::get_backup(&pool, &backup_id)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                    .ok_or_else(|| ledger_db::DbError::Other("backup not persisted".to_string()))
            })
        })
        .expect("read persisted backup");
        let resolved = ledger_parquet_catalog::resolve_dataset_ref(
            context.project_dir,
            &ledger_types::DatasetRef::Backup {
                backup_id,
                sha256: backup.file_hash,
            },
        )
        .expect("returned backup id must resolve for restore");
        assert!(resolved.is_file());
        let requests = client.requests.lock().unwrap();
        let captured = requests.first().expect("captured");
        assert_eq!(captured.activity_kind, ActivityKind::Deliver);
        assert_eq!(captured.mode, DeliverMode::DryRun);
        assert_eq!(
            captured.backup_dir.as_deref(),
            Some(
                ledger_parquet_catalog::tmp_root(context.project_dir)
                    .join("backups")
                    .to_str()
                    .expect("utf-8 backup staging dir")
            )
        );
    }

    #[tokio::test]
    async fn dry_run_fails_when_backup_blob_cannot_be_persisted() {
        let (mut client, context, options) = params(DeliverResponse {
            mode: DeliverMode::DryRun,
            affected_rows: 42,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            backup_id: None,
        });
        client.response.backup_id = Some(
            ledger_parquet_catalog::tmp_root(context.project_dir)
                .join("backups")
                .join(format!("{}.parquet", "a".repeat(64)))
                .to_string_lossy()
                .into_owned(),
        );
        let error = dry_run(&client, &context, &options)
            .await
            .expect_err("missing backup blob must fail the dry run");
        assert_eq!(error.error_code(), ErrorCode::ResourceNotFound);
    }

    #[tokio::test]
    async fn execute_returns_written_rows() {
        let (client, context, _options) = params(DeliverResponse {
            mode: DeliverMode::Execute,
            affected_rows: 42,
            written_rows: 42,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            backup_id: None,
        });
        let written = execute(&client, &context).await.expect("execute");
        assert_eq!(written, 42);
        let requests = client.requests.lock().unwrap();
        let captured = requests.first().expect("captured");
        assert_eq!(captured.activity_kind, ActivityKind::Deliver);
        assert_eq!(captured.mode, DeliverMode::Execute);
    }

    #[tokio::test]
    async fn non_deliver_stamp_is_rejected_before_sending() {
        let (client, context, _options) = params(DeliverResponse {
            mode: DeliverMode::DryRun,
            affected_rows: 0,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            backup_id: None,
        });
        let result = send(
            &client,
            ActivityKind::Read,
            DeliverMode::DryRun,
            &context,
            None,
        )
        .await;
        let error = result.expect_err("read stamp must be rejected");
        assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
        assert!(client.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn second_gate_passes_only_when_rows_match() {
        let make = |inserted: Option<u64>| RowImpact {
            affected_rows: 0,
            inserted_rows: inserted,
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: None,
            backup_hash: None,
            input_hash: String::from("input"),
            taken_at: String::new(),
        };
        assert!(second_gate_passes(&make(Some(42)), &make(Some(42))));
        assert!(!second_gate_passes(&make(Some(42)), &make(Some(43))));
        assert!(!second_gate_passes(&make(Some(42)), &make(None)));
    }

    #[test]
    fn second_gate_binds_content_but_not_measurement_identity() {
        let approved = RowImpact {
            affected_rows: 1,
            inserted_rows: Some(1),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: Some(String::from("backup-approved")),
            backup_hash: Some(String::from("backup-content")),
            input_hash: String::from("approved-input"),
            taken_at: String::from("2026-12-01T00:00:00Z"),
        };
        let rerun = RowImpact {
            backup_id: Some(String::from("backup-rerun")),
            taken_at: String::from("2026-12-01T00:01:00Z"),
            ..approved.clone()
        };
        assert!(second_gate_passes(&approved, &rerun));

        let changed_input = RowImpact {
            input_hash: String::from("changed-input"),
            ..rerun.clone()
        };
        assert!(!second_gate_passes(&approved, &changed_input));
        let changed_backup = RowImpact {
            backup_hash: Some(String::from("changed-backup")),
            ..rerun
        };
        assert!(!second_gate_passes(&approved, &changed_backup));
    }

    #[tokio::test]
    async fn second_gate_rejects_a_missing_approved_backup() {
        let (client, context, options) = params(DeliverResponse {
            mode: DeliverMode::DryRun,
            affected_rows: 42,
            written_rows: 42,
            inserted_rows: Some(42),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: Some(String::from("backup")),
        });
        let approved = dry_run(&client, &context, &options)
            .await
            .expect("approval dry run");
        let backup_id = approved.backup_id.clone().expect("backup id");
        ledger_db::run_sync(context.project_dir, move |pool| {
            Box::pin(async move { ledger_db::delete_backup(&pool, &backup_id).await })
        })
        .expect("delete approved backup row");

        let error = execute_with_second_gate(&client, &context, &options, &approved)
            .await
            .expect_err("missing approved backup must block execution");
        assert_eq!(error.error_code(), ErrorCode::InputChanged);
        assert_eq!(*client.calls.lock().expect("calls"), 1);
    }

    #[tokio::test]
    async fn second_gate_executes_when_rerun_rows_match() {
        let (client, context, options) = params(DeliverResponse {
            mode: DeliverMode::DryRun,
            affected_rows: 42,
            written_rows: 42,
            inserted_rows: Some(42),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: None,
        });
        let approved = RowImpact {
            affected_rows: 42,
            inserted_rows: Some(42),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: None,
            backup_hash: None,
            input_hash: file_sha256(context.rows_dir).expect("input hash"),
            taken_at: String::from("2026-11-28T00:00:00.000Z"),
        };
        let outcome = execute_with_second_gate(&client, &context, &options, &approved)
            .await
            .expect("gate");
        match outcome {
            SecondGateOutcome::Executed {
                written_rows,
                rerun_row_impact,
            } => {
                assert_eq!(written_rows, 42);
                assert_eq!(rerun_row_impact.inserted_rows, Some(42));
                assert_eq!(rerun_row_impact.updated_rows, Some(0));
                assert_eq!(rerun_row_impact.deleted_rows, Some(0));
            }
            other => panic!("expected Executed, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn second_gate_blocks_when_rerun_rows_drift() {
        let (client, context, options) = params_with_second(
            DeliverResponse {
                mode: DeliverMode::Execute,
                affected_rows: 50,
                written_rows: 999,
                inserted_rows: Some(50),
                updated_rows: Some(0),
                deleted_rows: Some(0),
                backup_id: None,
            },
            Some(DeliverResponse {
                mode: DeliverMode::DryRun,
                affected_rows: 50,
                written_rows: 0,
                inserted_rows: Some(50),
                updated_rows: Some(0),
                deleted_rows: Some(0),
                backup_id: None,
            }),
        );
        let approved = RowImpact {
            affected_rows: 42,
            inserted_rows: Some(42),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: None,
            backup_hash: None,
            input_hash: file_sha256(context.rows_dir).expect("input hash"),
            taken_at: String::from("2026-11-28T00:00:00.000Z"),
        };
        let outcome = execute_with_second_gate(&client, &context, &options, &approved)
            .await
            .expect("gate");
        match outcome {
            SecondGateOutcome::Blocked {
                approved: a,
                rerun: r,
                ..
            } => {
                assert_eq!(a.inserted_rows, Some(42));
                assert_eq!(r.inserted_rows, Some(50));
            }
            other => panic!("expected Blocked, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn finalize_attaches_only_approved_and_rerun_backups_to_task_run() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        let pool = ledger_db::open(project_dir).await.expect("open ledger.db");
        let file_hash = ledger_types::sha256_hex(b"backup-before-image");
        let backup_path =
            ledger_parquet_catalog::parquet_root(project_dir).join(format!("{file_hash}.parquet"));
        std::fs::create_dir_all(backup_path.parent().expect("backup parent")).expect("blob dir");
        std::fs::write(&backup_path, b"backup-before-image").expect("backup blob");
        sqlx::query(
            "INSERT INTO parquet (sha256, size_bytes, created_at) VALUES (?, 1, '2026-12-01T00:00:00Z')",
        )
        .bind(&file_hash)
        .execute(&pool)
        .await
        .expect("seed parquet");
        for task_run_id in ["run-current", "run-other"] {
            sqlx::query(
                "INSERT INTO task_run (task_run_id, task_id, phase, status, initiated_by, started_at)
                 VALUES (?, NULL, 'deliverable', 'running', '{}', '2026-12-01T00:00:00Z')",
            )
            .bind(task_run_id)
            .execute(&pool)
            .await
            .expect("seed task run");
        }
        ledger_db::insert_backup(
            &pool,
            &ledger_db::BackupRow {
                backup_id: String::from("backup-other"),
                file_hash: file_hash.clone(),
                rows_hash: None,
                task_run_id: Some(String::from("run-other")),
                connection_id: Some(String::from("conn")),
                target_table: String::from("public.customers"),
                started_at: String::from("2026-12-01T00:00:00Z"),
                finished_at: String::from("2026-12-01T00:00:01Z"),
            },
        )
        .await
        .expect("seed unrelated backup");

        let connection = Connection {
            connection_id: String::from("conn"),
            label: String::from("test"),
            kind: ConnectionKind::Postgres,
            endpoint: String::new(),
            credential_ref: String::new(),
            transport: Default::default(),
        };
        let plan = plan();
        let plan_json = serde_json::to_value(&plan).expect("plan json");
        ledger_db::record_deliverable(
            &pool,
            "run-current",
            "load-1",
            &plan_json,
            Some("tmp/load-1.parquet"),
            None,
            ledger_db::DELIVERABLE_AWAITING,
            None,
            "2026-12-01T00:00:00Z",
            None,
        )
        .await
        .expect("seed deliverable");
        let staged_backup_path = ledger_parquet_catalog::tmp_root(project_dir)
            .join("backups")
            .join(format!("{file_hash}.parquet"));
        let context = DeliverContext {
            connection: &connection,
            auth: "",
            plan: &plan,
            rows_dir: &backup_path,
            project_dir,
        };
        let client = StubClient {
            response: DeliverResponse {
                mode: DeliverMode::DryRun,
                affected_rows: 42,
                written_rows: 42,
                inserted_rows: Some(42),
                updated_rows: Some(0),
                deleted_rows: Some(0),
                backup_id: Some(staged_backup_path.to_string_lossy().into_owned()),
            },
            second_response: None,
            query_row_count: Some(42),
            calls: std::sync::Mutex::new(0),
            requests: std::sync::Mutex::new(Vec::new()),
            query_sql: std::sync::Mutex::new(Vec::new()),
        };
        let options = DryRunOptions {
            should_backup: true,
        };

        let approved = dry_run(&client, &context, &options)
            .await
            .expect("approval dry run");
        let approved_backup_id = approved.backup_id.clone().expect("approved backup");
        let rerun = match execute_with_second_gate(&client, &context, &options, &approved)
            .await
            .expect("second gate")
        {
            SecondGateOutcome::Executed {
                written_rows,
                rerun_row_impact,
            } => {
                assert_eq!(written_rows, 42);
                rerun_row_impact
            }
            other => panic!("expected Executed, got {other:?}"),
        };
        let rerun_backup_id = rerun.backup_id.clone().expect("rerun backup");
        assert_ne!(approved_backup_id, rerun_backup_id);
        for backup_id in [&approved_backup_id, &rerun_backup_id] {
            let backup = ledger_db::get_backup(&pool, backup_id)
                .await
                .expect("get backup")
                .expect("backup row");
            assert_eq!(backup.task_run_id, None);
        }

        finalize_execute(
            &client,
            &context,
            "run-current",
            "load-1",
            42,
            &approved,
            rerun,
            project_dir,
        )
        .await
        .expect("finalize execute");

        for backup_id in [&approved_backup_id, &rerun_backup_id] {
            let backup = ledger_db::get_backup(&pool, backup_id)
                .await
                .expect("get attached backup")
                .expect("backup row");
            assert_eq!(backup.task_run_id.as_deref(), Some("run-current"));
        }
        let unrelated = ledger_db::get_backup(&pool, "backup-other")
            .await
            .expect("get unrelated backup")
            .expect("unrelated backup row");
        assert_eq!(unrelated.task_run_id.as_deref(), Some("run-other"));
    }

    /// TR-4.2 (spec FR-5): the plan that rides the execution pass must be
    /// byte-identical to the one that was approved.
    #[tokio::test]
    async fn execute_pends_then_forwards_the_same_plan_bytes() {
        let distinctive_plan = DeliverPlan {
            connection_id: String::from("conn"),
            target_table: String::from("public.customers"),
            strategy: ledger_types::WriteStrategy::UpdateListed,
            match_keys: vec![String::from("customer_id"), String::from("region")],
            column_map: vec![
                ledger_types::DeliverColumnMap {
                    source: String::from("corrected_value"),
                    target: String::from("value"),
                },
                ledger_types::DeliverColumnMap {
                    source: String::from("email_norm"),
                    target: String::from("email"),
                },
            ],
        };
        let distinctive_plan = Box::leak(Box::new(distinctive_plan));

        let (client, mut context, options) = params(DeliverResponse {
            mode: DeliverMode::Execute,
            affected_rows: 42,
            written_rows: 42,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            backup_id: None,
        });
        context.plan = distinctive_plan;

        let impact = dry_run(&client, &context, &options)
            .await
            .expect("approval dry run");
        assert_eq!(impact.affected_rows, 42);

        let outcome = execute_with_second_gate(&client, &context, &options, &impact)
            .await
            .expect("second gate");
        match outcome {
            SecondGateOutcome::Executed {
                written_rows,
                rerun_row_impact,
            } => {
                assert_eq!(written_rows, 42);
                assert_eq!(rerun_row_impact.affected_rows, 42);
            }
            other => panic!("expected Executed, got {:?}", other),
        }

        let requests = client.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            3,
            "approval dry-run + rerun dry-run (second gate) + gated execute"
        );
        for (index, request) in requests.iter().enumerate() {
            assert_eq!(
                &request.plan, distinctive_plan,
                "wire request #{index} plan drifted from the approval snapshot"
            );
        }
        assert!(requests
            .iter()
            .all(|request| request.activity_kind == ActivityKind::Deliver));
        assert_eq!(requests[0].mode, DeliverMode::DryRun);
        assert_eq!(requests[1].mode, DeliverMode::DryRun);
        assert_eq!(requests[2].mode, DeliverMode::Execute);
    }

    #[tokio::test]
    async fn reconcile_matches_when_target_row_count_equals_written() {
        let mut setup = params(DeliverResponse {
            mode: DeliverMode::DryRun,
            affected_rows: 0,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            backup_id: None,
        });
        setup.0.query_row_count = Some(42);
        let outcome =
            reconcile_target_row_count(&setup.0, setup.1.connection, "", "public.customers", 42)
                .await
                .expect("reconcile");
        assert_eq!(
            setup.0.query_sql.lock().unwrap().as_slice(),
            ["SELECT COUNT(*) AS row_count FROM \"public\".\"customers\""],
            "reconciliation must count the same quoted identifier the write path addressed"
        );
        assert_eq!(
            outcome,
            ReconciliationOutcome::Matched {
                target_table: String::from("public.customers"),
                expected: 42,
                actual: 42,
            }
        );
    }

    #[tokio::test]
    async fn reconcile_flags_divergence_when_target_row_count_differs() {
        let mut setup = params(DeliverResponse {
            mode: DeliverMode::DryRun,
            affected_rows: 0,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            backup_id: None,
        });
        setup.0.query_row_count = Some(41);
        let outcome =
            reconcile_target_row_count(&setup.0, setup.1.connection, "", "public.customers", 42)
                .await
                .expect("reconcile");
        assert_eq!(
            outcome,
            ReconciliationOutcome::Diverged {
                target_table: String::from("public.customers"),
                expected: 42,
                actual: 41,
            }
        );
    }

    #[test]
    fn target_table_is_quoted_part_by_part() {
        assert_eq!(
            quote_target_table("customers").expect("one part"),
            "\"customers\""
        );
        assert_eq!(
            quote_target_table("public.customers").expect("two parts"),
            "\"public\".\"customers\""
        );
        assert_eq!(
            quote_target_table(" DB . S . T ").expect("three parts"),
            "\"DB\".\"S\".\"T\""
        );
        assert_eq!(
            quote_target_table("public.we\"ird").expect("embedded quote"),
            "\"public\".\"we\"\"ird\""
        );
        for table in ["", "public..customers", "a.b.c.d", ".customers", "public."] {
            let error = quote_target_table(table).expect_err("invalid table name");
            assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
        }
    }

    #[test]
    fn verify_snapshot_hash_accepts_a_content_addressed_file() {
        let dir = tempfile::tempdir().expect("dir");
        let content = b"some snapshot bytes";
        let hash = ledger_types::sha256_hex(content);
        let prefix = &hash[..12];
        let path = dir.path().join(format!("{prefix}.parquet"));
        std::fs::write(&path, content).expect("write");

        verify_snapshot_hash(&path).expect("hash should match");
    }

    #[test]
    fn verify_snapshot_hash_rejects_a_tampered_file() {
        let dir = tempfile::tempdir().expect("dir");
        let original = b"original snapshot";
        let hash = ledger_types::sha256_hex(original);
        let prefix = &hash[..12];
        let path = dir.path().join(format!("{prefix}.parquet"));
        std::fs::write(&path, b"tampered content").expect("write");

        let error = verify_snapshot_hash(&path).expect_err("tampered must fail");
        assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
        assert!(error.to_string().contains("hash mismatch"));
    }

    #[test]
    fn verify_snapshot_hash_rejects_a_non_content_addressed_name() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("before.parquet");
        std::fs::write(&path, b"legacy").expect("write");

        let error = verify_snapshot_hash(&path).expect_err("legacy name must fail");
        assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
        assert!(error.to_string().contains("not content-addressed"));
    }

    #[test]
    fn verify_snapshot_hash_reports_missing_file() {
        let path = std::path::Path::new(".ledger/snapshots/000000000000.parquet");
        let error = verify_snapshot_hash(path).expect_err("missing must fail");
        assert_eq!(error.error_code(), ErrorCode::ResourceNotFound);
    }
}
