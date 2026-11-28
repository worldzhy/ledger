use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use async_trait::async_trait;
use ledger_connector_protocol::{ExtractRequest, ExtractResponse, QueryRequest, QueryResponse};
use ledger_types::{
    Catalog, ColumnSchema, Connection, ConnectionKind, DiffStatus, ExtractionStatus, LogicalType,
    PreviewKind, QueryStatus, Resource, ResourceKind, ScalarValue, WriteMode,
};
use serde_json::{json, Value};

use super::*;
use crate::config;
use crate::credentials::MemoryStore;
use crate::error::{data_error, ErrorCode};
use ledger_parquet_io::{record_batch, BatchSink};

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

    async fn write_back(
        &self,
        _request: &ledger_connector_protocol::WriteBackRequest,
    ) -> Result<ledger_connector_protocol::WriteBackResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake connector does not write back",
        ))
    }

    async fn restore(
        &self,
        _request: &ledger_connector_protocol::RestoreRequest,
    ) -> Result<ledger_connector_protocol::WriteBackResponse, ConnectorClientError> {
        Err(coded(
            ErrorCode::Internal,
            "fake connector does not restore",
        ))
    }
}

/// Locks are global per (connection, resource); every test picks its own id so
/// parallel runs cannot collide.
fn save_profile(project_dir: &Path, id: &str) {
    let mut file = config::ConnectionsFile::default();
    file.connections.push(Connection {
        connection_id: id.to_string(),
        label: String::from("fake"),
        kind: ConnectionKind::Sqlite,
        endpoint: String::new(),
        credential_ref: String::new(),
        transport: Default::default(),
    });
    config::save_connections(project_dir, &file).expect("connections");
}

/// The test binary lives under `target/debug/build/...`, so the worker is not
/// adjacent to it; point the control plane at the built binary.
fn prepare_worker() -> bool {
    if std::env::var_os("LEDGER_QUERY_BIN").is_some() {
        return true;
    }
    let name = format!("ledger-tabular-engine{}", std::env::consts::EXE_SUFFIX);
    let candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug")
        .join(name);
    if !candidate.is_file() {
        return false;
    }
    std::env::set_var("LEDGER_QUERY_BIN", &candidate);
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

    let stored = dataset::read_catalog(project_dir, id)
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

    let first = extract(project_dir, id, "orders", &client, &credentials)
        .await
        .expect("first");
    assert_eq!(first.connection_id, id);
    assert_eq!(first.resource, "orders");
    assert_eq!(first.status, ExtractionStatus::Committed);
    assert_eq!(first.row_count, 2);
    assert_eq!(first.files, 1);
    assert!(first.bytes > 0);

    let manifest = dataset::read_extraction_manifest(
        &dataset::extraction_dir(project_dir, id, "orders", &first.extraction_id)
            .expect("batch dir"),
    )
    .expect("manifest");
    assert_eq!(manifest.initiated_by, Initiator::Manual);

    let second = extract(project_dir, id, "orders", &client, &credentials)
        .await
        .expect("second");
    assert_ne!(first.extraction_id, second.extraction_id);

    let watermarks = dataset::read_connection_watermarks(project_dir, id).expect("watermarks");
    assert_eq!(watermarks.watermarks.len(), 1);
    assert_eq!(watermarks.watermarks[0].watermark, json!({ "offset": 2 }));
    assert_eq!(
        *client.seen_watermarks.lock().expect("watermarks"),
        vec![None, Some(json!({ "offset": 1 }))]
    );

    assert!(
        prepare_worker(),
        "build ledger-tabular-engine or set LEDGER_QUERY_BIN before running workbench tests"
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
    let left = extract(project_dir, id, "orders", &client, &credentials)
        .await
        .expect("left");
    let right = extract(project_dir, id, "orders", &client, &credentials)
        .await
        .expect("right");

    assert!(
        prepare_worker(),
        "build ledger-tabular-engine or set LEDGER_QUERY_BIN before running workbench tests"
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
    let batch = extract(project_dir, id, "orders", &client, &credentials)
        .await
        .expect("extract");
    let csv = project_dir.join("categories.csv");
    std::fs::write(&csv, "id,label\n1,one\n2,two\n3,three\n").expect("csv");
    let categories = TableRef::ProjectFile {
        path: String::from("categories.csv"),
        sha256: store::hash_file(&csv).expect("hash"),
    };

    assert!(
        prepare_worker(),
        "build ledger-tabular-engine or set LEDGER_QUERY_BIN before running workbench tests"
    );
    let outcome = query(
        project_dir,
        String::from(
            "SELECT o.id, c.label FROM orders o \
             JOIN categories c ON o.id = CAST(c.id AS BIGINT) ORDER BY o.id DESC",
        ),
        vec![
            QueryInput {
                alias: String::from("orders"),
                table: batch.table,
            },
            QueryInput {
                alias: String::from("categories"),
                table: categories,
            },
        ],
        None,
    )
    .expect("query");
    assert_eq!(
        outcome.record.status,
        QueryStatus::Succeeded,
        "{:?}",
        outcome.message
    );
    assert_eq!(outcome.record.row_count, Some(2));
    assert_eq!(outcome.record.max_rows, 10_000);
    assert_eq!(outcome.record.inputs.len(), 2);

    let query_ref = TableRef::QueryResult {
        query_id: outcome.record.query_id.clone(),
        sha256: outcome.record.result_hash.clone().expect("result hash"),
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

    let result = dataset::query_dir(project_dir, &outcome.record.query_id)
        .expect("query dir")
        .join(dataset::RESULT_FILE);
    std::fs::write(&result, b"tampered").expect("tamper");
    let error = preview_table(project_dir, &query_ref).expect_err("tampered query");
    assert_eq!(error.error_code(), ErrorCode::InputChanged);

    let failed = query(
        project_dir,
        String::from("SELECT * FROM not_declared"),
        Vec::new(),
        None,
    )
    .expect("failed query record");
    assert_eq!(failed.record.status, QueryStatus::Failed);
    assert!(failed.message.is_some());
    assert!(failed.record.result_hash.is_none());
    let failed_dir = dataset::query_dir(project_dir, &failed.record.query_id).expect("failed dir");
    assert!(failed_dir.join(dataset::MANIFEST_FILE).is_file());
    assert!(!failed_dir.join(dataset::RESULT_FILE).exists());
    assert_eq!(
        std::fs::read_dir(failed_dir)
            .expect("failed entries")
            .count(),
        1
    );
}
