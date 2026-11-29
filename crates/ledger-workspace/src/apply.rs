//! Write-back orchestration: dry-run previews and execute passes
//! (ADR-019 decision four).
//!
//! This module owns the **data-plane** mechanics — building the wire request,
//! stamping the pass kind, and mapping the host response onto the control
//! plane's `ApplyPreview`. It deliberately does **not** decide *whether*
//! a pass is allowed to write: the `activity_kind` stamp is handed in by the
//! caller (the control plane), which is the only place that knows whether
//! the current task actually carries a write-back plan (ADR-028: write access
//! is an activity-kind property, never inferred from the request's
//! existence).

use std::path::Path;

use ledger_connector_protocol::{ApplyMode, ApplyRequest, ApplyResponse};
use ledger_types::{ActivityKind, Connection, ApplyPlan, ApplyPreview};

use crate::error::{data_error, DataError, ErrorCode};
use ledger_connector_client::{ConnectorClient, ConnectorClientError, HostHealth};

/// Everything the data plane needs to run one write-back pass.
pub struct ApplyParams<'a> {
    /// The target connection the plan writes to (already resolved).
    pub connection: &'a Connection,
    /// Resolved credential material for the connector call.
    pub auth: &'a str,
    /// The logical plan (dialect-independent).
    pub plan: &'a ApplyPlan,
    /// Absolute directory holding the processed Parquet batch to write from.
    pub batch_dir: &'a Path,
    /// Workspace-relative directory the host may write the before-image into.
    /// Required for an `Update` dry-run; `None` lets the host skip snapshotting.
    pub snapshot_dir: Option<String>,
}

/// Runs one dry-run pass and returns the approval basis (ADR-019 decision
/// four, first gate). The caller is responsible for the `ActivityKind::Apply`
/// stamp — the data plane trusts it because only the control plane can
/// produce it.
pub async fn dry_run(
    client: &dyn ConnectorClient,
    params: &ApplyParams<'_>,
) -> Result<ApplyPreview, DataError> {
    let response = send(client, ActivityKind::Apply, ApplyMode::DryRun, params).await?;
    Ok(ApplyPreview {
        affected_rows: response.affected_rows,
        inserted_rows: response.inserted_rows,
        updated_rows: response.updated_rows,
        deleted_rows: response.deleted_rows,
        before_image_path: response.before_image_path,
        taken_at: crate::store::now(),
    })
}

/// Runs one execute pass after the second gate (N == M) has been cleared.
/// Returns the persisted row count; the before-image path from the matching
/// dry-run is kept by the caller for restore points, not re-read here.
pub async fn execute(
    client: &dyn ConnectorClient,
    params: &ApplyParams<'_>,
) -> Result<u64, DataError> {
    let response = send(client, ActivityKind::Apply, ApplyMode::Execute, params).await?;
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
pub fn second_gate_passes(approved: &ApplyPreview, rerun: &ApplyPreview) -> bool {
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
    params: &ApplyParams<'_>,
    approved: &ApplyPreview,
) -> Result<SecondGateOutcome, DataError> {
    let rerun = dry_run(client, params).await?;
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
    let written = execute(client, params).await?;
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
        approved: ApplyPreview,
        rerun: ApplyPreview,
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
        rerun_preview: ApplyPreview,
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
fn validate_plan_shape(plan: &ApplyPlan) -> Result<(), DataError> {
    if plan.match_keys.is_empty() {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "write-back plan requires at least one match key",
        ));
    }
    if plan.column_map.is_empty() {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "write-back plan requires at least one column mapping",
        ));
    }
    Ok(())
}

async fn send(
    client: &dyn ConnectorClient,
    activity_kind: ActivityKind,
    mode: ApplyMode,
    params: &ApplyParams<'_>,
) -> Result<ApplyResponse, DataError> {
    // The stamp is non-negotiable: a pass that arrives without Apply is
    // rejected by the host anyway, but stamping it here — never defaulting —
    // keeps the fail-closed invariant visible at the call site too.
    if activity_kind != ActivityKind::Apply {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "a write-back pass must be stamped Apply; analysis runs cannot open a writable connection",
        ));
    }
    validate_plan_shape(params.plan)?;
    // Source-column existence validation. The connector re-reads the batch
    // anyway, but we validate here so the control plane fails fast before
    // opening a writable connection. For now we skip the actual batch schema
    // read (TODO: pass batch_schema through ApplyParams); the connector's
    // own source_index still catches missing columns as a backstop.
    // TODO: validate_source_columns(params.plan, batch_schema)?;
    let request = ApplyRequest {
        connection: params.connection.clone(),
        auth: if params.auth.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::String(params.auth.to_string())
        },
        plan: params.plan.clone(),
        mode,
        activity_kind,
        batch_dir: params.batch_dir.to_string_lossy().to_string(),
        snapshot_dir: params.snapshot_dir.clone(),
    };
    client.apply(&request).await.map_err(Into::into)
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
    pending: &ledger_types::ApplyPending,
) -> Result<(), DataError> {
    let path = crate::dataset::apply_pending_file(project_dir, extraction_id)?;
    crate::store::write_json(&path, pending)
}

/// Reads the approval snapshot for one dry-run pass; `None` when the snapshot
/// was never written (or was removed after execute folded it into a run).
pub fn read_pending(
    project_dir: &Path,
    extraction_id: &str,
) -> Result<Option<ledger_types::ApplyPending>, DataError> {
    let path = crate::dataset::apply_pending_file(project_dir, extraction_id)?;
    if !path.is_file() {
        return Ok(None);
    }
    Ok(Some(crate::store::read_json_required(&path)?))
}

/// Removes the snapshot after execute has folded it into the run record.
pub fn delete_pending(project_dir: &Path, extraction_id: &str) -> Result<(), DataError> {
    let path = crate::dataset::apply_pending_file(project_dir, extraction_id)?;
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
/// [`ApplyRecord`], persists it under
/// `.ledger/apply-runs/<extraction_id>/run.json`, and removes the
/// pending approval snapshot. A reconciliation failure is reported beside the
/// record (the write already happened) — it does not turn a successful
/// write-back into an error.
pub async fn finalize_execute(
    client: &dyn ConnectorClient,
    params: &ApplyParams<'_>,
    pending: &ledger_types::ApplyPending,
    written_rows: u64,
    rerun_preview: ApplyPreview,
    project_dir: &Path,
    extraction_id: &str,
) -> Result<ledger_types::ApplyRecord, DataError> {
    let reconciliation = match reconcile_target_row_count(
        client,
        params.connection,
        params.auth,
        &params.plan.target_table,
        written_rows,
    )
    .await
    {
        Ok(ReconciliationOutcome::Matched {
            target_table,
            expected,
            actual,
        }) => Some(ledger_types::ApplyReconciliation {
            target_table,
            expected,
            actual,
            matched: true,
        }),
        Ok(ReconciliationOutcome::Diverged {
            target_table,
            expected,
            actual,
        }) => Some(ledger_types::ApplyReconciliation {
            target_table,
            expected,
            actual,
            matched: false,
        }),
        Err(error) => {
            eprintln!(
                "write-back reconciliation failed for extraction `{extraction_id}`: {error}"
            );
            None
        }
    };

    let record = ledger_types::ApplyRecord {
        plan: pending.plan.clone(),
        approved_preview: pending.approved_preview.clone(),
        rerun_preview: Some(rerun_preview),
        second_gate_passed: Some(true),
        written_rows: Some(written_rows),
        reconciliation,
    };

    let run_dir = crate::store::ledger_dir(project_dir)
        .join("apply-runs")
        .join(extraction_id);
    std::fs::create_dir_all(&run_dir)?;
    crate::store::write_json(&run_dir.join("run.json"), &record)?;

    // ADR-029: best-effort mirror into ledger.db (read path still JSON).
    if let Err(e) = mirror_apply_to_db(project_dir, extraction_id, &record) {
        eprintln!("warn: ledger.db apply_run mirror failed (non-fatal): {e}");
    }

    delete_pending(project_dir, extraction_id)?;
    Ok(record)
}

/// ADR-029 transitional: mirrors an apply record into ledger.db.
/// Best-effort — failures do not block finalize.
fn mirror_apply_to_db(
    project_dir: &Path,
    extraction_id: &str,
    record: &ledger_types::ApplyRecord,
) -> Result<(), String> {
    let record = record.clone();
    let extraction_id = extraction_id.to_string();
    let project_dir = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir.clone(), move |pool| {
        Box::pin(async move {
            let row = ledger_db::ApplyRunRow {
                apply_run_id: extraction_id.clone(),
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
                source_dag_id: None, // ADR-029 follow-up: source extraction linkage not yet modeled
                status: "executed".to_string(),
                created_at: crate::store::now(),
                executed_at: Some(crate::store::now()),
            };
            ledger_db::insert_apply_run(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Sql(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|e| format!("ledger.db: {e}"))
}

// ---------------------------------------------------------------------------
// Draft plan derivation (ADR-023归位：从 ledger-agent-tools 下沉)
// ---------------------------------------------------------------------------
//
// These helpers turn a raw tool input (source batch, target connection,
// target table) into an unverified draft `ApplyPlan`. The plan is a
// *draft* — the approval card edits match keys / column maps before any
// dry-run (ADR-019: the plan is not auto-executed truth).

use ledger_types::{ColumnSchema, TableRef, ApplyColumnMap, WriteStrategy};

/// Resolves the source batch's declared columns. Only an extraction batch
/// can be a write-back source today.
pub fn source_schema(
    project_dir: &Path,
    source: &TableRef,
) -> Result<Vec<ColumnSchema>, DataError> {
    match source {
        TableRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => {
            let directory = crate::dataset::extraction_dir(
                project_dir,
                connection_id,
                resource,
                extraction_id,
            )?;
            if !directory.join(crate::dataset::MANIFEST_FILE).is_file() {
                return Err(data_error(
                    ErrorCode::ResourceNotFound,
                    format!("source batch `{extraction_id}` has no manifest; extract it first"),
                ));
            }
            // ADR-029: schema source of truth is now ledger.db.
            let record =
                crate::extraction::load_blocking(project_dir, extraction_id)?;
            Ok(record.schema)
        }
        TableRef::ProjectFile { .. } | TableRef::QueryResult { .. } => {
            Err(DataError::InvalidRequest(
                "only an extraction batch can be the write-back source today".to_string(),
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
) -> Vec<ApplyColumnMap> {
    target
        .iter()
        .filter_map(|target_column| {
            source
                .iter()
                .find(|source_column| source_column.name == target_column.name)
                .map(|source_column| ApplyColumnMap {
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
    source: &TableRef,
    connection_id: &str,
    target_table: &str,
) -> Result<(ApplyPlan, Vec<ColumnSchema>, Vec<ColumnSchema>), DataError> {
    let source = source_schema(project_dir, source)?;
    let target_resource = ledger_connector_client::access::catalog_resource(
        project_dir,
        connection_id,
        target_table,
    )?;
    let target = target_schema(project_dir, connection_id, target_table)?;

    // Default to UpdateListed (repair write-back) until the approval card
    // lets the user pick from the full WriteStrategy enum.
    let strategy = WriteStrategy::UpdateListed;
    let column_map = draft_column_map(&source, &target);
    let match_keys = draft_match_keys(&target_resource);

    let plan = ApplyPlan {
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
    use crate::error::{data_error, ErrorCode};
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
        response: ApplyResponse,
        /// When set, the *first* apply call returns this instead, so a
        /// second-gate test can simulate drift between the approval dry-run and
        /// the execution-time rerun.
        second_response: Option<ApplyResponse>,
        /// When set, the query call returns this row count (for reconciliation
        /// tests).
        query_row_count: Option<u64>,
        calls: std::sync::Mutex<u32>,
        /// Every apply request captured, in call order. Replaces the
        /// single-slot `captured` so tests can compare two passes byte-for-byte
        /// (TR-4.2: the approval snapshot plan must equal the execute-time
        /// plan).
        requests: std::sync::Mutex<Vec<ApplyRequest>>,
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
        async fn apply(
            &self,
            request: &ApplyRequest,
        ) -> Result<ApplyResponse, ConnectorClientError> {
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

    fn plan() -> ApplyPlan {
        ApplyPlan {
            connection_id: String::from("conn"),
            target_table: String::from("public.customers"),
            strategy: ledger_types::WriteStrategy::UpdateListed,
            match_keys: vec![String::from("id")],
            column_map: vec![ledger_types::ApplyColumnMap {
                source: String::from("name"),
                target: String::from("name"),
            }],
        }
    }

    fn params(client_response: ApplyResponse) -> (StubClient, ApplyParams<'static>) {
        params_with_second(client_response, None)
    }

    fn params_with_second(
        client_response: ApplyResponse,
        second_response: Option<ApplyResponse>,
    ) -> (StubClient, ApplyParams<'static>) {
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
        let batch_dir = Box::leak(Box::new(std::path::PathBuf::from("/tmp/batch")));
        let params = ApplyParams {
            connection,
            auth: "",
            plan,
            batch_dir,
            snapshot_dir: Some(String::from(".ledger/snapshots/wb-1")),
        };
        (client, params)
    }

    #[tokio::test]
    async fn dry_run_maps_response_into_preview_and_stamps_apply() {
        let (client, params) = params(ApplyResponse {
            mode: ApplyMode::DryRun,
            affected_rows: 42,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            before_image_path: Some(String::from(".ledger/snapshots/wb-1/before.parquet")),
        });
        let preview = dry_run(&client, &params).await.expect("dry run");
        assert_eq!(preview.affected_rows, 42);
        assert_eq!(
            preview.before_image_path,
            Some(String::from(".ledger/snapshots/wb-1/before.parquet"))
        );
        let requests = client.requests.lock().unwrap();
        let captured = requests.first().expect("captured");
        assert_eq!(captured.activity_kind, ActivityKind::Apply);
        assert_eq!(captured.mode, ApplyMode::DryRun);
    }

    #[tokio::test]
    async fn execute_returns_written_rows() {
        let (client, params) = params(ApplyResponse {
            mode: ApplyMode::Execute,
            affected_rows: 42,
            written_rows: 42,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            before_image_path: None,
        });
        let written = execute(&client, &params).await.expect("execute");
        assert_eq!(written, 42);
        let requests = client.requests.lock().unwrap();
        let captured = requests.first().expect("captured");
        assert_eq!(captured.activity_kind, ActivityKind::Apply);
        assert_eq!(captured.mode, ApplyMode::Execute);
    }

    #[tokio::test]
    async fn non_apply_stamp_is_rejected_before_sending() {
        let (client, params) = params(ApplyResponse {
            mode: ApplyMode::DryRun,
            affected_rows: 0,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            before_image_path: None,
        });
        // Calling send directly with an Analysis stamp must fail closed; the
        // public dry_run/execute helpers never expose this, but the invariant
        // must hold at the shared send boundary.
        let result = send(&client, ActivityKind::Analysis, ApplyMode::DryRun, &params).await;
        let error = result.expect_err("analysis stamp must be rejected");
        assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
        assert!(client.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn second_gate_passes_only_when_rows_match() {
        let make = |inserted: Option<u64>| ApplyPreview {
            affected_rows: 0,
            inserted_rows: inserted,
            updated_rows: Some(0),
            deleted_rows: Some(0),
            before_image_path: None,
            taken_at: String::new(),
        };
        assert!(second_gate_passes(&make(Some(42)), &make(Some(42))));
        assert!(!second_gate_passes(&make(Some(42)), &make(Some(43))));
        assert!(!second_gate_passes(&make(Some(42)), &make(None)));
    }

    #[tokio::test]
    async fn second_gate_executes_when_rerun_rows_match() {
        // Approval dry-run measured inserted=42; execution-time rerun also measures 42.
        let (client, params) = params(ApplyResponse {
            mode: ApplyMode::DryRun,
            affected_rows: 42,
            written_rows: 42,
            inserted_rows: Some(42),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            before_image_path: None,
        });
        let approved = ApplyPreview {
            affected_rows: 42,
            inserted_rows: Some(42),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            before_image_path: None,
            taken_at: String::from("2026-11-28T00:00:00.000Z"),
        };
        let outcome = execute_with_second_gate(&client, &params, &approved)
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
        let (client, params) = params_with_second(
            ApplyResponse {
                mode: ApplyMode::Execute,
                affected_rows: 50,
                written_rows: 999,
                inserted_rows: Some(50),
                updated_rows: Some(0),
                deleted_rows: Some(0),
                before_image_path: None,
            },
            Some(ApplyResponse {
                mode: ApplyMode::DryRun,
                affected_rows: 50,
                written_rows: 0,
                inserted_rows: Some(50),
                updated_rows: Some(0),
                deleted_rows: Some(0),
                before_image_path: None,
            }),
        );
        let approved = ApplyPreview {
            affected_rows: 42,
            inserted_rows: Some(42),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            before_image_path: None,
            taken_at: String::from("2026-11-28T00:00:00.000Z"),
        };
        let outcome = execute_with_second_gate(&client, &params, &approved)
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
        let distinctive_plan = ApplyPlan {
            connection_id: String::from("conn"),
            target_table: String::from("public.customers"),
            strategy: ledger_types::WriteStrategy::UpdateListed,
            match_keys: vec![String::from("customer_id"), String::from("region")],
            column_map: vec![
                ledger_types::ApplyColumnMap {
                    source: String::from("corrected_value"),
                    target: String::from("value"),
                },
                ledger_types::ApplyColumnMap {
                    source: String::from("email_norm"),
                    target: String::from("email"),
                },
            ],
        };
        let distinctive_plan = Box::leak(Box::new(distinctive_plan));

        let (client, mut params) = params(ApplyResponse {
            mode: ApplyMode::Execute,
            affected_rows: 42,
            written_rows: 42,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            before_image_path: None,
        });
        params.plan = distinctive_plan;

        // First pass: the approval dry-run.
        let preview = dry_run(&client, &params).await.expect("approval dry run");
        assert_eq!(preview.affected_rows, 42);

        // Second pass: gated execute (the stub's response already says
        // affected_rows=42, so breakdown matches and execute runs).
        let outcome = execute_with_second_gate(&client, &params, &preview)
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
        // And the stamps must be consistent: all three passes are Apply,
        // with the two dry-runs stamped DryRun and the gated pass Execute.
        assert!(requests
            .iter()
            .all(|request| request.activity_kind == ActivityKind::Apply));
        assert_eq!(requests[0].mode, ApplyMode::DryRun);
        assert_eq!(requests[1].mode, ApplyMode::DryRun);
        assert_eq!(requests[2].mode, ApplyMode::Execute);
    }

    #[tokio::test]
    async fn reconcile_matches_when_target_row_count_equals_written() {
        let mut setup = params(ApplyResponse {
            mode: ApplyMode::DryRun,
            affected_rows: 0,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            before_image_path: None,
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
        let mut setup = params(ApplyResponse {
            mode: ApplyMode::DryRun,
            affected_rows: 0,
            written_rows: 0,
            inserted_rows: None,
            updated_rows: None,
            deleted_rows: Some(0),
            before_image_path: None,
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
        let pending = ledger_types::ApplyPending {
            plan: plan(),
            approved_preview: ApplyPreview {
                affected_rows: 42,
                inserted_rows: None,
                updated_rows: None,
                deleted_rows: Some(0),
                before_image_path: Some(String::from(
                    ".ledger/snapshots/ext-1/before.parquet",
                )),
                taken_at: String::from("2026-11-27T00:00:00.000Z"),
            },
            source: ledger_types::TableRef::ExtractionBatch {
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
