//! Write-back orchestration: dry-run previews and execute passes
//! (ADR-019 decision four).
//!
//! This module owns the **data-plane** mechanics — building the wire request,
//! stamping the pass kind, and mapping the host response onto the control
//! plane's `DeliverPreview`. It deliberately does **not** decide *whether*
//! a pass is allowed to write: the `activity_kind` stamp is handed in by the
//! caller (the control plane), which is the only place that knows whether
//! the current task actually carries a deliver plan (ADR-028: write access
//! is an activity-kind property, never inferred from the request's
//! existence).

use std::path::Path;

use ledger_connector_protocol::{DeliverMode, DeliverRequest, DeliverResponse};
use ledger_types::{ActivityKind, Connection, DeliverPlan, DeliverPreview};

use crate::error::{data_error, DataError, ErrorCode};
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
    /// deliver. The backup directory is a backend convention (ADR-032),
    /// not a caller-supplied path.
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
) -> Result<DeliverPreview, DataError> {
    let response = send(client, ActivityKind::Deliver, DeliverMode::DryRun, context, Some(options)).await?;
    // ADR-032: the host returned a content-addressed backup path
    // (`.ledger/parquet/<hash>.parquet`). Persist a backup row keyed by a new
    // backup id and rewrite preview.backup_id from the raw path into that id
    // (the table PK, not a path string). deliver_run_id stays NULL until the
    // run finalizes — a dry-run backup may never be approved.
    let backup_id = match response.backup_id {
        Some(path) => Some(persist_backup(context, &path)?),
        None => None,
    };
    Ok(DeliverPreview {
        affected_rows: response.affected_rows,
        inserted_rows: response.inserted_rows,
        updated_rows: response.updated_rows,
        deleted_rows: response.deleted_rows,
        backup_id,
        taken_at: crate::store::now(),
    })
}

/// Extracts the hash prefix from a content-addressed backup path, writes a
/// `backup` row (deliver_run_id = NULL), and returns its new primary key.
fn persist_backup(context: &DeliverContext<'_>, backup_path: &str) -> Result<String, DataError> {
    let file_name = std::path::Path::new(backup_path)
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| data_error(ErrorCode::Internal, "backup path has no file name"))?;
    let hash = file_name
        .strip_suffix(".parquet")
        .ok_or_else(|| data_error(ErrorCode::Internal, format!("backup path `{backup_path}` is not content-addressed")))?
        .to_string();
    let backup_id = ledger_parquet_catalog::new_record_id();
    let target_table = context.plan.target_table.clone();
    let project_dir = context.project_dir.to_path_buf();
    let row = ledger_db::BackupRow {
        backup_id: backup_id.clone(),
        parquet_hash: hash,
        deliver_run_id: None,
        target_table,
        created_at: crate::store::now(),
    };
    ledger_db::run_sync(&project_dir, move |pool| {
        let row = row.clone();
        Box::pin(async move {
            ledger_db::insert_backup(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Sql(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    Ok(backup_id)
}

/// Runs one execute pass after the second gate (N == M) has been cleared.
/// Returns the persisted row count; the before-image path from the matching
/// dry-run is kept by the caller for restore points, not re-read here.
pub async fn execute(
    client: &dyn ConnectorClient,
    context: &DeliverContext<'_>,
) -> Result<u64, DataError> {
    let response = send(client, ActivityKind::Deliver, DeliverMode::Execute, context, None).await?;
    Ok(response.written_rows)
}

/// The second gate (ADR-019 decision four): compare the approved preview's
/// row breakdown against the rows the rerun dry-run just measured. The gate
/// passes only when every computable field matches — a sum-level equality can
/// mask a swap (e.g. approved `(10, 5, 2)` vs rerun `(8, 7, 2)` sums to 17
/// both, but the target already drifted).
///
/// `None` fields are strategies that cannot split insert from update; both
/// sides must agree on `None` vs `Some(_)`.
pub fn second_gate_passes(approved: &DeliverPreview, rerun: &DeliverPreview) -> bool {
    approved.inserted_rows == rerun.inserted_rows
        && approved.updated_rows == rerun.updated_rows
        && approved.deleted_rows == rerun.deleted_rows
}

/// Runs the full second-gate sequence: re-run the dry-run, compare against the
/// approved preview's breakdown, and only then execute. Returns the written
/// row count when the gate passes; returns `Ok(None)` when the gate blocks
/// (drift), so the caller can surface the per-field divergence to the user
/// instead of treating it as a hard error.
pub async fn execute_with_second_gate(
    client: &dyn ConnectorClient,
    context: &DeliverContext<'_>,
    options: &DryRunOptions,
    approved: &DeliverPreview,
) -> Result<SecondGateOutcome, DataError> {
    let rerun = dry_run(client, context, options).await?;
    if !second_gate_passes(approved, &rerun) {
        let drifted_fields: Vec<&'static str> = [
            ("inserted", approved.inserted_rows != rerun.inserted_rows),
            ("updated", approved.updated_rows != rerun.updated_rows),
            ("deleted", approved.deleted_rows != rerun.deleted_rows),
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
        rerun_preview: rerun,
    })
}

/// Outcome of [`execute_with_second_gate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecondGateOutcome {
    /// The target drifted on one or more breakdown fields; execute did not run.
    Blocked {
        approved: DeliverPreview,
        rerun: DeliverPreview,
        /// Which breakdown fields drifted; each is one of `"inserted"`,
        /// `"updated"`, `"deleted"`. Computed by the orchestration layer so
        /// the tool adapter only formats the response.
        drifted_fields: Vec<&'static str>,
    },
    /// The gate passed and the plan was applied. Carries the rerun preview so
    /// the caller can persist the actual gate-time measurement rather than
    /// cloning the approved preview.
    Executed {
        written_rows: u64,
        rerun_preview: DeliverPreview,
    },
}

/// Post-execution reconciliation (ADR-019 decision four, final step): after
/// the plan is applied, re-read the target table's row count and confirm it
/// matches the rows the host reported writing.
///
/// This is deliberately a **control-plane step**, not an ADR-009 check: the
/// existing checks mechanism evaluates project_dir files synchronously and
/// cannot reach an external connection. The reconciliation query goes through
/// the same connector client, so it uses the same transport and credentials.
pub async fn reconcile_target_row_count(
    client: &dyn ConnectorClient,
    connection: &Connection,
    auth: &str,
    target_table: &str,
    written_rows: u64,
) -> Result<ReconciliationOutcome, DataError> {
    let request = ledger_connector_protocol::QueryRequest {
        connection: connection.clone(),
        auth: if auth.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::String(auth.to_string())
        },
        sql: format!("SELECT COUNT(*) AS row_count FROM {target_table}"),
        params: vec![],
        output: ledger_connector_protocol::QueryOutput::Preview {
            path: String::from(".ledger/snapshots/reconcile_count.parquet"),
            max_rows: 1,
        },
    };
    let response = client.query(&request).await?;
    let actual = response.row_count();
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
fn validate_plan_shape(plan: &DeliverPlan) -> Result<(), DataError> {
    if plan.match_keys.is_empty() {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "deliver plan requires at least one match key",
        ));
    }
    if plan.column_map.is_empty() {
        return Err(data_error(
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
) -> Result<DeliverResponse, DataError> {
    // The stamp is non-negotiable: a pass that arrives without Deliver is
    // rejected by the host anyway, but stamping it here — never defaulting —
    // keeps the fail-closed invariant visible at the call site too.
    if activity_kind != ActivityKind::Deliver {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "a deliver pass must be stamped Deliver; analysis runs cannot open a writable connection",
        ));
    }
    validate_plan_shape(context.plan)?;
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
    };
    client.deliver(&request).await.map_err(Into::into)
}

/// Persists the approved dry-run snapshot (plan + preview + source batch) so
/// a later execute can fold it into the real `RunRecord.apply` without
/// re-asking the user (ADR-019 decision four, first gate pending).
///
/// Dry-run is an approval-basis pass, not a run, so it never produces a
/// RunRecord; this file is the only durable record of the approved N until
/// execute reads it back. Keyed by the extraction id, which both passes
/// derive from the same batch directory.
pub fn save_pending(
    project_dir: &Path,
    extraction_id: &str,
    pending: &ledger_types::DeliverPending,
) -> Result<(), DataError> {
    let path = crate::dataset::deliver_pending_file(project_dir, extraction_id)?;
    crate::store::write_json(&path, pending)
}

/// Reads the approval snapshot for one dry-run pass; `None` when the snapshot
/// was never written (or was removed after execute folded it into a run).
pub fn read_pending(
    project_dir: &Path,
    extraction_id: &str,
) -> Result<Option<ledger_types::DeliverPending>, DataError> {
    let path = crate::dataset::deliver_pending_file(project_dir, extraction_id)?;
    if !path.is_file() {
        return Ok(None);
    }
    Ok(Some(crate::store::read_json_required(&path)?))
}

/// Removes the snapshot after execute has folded it into the run record.
pub fn delete_pending(project_dir: &Path, extraction_id: &str) -> Result<(), DataError> {
    let path = crate::dataset::deliver_pending_file(project_dir, extraction_id)?;
    if path.is_file() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// Verifies a content-addressed snapshot still matches its hash prefix
/// (ADR-028 decision four: execution前校验).
///
/// Snapshots live at `.ledger/snapshots/<sha256前12位>.parquet`. Before a
/// restore (or any pass that reads a snapshot) runs, re-read the file,
/// recompute its sha256, and confirm the first 12 hex chars still match the
/// filename. A mismatch means the file was overwritten, tampered, or replaced
/// with a different batch — fail-closed rather than silently restoring to
/// wrong data.
///
/// Returns `Ok(())` when the hash matches; returns `Err` when the file is
/// missing or the hash prefix diverges.
pub fn verify_snapshot_hash(snapshot_path: &Path) -> Result<(), DataError> {
    let file_name = snapshot_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            data_error(
                ErrorCode::InvalidRequest,
                "snapshot path has no file name",
            )
        })?;
    // Expected hash prefix = the file name's first 12 chars (before `.parquet`).
    let expected_prefix = file_name.trim_end_matches(".parquet");
    if expected_prefix.len() != 12 {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            format!(
                "snapshot file name `{file_name}` is not content-addressed (expected 12-char hash prefix)"
            ),
        ));
    }

    let bytes = std::fs::read(snapshot_path).map_err(|error| {
        data_error(
            ErrorCode::ResourceNotFound,
            format!("cannot read snapshot `{snapshot_path:?}`: {error}"),
        )
    })?;
    let actual_hash = ledger_types::sha256_hex(&bytes);
    let actual_prefix = &actual_hash[..12];
    if actual_prefix != expected_prefix {
        return Err(data_error(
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
/// [`DeliverRecord`], persists it under
/// `.ledger/apply-runs/<extraction_id>/run.json`, and removes the
/// pending approval snapshot. A reconciliation failure is reported beside the
/// record (the write already happened) — it does not turn a successful
/// deliver into an error.
pub async fn finalize_execute(
    client: &dyn ConnectorClient,
    context: &DeliverContext<'_>,
    pending: &ledger_types::DeliverPending,
    written_rows: u64,
    rerun_preview: DeliverPreview,
    project_dir: &Path,
    extraction_id: &str,
) -> Result<ledger_types::DeliverRecord, DataError> {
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
            eprintln!(
                "deliver reconciliation failed for extraction `{extraction_id}`: {error}"
            );
            None
        }
    };

    let record = ledger_types::DeliverRecord {
        plan: pending.plan.clone(),
        approved_preview: pending.approved_preview.clone(),
        rerun_preview: Some(rerun_preview),
        second_gate_passed: Some(true),
        written_rows: Some(written_rows),
        reconciliation,
    };

    // ADR-029: no run.json — the apply record lives in ledger.db.
    mirror_apply_to_db(project_dir, extraction_id, &record)?;

    delete_pending(project_dir, extraction_id)?;
    Ok(record)
}

/// ADR-029: mirrors the apply record into ledger.db. Source of truth.
/// Failure here is fatal — finalize does not commit without it.
fn mirror_apply_to_db(
    project_dir: &Path,
    extraction_id: &str,
    record: &ledger_types::DeliverRecord,
) -> Result<(), DataError> {
    use crate::error::{data_error, ErrorCode};
    let record = record.clone();
    let extraction_id = extraction_id.to_string();
    let project_dir_owned = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir_owned.clone(), move |pool| {
        let record = record.clone();
        let extraction_id = extraction_id.clone();
        Box::pin(async move {
            let row = ledger_db::DeliverRunRow {
                deliver_run_id: extraction_id.clone(),
                plan: serde_json::to_value(&record.plan)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                approved_preview: serde_json::to_value(&record.approved_preview)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                rerun_preview: record
                    .rerun_preview
                    .as_ref()
                    .and_then(|p| serde_json::to_value(p).ok()),
                second_gate_passed: record.second_gate_passed,
                written_rows: record.written_rows.map(|n| n as i64),
                reconciliation: record
                    .reconciliation
                    .as_ref()
                    .and_then(|r| serde_json::to_value(r).ok()),
                source_dag_id: None,
                status: "executed".to_string(),
                created_at: crate::store::now(),
                executed_at: Some(crate::store::now()),
            };
            ledger_db::insert_deliver_run(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Sql(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

// ---------------------------------------------------------------------------
// Draft plan derivation (ADR-023归位：从 ledger-agent-tools 下沉)
// ---------------------------------------------------------------------------
//
// These helpers turn a raw tool input (source batch, target connection,
// target table) into an unverified draft `DeliverPlan`. The plan is a
// *draft* — the approval card edits match keys / column maps before any
// dry-run (ADR-019: the plan is not auto-executed truth).

use ledger_types::{ColumnSchema, DataSetRef, DeliverColumnMap, WriteStrategy};

/// Resolves the source batch's declared columns. Only an extraction batch
/// can be a deliver source today.
pub fn source_schema(
    project_dir: &Path,
    source: &DataSetRef,
) -> Result<Vec<ColumnSchema>, DataError> {
    match source {
        DataSetRef::ExtractionBatch { extraction_id, .. } => {
            // ADR-029: schema source of truth is ledger.db. No manifest.json.
            let record =
                crate::extraction::load_blocking(project_dir, extraction_id)?;
            Ok(record.schema)
        }
        DataSetRef::Backup { .. } => {
            // ADR-032: a backup is a content-addressed parquet blob; its schema
            // is read straight from the blob (no backup schema column exists).
            let path = ledger_parquet_catalog::resolve_data_set_ref(project_dir, source)
                .map_err(|error| DataError::InvalidRequest(format!("backup source: {error}")))?;
            ledger_parquet_io::read_schema(&path)
                .map_err(|error| DataError::InvalidRequest(format!("backup schema: {error}")))
        }
        DataSetRef::ProjectFile { .. } | DataSetRef::QueryResult { .. } => {
            Err(DataError::InvalidRequest(
                "only an extraction batch or a backup can be the deliver source today".to_string(),
            ))
        }
    }
}

/// Resolves the target table's declared columns from the connection's catalog.
pub fn target_schema(
    project_dir: &Path,
    connection_id: &str,
    target_table: &str,
) -> Result<Vec<ColumnSchema>, DataError> {
    let resource = ledger_connector_client::access::catalog_resource(
        project_dir,
        connection_id,
        target_table,
    )?;
    resource.schema.ok_or_else(|| {
        DataError::InvalidRequest(format!(
            "target table `{target_table}` declares no schema; discover it with its columns first"
        ))
    })
}

/// Builds the draft column map. Same-named columns on both sides are the
/// natural correspondence; everything else is left for the user to correct
/// in the approval card.
pub fn draft_column_map(
    source: &[ColumnSchema],
    target: &[ColumnSchema],
) -> Vec<DeliverColumnMap> {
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
    source: &DataSetRef,
    connection_id: &str,
    target_table: &str,
) -> Result<(DeliverPlan, Vec<ColumnSchema>, Vec<ColumnSchema>), DataError> {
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
        /// Every apply request captured, in call order. Replaces the
        /// single-slot `captured` so tests can compare two passes byte-for-byte
        /// (TR-4.2: the approval snapshot plan must equal the execute-time
        /// plan).
        requests: std::sync::Mutex<Vec<DeliverRequest>>,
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
        async fn query(&self, _: &QueryRequest) -> Result<QueryResponse, ConnectorClientError> {
            match self.query_row_count {
                Some(n) => Ok(QueryResponse::Preview {
                    columns: vec![],
                    row_count: n,
                    bytes: 0,
                    truncated: false,
                    sha256: String::new(),
                }),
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
            // `second_response` replaces the *first* call's response when set,
            // so a drift test can make the execution-time rerun dry-run (the
            // only call `execute_with_second_gate` makes before blocking)
            // diverge from the approved `n`.
            if call_number == 1 {
                if let Some(second) = &self.second_response {
                    return Ok(second.clone());
                }
            }
            Ok(self.response.clone())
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

    fn params(client_response: DeliverResponse) -> (StubClient, DeliverContext<'static>, DryRunOptions) {
        params_with_second(client_response, None)
    }

    fn params_with_second(
        client_response: DeliverResponse,
        second_response: Option<DeliverResponse>,
    ) -> (StubClient, DeliverContext<'static>, DryRunOptions) {
        let client = StubClient {
            response: client_response,
            second_response,
            query_row_count: None,
            calls: std::sync::Mutex::new(0),
            requests: std::sync::Mutex::new(Vec::new()),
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
        let rows_dir = Box::leak(Box::new(std::path::PathBuf::from("/tmp/batch")));
        let project_dir = Box::leak(Box::new(std::env::temp_dir().join("ledger-deliver-test")));
        std::fs::create_dir_all(project_dir).ok();
        let context = DeliverContext {
            connection,
            auth: "",
            plan,
            rows_dir,
            project_dir,
        };
        let options = DryRunOptions { should_backup: true };
        (client, context, options)
    }

    #[tokio::test]
    async fn dry_run_maps_response_into_preview_and_stamps_apply() {
        let (client, context, options) = params(DeliverResponse {
            mode: DeliverMode::DryRun,
            affected_rows: 42,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            backup_id: Some(String::from(".ledger/snapshots/wb-1/before.parquet")),
        });
        let preview = dry_run(&client, &context, &options).await.expect("dry run");
        assert_eq!(preview.affected_rows, 42);
        // ADR-032: backup_id is now the persisted backup table PK (a generated
        // record id), not the raw host path.
        assert!(preview.backup_id.is_some());
        let requests = client.requests.lock().unwrap();
        let captured = requests.first().expect("captured");
        assert_eq!(captured.activity_kind, ActivityKind::Deliver);
        assert_eq!(captured.mode, DeliverMode::DryRun);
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
    async fn non_apply_stamp_is_rejected_before_sending() {
        let (client, context, _options) = params(DeliverResponse {
            mode: DeliverMode::DryRun,
            affected_rows: 0,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            backup_id: None,
        });
        // Calling send directly with an Analysis stamp must fail closed; the
        // public dry_run/execute helpers never expose this, but the invariant
        // must hold at the shared send boundary.
        let result = send(&client, ActivityKind::Analysis, DeliverMode::DryRun, &context, None).await;
        let error = result.expect_err("analysis stamp must be rejected");
        assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
        assert!(client.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn second_gate_passes_only_when_rows_match() {
        let make = |inserted: Option<u64>| DeliverPreview {
            affected_rows: 0,
            inserted_rows: inserted,
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: None,
            taken_at: String::new(),
        };
        assert!(second_gate_passes(&make(Some(42)), &make(Some(42))));
        assert!(!second_gate_passes(&make(Some(42)), &make(Some(43))));
        assert!(!second_gate_passes(&make(Some(42)), &make(None)));
    }

    #[tokio::test]
    async fn second_gate_executes_when_rerun_rows_match() {
        // Approval dry-run measured inserted=42; execution-time rerun also measures 42.
        let (client, context, options) = params(DeliverResponse {
            mode: DeliverMode::DryRun,
            affected_rows: 42,
            written_rows: 42,
            inserted_rows: Some(42),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: None,
        });
        let approved = DeliverPreview {
            affected_rows: 42,
            inserted_rows: Some(42),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: None,
            taken_at: String::from("2026-11-28T00:00:00.000Z"),
        };
        let outcome = execute_with_second_gate(&client, &context, &options, &approved)
            .await
            .expect("gate");
        match outcome {
            SecondGateOutcome::Executed {
                written_rows,
                rerun_preview,
            } => {
                assert_eq!(written_rows, 42);
                assert_eq!(rerun_preview.inserted_rows, Some(42));
                assert_eq!(rerun_preview.updated_rows, Some(0));
                assert_eq!(rerun_preview.deleted_rows, Some(0));
            }
            other => panic!("expected Executed, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn second_gate_blocks_when_rerun_rows_drift() {
        // Approved preview has inserted=42 (from the earlier approval dry-run).
        // The execution-time rerun dry-run (the only call
        // execute_with_second_gate makes) measures inserted=50 — the target
        // changed between approval and execution. Execute must not run.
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
        let approved = DeliverPreview {
            affected_rows: 42,
            inserted_rows: Some(42),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: None,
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

    /// TR-4.2 (spec FR-5): the plan that rides the execution pass must be
    /// byte-identical to the one that was approved. The frozen approval
    /// snapshot is the source of truth — anything else (a rebuilt plan, a
    /// silently remapped column list) would let the second gate pass on one
    /// plan while execute applies another.
    ///
    /// We pin this by running the full two-pass sequence (dry-run preview then
    /// gated execute) and asserting the captured plan on every wire request
    /// is exactly the `params.plan` the caller handed in.
    #[tokio::test]
    async fn execute_pends_then_forwards_the_same_plan_bytes() {
        // Use a distinctive plan so any drift in match_keys / column_map
        // would show up immediately instead of hiding behind the trivial
        // default `plan()` (empty column map, single id key).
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

        // First pass: the approval dry-run.
        let preview = dry_run(&client, &context, &options).await.expect("approval dry run");
        assert_eq!(preview.affected_rows, 42);

        // Second pass: gated execute (the stub's response already says
        // affected_rows=42, so breakdown matches and execute runs).
        let outcome = execute_with_second_gate(&client, &context, &options, &preview)
            .await
            .expect("second gate");
        match outcome {
            SecondGateOutcome::Executed {
                written_rows,
                rerun_preview,
            } => {
                assert_eq!(written_rows, 42);
                assert_eq!(rerun_preview.affected_rows, 42);
            }
            other => panic!("expected Executed, got {:?}", other),
        }

        // Every wire request the connector saw must carry exactly the
        // distinctive plan we started with — no remapping, no default
        // fallback, no rebuilt-on-the-fly variant. The full sequence is three
        // passes: approval dry-run, rerun dry-run (second gate), execute.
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
        // And the stamps must be consistent: all three passes are Deliver,
        // with the two dry-runs stamped DryRun and the gated pass Execute.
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
    fn pending_snapshot_survives_save_read_delete_round_trip() {
        let project_dir = tempfile::tempdir().expect("project_dir");
        let pending = ledger_types::DeliverPending {
            plan: plan(),
            approved_preview: DeliverPreview {
                affected_rows: 42,
                inserted_rows: None,
                updated_rows: None,
                deleted_rows: Some(0),
                backup_id: Some(String::from(
                    ".ledger/snapshots/ext-1/before.parquet",
                )),
                taken_at: String::from("2026-11-27T00:00:00.000Z"),
            },
            source: ledger_types::DataSetRef::ExtractionBatch {
                connection_id: String::from("conn"),
                resource: String::from("public.customers"),
                extraction_id: String::from("ext-1"),
            },
        };

        // Missing snapshot reads as None, never panics.
        assert!(read_pending(project_dir.path(), "ext-1")
            .expect("read")
            .is_none());

        save_pending(project_dir.path(), "ext-1", &pending).expect("save");
        let loaded = read_pending(project_dir.path(), "ext-1")
            .expect("read")
            .expect("present");
        assert_eq!(loaded, pending);

        delete_pending(project_dir.path(), "ext-1").expect("delete");
        assert!(read_pending(project_dir.path(), "ext-1")
            .expect("read after delete")
            .is_none());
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
        // Write different content under the hash-named file.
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
