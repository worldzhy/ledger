use std::fs;
use std::path::{Path, PathBuf};

use ledger_types::{GeneratedFile, ImportedFile};

use crate::error::WorkspaceError;

pub use ledger_types::path::{ledger_dir, LEDGER_DIR};
pub use ledger_types::{now, sha256_hex};

pub fn sessions_dir(project_dir: &Path) -> PathBuf {
    ledger_dir(project_dir).join("sessions")
}

pub fn ensure_dir(path: &Path) -> Result<(), WorkspaceError> {
    fs::create_dir_all(path)?;
    Ok(())
}

/// Largest file accepted by [`import_file`]; files are copied whole.
const MAX_IMPORT_BYTES: u64 = 512 * 1024 * 1024;

/// Imports an external file as immutable `.ledger/imports/<hash>/<filename>`
/// content and returns its database identity. Equal names never overwrite.
pub fn import_file(project_dir: &Path, source: &Path) -> Result<ImportedFile, WorkspaceError> {
    let name = source
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty() && *value != "." && *value != "..")
        .ok_or_else(|| {
            WorkspaceError::InvalidRequest(String::from("source file has no usable name"))
        })?
        .to_string();
    let metadata = fs::metadata(source)?;
    if !metadata.is_file() {
        return Err(WorkspaceError::InvalidRequest(String::from(
            "source path is not a file",
        )));
    }
    if metadata.len() > MAX_IMPORT_BYTES {
        return Err(WorkspaceError::TooLarge(format!(
            "file exceeds the 512 MiB import cap: {} bytes",
            metadata.len()
        )));
    }
    let bytes = fs::read(source)?;
    let format = source
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let project_dir = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir.clone(), move |pool| {
        Box::pin(async move {
            let store = ledger_db::ContentStore::new(&project_dir, pool).await?;
            store.put_imported(&new_id(), &name, &format, &bytes).await
        })
    })
    .map_err(WorkspaceError::from)
}

pub fn list_imported_files(project_dir: &Path) -> Result<Vec<ImportedFile>, WorkspaceError> {
    let project_dir = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir.clone(), move |pool| {
        Box::pin(async move {
            let store = ledger_db::ContentStore::new(&project_dir, pool).await?;
            store.list_imported().await
        })
    })
    .map_err(WorkspaceError::from)
}

pub fn list_generated_files(project_dir: &Path) -> Result<Vec<GeneratedFile>, WorkspaceError> {
    let project_dir = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir.clone(), move |pool| {
        Box::pin(async move {
            let store = ledger_db::ContentStore::new(&project_dir, pool).await?;
            store.list_generated().await
        })
    })
    .map_err(WorkspaceError::from)
}

/// Session and call identifiers are used as directory names, so they must be
/// strictly limited. The rule itself lives in `ledger_types::is_valid_id`.
pub fn validate_id(id: &str) -> Result<(), WorkspaceError> {
    if ledger_types::is_valid_id(id) {
        Ok(())
    } else {
        Err(WorkspaceError::InvalidRequest(format!(
            "invalid identifier `{id}`"
        )))
    }
}

/// Joins a project_dir-relative path, rejecting absolute paths and parent
/// traversal.
pub fn resolve_within(root: &Path, relative: &str) -> Result<PathBuf, WorkspaceError> {
    ledger_types::path::resolve_within(root, relative)
        .map_err(|error| WorkspaceError::InvalidRequest(error.to_string()))
}

/// Workspace-relative path with forward slashes, safe to persist and send.
pub fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

pub fn hash_file(path: &Path) -> Result<String, WorkspaceError> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn new_id() -> String {
    use chrono::Utc;
    use uuid::Uuid;
    let timestamp = Utc::now().format("%Y%m%d-%H%M%S");
    let suffix = Uuid::new_v4().simple().to_string();
    format!("{timestamp}-{}", &suffix[..8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_within_rejects_traversal_and_absolute_paths() {
        let root = Path::new("/tmp/project_dir");
        assert!(resolve_within(root, "data/a.csv").is_ok());
        assert!(resolve_within(root, "../escape").is_err());
        assert!(resolve_within(root, "a/../../escape").is_err());
        assert!(resolve_within(root, "/etc/passwd").is_err());
        assert!(resolve_within(root, ".").is_err());
    }

    #[test]
    fn validate_id_rejects_separators() {
        assert!(validate_id("20260101-120000-abcd1234").is_ok());
        assert!(validate_id("../escape").is_err());
        assert!(validate_id("").is_err());
    }

    #[test]
    fn import_file_registers_immutable_content_without_name_collisions() {
        let project_dir = tempfile::tempdir().expect("project_dir");
        let outside = tempfile::tempdir().expect("source");
        let source = outside.path().join("sales.csv");
        std::fs::write(&source, "id,amount\n1,10\n").expect("source");

        let first = import_file(project_dir.path(), &source).expect("first import");
        let second = import_file(project_dir.path(), &source).expect("second import");
        assert_ne!(first.imported_file_id, second.imported_file_id);
        assert_eq!(first.content_hash, second.content_hash);
        let path = project_dir
            .path()
            .join(".ledger/imports")
            .join(&first.content_hash)
            .join("sales.csv");
        assert_eq!(
            std::fs::read_to_string(path).expect("content"),
            "id,amount\n1,10\n"
        );
        assert!(!project_dir.path().join("original").exists());
        assert_eq!(
            list_imported_files(project_dir.path()).expect("list").len(),
            2
        );
    }
}
