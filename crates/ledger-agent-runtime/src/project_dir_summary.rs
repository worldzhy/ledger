use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use ledger_types::{ArtifactChange, ProjectDirSummary};
use sha2::{Digest, Sha256};
use walkdir::{DirEntry, WalkDir};

use crate::error::AgentRuntimeError;

/// Directories that never belong to the user's data.
const EXCLUDED_DIRECTORIES: [&str; 2] = [".ledger", ".git"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFingerprint {
    pub size: u64,
    pub modified_nanos: u128,
}

/// Records size and modification time of every regular file in the workspace.
pub fn scan(root: &Path) -> Result<BTreeMap<String, FileFingerprint>, AgentRuntimeError> {
    let mut entries = BTreeMap::new();

    for item in WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| !is_excluded(entry))
    {
        let entry = item.map_err(|error| {
            AgentRuntimeError::Io(
                error
                    .into_io_error()
                    .unwrap_or_else(|| std::io::Error::other("failed to walk workspace")),
            )
        })?;
        if !entry.file_type().is_file() {
            continue;
        }
        let metadata = entry.metadata().map_err(|error| {
            AgentRuntimeError::Io(
                error
                    .into_io_error()
                    .unwrap_or_else(|| std::io::Error::other("failed to read file metadata")),
            )
        })?;
        let modified_nanos = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        entries.insert(
            relative_path(root, entry.path()),
            FileFingerprint {
                size: metadata.len(),
                modified_nanos,
            },
        );
    }

    Ok(entries)
}

/// Returns the files whose content changed between two scans.
pub fn changes(
    before: &BTreeMap<String, FileFingerprint>,
    after: &BTreeMap<String, FileFingerprint>,
) -> Vec<(String, ArtifactChange)> {
    let mut changes: Vec<_> = after
        .iter()
        .filter_map(|(path, fingerprint)| match before.get(path) {
            None => Some((path.clone(), ArtifactChange::Created)),
            Some(previous)
                if previous.size != fingerprint.size
                    || previous.modified_nanos != fingerprint.modified_nanos =>
            {
                Some((path.clone(), ArtifactChange::Modified))
            }
            _ => None,
        })
        .collect();
    changes.extend(
        before
            .keys()
            .filter(|path| !after.contains_key(*path))
            .map(|path| (path.clone(), ArtifactChange::Deleted)),
    );
    changes
}

pub fn summarize(root: &Path) -> Result<ProjectDirSummary, AgentRuntimeError> {
    let entries = scan(root)?;
    let total_bytes = entries.values().map(|entry| entry.size).sum();
    Ok(ProjectDirSummary {
        path: root.to_string_lossy().to_string(),
        file_count: entries.len() as u64,
        total_bytes,
    })
}

/// Content hash of one file, streamed in fixed-size chunks.
pub fn hash_file(path: &Path) -> Result<String, AgentRuntimeError> {
    let mut file = File::open(path)?;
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

fn is_excluded(entry: &DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    EXCLUDED_DIRECTORIES.contains(&name.as_ref())
}

fn relative_path(root: &Path, path: &Path) -> String {
    let relative: PathBuf = path
        .strip_prefix(root)
        .unwrap_or(path)
        .components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect();
    relative.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    fn write(path: &Path, content: &str) {
        let mut file = File::create(path).expect("create file");
        file.write_all(content.as_bytes()).expect("write file");
    }

    #[test]
    fn scan_reports_created_and_modified_files() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let first = root.join("first.txt");
        write(&first, "one");

        let before = scan(root).expect("initial scan");
        assert_eq!(before.len(), 1);

        write(&first, "one plus more");
        write(&root.join("second.txt"), "two");

        let after = scan(root).expect("second scan");
        let changed = changes(&before, &after);

        assert_eq!(changed.len(), 2);
        assert!(changed.contains(&(String::from("first.txt"), ArtifactChange::Modified)));
        assert!(changed.contains(&(String::from("second.txt"), ArtifactChange::Created)));
    }

    #[test]
    fn changes_reports_deleted_files_without_reading_them() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let path = root.join("obsolete.txt");
        write(&path, "old");
        let before = scan(root).expect("initial scan");
        fs::remove_file(path).expect("remove file");
        let after = scan(root).expect("after scan");

        assert_eq!(
            changes(&before, &after),
            vec![(String::from("obsolete.txt"), ArtifactChange::Deleted)]
        );
    }

    #[test]
    fn scan_ignores_run_directory() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write(&root.join("data.txt"), "payload");
        fs::create_dir_all(root.join(".ledger").join("runs")).expect("create runs");
        write(
            &root.join(".ledger").join("runs").join("stdout.log"),
            "output",
        );

        let entries = scan(root).expect("scan");
        assert_eq!(entries.len(), 1);
        assert!(entries.contains_key("data.txt"));
    }

    #[test]
    fn summarize_counts_files_and_bytes() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write(&root.join("a.txt"), "1234");

        let summary = summarize(root).expect("summary");
        assert_eq!(summary.file_count, 1);
        assert_eq!(summary.total_bytes, 4);
    }
}
