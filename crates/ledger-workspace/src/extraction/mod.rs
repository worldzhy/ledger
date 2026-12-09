//! Extraction orchestration: staging, verification, manifest, hashing and
//! watermark commit (ADR-011, implementation spec §4-§6).

use std::collections::BTreeSet;
use std::path::{Component, Path};

use ledger_connector_protocol::{ExtractRequest, ExtractResponse};
use ledger_parquet_catalog as catalog;
use ledger_parquet_io::{content_hash_rows, read_table};
use ledger_types::{
    normalize_key_columns, schema_hash, Catalog, ColumnSchema, Connection, ExtractionRecord,
    ExtractionStatus, ExtractionWatermark, Initiator, RecordRef, Resource,
};

use crate::error::{workspace_error, ErrorCode, WorkspaceError};
use crate::store;
use crate::workbench::{locks, watermarks};
use ledger_connector_client::ConnectorClient;
#[cfg(test)]
use ledger_connector_client::{ConnectorClientError, HostHealth};

/// Prefix the control plane assigns to the shards of one extraction batch.
const PART_PREFIX: &str = "part";
/// Extraction has no configured row cap yet; the protocol field stays explicit
/// so a cap can be introduced without changing the wire.
const NO_ROW_CAP: u64 = u64::MAX;

pub struct ExtractParams<'a> {
    pub connection: &'a Connection,
    pub resource: &'a Resource,
    pub watermark: Option<serde_json::Value>,
    pub initiator: Initiator,
    pub retry_of: Option<RecordRef>,
    pub task_run_id: Option<String>,
    /// Arguments for the source's own call. A schema-on-read source (an MCP
    /// data tool) needs them — `{"sql": "..."}` — and a catalogued connector
    /// resource leaves them `None`.
    pub arguments: Option<serde_json::Value>,
}

/// Runs `discover` and records the catalog next to the connection.
pub async fn discover(
    project_dir: &Path,
    connection: &Connection,
    client: &dyn ConnectorClient,
    auth: &str,
) -> Result<Catalog, WorkspaceError> {
    let _guard = locks::ResourceLocks::global().try_acquire_discover(&connection.connection_id)?;
    let catalog = client.discover(connection, auth).await?;
    store::write_json(
        &ledger_connector_client::catalog_file(project_dir, &connection.connection_id)?,
        &catalog,
    )?;
    Ok(catalog)
}

/// Extracts one resource, verifies the staged shards, writes an immutable batch
/// and advances the watermark.
///
/// Failures after staging still leave a `failed` manifest so the attempt is
/// traceable (ADR-011, ADR-013 decision five).
pub async fn extract(
    project_dir: &Path,
    client: &dyn ConnectorClient,
    auth: &str,
    params: &ExtractParams<'_>,
) -> Result<ExtractionRecord, WorkspaceError> {
    let connection = params.connection;
    let resource = params.resource;
    // A catalogued resource fixes its schema at discover time; a schema-on-read
    // source (an MCP data tool) has none, and the write below defines it.
    let declared_schema = resource.schema.clone();
    let primary_key = normalize_key_columns(&resource.primary_key).map_err(|_| {
        workspace_error(
            ErrorCode::DuplicateKey,
            "resource primary key contains duplicates",
        )
    })?;

    let _guard = locks::ResourceLocks::global()
        .try_acquire(&connection.connection_id, &resource.resource)?;

    let extraction_id = catalog::new_record_id();
    let staging = catalog::extraction_staging_dir(project_dir, &extraction_id)?;
    store::ensure_dir(&staging)?;
    let started_at = store::now();
    let watermark_before = params.watermark.clone();

    let request = ExtractRequest {
        connection: connection.clone(),
        auth: auth_value(auth),
        resource: resource.resource.clone(),
        schema: declared_schema.clone().unwrap_or_default(),
        arguments: params.arguments.clone(),
        watermark: params.watermark.clone(),
        staging_dir: staging.to_string_lossy().into_owned(),
        file_prefix: PART_PREFIX.to_string(),
        max_rows: NO_ROW_CAP,
    };

    let outcome = match client.extract(&request).await {
        Ok(outcome) => outcome,
        Err(error) => {
            let error: WorkspaceError = error.into();
            return failed(
                project_dir,
                params,
                &staging,
                &extraction_id,
                &declared_schema.unwrap_or_default(),
                &primary_key,
                watermark_before,
                started_at,
                error,
            )
            .await;
        }
    };

    // Schema-on-read: the first staged shard is the only place the columns
    // exist, so it defines the batch schema. Verification below still holds
    // every shard and the reported hash to it.
    let schema = match declared_schema {
        Some(schema) => schema,
        None => match staged_schema(&staging, &outcome) {
            Ok(schema) => schema,
            Err(error) => {
                return failed(
                    project_dir,
                    params,
                    &staging,
                    &extraction_id,
                    &[],
                    &primary_key,
                    watermark_before,
                    started_at,
                    error,
                )
                .await;
            }
        },
    };

    let rows = match verify(&staging, &schema, &outcome) {
        Ok(rows) => rows,
        Err(error) => {
            return failed(
                project_dir,
                params,
                &staging,
                &extraction_id,
                &schema,
                &primary_key,
                watermark_before,
                started_at,
                error,
            )
            .await;
        }
    };
    let rows_hash = match content_hash_rows(&schema, &primary_key, &rows) {
        Ok(hash) => hash,
        Err(error) => {
            return failed(
                project_dir,
                params,
                &staging,
                &extraction_id,
                &schema,
                &primary_key,
                watermark_before,
                started_at,
                error.into(),
            )
            .await;
        }
    };
    drop(rows);

    // ADR-032 dual-hash: rows_hash is logical dedup; the file hash is the
    // blob address. Compute the file hash from the committed staging file.
    let file_path = outcome
        .files
        .first()
        .map(|f| staging.join(&f.path))
        .ok_or_else(|| {
            WorkspaceError::InvalidRequest("extraction produced no parquet file".to_string())
        })?;
    let file_hash = match store::hash_file(&file_path) {
        Ok(hash) => hash,
        Err(error) => {
            return failed(
                project_dir,
                params,
                &staging,
                &extraction_id,
                &schema,
                &primary_key,
                watermark_before,
                started_at,
                error,
            )
            .await;
        }
    };

    let record = build_record(
        &extraction_id,
        params,
        &schema,
        &primary_key,
        ExtractionStatus::Committed,
        outcome.files,
        outcome.row_count,
        outcome.bytes,
        Some(file_hash),
        Some(rows_hash),
        watermark_before,
        outcome.watermark_after.clone(),
        started_at,
    );
    write_and_commit(project_dir, &staging, &extraction_id, &record).await?;

    if let Some(watermark_after) = outcome.watermark_after {
        watermarks::upsert_watermark(
            project_dir,
            ExtractionWatermark {
                connection_id: connection.connection_id.clone(),
                resource: resource.resource.clone(),
                watermark: watermark_after,
                updated_at: store::now(),
                last_extraction_id: Some(extraction_id),
            },
        )?;
    }
    Ok(record)
}

/// Reads the schema of the first staged shard.
///
/// A schema-on-read source declares its columns on the sink it wrote, so the
/// file itself is the only definition of the batch shape.
fn staged_schema(
    staging: &Path,
    outcome: &ExtractResponse,
) -> Result<Vec<ColumnSchema>, WorkspaceError> {
    let first = outcome.files.first().ok_or_else(|| {
        workspace_error(
            ErrorCode::Internal,
            "connector host reported an extraction without files",
        )
    })?;
    let schema = ledger_parquet_io::read_schema(&staging.join(&first.path))?;
    if schema.is_empty() {
        return Err(workspace_error(
            ErrorCode::SchemaMismatch,
            "the source produced no columns; nothing to commit",
        ));
    }
    Ok(schema)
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
) -> Result<Vec<ledger_parquet_io::Row>, WorkspaceError> {
    if outcome.files.is_empty() {
        return Err(workspace_error(
            ErrorCode::Internal,
            "connector host reported an extraction without files",
        ));
    }
    let declared_hash = schema_hash(schema).map_err(|error| {
        workspace_error(
            ErrorCode::SchemaMismatch,
            format!("declared schema is invalid: {error}"),
        )
    })?;

    let mut listed = BTreeSet::new();
    for file in &outcome.files {
        if !is_single_segment(&file.path) {
            return Err(workspace_error(
                ErrorCode::Internal,
                format!("host returned an unusable file name `{}`", file.path),
            ));
        }
        if !listed.insert(file.path.clone()) {
            return Err(workspace_error(
                ErrorCode::Internal,
                format!("host listed `{}` twice", file.path),
            ));
        }
    }

    let actual = directory_files(staging)?;
    if actual != listed {
        return Err(workspace_error(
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
            workspace_error(
                ErrorCode::SchemaMismatch,
                format!("staged schema is invalid: {error}"),
            )
        })?;
        if actual_hash != outcome.schema_hash || actual_hash != declared_hash {
            return Err(workspace_error(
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
            return Err(workspace_error(
                ErrorCode::Internal,
                format!(
                    "staged file `{}` does not match its reported hash",
                    file.path
                ),
            ));
        }
        if file.row_count != shard.len() as u64 {
            return Err(workspace_error(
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
        return Err(workspace_error(
            ErrorCode::Internal,
            "reported row or byte totals do not match the staged files",
        ));
    }
    // Key uniqueness and NULL keys are checked by the hash step.
    Ok(rows)
}

fn directory_files(directory: &Path) -> Result<BTreeSet<String>, WorkspaceError> {
    let mut names = BTreeSet::new();
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(workspace_error(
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
async fn failed(
    project_dir: &Path,
    params: &ExtractParams<'_>,
    staging: &Path,
    extraction_id: &str,
    schema: &[ColumnSchema],
    primary_key: &[String],
    watermark_before: Option<serde_json::Value>,
    started_at: String,
    error: WorkspaceError,
) -> Result<ExtractionRecord, WorkspaceError> {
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
        None,
        None,
        watermark_before,
        None,
        started_at,
    );
    write_and_commit(project_dir, staging, extraction_id, &record).await?;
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
    schema: &[ledger_types::ColumnSchema],
    primary_key: &[String],
    status: ExtractionStatus,
    files: Vec<ledger_types::BatchFile>,
    row_count: u64,
    bytes: u64,
    file_hash: Option<String>,
    rows_hash: Option<String>,
    watermark_before: Option<serde_json::Value>,
    watermark_after: Option<serde_json::Value>,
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
        file_hash,
        rows_hash,
        watermark_before,
        watermark_after,
        initiated_by: params.initiator.clone(),
        retry_of: params.retry_of.clone(),
        task_run_id: params.task_run_id.clone(),
        started_at,
        finished_at: store::now(),
    }
}

async fn write_and_commit(
    project_dir: &Path,
    staging: &Path,
    _extraction_id: &str,
    record: &ExtractionRecord,
) -> Result<(), WorkspaceError> {
    // ADR-032: staging parquet moves into the content-addressed blob store
    // at `.ledger/parquet/<file_hash>.parquet`.
    if let Some(hash) = record.file_hash.as_deref() {
        catalog::commit_staging(project_dir, staging, hash)?;
    }
    // ADR-029: DB is now the source of truth. Failure here is fatal.
    mirror_to_db(project_dir, record).await?;
    // Retention is best effort and must not fail an extraction that already
    // committed. The catalog itself checks diff/query/transform references.
    let _ = catalog::prune_extractions(project_dir);
    Ok(())
}

/// ADR-029: writes the extraction record into ledger.db. Source of truth.
async fn mirror_to_db(project_dir: &Path, record: &ExtractionRecord) -> Result<(), WorkspaceError> {
    let pool = ledger_db::open(project_dir)
        .await
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("open ledger.db: {e}")))?;
    // Upsert connection FK parent with real metadata from connections.json.
    let connections = ledger_settings::config::load_connections(project_dir)
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("load connections: {e}")))?;
    let connection_row =
        match ledger_settings::config::find_connection(&connections, &record.connection_id) {
            Ok(conn) => ledger_db::ConnectionRow {
                connection_id: conn.connection_id.clone(),
                label: conn.label.clone(),
                kind: format!("{:?}", conn.kind),
                config: serde_json::json!({
                    "endpoint": conn.endpoint,
                    "transport": format!("{:?}", conn.transport),
                }),
            },
            Err(_) => ledger_db::ConnectionRow {
                connection_id: record.connection_id.clone(),
                label: record.connection_id.clone(),
                kind: "unknown".to_string(),
                config: serde_json::json!({}),
            },
        };
    ledger_db::upsert_connection(&pool, &connection_row)
        .await
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("upsert connection: {e}")))?;
    // Upsert parquet FK parent only for committed extractions (file_hash
    // present). Failed rows have no blob; skip the FK touch.
    if let Some(hash) = record.file_hash.as_deref() {
        let store = ledger_db::ParquetStore::new(project_dir, pool.clone())
            .await
            .map_err(|e| workspace_error(ErrorCode::Internal, format!("parquet store: {e}")))?;
        store
            .touch_index(hash, record.bytes as i64, Some(record.row_count as i64))
            .await
            .map_err(|e| workspace_error(ErrorCode::Internal, format!("touch parquet: {e}")))?;
    }
    let row = ledger_db::ExtractionRow {
        extraction_id: record.extraction_id.clone(),
        connection_id: record.connection_id.clone(),
        resource: record.resource.clone(),
        write_mode: format!("{:?}", record.write_mode).to_lowercase(),
        status: format!("{:?}", record.status).to_lowercase(),
        primary_key: serde_json::to_value(&record.primary_key).ok(),
        schema: serde_json::to_value(&record.schema).unwrap_or(serde_json::json!([])),
        row_count: record.row_count as i64,
        bytes: record.bytes as i64,
        file_hash: record.file_hash.clone(),
        rows_hash: record.rows_hash.clone(),
        files: serde_json::to_value(&record.files).ok(),
        watermark_before: record.watermark_before.clone(),
        watermark_after: record.watermark_after.clone(),
        initiated_by: serde_json::to_value(&record.initiated_by).unwrap_or(serde_json::json!({})),
        retry_of: record
            .retry_of
            .as_ref()
            .and_then(|r| serde_json::to_value(r).ok()),
        task_run_id: record.task_run_id.clone(),
        started_at: record.started_at.clone(),
        finished_at: record.finished_at.clone(),
    };
    ledger_db::insert_extraction(&pool, &row)
        .await
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("insert extraction: {e}")))?;
    Ok(())
}

/// Lists extraction batches from ledger.db (ADR-029).
pub async fn list_extractions(
    project_dir: &Path,
    connection_id: Option<&str>,
    resource: Option<&str>,
    limit: usize,
) -> Result<Vec<ledger_types::ExtractionBatchSummary>, WorkspaceError> {
    let pool = ledger_db::open(project_dir)
        .await
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let rows = ledger_db::list_extractions(&pool, connection_id, resource, limit)
        .await
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let record = row_to_record(&row)?;
        out.push(ledger_types::ExtractionBatchSummary::from_record(&record));
    }
    Ok(out)
}

/// ADR-029: loads one extraction record from ledger.db. Async version for
/// async call sites; sync callers use [`load_blocking`].
pub async fn load(
    project_dir: &Path,
    extraction_id: &str,
) -> Result<ExtractionRecord, WorkspaceError> {
    let pool = ledger_db::open(project_dir)
        .await
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let row = ledger_db::get_extraction(&pool, extraction_id)
        .await
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))?
        .ok_or_else(|| {
            workspace_error(
                ErrorCode::ResourceNotFound,
                format!("extraction `{extraction_id}` not found"),
            )
        })?;
    row_to_record(&row)
}

/// Sync wrapper for blocking callers (tauri `blocking`, sync paths like apply).
pub fn load_blocking(
    project_dir: &Path,
    extraction_id: &str,
) -> Result<ExtractionRecord, WorkspaceError> {
    let extraction_id = extraction_id.to_string();
    let extraction_id_clone = extraction_id.clone();
    ledger_db::run_sync(project_dir, move |pool| {
        let extraction_id = extraction_id.clone();
        Box::pin(async move {
            let row = ledger_db::get_extraction(&pool, &extraction_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::Other(format!("extraction `{extraction_id}` not found"))
                })?;
            row_to_record(&row).map_err(|e| ledger_db::DbError::Other(format!("row decode: {e}")))
        })
    })
    .map_err(|e| {
        // Distinguish "not found" from real DB errors.
        if e.to_string().contains("not found") {
            workspace_error(
                ErrorCode::ResourceNotFound,
                format!("extraction `{extraction_id_clone}` not found"),
            )
        } else {
            workspace_error(ErrorCode::Internal, format!("ledger.db: {e}"))
        }
    })
}

pub(crate) fn row_to_record(
    row: &ledger_db::ExtractionRow,
) -> Result<ExtractionRecord, WorkspaceError> {
    use ledger_types::{
        BatchFile, ColumnSchema, ExtractionStatus, Initiator, RecordRef, WriteMode,
    };
    let write_mode: WriteMode =
        serde_json::from_value(serde_json::Value::String(row.write_mode.clone()))
            .map_err(|e| workspace_error(ErrorCode::Internal, format!("write_mode decode: {e}")))?;
    let status: ExtractionStatus =
        serde_json::from_value(serde_json::Value::String(row.status.clone()))
            .map_err(|e| workspace_error(ErrorCode::Internal, format!("status decode: {e}")))?;
    let primary_key: Vec<String> =
        serde_json::from_value(row.primary_key.clone().unwrap_or(serde_json::json!([])))
            .unwrap_or_default();
    let schema: Vec<ColumnSchema> = serde_json::from_value(row.schema.clone())
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("schema decode: {e}")))?;
    let files: Vec<BatchFile> =
        serde_json::from_value(row.files.clone().unwrap_or(serde_json::json!([])))
            .unwrap_or_default();
    let initiated_by: Initiator =
        serde_json::from_value(row.initiated_by.clone()).unwrap_or(Initiator::Manual);
    let retry_of: Option<RecordRef> = row
        .retry_of
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    Ok(ExtractionRecord {
        extraction_id: row.extraction_id.clone(),
        connection_id: row.connection_id.clone(),
        resource: row.resource.clone(),
        write_mode,
        status,
        primary_key,
        schema,
        row_count: row.row_count as u64,
        bytes: row.bytes as u64,
        files,
        file_hash: row.file_hash.clone(),
        rows_hash: row.rows_hash.clone(),
        watermark_before: row.watermark_before.clone(),
        watermark_after: row.watermark_after.clone(),
        initiated_by,
        retry_of,
        task_run_id: row.task_run_id.clone(),
        started_at: row.started_at.clone(),
        finished_at: row.finished_at.clone(),
    })
}

#[cfg(test)]
mod tests;
