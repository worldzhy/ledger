use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use async_trait::async_trait;
use ledger_connector_protocol::{ExtractRequest, ExtractResponse, QueryRequest, QueryResponse};
use ledger_types::{
    Catalog, ColumnSchema, Connection, ConnectionKind, DiffStatus, ExtractionStatus, LogicalType,
    PreviewKind, Resource, ResourceKind, ScalarValue, ScriptLanguage, TransformInput,
    TransformScript, TransformStatus, WriteMode,
};
use serde_json::{json, Value};

use super::*;
use crate::error::ErrorCode;
use ledger_parquet_io::{record_batch, BatchSink};
use ledger_settings::config;
use ledger_settings::credentials::MemoryStore;

fn coded(code: ErrorCode, message: impl Into<String>) -> ConnectorClientError {
    ConnectorClientError::Coded {
        code,
        message: message.into(),
    }
}

fn schema() -> Vec<ColumnSchema> {
    vec![
        ColumnSchema {
            name: String::from("id"),
            logical_type: LogicalType::Int64,
            nullable: false,
        },
        ColumnSchema {
            name: String::from("name"),
            logical_type: LogicalType::String,
            nullable: true,
        },
    ]
}

fn row(id: i64, name: &str) -> Vec<Option<ScalarValue>> {
    vec![
        Some(ScalarValue::Int64(id)),
        Some(ScalarValue::String(name.to_string())),
    ]
}

struct FakeConnector {
    batches: Vec<Vec<Vec<Option<ScalarValue>>>>,
    reads: AtomicUsize,
    seen_watermarks: Mutex<Vec<Option<Value>>>,
}

impl FakeConnector {
    fn new() -> Self {
        Self {
            batches: vec![
                vec![row(1, "a"), row(2, "b")],
                vec![row(2, "b2"), row(3, "c")],
            ],
            reads: AtomicUsize::new(0),
            seen_watermarks: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ConnectorClient for FakeConnector {
    fn health(&self) -> HostHealth {
        HostHealth {
            protocol_version: ledger_connector_protocol::PROTOCOL_VERSION,
            connection_kinds: vec![ledger_types::ConnectionKind::Sqlite],
        }
    }

    async fn discover(
        &self,
        connection: &Connection,
        _auth: &str,
    ) -> Result<Catalog, ConnectorClientError> {
        Ok(Catalog {
            connection_id: connection.connection_id.clone(),
            resources: vec![Resource {
                resource: String::from("orders"),
                kind: ResourceKind::Table,
                write_mode: WriteMode::Replace,
                schema: Some(schema()),
                primary_key: vec![String::from("id")],
            }],
            discovered_at: store::now(),
            fingerprint: String::from("fake-fingerprint"),
        })
    }

    async fn extract(
        &self,
        request: &ExtractRequest,
    ) -> Result<ExtractResponse, ConnectorClientError> {
        let index = self
            .reads
            .fetch_add(1, Ordering::SeqCst)
            .min(self.batches.len() - 1);
        self.seen_watermarks
            .lock()
            .expect("watermarks")
            .push(request.watermark.clone());
        let staging = Path::new(&request.staging_dir);
        let path = staging.join(format!("{}-0001.parquet", request.file_prefix));
        let batch = record_batch(&schema(), &self.batches[index])
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        let mut sink = BatchSink::create(&path, &schema())
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        sink.write(&batch)
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        let summary = sink
            .finish()
            .map_err(|error| coded(ErrorCode::Internal, error.to_string()))?;
        Ok(ExtractResponse {
            files: vec![ledger_types::BatchFile {
                path: path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                sha256: summary.sha256,
                row_count: summary.row_count,
            }],
            row_count: summary.row_count,
            bytes: summary.bytes,
            schema_hash: ledger_types::schema_hash(&schema())
                .map_err(|error| coded(ErrorCode::SchemaMismatch, error.to_string()))?,
            watermark_after: Some(json!({ "offset": index + 1 })),
        })
    }

    async fn query(&self, _request: &QueryRequest) -> Result<QueryResponse, ConnectorClientError> {
        Err(coded(ErrorCode::Internal, "fake connector does not query"))
    }

    async fn call_tool(
        &self,
        _request: &ledger_connector_protocol::CallToolRequest,
    ) -> Result<ledger_connector_protocol::CallToolResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake connector does not call tools",
        ))
    }

    async fn deliver(
        &self,
        _request: &ledger_connector_protocol::DeliverRequest,
    ) -> Result<ledger_connector_protocol::DeliverResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake connector does not write back",
        ))
    }
}

/// Locks are global per (connection, resource); every test picks its own id so
/// parallel runs cannot collide.
fn save_profile(project_dir: &Path, id: &str) {
    config::save_connection(
        project_dir,
        &Connection {
            connection_id: id.to_string(),
            label: String::from("fake"),
            kind: ConnectionKind::Sqlite,
            endpoint: String::new(),
            credential_ref: String::new(),
            transport: Default::default(),
        },
    )
    .expect("connections");
}

/// The test binary lives under `target/debug/build/...`, so the worker is not
/// adjacent to it; point the control plane at the built binary.
fn prepare_worker() -> bool {
    if std::env::var_os("LEDGER_TABULAR_ENGINE_BIN").is_some() {
        return true;
    }
    let name = format!("ledger-tabular-engine{}", std::env::consts::EXE_SUFFIX);
    let candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug")
        .join(name);
    if !candidate.is_file() {
        return false;
    }
    std::env::set_var("LEDGER_TABULAR_ENGINE_BIN", &candidate);
    true
}

#[tokio::test]
async fn discover_records_the_catalog() {
    let id = "fake-wbdiscover";
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    save_profile(project_dir, id);
    let credentials = MemoryStore::default();

    let catalog = discover(project_dir, id, &FakeConnector::new(), &credentials)
        .await
        .expect("discover");
    assert_eq!(catalog.resources.len(), 1);
    assert_eq!(catalog.fingerprint, "fake-fingerprint");

    let stored = ledger_connector_client::read_catalog(project_dir, id)
        .expect("read")
        .expect("catalog");
    assert_eq!(stored, catalog);
}

#[tokio::test]
async fn extract_returns_a_summary_and_advances_the_watermark() {
    let id = "fake-wbextract";
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    save_profile(project_dir, id);
    let credentials = MemoryStore::default();
    let client = FakeConnector::new();
    discover(project_dir, id, &client, &credentials)
        .await
        .expect("discover");

    let first = extract(project_dir, id, "orders", None, &client, &credentials)
        .await
        .expect("first");
    assert_eq!(first.connection_id, id);
    assert_eq!(first.resource, "orders");
    assert_eq!(first.status, ExtractionStatus::Committed);
    assert_eq!(first.row_count, 2);
    assert_eq!(first.files, 1);
    assert!(first.bytes > 0);

    // ADR-029: record lives in ledger.db, not on disk.
    let manifest =
        crate::extraction::load_blocking(project_dir, &first.extraction_id).expect("db record");
    assert_eq!(manifest.initiated_by, Initiator::Manual);

    let second = extract(project_dir, id, "orders", None, &client, &credentials)
        .await
        .expect("second");
    assert_ne!(first.extraction_id, second.extraction_id);

    let watermarks = watermarks::read_connection_watermarks(project_dir, id).expect("watermarks");
    assert_eq!(watermarks.watermarks.len(), 1);
    assert_eq!(watermarks.watermarks[0].watermark, json!({ "offset": 2 }));
    assert_eq!(
        *client.seen_watermarks.lock().expect("watermarks"),
        vec![None, Some(json!({ "offset": 1 }))]
    );

    assert!(
        prepare_worker(),
        "build ledger-tabular-engine or set LEDGER_TABULAR_ENGINE_BIN before running workbench tests"
    );
    let preview = preview_table(project_dir, &first.table).expect("preview");
    assert_eq!(preview.kind, PreviewKind::Table);
    assert_eq!(preview.headers, vec!["id", "name"]);
    assert_eq!(preview.rows[0], vec!["1", "a"]);
    assert!(!preview.truncated);
}

#[tokio::test]
async fn extract_without_a_catalog_reports_resource_not_found() {
    let id = "fake-wbnocatalog";
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    save_profile(project_dir, id);
    let error = extract(
        project_dir,
        id,
        "orders",
        None,
        &FakeConnector::new(),
        &MemoryStore::default(),
    )
    .await
    .expect_err("no catalog");
    assert_eq!(error.error_code(), ErrorCode::ResourceNotFound);
}

#[tokio::test]
async fn two_batches_diff_with_the_expected_counts() {
    let id = "fake-wbdiff";
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    save_profile(project_dir, id);
    let credentials = MemoryStore::default();
    let client = FakeConnector::new();
    discover(project_dir, id, &client, &credentials)
        .await
        .expect("discover");
    let left = extract(project_dir, id, "orders", None, &client, &credentials)
        .await
        .expect("left");
    let right = extract(project_dir, id, "orders", None, &client, &credentials)
        .await
        .expect("right");

    assert!(
        prepare_worker(),
        "build ledger-tabular-engine or set LEDGER_TABULAR_ENGINE_BIN before running workbench tests"
    );

    let outcome = diff(
        project_dir,
        left.table,
        right.table,
        Some(vec![String::from("id")]),
    )
    .expect("diff");
    assert_eq!(
        outcome.record.status,
        DiffStatus::Succeeded,
        "{:?}",
        outcome.message
    );
    let counts = outcome.record.counts.expect("counts");
    assert_eq!(
        (
            counts.added,
            counts.removed,
            counts.changed,
            counts.unchanged
        ),
        (1, 1, 1, 0)
    );

    let preview = preview_diff(project_dir, &outcome.record.diff_id).expect("preview");
    assert_eq!(preview.kind, PreviewKind::Table);
    assert!(preview.headers.contains(&String::from("_change_type")));
}

struct QueryRunner;

#[async_trait]
impl crate::transform_runner::TransformRunner for QueryRunner {
    async fn run(
        &self,
        request: crate::transform_runner::TransformRunRequest,
    ) -> Result<
        crate::transform_runner::TransformRunOutcome,
        crate::transform_runner::TransformRunError,
    > {
        let mut sql = std::fs::read_to_string(request.work_dir.join("query.sql"))
            .map_err(|error| crate::transform_runner::TransformRunError::new(error.to_string()))?;
        for (index, path) in request.input_paths.iter().enumerate() {
            let container = crate::transform_runner::container_input_path(index, path);
            sql = sql.replace(&container, &path.to_string_lossy().into_owned());
        }
        sql = sql.replace(
            "/work/output.parquet",
            &request.output_path.to_string_lossy().into_owned(),
        );
        let inputs = request
            .input_paths
            .iter()
            .map(PathBuf::as_path)
            .collect::<Vec<_>>();
        ledger_tabular_engine::sql::run_executor_sql(&sql, &inputs, &request.output_path)
            .map_err(|error| crate::transform_runner::TransformRunError::new(error.message))?;
        Ok(crate::transform_runner::TransformRunOutcome {
            exit_code: Some(0),
            timed_out: false,
            stderr_tail: String::new(),
        })
    }
}

fn query_script(project_dir: &Path, source: &str) -> TransformScript {
    let project = project_dir.to_path_buf();
    let source = source.to_string();
    let script_id = ledger_parquet_catalog::new_record_id();
    ledger_db::run_sync(&project.clone(), move |pool| {
        Box::pin(async move {
            let store = ledger_db::ContentStore::new(&project, pool).await?;
            store
                .put_transform_script(
                    &script_id,
                    "workbench-query",
                    ScriptLanguage::Sql,
                    &source,
                    "test",
                )
                .await
        })
    })
    .expect("register workbench script")
}

#[tokio::test]
async fn local_queries_feed_previews_and_diffs_through_verified_records() {
    let id = "fake-wbquery";
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    save_profile(project_dir, id);
    let credentials = MemoryStore::default();
    let client = FakeConnector::new();
    discover(project_dir, id, &client, &credentials)
        .await
        .expect("discover");
    let batch = extract(project_dir, id, "orders", None, &client, &credentials)
        .await
        .expect("extract");
    let csv = project_dir.join("categories.csv");
    std::fs::write(&csv, "id,label\n1,one\n2,two\n3,three\n").expect("csv");
    let imported = store::import_file(project_dir, &csv).expect("import categories");
    let categories = DatasetRef::ImportedFile {
        imported_file_id: imported.imported_file_id,
        sha256: imported.content_hash,
    };

    assert!(
        prepare_worker(),
        "build ledger-tabular-engine or set LEDGER_TABULAR_ENGINE_BIN before running workbench tests"
    );
    let inputs = vec![
        TransformInput {
            alias: Some(String::from("orders")),
            table: batch.table,
        },
        TransformInput {
            alias: Some(String::from("categories")),
            table: categories,
        },
    ];
    let source = manual_transform_source(
        project_dir,
        "SELECT o.id, c.label FROM orders o \
         JOIN categories c ON o.id = CAST(c.id AS BIGINT) ORDER BY o.id DESC;",
        &inputs,
    )
    .expect("normalize manual SQL");
    assert!(source.contains("read_parquet('/work/inputs/0.parquet')"));
    assert!(source.contains("read_csv('/work/inputs/1/categories.csv')"));
    let outcome = execute(
        project_dir,
        query_script(project_dir, &source),
        inputs,
        &client,
        &QueryRunner,
    )
    .await
    .expect("query");
    assert_eq!(
        outcome.record.status,
        TransformStatus::Succeeded,
        "{:?}",
        outcome.message
    );
    assert_eq!(outcome.record.row_count, Some(2));
    assert!(!outcome.record.task_id.is_empty());
    assert!(!outcome.record.parent_run_id.is_empty());
    assert_eq!(outcome.record.node_id, "manual-transform");
    assert_eq!(outcome.record.inputs.len(), 2);

    let query_ref = DatasetRef::TransformResult {
        transform_id: outcome.record.transform_id.clone(),
        semantic_hash: outcome.record.semantic_hash.clone().expect("semantic hash"),
    };
    let preview = preview_table(project_dir, &query_ref).expect("query preview");
    assert_eq!(preview.headers, vec!["id", "label"]);
    assert_eq!(preview.rows, vec![vec!["2", "two"], vec!["1", "one"]]);

    let diff = diff(
        project_dir,
        query_ref.clone(),
        query_ref.clone(),
        Some(vec![String::from("id")]),
    )
    .expect("diff");
    assert_eq!(
        diff.record.status,
        DiffStatus::Succeeded,
        "{:?}",
        diff.message
    );
    assert_eq!(diff.record.counts.expect("counts").unchanged, 2);

    // Tamper the registered result file.
    let result =
        catalog::resolve_dataset_ref(project_dir, &query_ref).expect("transform result file");
    std::fs::write(&result, b"tampered").expect("tamper");
    let error = preview_table(project_dir, &query_ref).expect_err("tampered result");
    assert_eq!(error.error_code(), ErrorCode::InputChanged);

    let source = String::from(
        "COPY (SELECT * FROM not_declared) TO '/work/output.parquet' (FORMAT PARQUET)",
    );
    execute(
        project_dir,
        query_script(project_dir, &source),
        Vec::new(),
        &client,
        &QueryRunner,
    )
    .await
    .expect_err("invalid SQL fails its TaskRun");
}

/// A run executes inline in its IPC command, so a host that dies mid-run
/// leaves a row claiming `running` that no command can settle
/// (`task_run_cancel` only accepts `awaiting_confirmation`).
#[test]
fn settle_interrupted_runs_cancels_a_stale_running_row() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path().to_path_buf();
    let run = ledger_db::TaskRunRow {
        task_run_id: String::from("run-1"),
        task_id: None,
        phase: ledger_db::TaskRunPhase::Deliverable,
        status: ledger_db::TaskRunStatus::Running,
        inputs: Some(json!([])),
        initiated_by: json!({ "kind": "manual" }),
        retry_of: None,
        started_at: String::from("2026-01-01T00:00:00Z"),
        finished_at: None,
        error_code: None,
        plan: None,
        approved_row_impact: None,
        rerun_row_impact: None,
        second_gate_passed: None,
        written_rows: None,
        reconciliation: None,
        dag_state: None,
        source_ref: None,
    };
    ledger_db::run_sync(&project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::insert_task_run(&pool, &run)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .expect("seed run");

    assert_eq!(
        super::settle_interrupted_runs(&project_dir).expect("settle"),
        vec![String::from("run-1")]
    );

    let settled = ledger_db::run_sync(&project_dir, |pool| {
        Box::pin(async move {
            ledger_db::get_task_run(&pool, "run-1")
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .expect("read back")
    .expect("row");
    assert_eq!(settled.status, ledger_db::TaskRunStatus::Cancelled);
    assert!(settled.finished_at.is_some());

    assert!(
        super::settle_interrupted_runs(&project_dir)
            .expect("second pass")
            .is_empty(),
        "recovery must be idempotent"
    );
}
