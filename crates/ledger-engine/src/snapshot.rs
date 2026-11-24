use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use ledger_core::{SnapshotGranularity, SnapshotInfo};
use walkdir::{DirEntry, WalkDir};

use crate::error::EngineError;

/// Directories that never belong to the user's data.
const EXCLUDED_DIRECTORIES: [&str; 2] = [".ledger", ".git"];

/// Captures the whole workspace before a run starts (ADR-004).
///
/// The snapshot lives outside the copied tree, so a failed run can always be
/// rolled back by restoring the recorded directory.
pub fn create(root: &Path, run_id: &str) -> Result<SnapshotInfo, EngineError> {
    let snapshots = snapshots_directory(root);
    fs::create_dir_all(&snapshots)?;

    let path = snapshots.join(run_id);
    if path.exists() {
        return Err(EngineError::InvalidSnapshot(format!(
            "`{}` already exists",
            path.display()
        )));
    }
    fs::create_dir_all(&path)?;

    let copied = copy_tree(root, &path)?;

    Ok(SnapshotInfo {
        id: run_id.to_string(),
        granularity: SnapshotGranularity::Full,
        path: path.to_string_lossy().to_string(),
        file_count: copied.files,
        total_bytes: copied.bytes,
    })
}

/// Replaces the workspace contents with the recorded snapshot.
///
/// `.ledger` and `.git` are preserved, so run records and the snapshot itself
/// survive a restore.
pub fn restore(root: &Path, info: &SnapshotInfo) -> Result<(), EngineError> {
    let snapshot_root = fs::canonicalize(&info.path)
        .map_err(|error| EngineError::InvalidSnapshot(format!("`{}`: {error}", info.path)))?;
    let allowed = fs::canonicalize(snapshots_directory(root)).map_err(|error| {
        EngineError::InvalidSnapshot(format!(
            "`{}`: {error}",
            snapshots_directory(root).display()
        ))
    })?;

    if snapshot_root == allowed || !snapshot_root.starts_with(&allowed) {
        return Err(EngineError::InvalidSnapshot(format!(
            "`{}` is outside the snapshot directory",
            info.path
        )));
    }
    if !snapshot_root.is_dir() {
        return Err(EngineError::InvalidSnapshot(format!(
            "`{}` is not a directory",
            info.path
        )));
    }

    remove_contents(root)?;
    copy_tree(&snapshot_root, root)?;
    Ok(())
}

struct Copied {
    files: u64,
    bytes: u64,
}

fn copy_tree(source: &Path, target: &Path) -> Result<Copied, EngineError> {
    let mut copied = Copied { files: 0, bytes: 0 };

    for item in WalkDir::new(source)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| !is_excluded(entry))
    {
        let entry = item.map_err(|error| {
            EngineError::Io(
                error
                    .into_io_error()
                    .unwrap_or_else(|| std::io::Error::other("failed to walk the workspace")),
            )
        })?;

        let file_type = entry.file_type();
        if file_type.is_symlink() {
            continue;
        }

        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|error| EngineError::InvalidSnapshot(error.to_string()))?;
        let destination = target.join(relative);

        if file_type.is_dir() {
            // Empty directories are part of the workspace state.
            fs::create_dir_all(&destination)?;
        } else if file_type.is_file() {
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            copied.bytes += fs::copy(entry.path(), &destination)?;
            copied.files += 1;
        }
    }

    Ok(copied)
}

fn remove_contents(root: &Path) -> Result<(), EngineError> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if is_excluded_name(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        if fs::symlink_metadata(&path)?.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn snapshots_directory(root: &Path) -> PathBuf {
    root.join(".ledger").join("snapshots")
}

fn is_excluded(entry: &DirEntry) -> bool {
    entry.file_type().is_dir() && is_excluded_name(&entry.file_name())
}

fn is_excluded_name(name: &OsStr) -> bool {
    EXCLUDED_DIRECTORIES
        .iter()
        .any(|excluded| name == OsStr::new(excluded))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        let mut file = fs::File::create(path).expect("create file");
        file.write_all(content.as_bytes()).expect("write file");
    }

    #[test]
    fn restore_brings_back_the_workspace_state() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write(&root.join("data.txt"), "original");
        write(&root.join("nested").join("table.csv"), "a,b");
        fs::create_dir_all(root.join("empty")).expect("create empty dir");

        let info = create(root, "run-1").expect("snapshot");
        assert_eq!(info.file_count, 2);
        assert_eq!(info.total_bytes, 11);
        assert_eq!(info.granularity, SnapshotGranularity::Full);

        write(&root.join("data.txt"), "changed");
        write(&root.join("added.txt"), "new");
        fs::remove_file(root.join("nested").join("table.csv")).expect("remove file");
        fs::remove_dir_all(root.join("empty")).expect("remove empty dir");

        restore(root, &info).expect("restore");

        assert_eq!(
            fs::read_to_string(root.join("data.txt")).expect("data"),
            "original"
        );
        assert_eq!(
            fs::read_to_string(root.join("nested").join("table.csv")).expect("table"),
            "a,b"
        );
        assert!(root.join("empty").is_dir());
        assert!(!root.join("added.txt").exists());
    }

    #[test]
    fn snapshot_skips_ledger_and_git_directories() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write(&root.join("data.txt"), "payload");
        write(&root.join(".ledger").join("runs").join("run.json"), "{}");
        write(&root.join(".git").join("config"), "core");

        let info = create(root, "run-1").expect("snapshot");

        assert_eq!(info.file_count, 1);
        let copied = Path::new(&info.path);
        assert!(copied.join("data.txt").is_file());
        assert!(!copied.join(".ledger").exists());
        assert!(!copied.join(".git").exists());
    }

    #[test]
    fn restore_preserves_run_records_and_rejects_foreign_paths() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write(&root.join("data.txt"), "original");
        write(&root.join(".ledger").join("runs").join("run.json"), "{}");

        let info = create(root, "run-1").expect("snapshot");
        write(&root.join("data.txt"), "changed");

        restore(root, &info).expect("restore");
        assert_eq!(
            fs::read_to_string(root.join("data.txt")).expect("data"),
            "original"
        );
        assert!(root.join(".ledger").join("runs").join("run.json").is_file());
        assert!(Path::new(&info.path).is_dir());

        let outside = tempfile::tempdir().expect("outside dir");
        write(&outside.path().join("evil.txt"), "evil");
        let forged = SnapshotInfo {
            id: String::from("forged"),
            granularity: SnapshotGranularity::Full,
            path: outside.path().to_string_lossy().to_string(),
            file_count: 1,
            total_bytes: 4,
        };
        assert!(matches!(
            restore(root, &forged),
            Err(EngineError::InvalidSnapshot(_))
        ));
        assert!(root.join("data.txt").is_file());
    }
}
