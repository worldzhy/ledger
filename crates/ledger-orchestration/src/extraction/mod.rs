//! Extraction orchestration: staging, verification, manifest, hashing and
//! watermark commit (ADR-011, implementation spec §4-§6).

use std::collections::BTreeSet;
use std::path::{Component, Path};

use ledger_connector_protocol::{ExtractRequest, ExtractResponse};
use ledger_parquet_io::{content_hash_rows, read_table};
use ledger_types::{
    normalize_key_columns, schema_hash, Catalog, ColumnSchema, Connection, ExtractionRecord,
    ExtractionStatus, ExtractionWatermark, Initiator, RecordRef, Resource,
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
    pub watermark: Option<serde_json::Value>,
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
/// and advances the watermark.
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
    let watermark_before = params.watermark.clone();

    let request = ExtractRequest {
        connection: connection.clone(),
        auth: auth_value(auth),
        resource: resource.resource.clone(),
        schema: schema.clone(),
        watermark: params.watermark.clone(),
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
                watermark_before,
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
                watermark_before,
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
                watermark_before,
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
        watermark_before,
        outcome.watermark_after.clone(),
        started_at,
    );
    write_and_commit(workspace, &staging, &extraction_id, &record)?;

    if let Some(watermark_after) = outcome.watermark_after {
        dataset::upsert_watermark(
            workspace,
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

/// Reads every shard back, checks the directory against the response and
/// returns the combined rows for hashing.
///
/// The host reports what it wrote; the control plane never trusts it
/// (implementation spec §5.3).
fn verify(
    staging: &Path,
    schema: &[ColumnSchema],
    outcome: &ExtractResponse,
) -> Result<Vec<ledger_parquet_io::Row>, DataError> {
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
    watermark_before: Option<serde_json::Value>,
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
        watermark_before,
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
    schema: &[ledger_types::ColumnSchema],
    primary_key: &[String],
    status: ExtractionStatus,
    files: Vec<ledger_types::BatchFile>,
    row_count: u64,
    bytes: u64,
    content_hash: String,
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
        content_hash,
        watermark_before,
        watermark_after,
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
    // committed. The analysis-reference hook keeps batches that an analysis
    // result still reads from.
    let _ = dataset::prune_extractions(
        workspace,
        Some(&|target: &ledger_types::TableRef| {
            let referenced =
                crate::analysis::referenced_by_analysis(workspace, target).map_err(|_| {
                    ledger_parquet_catalog::CatalogError::Conflict(
                        "analysis reference check failed".to_string(),
                    )
                })?;
            Ok(referenced)
        }),
    );
    Ok(())
}

#[cfg(test)]
mod tests;
