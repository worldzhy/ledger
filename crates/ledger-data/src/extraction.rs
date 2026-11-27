//! Extraction orchestration: staging, verification, manifest, hashing and
//! cursor commit (ADR-011, implementation spec §4-§6).

use std::collections::BTreeSet;
use std::path::{Component, Path};

use ledger_batch::{content_hash_rows, read_table};
use ledger_connector_protocol::{ExtractRequest, ExtractResponse};
use ledger_core::{
    normalize_key_columns, schema_hash, Catalog, ColumnSchema, Connection, ExtractionCursor,
    ExtractionRecord, ExtractionStatus, Initiator, RecordRef, Resource,
};

use crate::connector_client::ConnectorClient;
use crate::dataset;
use crate::error::{data_error, DataError, ErrorCode};
use crate::store;

/// Prefix the control plane assigns to the shards of one extraction batch.
const PART_PREFIX: &str = "part";
/// Extraction has no configured row cap yet; the protocol field stays explicit
/// so a cap can be introduced without changing the wire.
const NO_ROW_CAP: u64 = u64::MAX;

pub struct ExtractParams<'a> {
    pub connection: &'a Connection,
    pub resource: &'a Resource,
    pub cursor: Option<serde_json::Value>,
    pub initiator: Initiator,
    pub retry_of: Option<RecordRef>,
    pub run_id: Option<String>,
}

/// Runs `discover` and records the catalog next to the connection.
pub async fn discover(
    workspace: &Path,
    connection: &Connection,
    client: &dyn ConnectorClient,
    auth: &str,
) -> Result<Catalog, DataError> {
    let _guard =
        dataset::ResourceLocks::global().try_acquire_discover(&connection.connection_id)?;
    let catalog = client.discover(connection, auth).await?;
    store::write_json(
        &dataset::catalog_file(workspace, &connection.connection_id)?,
        &catalog,
    )?;
    Ok(catalog)
}

/// Extracts one resource, verifies the staged shards, writes an immutable batch
/// and advances the cursor.
///
/// Failures after staging still leave a `failed` manifest so the attempt is
/// traceable (ADR-011, ADR-013 decision five).
pub async fn extract(
    workspace: &Path,
    client: &dyn ConnectorClient,
    auth: &str,
    params: &ExtractParams<'_>,
) -> Result<ExtractionRecord, DataError> {
    let connection = params.connection;
    let resource = params.resource;
    let schema = resource.schema.clone().ok_or_else(|| {
        data_error(
            ErrorCode::SchemaMismatch,
            "resource schema is unknown; run discover first",
        )
    })?;
    let primary_key = normalize_key_columns(&resource.primary_key).map_err(|_| {
        data_error(
            ErrorCode::DuplicateKey,
            "resource primary key contains duplicates",
        )
    })?;

    let _guard = dataset::ResourceLocks::global()
        .try_acquire(&connection.connection_id, &resource.resource)?;

    let extraction_id = dataset::new_record_id();
    let staging = dataset::extraction_staging_dir(workspace, &extraction_id)?;
    store::ensure_dir(&staging)?;
    let started_at = store::now();
    let cursor_before = params.cursor.clone();

    let request = ExtractRequest {
        connection: connection.clone(),
        auth: auth_value(auth),
        resource: resource.resource.clone(),
        schema: schema.clone(),
        cursor: params.cursor.clone(),
        staging_dir: staging.to_string_lossy().into_owned(),
        file_prefix: PART_PREFIX.to_string(),
        max_rows: NO_ROW_CAP,
    };

    let outcome = match client.extract(&request).await {
        Ok(outcome) => outcome,
        Err(error) => {
            return failed(
                workspace,
                params,
                &staging,
                &extraction_id,
                &schema,
                &primary_key,
                cursor_before,
                started_at,
                error,
            );
        }
    };

    let rows = match verify(&staging, &schema, &outcome) {
        Ok(rows) => rows,
        Err(error) => {
            return failed(
                workspace,
                params,
                &staging,
                &extraction_id,
                &schema,
                &primary_key,
                cursor_before,
                started_at,
                error,
            );
        }
    };
    let content_hash = match content_hash_rows(&schema, &primary_key, &rows) {
        Ok(hash) => hash,
        Err(error) => {
            return failed(
                workspace,
                params,
                &staging,
                &extraction_id,
                &schema,
                &primary_key,
                cursor_before,
                started_at,
                error.into(),
            );
        }
    };
    drop(rows);

    let record = build_record(
        &extraction_id,
        params,
        &schema,
        &primary_key,
        ExtractionStatus::Committed,
        outcome.files,
        outcome.row_count,
        outcome.bytes,
        content_hash,
        cursor_before,
        outcome.cursor_after.clone(),
        started_at,
    );
    write_and_commit(workspace, &staging, &extraction_id, &record)?;

    if let Some(cursor_after) = outcome.cursor_after {
        dataset::save_cursor(
            workspace,
            ExtractionCursor {
                connection_id: connection.connection_id.clone(),
                resource: resource.resource.clone(),
                cursor: cursor_after,
                updated_at: store::now(),
                last_extraction_id: Some(extraction_id),
            },
        )?;
    }
    Ok(record)
}

/// Reads every shard back, checks the directory against the response and
/// returns the combined rows for hashing.
///
/// The host reports what it wrote; the control plane never trusts it
/// (implementation spec §5.3).
fn verify(
    staging: &Path,
    schema: &[ColumnSchema],
    outcome: &ExtractResponse,
) -> Result<Vec<ledger_batch::Row>, DataError> {
    if outcome.files.is_empty() {
        return Err(data_error(
            ErrorCode::Internal,
            "connector host reported an extraction without files",
        ));
    }
    let declared_hash = schema_hash(schema).map_err(|error| {
        data_error(
            ErrorCode::SchemaMismatch,
            format!("declared schema is invalid: {error}"),
        )
    })?;

    let mut listed = BTreeSet::new();
    for file in &outcome.files {
        if !is_single_segment(&file.path) {
            return Err(data_error(
                ErrorCode::Internal,
                format!("host returned an unusable file name `{}`", file.path),
            ));
        }
        if !listed.insert(file.path.clone()) {
            return Err(data_error(
                ErrorCode::Internal,
                format!("host listed `{}` twice", file.path),
            ));
        }
    }

    let actual = directory_files(staging)?;
    if actual != listed {
        return Err(data_error(
            ErrorCode::Internal,
            format!("staged directory {actual:?} does not match the reported files {listed:?}"),
        ));
    }

    let mut rows = Vec::new();
    let mut bytes = 0u64;
    for file in &outcome.files {
        let path = staging.join(&file.path);
        let (columns, shard) = read_table(&path)?;
        let actual_hash = schema_hash(&columns).map_err(|error| {
            data_error(
                ErrorCode::SchemaMismatch,
                format!("staged schema is invalid: {error}"),
            )
        })?;
        if actual_hash != outcome.schema_hash || actual_hash != declared_hash {
            return Err(data_error(
                ErrorCode::SchemaMismatch,
                format!(
                    "staged schema of `{}` does not match the request",
                    file.path
                ),
            ));
        }
        let actual_bytes = std::fs::metadata(&path)?.len();
        bytes += actual_bytes;
        if store::hash_file(&path)? != file.sha256 {
            return Err(data_error(
                ErrorCode::Internal,
                format!(
                    "staged file `{}` does not match its reported hash",
                    file.path
                ),
            ));
        }
        if file.row_count != shard.len() as u64 {
            return Err(data_error(
                ErrorCode::Internal,
                format!(
                    "staged file `{}` holds {} rows but {} were reported",
                    file.path,
                    shard.len(),
                    file.row_count
                ),
            ));
        }
        rows.extend(shard);
    }

    if outcome.row_count != rows.len() as u64 || outcome.bytes != bytes {
        return Err(data_error(
            ErrorCode::Internal,
            "reported row or byte totals do not match the staged files",
        ));
    }
    // Key uniqueness and NULL keys are checked by the hash step.
    Ok(rows)
}

fn directory_files(directory: &Path) -> Result<BTreeSet<String>, DataError> {
    let mut names = BTreeSet::new();
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(data_error(
                ErrorCode::Internal,
                format!(
                    "staging directory contains a non-file entry `{}`",
                    entry.file_name().to_string_lossy()
                ),
            ));
        }
        names.insert(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

fn is_single_segment(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

/// Credentials travel as an opaque JSON value; an empty material means none.
fn auth_value(auth: &str) -> serde_json::Value {
    if auth.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::Value::String(auth.to_string())
    }
}

#[allow(clippy::too_many_arguments)]
fn failed(
    workspace: &Path,
    params: &ExtractParams<'_>,
    staging: &Path,
    extraction_id: &str,
    schema: &[ColumnSchema],
    primary_key: &[String],
    cursor_before: Option<serde_json::Value>,
    started_at: String,
    error: DataError,
) -> Result<ExtractionRecord, DataError> {
    remove_staged_files(staging);
    let record = build_record(
        extraction_id,
        params,
        schema,
        primary_key,
        ExtractionStatus::Failed,
        Vec::new(),
        0,
        0,
        String::new(),
        cursor_before,
        None,
        started_at,
    );
    write_and_commit(workspace, staging, extraction_id, &record)?;
    Err(error)
}

/// Best-effort removal of shards from a failed attempt; the failed manifest
/// marks the directory as invisible, so a leftover file cannot be read.
fn remove_staged_files(staging: &Path) {
    let Ok(entries) = std::fs::read_dir(staging) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_type()
            .map(|kind| kind.is_file())
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_record(
    extraction_id: &str,
    params: &ExtractParams<'_>,
    schema: &[ledger_core::ColumnSchema],
    primary_key: &[String],
    status: ExtractionStatus,
    files: Vec<ledger_core::BatchFile>,
    row_count: u64,
    bytes: u64,
    content_hash: String,
    cursor_before: Option<serde_json::Value>,
    cursor_after: Option<serde_json::Value>,
    started_at: String,
) -> ExtractionRecord {
    ExtractionRecord {
        extraction_id: extraction_id.to_string(),
        connection_id: params.connection.connection_id.clone(),
        resource: params.resource.resource.clone(),
        write_mode: params.resource.write_mode,
        status,
        primary_key: primary_key.to_vec(),
        schema: schema.to_vec(),
        row_count,
        bytes,
        files,
        content_hash,
        cursor_before,
        cursor_after,
        initiated_by: params.initiator.clone(),
        retry_of: params.retry_of.clone(),
        run_id: params.run_id.clone(),
        started_at,
        finished_at: store::now(),
    }
}

fn write_and_commit(
    workspace: &Path,
    staging: &Path,
    extraction_id: &str,
    record: &ExtractionRecord,
) -> Result<(), DataError> {
    dataset::write_extraction_manifest(staging, record)?;
    let target = dataset::extraction_dir(
        workspace,
        &record.connection_id,
        &record.resource,
        extraction_id,
    )?;
    dataset::commit_staging(staging, &target)?;
    // Retention is best effort and must not fail an extraction that already
    // committed.
    let _ = dataset::prune_extractions(workspace);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ledger_batch::{record_batch, BatchSink};
    use ledger_core::{
        Catalog, ColumnSchema, Connection, ConnectionKind, LogicalType, ResourceKind, ScalarValue,
        WriteMode,
    };

    use crate::connector_client::HostHealth;

    struct FakeClient {
        schema: Vec<ColumnSchema>,
        rows: Vec<Vec<Option<ScalarValue>>>,
        fail: bool,
        extra_file: bool,
        wrong_schema_hash: bool,
    }

    impl Default for FakeClient {
        fn default() -> Self {
            Self {
                schema: schema(),
                rows: rows(),
                fail: false,
                extra_file: false,
                wrong_schema_hash: false,
            }
        }
    }

    #[async_trait]
    impl ConnectorClient for FakeClient {
        fn health(&self) -> HostHealth {
            HostHealth {
                protocol_version: ledger_connector_protocol::PROTOCOL_VERSION,
                connection_kinds: vec![ConnectionKind::Sqlite],
            }
        }

        async fn discover(
            &self,
            connection: &Connection,
            _auth: &str,
        ) -> Result<Catalog, DataError> {
            Ok(Catalog {
                connection_id: connection.connection_id.clone(),
                resources: Vec::new(),
                discovered_at: store::now(),
                fingerprint: String::from("fake"),
            })
        }

        async fn extract(&self, request: &ExtractRequest) -> Result<ExtractResponse, DataError> {
            if self.fail {
                return Err(data_error(ErrorCode::ResourceNotFound, "fake failure"));
            }
            let staging = std::path::Path::new(&request.staging_dir);
            let path = staging.join(format!("{}-0001.parquet", request.file_prefix));
            let batch = record_batch(&self.schema, &self.rows)?;
            let mut sink = BatchSink::create(&path, &self.schema)?;
            sink.write(&batch)?;
            let summary = sink.finish()?;
            if self.extra_file {
                let extra = staging.join(format!("{}-0002.parquet", request.file_prefix));
                std::fs::copy(&path, &extra)?;
            }
            let schema_hash = if self.wrong_schema_hash {
                String::from("00")
            } else {
                schema_hash(&self.schema)
                    .map_err(|error| data_error(ErrorCode::SchemaMismatch, error.to_string()))?
            };
            Ok(ExtractResponse {
                files: vec![ledger_core::BatchFile {
                    path: path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    sha256: summary.sha256,
                    row_count: summary.row_count,
                }],
                row_count: summary.row_count,
                bytes: summary.bytes,
                schema_hash,
                cursor_after: Some(serde_json::json!({ "offset": self.rows.len() })),
            })
        }

        async fn query(
            &self,
            _request: &ledger_connector_protocol::QueryRequest,
        ) -> Result<ledger_connector_protocol::QueryResponse, DataError> {
            Err(data_error(
                ErrorCode::Internal,
                "fake client does not query",
            ))
        }

        async fn call_tool(
            &self,
            _request: &ledger_connector_protocol::CallToolRequest,
        ) -> Result<ledger_connector_protocol::CallToolResponse, DataError> {
            Err(data_error(
                ErrorCode::Internal,
                "fake client does not call tools",
            ))
        }

        async fn write_back(
            &self,
            _request: &ledger_connector_protocol::WriteBackRequest,
        ) -> Result<ledger_connector_protocol::WriteBackResponse, DataError> {
            Err(data_error(
                ErrorCode::Internal,
                "fake client does not write back",
            ))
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

    fn connection(id: &str) -> Connection {
        Connection {
            connection_id: id.to_string(),
            kind: ConnectionKind::Sqlite,
            label: String::from("fake"),
            endpoint: String::from("memory"),
            credential_ref: String::new(),
            transport: Default::default(),
        }
    }

    fn resource() -> Resource {
        Resource {
            resource: String::from("orders"),
            kind: ResourceKind::Table,
            write_mode: WriteMode::Replace,
            schema: Some(schema()),
            primary_key: vec![String::from("id")],
        }
    }

    fn rows() -> Vec<Vec<Option<ScalarValue>>> {
        vec![
            vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String(String::from("a"))),
            ],
            vec![
                Some(ScalarValue::Int64(2)),
                Some(ScalarValue::String(String::from("b"))),
            ],
        ]
    }

    fn params<'a>(connection: &'a Connection, resource: &'a Resource) -> ExtractParams<'a> {
        ExtractParams {
            connection,
            resource,
            cursor: None,
            initiator: Initiator::Manual,
            retry_of: None,
            run_id: None,
        }
    }

    #[tokio::test]
    async fn extraction_commits_a_verified_batch_and_writes_the_cursor() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let connection = connection("fake-abc123");
        let resource = resource();

        let record = extract(
            workspace,
            &FakeClient::default(),
            "",
            &params(&connection, &resource),
        )
        .await
        .expect("extract");
        assert_eq!(record.status, ExtractionStatus::Committed);
        assert_eq!(record.row_count, 2);
        assert_eq!(record.content_hash.len(), 64);
        assert_eq!(record.primary_key, vec![String::from("id")]);
        assert_eq!(record.files.len(), 1);

        let directory = dataset::extraction_dir(
            workspace,
            &connection.connection_id,
            &resource.resource,
            &record.extraction_id,
        )
        .expect("dir");
        assert!(dataset::extraction_is_visible(&directory));
        assert_eq!(
            std::fs::read_dir(&directory).expect("entries").count(),
            2,
            "only the manifest and the part file survive"
        );

        let cursors = dataset::load_cursors(workspace, &connection.connection_id).expect("cursors");
        assert_eq!(cursors.cursors.len(), 1);
        assert_eq!(
            cursors.cursors[0].last_extraction_id.as_deref(),
            Some(record.extraction_id.as_str())
        );
    }

    #[tokio::test]
    async fn duplicate_keys_leave_a_failed_manifest_without_data() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let connection = connection("fake-def456");
        let resource = resource();
        let client = FakeClient {
            rows: vec![
                vec![Some(ScalarValue::Int64(1)), None],
                vec![Some(ScalarValue::Int64(1)), None],
            ],
            ..FakeClient::default()
        };

        let error = extract(workspace, &client, "", &params(&connection, &resource))
            .await
            .expect_err("duplicate");
        assert_eq!(error.error_code(), ErrorCode::DuplicateKey);

        let batch = failed_batch(workspace, &connection, "orders");
        let record = dataset::read_extraction_manifest(&batch).expect("manifest");
        assert_eq!(record.status, ExtractionStatus::Failed);
        assert!(record.files.is_empty());
        assert_eq!(std::fs::read_dir(&batch).expect("entries").count(), 1);
    }

    #[tokio::test]
    async fn a_host_file_the_response_does_not_list_fails_the_batch() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let connection = connection("fake-jkl012");
        let resource = resource();
        let client = FakeClient {
            extra_file: true,
            ..FakeClient::default()
        };

        let error = extract(workspace, &client, "", &params(&connection, &resource))
            .await
            .expect_err("extra file");
        assert_eq!(error.error_code(), ErrorCode::Internal);

        let batch = failed_batch(workspace, &connection, "orders");
        let record = dataset::read_extraction_manifest(&batch).expect("manifest");
        assert_eq!(record.status, ExtractionStatus::Failed);
        assert_eq!(std::fs::read_dir(&batch).expect("entries").count(), 1);
    }

    #[tokio::test]
    async fn a_reported_schema_that_disagrees_with_the_request_fails_the_batch() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let connection = connection("fake-mno345");
        let resource = resource();
        let client = FakeClient {
            wrong_schema_hash: true,
            ..FakeClient::default()
        };

        let error = extract(workspace, &client, "", &params(&connection, &resource))
            .await
            .expect_err("schema hash");
        assert_eq!(error.error_code(), ErrorCode::SchemaMismatch);

        let batch = failed_batch(workspace, &connection, "orders");
        assert_eq!(
            dataset::read_extraction_manifest(&batch)
                .expect("manifest")
                .status,
            ExtractionStatus::Failed
        );
    }

    #[tokio::test]
    async fn busy_resource_reports_read_busy() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let connection = connection("fake-ghi789");
        let resource = resource();

        let guard = dataset::ResourceLocks::global()
            .try_acquire(&connection.connection_id, &resource.resource)
            .expect("lock");
        let error = extract(
            workspace,
            &FakeClient::default(),
            "",
            &params(&connection, &resource),
        )
        .await
        .expect_err("busy");
        assert_eq!(error.error_code(), ErrorCode::ReadBusy);
        drop(guard);
    }

    fn failed_batch(
        workspace: &Path,
        connection: &Connection,
        resource: &str,
    ) -> std::path::PathBuf {
        std::fs::read_dir(
            dataset::extractions_root(workspace)
                .join(&connection.connection_id)
                .join(resource),
        )
        .expect("entries")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.join(dataset::MANIFEST_FILE).is_file())
        .expect("failed batch")
    }
}
