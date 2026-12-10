use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ledger_db::{SnapshotFileKind, SnapshotFileRow};
use ledger_types::{SnapshotGranularity, SnapshotInfo, SnapshotUsage};
use walkdir::{DirEntry, WalkDir};

use crate::error::AgentRuntimeError;
use crate::project_dir_summary;

/// Directories that never belong to the user's data.
const EXCLUDED_DIRECTORIES: [&str; 2] = [".ledger", ".git"];

/// Number of snapshots kept per workspace. Each snapshot is a full copy, so
/// the oldest ones are removed once a run pushes the count past this bound.
pub const MAX_SNAPSHOTS: usize = 20;

/// A root-file snapshot and the logical versions persisted with its Run.
pub struct CapturedSnapshot {
    pub info: SnapshotInfo,
    pub files: Vec<SnapshotFileRow>,
}

/// Captures the whole workspace before a run starts (ADR-004).
pub fn create(root: &Path, run_id: &str) -> Result<SnapshotInfo, AgentRuntimeError> {
    capture(root, run_id).map(|snapshot| snapshot.info)
}

/// Captures root files and their hashes. Generated current versions are read
/// from SQLite by the Run orchestrator and appended to the same manifest.
pub fn capture(root: &Path, run_id: &str) -> Result<CapturedSnapshot, AgentRuntimeError> {
    let snapshots = snapshots_directory(root);
    fs::create_dir_all(&snapshots)?;

    let path = snapshots.join(run_id);
    if path.exists() {
        return Err(AgentRuntimeError::InvalidSnapshot(format!(
            "`{}` already exists",
            path.display()
        )));
    }
    fs::create_dir_all(&path)?;

    let copied = copy_tree(root, &path)?;
    let files = root_file_manifest(&path)?;
    // Cleanup is best effort: failing to remove an old snapshot must not abort
    // the run that just became recoverable.
    let _ = prune(&snapshots, MAX_SNAPSHOTS);

    Ok(CapturedSnapshot {
        info: SnapshotInfo {
            id: run_id.to_string(),
            granularity: SnapshotGranularity::Full,
            path: path.to_string_lossy().to_string(),
            file_count: copied.files,
            total_bytes: copied.bytes,
        },
        files,
    })
}

fn root_file_manifest(snapshot_root: &Path) -> Result<Vec<SnapshotFileRow>, AgentRuntimeError> {
    let mut files = Vec::new();
    for item in WalkDir::new(snapshot_root).min_depth(1) {
        let item = item.map_err(|error| {
            AgentRuntimeError::Io(
                error
                    .into_io_error()
                    .unwrap_or_else(|| std::io::Error::other("failed to walk a snapshot")),
            )
        })?;
        if !item.file_type().is_file() {
            continue;
        }
        let logical_path = item
            .path()
            .strip_prefix(snapshot_root)
            .map_err(|error| AgentRuntimeError::InvalidSnapshot(error.to_string()))?
            .to_string_lossy()
            .replace('\\', "/");
        files.push(SnapshotFileRow {
            kind: SnapshotFileKind::Root,
            logical_path,
            content_hash: project_dir_summary::hash_file(item.path())?,
        });
    }
    files.sort_by(|left, right| left.logical_path.cmp(&right.logical_path));
    Ok(files)
}

/// Disk usage of the snapshots kept for one workspace.
pub fn usage(root: &Path) -> Result<SnapshotUsage, AgentRuntimeError> {
    let snapshots = snapshots_directory(root);
    let mut usage = SnapshotUsage { count: 0, bytes: 0 };
    if !snapshots.is_dir() {
        return Ok(usage);
    }

    for entry in fs::read_dir(&snapshots)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        usage.count += 1;
        for item in WalkDir::new(entry.path()) {
            let item = item.map_err(|error| {
                AgentRuntimeError::Io(
                    error
                        .into_io_error()
                        .unwrap_or_else(|| std::io::Error::other("failed to walk a snapshot")),
                )
            })?;
            if item.file_type().is_file() {
                usage.bytes += item.metadata().map(|metadata| metadata.len()).unwrap_or(0);
            }
        }
    }

    Ok(usage)
}

/// Removes snapshots beyond the `keep` most recent ones.
fn prune(snapshots: &Path, keep: usize) -> Result<(), AgentRuntimeError> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(snapshots)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        entries.push((modified, entry.path()));
    }
    if entries.len() <= keep {
        return Ok(());
    }

    entries.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    for (_, path) in entries.into_iter().skip(keep) {
        fs::remove_dir_all(&path)?;
    }
    Ok(())
}

/// Replaces the workspace contents with the recorded snapshot.
///
/// `.ledger` and `.git` are preserved, so run records and the snapshot itself
/// survive a restore.
pub fn restore(
    root: &Path,
    info: &SnapshotInfo,
    files: &[SnapshotFileRow],
) -> Result<(), AgentRuntimeError> {
    let snapshot_root = fs::canonicalize(&info.path)
        .map_err(|error| AgentRuntimeError::InvalidSnapshot(format!("`{}`: {error}", info.path)))?;
    let allowed = fs::canonicalize(snapshots_directory(root)).map_err(|error| {
        AgentRuntimeError::InvalidSnapshot(format!(
            "`{}`: {error}",
            snapshots_directory(root).display()
        ))
    })?;

    if snapshot_root == allowed || !snapshot_root.starts_with(&allowed) {
        return Err(AgentRuntimeError::InvalidSnapshot(format!(
            "`{}` is outside the snapshot directory",
            info.path
        )));
    }
    if !snapshot_root.is_dir() {
        return Err(AgentRuntimeError::InvalidSnapshot(format!(
            "`{}` is not a directory",
            info.path
        )));
    }

    verify_root_manifest(&snapshot_root, files)?;
    remove_contents(root)?;
    copy_tree(&snapshot_root, root)?;
    Ok(())
}

fn verify_root_manifest(
    snapshot_root: &Path,
    files: &[SnapshotFileRow],
) -> Result<(), AgentRuntimeError> {
    let mut expected = BTreeMap::new();
    for file in files
        .iter()
        .filter(|file| file.kind == SnapshotFileKind::Root)
    {
        if expected
            .insert(file.logical_path.as_str(), file.content_hash.as_str())
            .is_some()
        {
            return Err(AgentRuntimeError::InvalidSnapshot(format!(
                "duplicate Root snapshot path `{}`",
                file.logical_path
            )));
        }
    }

    for actual in root_file_manifest(snapshot_root)? {
        match expected.remove(actual.logical_path.as_str()) {
            Some(expected_hash) if expected_hash == actual.content_hash => {}
            Some(expected_hash) => {
                return Err(AgentRuntimeError::InvalidSnapshot(format!(
                    "Root snapshot file `{}` hash mismatch: expected `{expected_hash}`, found `{}`",
                    actual.logical_path, actual.content_hash
                )));
            }
            None => {
                return Err(AgentRuntimeError::InvalidSnapshot(format!(
                    "unexpected Root snapshot file `{}`",
                    actual.logical_path
                )));
            }
        }
    }
    if let Some(missing) = expected.keys().next() {
        return Err(AgentRuntimeError::InvalidSnapshot(format!(
            "missing Root snapshot file `{missing}`"
        )));
    }
    Ok(())
}

struct Copied {
    files: u64,
    bytes: u64,
}

fn copy_tree(source: &Path, target: &Path) -> Result<Copied, AgentRuntimeError> {
    let mut copied = Copied { files: 0, bytes: 0 };

    for item in WalkDir::new(source)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| !is_excluded(entry))
    {
        let entry = item.map_err(|error| {
            AgentRuntimeError::Io(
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
            .map_err(|error| AgentRuntimeError::InvalidSnapshot(error.to_string()))?;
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

fn remove_contents(root: &Path) -> Result<(), AgentRuntimeError> {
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
    entry.file_type().is_dir() && is_excluded_name(entry.file_name())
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

        let CapturedSnapshot { info, files } = capture(root, "run-1").expect("snapshot");
        assert_eq!(info.file_count, 2);
        assert_eq!(info.total_bytes, 11);
        assert_eq!(info.granularity, SnapshotGranularity::Full);

        write(&root.join("data.txt"), "changed");
        write(&root.join("added.txt"), "new");
        fs::remove_file(root.join("nested").join("table.csv")).expect("remove file");
        fs::remove_dir_all(root.join("empty")).expect("remove empty dir");

        restore(root, &info, &files).expect("restore");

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
    fn restore_rejects_corrupt_snapshots_without_touching_the_workspace() {
        for corruption in ["tampered", "missing", "extra"] {
            let directory = tempfile::tempdir().expect("temp dir");
            let root = directory.path();
            write(&root.join("data.txt"), "original");
            let captured = capture(root, "run-1").expect("snapshot");
            write(&root.join("data.txt"), "current");
            write(&root.join("added.txt"), "keep");

            let snapshot_root = Path::new(&captured.info.path);
            match corruption {
                "tampered" => write(&snapshot_root.join("data.txt"), "tampered"),
                "missing" => {
                    fs::remove_file(snapshot_root.join("data.txt")).expect("remove snapshot file");
                }
                "extra" => write(&snapshot_root.join("extra.txt"), "extra"),
                _ => unreachable!(),
            }

            let result = restore(root, &captured.info, &captured.files);
            assert!(
                matches!(result, Err(AgentRuntimeError::InvalidSnapshot(_))),
                "{corruption} snapshot must be rejected"
            );
            assert_eq!(
                fs::read_to_string(root.join("data.txt")).expect("current data"),
                "current"
            );
            assert_eq!(
                fs::read_to_string(root.join("added.txt")).expect("added data"),
                "keep"
            );
        }
    }

    #[test]
    fn capture_records_root_logical_paths_and_hashes() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write(&root.join("nested/data.txt"), "payload");

        let captured = capture(root, "run-1").expect("snapshot");
        assert_eq!(captured.files.len(), 1);
        assert_eq!(captured.files[0].kind, SnapshotFileKind::Root);
        assert_eq!(captured.files[0].logical_path, "nested/data.txt");
        assert_eq!(captured.files[0].content_hash.len(), 64);
    }

    #[test]
    fn snapshot_skips_ledger_and_git_directories() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write(&root.join("data.txt"), "payload");
        write(&root.join(".ledger").join("ledger.db"), "database");
        write(&root.join(".git").join("config"), "core");

        let info = create(root, "run-1").expect("snapshot");

        assert_eq!(info.file_count, 1);
        let copied = Path::new(&info.path);
        assert!(copied.join("data.txt").is_file());
        assert!(!copied.join(".ledger").exists());
        assert!(!copied.join(".git").exists());
    }

    #[test]
    fn keeps_only_the_most_recent_snapshots() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write(&root.join("data.txt"), "payload");

        for index in 0..(MAX_SNAPSHOTS + 3) {
            create(root, &format!("run-{index:02}")).expect("snapshot");
        }

        let usage = usage(root).expect("usage");
        assert_eq!(usage.count, MAX_SNAPSHOTS as u64);
        assert!(usage.bytes > 0);

        let snapshots = snapshots_directory(root);
        assert!(!snapshots.join("run-00").exists());
        assert!(!snapshots.join("run-02").exists());
        assert!(snapshots.join("run-03").exists());
        assert!(snapshots
            .join(format!("run-{:02}", MAX_SNAPSHOTS + 2))
            .exists());
    }

    #[test]
    fn usage_is_zero_without_snapshots() {
        let directory = tempfile::tempdir().expect("temp dir");
        let usage = usage(directory.path()).expect("usage");
        assert_eq!(usage.count, 0);
        assert_eq!(usage.bytes, 0);
    }

    #[test]
    fn restore_preserves_run_records_and_rejects_foreign_paths() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write(&root.join("data.txt"), "original");
        write(&root.join(".ledger").join("ledger.db"), "database");

        let CapturedSnapshot { info, files } = capture(root, "run-1").expect("snapshot");
        write(&root.join("data.txt"), "changed");

        restore(root, &info, &files).expect("restore");
        assert_eq!(
            fs::read_to_string(root.join("data.txt")).expect("data"),
            "original"
        );
        assert!(root.join(".ledger").join("ledger.db").is_file());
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
            restore(root, &forged, &files),
            Err(AgentRuntimeError::InvalidSnapshot(_))
        ));
        assert!(root.join("data.txt").is_file());
    }
}
