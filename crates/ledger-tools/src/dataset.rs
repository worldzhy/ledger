//! Immutable dataset layout under `.ledger` (ADR-011, ADR-013).
//!
//! Batches and diff results are staged first and renamed into place. Only
//! directories holding a `manifest.json` are visible to readers.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use ledger_core::{
    Catalog, DiffRecord, DiffStatus, ExtractionBatchSummary, ExtractionCursor, ExtractionRecord,
    ExtractionStatus, TableRef,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::error::{data_error, ErrorCode, ToolError};
use crate::store;

pub const MANIFEST_FILE: &str = "manifest.json";
pub const RESULT_FILE: &str = "result.parquet";
const STALE_STAGING: Duration = Duration::from_secs(24 * 60 * 60);

pub fn connections_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join("connections")
}

pub fn connection_dir(workspace: &Path, connection_id: &str) -> Result<PathBuf, ToolError> {
    store::validate_id(connection_id)?;
    Ok(connections_root(workspace).join(connection_id))
}

pub fn connection_file(workspace: &Path, connection_id: &str) -> Result<PathBuf, ToolError> {
    Ok(connection_dir(workspace, connection_id)?.join("connection.json"))
}

pub fn catalog_file(workspace: &Path, connection_id: &str) -> Result<PathBuf, ToolError> {
    Ok(connection_dir(workspace, connection_id)?.join("catalog.json"))
}

pub fn cursors_file(workspace: &Path, connection_id: &str) -> Result<PathBuf, ToolError> {
    Ok(connection_dir(workspace, connection_id)?.join("cursors.json"))
}

/// Persisted cursors of one connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CursorsFile {
    pub version: u32,
    pub cursors: Vec<ExtractionCursor>,
}

impl Default for CursorsFile {
    fn default() -> Self {
        Self {
            version: 1,
            cursors: Vec::new(),
        }
    }
}

pub fn load_cursors(workspace: &Path, connection_id: &str) -> Result<CursorsFile, ToolError> {
    store::read_json(&cursors_file(workspace, connection_id)?)
}

/// Replaces the cursor of one `(connection, resource)` pair.
pub fn save_cursor(workspace: &Path, cursor: ExtractionCursor) -> Result<(), ToolError> {
    let path = cursors_file(workspace, &cursor.connection_id)?;
    let mut file: CursorsFile = store::read_json(&path)?;
    match file
        .cursors
        .iter_mut()
        .find(|entry| entry.resource == cursor.resource)
    {
        Some(entry) => *entry = cursor,
        None => file.cursors.push(cursor),
    }
    store::write_json(&path, &file)
}

pub fn extractions_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join("extractions")
}

/// Encodes a resource name into one path segment.
///
/// Canonical names may contain `/`, `:` and `.`; the first two are not usable
/// inside a single segment, and `.`/`..` would escape the tree. Everything
/// outside `[A-Za-z0-9._-]` becomes `%XX`.
pub fn encode_resource(resource: &str) -> Result<String, ToolError> {
    if resource.is_empty() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "resource name must not be empty",
        ));
    }
    if resource == "." || resource == ".." {
        return Ok(resource.replace('.', "%2E"));
    }
    let mut encoded = String::with_capacity(resource.len());
    for byte in resource.bytes() {
        let plain = byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_');
        if plain {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(encoded)
}

pub fn extraction_dir(
    workspace: &Path,
    connection_id: &str,
    resource: &str,
    extraction_id: &str,
) -> Result<PathBuf, ToolError> {
    store::validate_id(connection_id)?;
    store::validate_id(extraction_id)?;
    Ok(extractions_root(workspace)
        .join(connection_id)
        .join(encode_resource(resource)?)
        .join(extraction_id))
}

pub fn extraction_staging_dir(workspace: &Path, extraction_id: &str) -> Result<PathBuf, ToolError> {
    store::validate_id(extraction_id)?;
    Ok(extractions_root(workspace)
        .join("_staging")
        .join(extraction_id))
}

pub fn diffs_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join("diffs")
}

pub fn diff_dir(workspace: &Path, diff_id: &str) -> Result<PathBuf, ToolError> {
    store::validate_id(diff_id)?;
    Ok(diffs_root(workspace).join(diff_id))
}

pub fn diff_staging_dir(workspace: &Path, diff_id: &str) -> Result<PathBuf, ToolError> {
    store::validate_id(diff_id)?;
    Ok(diffs_root(workspace).join("_staging").join(diff_id))
}

pub fn queries_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join("queries")
}

/// `<UTC timestamp>-<6 hex>`, used for extraction and diff identities.
pub fn new_record_id() -> String {
    use chrono::Utc;
    use uuid::Uuid;
    let timestamp = Utc::now().format("%Y%m%dT%H%M%SZ");
    let suffix = Uuid::new_v4().simple().to_string();
    format!("{timestamp}-{}", &suffix[..6])
}

/// Moves a finished staging directory into its immutable location.
pub fn commit_staging(staging: &Path, target: &Path) -> Result<(), ToolError> {
    if target.exists() {
        return Err(data_error(
            ErrorCode::WriteConflict,
            "target batch already exists",
        ));
    }
    if let Some(parent) = target.parent() {
        store::ensure_dir(parent)?;
    }
    fs::rename(staging, target)?;
    Ok(())
}

pub fn write_extraction_manifest(
    directory: &Path,
    record: &ExtractionRecord,
) -> Result<(), ToolError> {
    store::write_json(&directory.join(MANIFEST_FILE), record)
}

pub fn read_extraction_manifest(directory: &Path) -> Result<ExtractionRecord, ToolError> {
    let path = directory.join(MANIFEST_FILE);
    if !path.is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "extraction batch has no manifest",
        ));
    }
    store::read_json_required(&path)
}

pub fn extraction_is_visible(directory: &Path) -> bool {
    read_extraction_manifest(directory)
        .map(|record| record.status == ExtractionStatus::Committed)
        .unwrap_or(false)
}

pub fn write_diff_manifest(directory: &Path, record: &DiffRecord) -> Result<(), ToolError> {
    store::write_json(&directory.join(MANIFEST_FILE), record)
}

pub fn read_diff_manifest(directory: &Path) -> Result<DiffRecord, ToolError> {
    let path = directory.join(MANIFEST_FILE);
    if !path.is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "diff record has no manifest",
        ));
    }
    store::read_json_required(&path)
}

/// Resolves an input to a concrete file, checking that its content still
/// matches the recorded hash (ADR-013 decision one).
pub fn resolve_table_ref(workspace: &Path, table: &TableRef) -> Result<PathBuf, ToolError> {
    let path = match table {
        TableRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => {
            let directory = extraction_dir(workspace, connection_id, resource, extraction_id)?;
            let record = read_extraction_manifest(&directory)?;
            if record.status != ExtractionStatus::Committed {
                return Err(data_error(
                    ErrorCode::ResourceNotFound,
                    "extraction batch is not committed",
                ));
            }
            let file = record
                .files
                .first()
                .ok_or_else(|| data_error(ErrorCode::Internal, "batch has no data files"))?;
            let path = directory.join(&file.path);
            if store::hash_file(&path)? != file.sha256 {
                return Err(data_error(
                    ErrorCode::InputChanged,
                    "batch file no longer matches its manifest",
                ));
            }
            path
        }
        TableRef::WorkspaceFile { path, sha256 } => {
            let relative = Path::new(path);
            if relative.components().any(|component| {
                matches!(
                    component,
                    std::path::Component::Normal(name)
                        if name == ".ledger" || name == ".git"
                )
            }) {
                return Err(data_error(
                    ErrorCode::InputChanged,
                    "workspace file must not live under .ledger or .git",
                ));
            }
            let path = store::resolve_within(workspace, path)?;
            if !path.is_file() || path.symlink_metadata()?.file_type().is_symlink() {
                return Err(data_error(
                    ErrorCode::ResourceNotFound,
                    "workspace file missing",
                ));
            }
            if store::hash_file(&path)? != *sha256 {
                return Err(data_error(
                    ErrorCode::InputChanged,
                    "workspace file hash does not match",
                ));
            }
            path
        }
        TableRef::QueryResult { query_id, sha256 } => {
            store::validate_id(query_id)?;
            let path = queries_root(workspace).join(query_id).join(RESULT_FILE);
            if !path.is_file() || store::hash_file(&path)? != *sha256 {
                return Err(data_error(
                    ErrorCode::InputChanged,
                    "query result is missing or changed",
                ));
            }
            path
        }
    };
    Ok(path)
}

/// Whether any diff record references this input.
pub fn referenced_by_diff(workspace: &Path, target: &TableRef) -> Result<bool, ToolError> {
    let root = diffs_root(workspace);
    if !root.is_dir() {
        return Ok(false);
    }
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || entry.file_name() == "_staging" {
            continue;
        }
        let record = match read_diff_manifest(&entry.path()) {
            Ok(record) => record,
            Err(_) => continue,
        };
        if &record.left == target || &record.right == target {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Refuses to clean an input that a diff record still references.
pub fn ensure_not_referenced(workspace: &Path, target: &TableRef) -> Result<(), ToolError> {
    if referenced_by_diff(workspace, target)? {
        return Err(data_error(
            ErrorCode::ReadBusy,
            "input is referenced by a diff record and cannot be cleaned",
        ));
    }
    Ok(())
}

/// Reads the stored catalog of one connection, if discovery has run.
pub fn read_catalog(workspace: &Path, connection_id: &str) -> Result<Option<Catalog>, ToolError> {
    let path = catalog_file(workspace, connection_id)?;
    if !path.is_file() {
        return Ok(None);
    }
    Ok(Some(store::read_json_required(&path)?))
}

/// Lists committed or failed batches, newest first.
///
/// Filters use the manifest fields, never the encoded directory names.
pub fn list_extractions(
    workspace: &Path,
    connection: Option<&str>,
    resource: Option<&str>,
    limit: usize,
) -> Result<Vec<ExtractionBatchSummary>, ToolError> {
    let root = extractions_root(workspace);
    let connection_dirs = match connection {
        Some(connection_id) => {
            store::validate_id(connection_id)?;
            let directory = root.join(connection_id);
            if directory.is_dir() {
                vec![directory]
            } else {
                Vec::new()
            }
        }
        None => subdirectories(&root)?,
    };

    let mut batches = Vec::new();
    for connection_dir in connection_dirs {
        for resource_dir in subdirectories(&connection_dir)? {
            for batch_dir in subdirectories(&resource_dir)? {
                let Ok(record) = read_extraction_manifest(&batch_dir) else {
                    continue;
                };
                if connection.is_some_and(|id| record.connection_id != id)
                    || resource.is_some_and(|name| record.resource != name)
                {
                    continue;
                }
                batches.push(ExtractionBatchSummary::from_record(&record));
            }
        }
    }
    batches.sort_by(|left, right| right.started_at.cmp(&left.started_at));
    batches.truncate(limit);
    Ok(batches)
}

/// Lists diff records, newest first.
pub fn list_diffs(workspace: &Path, limit: usize) -> Result<Vec<DiffRecord>, ToolError> {
    let mut diffs = Vec::new();
    for directory in subdirectories(&diffs_root(workspace))? {
        if let Ok(record) = read_diff_manifest(&directory) {
            diffs.push(record);
        }
    }
    diffs.sort_by(|left, right| right.started_at.cmp(&left.started_at));
    diffs.truncate(limit);
    Ok(diffs)
}

/// Resolves the `result.parquet` of a succeeded diff and checks its hash.
pub fn resolve_diff_result(workspace: &Path, diff_id: &str) -> Result<PathBuf, ToolError> {
    let directory = diff_dir(workspace, diff_id)?;
    let record = read_diff_manifest(&directory)?;
    if record.status != DiffStatus::Succeeded {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "diff did not produce a result",
        ));
    }
    let result_ref = record.result_ref.as_deref().ok_or_else(|| {
        data_error(
            ErrorCode::ResourceNotFound,
            "diff record has no result file",
        )
    })?;
    let result_hash = record.result_hash.as_deref().ok_or_else(|| {
        data_error(
            ErrorCode::ResourceNotFound,
            "diff record has no result hash",
        )
    })?;
    let path = store::resolve_within(&directory, result_ref)?;
    if !path.is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "diff result file is missing",
        ));
    }
    if store::hash_file(&path)? != result_hash {
        return Err(data_error(
            ErrorCode::InputChanged,
            "diff result no longer matches its manifest",
        ));
    }
    Ok(path)
}

/// Deletes one extraction batch that no diff record references.
pub fn delete_extraction(workspace: &Path, table: &TableRef) -> Result<(), ToolError> {
    let TableRef::ExtractionBatch {
        connection_id,
        resource,
        extraction_id,
    } = table
    else {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "only extraction batches can be deleted here",
        ));
    };
    ensure_not_referenced(workspace, table)?;
    let directory = extraction_dir(workspace, connection_id, resource, extraction_id)?;
    if !directory.is_dir() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "extraction batch not found",
        ));
    }
    fs::remove_dir_all(directory)?;
    Ok(())
}

/// Deletes one diff directory; its inputs are left untouched.
pub fn delete_diff(workspace: &Path, diff_id: &str) -> Result<(), ToolError> {
    let directory = diff_dir(workspace, diff_id)?;
    if !directory.is_dir() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "diff record not found",
        ));
    }
    fs::remove_dir_all(directory)?;
    Ok(())
}

/// Immediate subdirectories of `root`, excluding the staging area.
fn subdirectories(root: &Path) -> Result<Vec<PathBuf>, ToolError> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut directories = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.file_name() != "_staging" {
            directories.push(entry.path());
        }
    }
    Ok(directories)
}

/// Removes staging directories older than 24 hours that never committed.
pub fn cleanup_stale_staging(workspace: &Path) -> Result<(), ToolError> {
    let roots = [
        extractions_root(workspace).join("_staging"),
        diffs_root(workspace).join("_staging"),
    ];
    let now = SystemTime::now();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_dir() || path.join(MANIFEST_FILE).is_file() {
                continue;
            }
            let modified = entry
                .metadata()?
                .modified()
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let age = now.duration_since(modified).unwrap_or_default();
            if age >= STALE_STAGING {
                fs::remove_dir_all(&path)?;
            }
        }
    }
    Ok(())
}

/// Process-wide locks keyed by `(connectionId, resource)`.
pub struct ResourceLocks {
    guards: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl ResourceLocks {
    pub fn global() -> &'static ResourceLocks {
        static LOCKS: OnceLock<ResourceLocks> = OnceLock::new();
        LOCKS.get_or_init(|| ResourceLocks {
            guards: Mutex::new(HashMap::new()),
        })
    }

    /// Acquires the resource lock without waiting; a busy resource reports
    /// `READ_BUSY` instead of queueing (implementation spec §10).
    pub fn try_acquire(
        &self,
        connection_id: &str,
        resource: &str,
    ) -> Result<OwnedMutexGuard<()>, ToolError> {
        self.try_acquire_key(
            format!("{connection_id}\u{0}{resource}"),
            "another extraction is running for this resource",
        )
    }

    /// `discover` is serialized per connection (implementation spec §10).
    pub fn try_acquire_discover(
        &self,
        connection_id: &str,
    ) -> Result<OwnedMutexGuard<()>, ToolError> {
        self.try_acquire_key(
            format!("{connection_id}\u{0}\u{1}discover"),
            "another discover is running for this connection",
        )
    }

    fn try_acquire_key(
        &self,
        key: String,
        busy: &'static str,
    ) -> Result<OwnedMutexGuard<()>, ToolError> {
        let mutex = {
            let mut guards = self
                .guards
                .lock()
                .map_err(|_| data_error(ErrorCode::Internal, "lock registry poisoned"))?;
            guards
                .entry(key)
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        mutex
            .try_lock_owned()
            .map_err(|_| data_error(ErrorCode::ReadBusy, busy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_core::{DiffStatus, Initiator};

    #[test]
    fn resources_are_encoded_into_one_safe_segment() {
        assert_eq!(
            encode_resource("public.orders").expect("encoded"),
            "public.orders"
        );
        let encoded = encode_resource("s3://bucket/a b/").expect("encoded");
        assert!(!encoded.contains('/'));
        assert!(encoded.starts_with("s3%3A%2F%2Fbucket%2Fa%20b%2F"));
        assert_eq!(encode_resource("..").expect("encoded"), "%2E%2E");
        assert!(encode_resource("").is_err());
    }

    #[test]
    fn extraction_paths_follow_the_layout() {
        let workspace = Path::new("/tmp/work");
        let path = extraction_dir(
            workspace,
            "fake-abc123",
            "orders",
            "20260101T000000Z-abcdef",
        )
        .expect("path");
        assert_eq!(
            path,
            Path::new("/tmp/work/.ledger/extractions/fake-abc123/orders/20260101T000000Z-abcdef")
        );
        assert!(extraction_staging_dir(workspace, "20260101T000000Z-abcdef")
            .expect("staging")
            .ends_with(".ledger/extractions/_staging/20260101T000000Z-abcdef"));
    }

    #[test]
    fn commit_moves_staging_and_refuses_existing_target() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let staging =
            extraction_staging_dir(workspace, "20260101T000000Z-abcdef").expect("staging");
        store::ensure_dir(&staging).expect("dir");
        fs::write(staging.join("part-0001.parquet"), b"data").expect("file");
        let target = extraction_dir(
            workspace,
            "fake-abc123",
            "orders",
            "20260101T000000Z-abcdef",
        )
        .expect("target");
        commit_staging(&staging, &target).expect("commit");
        assert!(target.join("part-0001.parquet").is_file());
        assert!(!staging.exists());

        store::ensure_dir(&staging).expect("dir again");
        let error = commit_staging(&staging, &target).expect_err("conflict");
        assert_eq!(error.code(), ErrorCode::WriteConflict.as_str());
    }

    #[test]
    fn stale_staging_without_manifest_is_cleaned() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let stale = extraction_staging_dir(workspace, "20260101T000000Z-aaaaaa").expect("staging");
        store::ensure_dir(&stale).expect("dir");
        let old = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
        fs::File::open(&stale)
            .expect("open")
            .set_modified(old)
            .expect("mtime");

        let kept = extraction_staging_dir(workspace, "20260101T000000Z-bbbbbb").expect("staging");
        store::ensure_dir(&kept).expect("dir");
        fs::write(kept.join(MANIFEST_FILE), b"{}").expect("manifest");

        cleanup_stale_staging(workspace).expect("cleanup");
        assert!(!stale.exists());
        assert!(kept.exists());
    }

    #[test]
    fn diff_records_block_cleanup_of_their_inputs() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let reference = TableRef::WorkspaceFile {
            path: String::from("data/left.parquet"),
            sha256: String::from("00"),
        };
        let diff_id = "20260101T000000Z-abcdef";
        let diff = diff_dir(workspace, diff_id).expect("dir");
        store::ensure_dir(&diff).expect("dir");
        let record = DiffRecord {
            diff_id: diff_id.to_string(),
            left: reference.clone(),
            right: reference.clone(),
            key_columns: None,
            schema_delta: None,
            counts: None,
            result_ref: None,
            result_hash: None,
            logical_hash: None,
            status: DiffStatus::Failed,
            error_code: Some(ErrorCode::InputChanged.to_string()),
            initiated_by: Initiator::Manual,
            retry_of: None,
            started_at: String::from("2026-01-01T00:00:00Z"),
            finished_at: String::from("2026-01-01T00:00:00Z"),
        };
        write_diff_manifest(&diff, &record).expect("manifest");

        assert!(referenced_by_diff(workspace, &reference).expect("check"));
        assert!(ensure_not_referenced(workspace, &reference).is_err());
        assert!(!referenced_by_diff(
            workspace,
            &TableRef::WorkspaceFile {
                path: String::from("data/other.parquet"),
                sha256: String::from("11"),
            }
        )
        .expect("check"));
    }

    #[test]
    fn resource_locks_report_busy_instead_of_queueing() {
        let locks = ResourceLocks {
            guards: Mutex::new(HashMap::new()),
        };
        let guard = locks.try_acquire("fake-abc123", "orders").expect("first");
        let error = locks
            .try_acquire("fake-abc123", "orders")
            .expect_err("busy");
        assert_eq!(error.code(), ErrorCode::ReadBusy.as_str());
        drop(guard);
        assert!(locks.try_acquire("fake-abc123", "orders").is_ok());
    }

    fn write_batch(
        workspace: &Path,
        connection_id: &str,
        resource: &str,
        extraction_id: &str,
        started_at: &str,
        status: ExtractionStatus,
    ) -> TableRef {
        let directory =
            extraction_dir(workspace, connection_id, resource, extraction_id).expect("batch dir");
        store::ensure_dir(&directory).expect("dir");
        let record = ExtractionRecord {
            extraction_id: extraction_id.to_string(),
            connection_id: connection_id.to_string(),
            resource: resource.to_string(),
            write_mode: ledger_core::WriteMode::Replace,
            status,
            primary_key: vec![String::from("id")],
            schema: Vec::new(),
            row_count: 2,
            bytes: 128,
            files: vec![ledger_core::BatchFile {
                path: String::from("part-0001.parquet"),
                sha256: String::from("00"),
                row_count: 2,
            }],
            logical_hash: String::from("hash"),
            cursor_before: None,
            cursor_after: None,
            initiated_by: Initiator::Manual,
            retry_of: None,
            run_id: None,
            started_at: started_at.to_string(),
            finished_at: started_at.to_string(),
        };
        write_extraction_manifest(&directory, &record).expect("manifest");
        TableRef::ExtractionBatch {
            connection_id: connection_id.to_string(),
            resource: resource.to_string(),
            extraction_id: extraction_id.to_string(),
        }
    }

    fn write_diff(
        workspace: &Path,
        diff_id: &str,
        started_at: &str,
        left: TableRef,
        right: TableRef,
        status: DiffStatus,
        result: Option<(&str, &str)>,
    ) -> PathBuf {
        let directory = diff_dir(workspace, diff_id).expect("diff dir");
        store::ensure_dir(&directory).expect("dir");
        let (result_ref, result_hash) = match result {
            Some((reference, hash)) => (Some(reference.to_string()), Some(hash.to_string())),
            None => (None, None),
        };
        let record = DiffRecord {
            diff_id: diff_id.to_string(),
            left,
            right,
            key_columns: None,
            schema_delta: None,
            counts: None,
            result_ref,
            result_hash,
            logical_hash: None,
            status,
            error_code: None,
            initiated_by: Initiator::Manual,
            retry_of: None,
            started_at: started_at.to_string(),
            finished_at: started_at.to_string(),
        };
        write_diff_manifest(&directory, &record).expect("manifest");
        directory
    }

    #[test]
    fn lists_extractions_newest_first_and_skips_staging() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        write_batch(
            workspace,
            "fake-abc123",
            "orders",
            "20260101T000000Z-aaaaaa",
            "2026-01-01T00:00:00Z",
            ExtractionStatus::Committed,
        );
        write_batch(
            workspace,
            "fake-abc123",
            "orders",
            "20260102T000000Z-bbbbbb",
            "2026-01-02T00:00:00Z",
            ExtractionStatus::Failed,
        );
        write_batch(
            workspace,
            "fake-def456",
            "users",
            "20260103T000000Z-cccccc",
            "2026-01-03T00:00:00Z",
            ExtractionStatus::Committed,
        );
        let staging =
            extraction_staging_dir(workspace, "20260104T000000Z-dddddd").expect("staging");
        store::ensure_dir(&staging).expect("dir");
        write_extraction_manifest(
            &staging,
            &ExtractionRecord {
                extraction_id: String::from("20260104T000000Z-dddddd"),
                connection_id: String::from("fake-abc123"),
                resource: String::from("orders"),
                write_mode: ledger_core::WriteMode::Replace,
                status: ExtractionStatus::Committed,
                primary_key: Vec::new(),
                schema: Vec::new(),
                row_count: 0,
                bytes: 0,
                files: Vec::new(),
                logical_hash: String::new(),
                cursor_before: None,
                cursor_after: None,
                initiated_by: Initiator::Manual,
                retry_of: None,
                run_id: None,
                started_at: String::from("2026-01-04T00:00:00Z"),
                finished_at: String::from("2026-01-04T00:00:00Z"),
            },
        )
        .expect("staging manifest");

        let all = list_extractions(workspace, None, None, 50).expect("list");
        assert_eq!(all.len(), 3, "staging batches stay hidden");
        assert_eq!(all[0].extraction_id, "20260103T000000Z-cccccc");
        assert_eq!(all[2].extraction_id, "20260101T000000Z-aaaaaa");
        assert_eq!(all[1].status, ExtractionStatus::Failed);
        assert_eq!(all[0].files, 1);
        assert_eq!(
            all[0].table,
            TableRef::ExtractionBatch {
                connection_id: String::from("fake-def456"),
                resource: String::from("users"),
                extraction_id: String::from("20260103T000000Z-cccccc"),
            }
        );

        let of_connection =
            list_extractions(workspace, Some("fake-abc123"), None, 50).expect("connection");
        assert_eq!(of_connection.len(), 2);
        let of_resource = list_extractions(workspace, None, Some("users"), 50).expect("resource");
        assert_eq!(of_resource.len(), 1);
        let limited = list_extractions(workspace, None, None, 1).expect("limit");
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].extraction_id, "20260103T000000Z-cccccc");
    }

    #[test]
    fn lists_diffs_newest_first_and_skips_staging() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let left = TableRef::WorkspaceFile {
            path: String::from("data/left.parquet"),
            sha256: String::from("00"),
        };
        write_diff(
            workspace,
            "20260101T000000Z-abcdef",
            "2026-01-01T00:00:00Z",
            left.clone(),
            left.clone(),
            DiffStatus::Succeeded,
            None,
        );
        write_diff(
            workspace,
            "20260102T000000Z-abcdef",
            "2026-01-02T00:00:00Z",
            left.clone(),
            left.clone(),
            DiffStatus::Failed,
            None,
        );
        store::ensure_dir(
            &diff_staging_dir(workspace, "20260103T000000Z-abcdef").expect("staging"),
        )
        .expect("dir");

        let diffs = list_diffs(workspace, 50).expect("list");
        assert_eq!(diffs.len(), 2);
        assert_eq!(diffs[0].diff_id, "20260102T000000Z-abcdef");
        assert_eq!(list_diffs(workspace, 1).expect("limit").len(), 1);
    }

    #[test]
    fn deleting_a_batch_that_a_diff_references_reports_read_busy() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let batch = write_batch(
            workspace,
            "fake-abc123",
            "orders",
            "20260101T000000Z-aaaaaa",
            "2026-01-01T00:00:00Z",
            ExtractionStatus::Committed,
        );
        let diff_id = "20260102T000000Z-abcdef";
        write_diff(
            workspace,
            diff_id,
            "2026-01-02T00:00:00Z",
            batch.clone(),
            batch.clone(),
            DiffStatus::Succeeded,
            None,
        );

        let error = delete_extraction(workspace, &batch).expect_err("referenced");
        assert_eq!(error.code(), ErrorCode::ReadBusy.as_str());

        delete_diff(workspace, diff_id).expect("delete diff");
        assert!(!diff_dir(workspace, diff_id).expect("dir").exists());
        delete_extraction(workspace, &batch).expect("delete batch");
        assert!(!extraction_dir(
            workspace,
            "fake-abc123",
            "orders",
            "20260101T000000Z-aaaaaa"
        )
        .expect("dir")
        .exists());

        let error = delete_extraction(workspace, &batch).expect_err("gone");
        assert_eq!(error.code(), ErrorCode::ResourceNotFound.as_str());
        let error = delete_diff(workspace, diff_id).expect_err("gone");
        assert_eq!(error.code(), ErrorCode::ResourceNotFound.as_str());
    }

    #[test]
    fn resolve_diff_result_checks_the_recorded_hash() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        let left = TableRef::WorkspaceFile {
            path: String::from("data/left.parquet"),
            sha256: String::from("00"),
        };
        let diff_id = "20260101T000000Z-abcdef";
        let diff = write_diff(
            workspace,
            diff_id,
            "2026-01-01T00:00:00Z",
            left.clone(),
            left.clone(),
            DiffStatus::Succeeded,
            Some(("result.parquet", "placeholder")),
        );
        let result = diff.join(RESULT_FILE);
        fs::write(&result, b"rows").expect("result");
        let mut record = read_diff_manifest(&diff).expect("manifest");
        record.result_hash = Some(store::sha256_hex(b"rows"));
        write_diff_manifest(&diff, &record).expect("manifest");

        assert_eq!(
            resolve_diff_result(workspace, diff_id).expect("resolved"),
            result
        );

        fs::write(&result, b"tampered").expect("tamper");
        let error = resolve_diff_result(workspace, diff_id).expect_err("changed");
        assert_eq!(error.code(), ErrorCode::InputChanged.as_str());

        let failed_id = "20260102T000000Z-abcdef";
        write_diff(
            workspace,
            failed_id,
            "2026-01-02T00:00:00Z",
            left.clone(),
            left,
            DiffStatus::Failed,
            None,
        );
        let error = resolve_diff_result(workspace, failed_id).expect_err("failed");
        assert_eq!(error.code(), ErrorCode::ResourceNotFound.as_str());
    }

    #[test]
    fn catalog_reads_only_after_discovery() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        assert!(read_catalog(workspace, "fake-abc123")
            .expect("missing")
            .is_none());

        let catalog = Catalog {
            connection_id: String::from("fake-abc123"),
            resources: Vec::new(),
            discovered_at: String::from("2026-01-01T00:00:00Z"),
            fingerprint: String::from("fingerprint"),
        };
        store::write_json(
            &catalog_file(workspace, "fake-abc123").expect("path"),
            &catalog,
        )
        .expect("write");
        assert_eq!(
            read_catalog(workspace, "fake-abc123")
                .expect("present")
                .expect("catalog"),
            catalog
        );
    }
}
