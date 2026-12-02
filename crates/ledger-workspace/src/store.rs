use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use ledger_types::ProjectFile;
use serde::de::DeserializeOwned;
use serde::Serialize;
use walkdir::WalkDir;

use crate::error::WorkspaceError;

pub const LEDGER_DIR: &str = ".ledger";

pub fn ledger_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(LEDGER_DIR)
}

pub fn sessions_dir(project_dir: &Path) -> PathBuf {
    ledger_dir(project_dir).join("sessions")
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn ensure_dir(path: &Path) -> Result<(), WorkspaceError> {
    fs::create_dir_all(path)?;
    Ok(())
}

/// Largest file accepted by [`import_file`]; imports are copied whole.
const MAX_IMPORT_BYTES: u64 = 512 * 1024 * 1024;

/// Copies an external file into `<project_dir>/imports` and returns its
/// project_dir-relative path. Existing names receive a numeric suffix.
pub fn import_file(project_dir: &Path, source: &Path) -> Result<String, WorkspaceError> {
    let name = source
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty() && *value != "." && *value != "..")
        .ok_or_else(|| {
            WorkspaceError::InvalidRequest(String::from("source file has no usable name"))
        })?;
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

    let directory = project_dir.join("imports");
    ensure_dir(&directory)?;
    let target = unique_target(&directory, name);
    fs::copy(source, &target)?;
    let target_name = target
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(name);
    Ok(format!("imports/{target_name}"))
}

fn unique_target(directory: &Path, name: &str) -> PathBuf {
    let direct = directory.join(name);
    if !direct.exists() {
        return direct;
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(name);
    let extension = path.extension().and_then(|value| value.to_str());
    let mut index = 1;
    loop {
        let candidate = match extension {
            Some(extension) => directory.join(format!("{stem}-{index}.{extension}")),
            None => directory.join(format!("{stem}-{index}")),
        };
        if !candidate.exists() {
            return candidate;
        }
        index += 1;
    }
}

/// Largest number of data files returned to the conversation panel.
const MAX_DATA_FILES: usize = 200;
const DATA_EXTENSIONS: &[&str] = &[
    "csv", "tsv", "json", "jsonl", "ndjson", "parquet", "xlsx", "xls",
];

/// Lists data files under the project_dir, sorted by relative path.
///
/// Hidden caches and tool output live in excluded directories so the
/// conversation panel only shows inputs the user may want to reference.
pub fn list_project_files(project_dir: &Path) -> Result<Vec<ProjectFile>, WorkspaceError> {
    let mut files = Vec::new();
    for entry in WalkDir::new(project_dir)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| !is_ignored(entry.file_name().to_string_lossy().as_ref()))
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let Some(extension) = entry.path().extension().and_then(|value| value.to_str()) else {
            continue;
        };
        if !DATA_EXTENSIONS
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(extension))
        {
            continue;
        }
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        let path = entry
            .path()
            .strip_prefix(project_dir)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        let modified_at = metadata
            .modified()
            .map(|time| {
                DateTime::<Utc>::from(time).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            })
            .unwrap_or_default();
        files.push(ProjectFile {
            path,
            bytes: metadata.len(),
            modified_at,
        });
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    files.truncate(MAX_DATA_FILES);
    Ok(files)
}

fn is_ignored(name: &str) -> bool {
    matches!(name, ".ledger" | ".git" | "node_modules" | ".venv")
}

/// Reads a JSON document, falling back to the default when the file is absent
/// or empty.
pub fn read_json<T: DeserializeOwned + Default>(path: &Path) -> Result<T, WorkspaceError> {
    if !path.is_file() {
        return Ok(T::default());
    }
    read_json_required(path)
}

/// Reads a JSON document and fails when it is missing.
pub fn read_json_required<T: DeserializeOwned>(path: &Path) -> Result<T, WorkspaceError> {
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

/// Writes JSON through a sibling temporary file and an atomic rename.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), WorkspaceError> {
    let parent = path
        .parent()
        .ok_or_else(|| WorkspaceError::InvalidRequest(String::from("path has no parent")))?;
    ensure_dir(parent)?;
    let text = serde_json::to_string_pretty(value)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, format!("{text}\n"))?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Reads a JSON Lines file; missing files and blank lines yield an empty list.
pub fn read_jsonl<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>, WorkspaceError> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path)?;
    let mut values = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        values.push(serde_json::from_str(line)?);
    }
    Ok(values)
}

pub fn append_jsonl<T: Serialize>(path: &Path, value: &T) -> Result<(), WorkspaceError> {
    let parent = path
        .parent()
        .ok_or_else(|| WorkspaceError::InvalidRequest(String::from("path has no parent")))?;
    ensure_dir(parent)?;
    let line = serde_json::to_string(value)?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{line}")?;
    Ok(())
}

/// Session and call identifiers are used as directory names, so they must be
/// strictly limited.
pub fn validate_id(id: &str) -> Result<(), WorkspaceError> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        });
    if valid {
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
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(WorkspaceError::InvalidRequest(String::from(
            "absolute paths are not allowed",
        )));
    }
    let mut resolved = root.to_path_buf();
    let mut components = 0usize;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                resolved.push(part);
                components += 1;
            }
            Component::CurDir => {}
            _ => {
                return Err(WorkspaceError::InvalidRequest(String::from(
                    "path escapes the project_dir",
                )))
            }
        }
    }
    if components == 0 {
        return Err(WorkspaceError::InvalidRequest(String::from(
            "path must point to a file",
        )));
    }
    Ok(resolved)
}

/// Workspace-relative path with forward slashes, safe to persist and send.
pub fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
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
    fn jsonl_round_trip_skips_blank_lines() {
        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct Entry {
            value: u32,
        }
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("entries.jsonl");
        assert!(read_jsonl::<Entry>(&path).expect("missing").is_empty());
        append_jsonl(&path, &Entry { value: 1 }).expect("first");
        append_jsonl(&path, &Entry { value: 2 }).expect("second");
        assert_eq!(
            read_jsonl::<Entry>(&path).expect("read"),
            vec![Entry { value: 1 }, Entry { value: 2 }]
        );
    }

    #[test]
    fn write_json_is_atomic_and_defaults_on_missing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("nested").join("policy.json");
        #[derive(serde::Serialize, serde::Deserialize, Default, PartialEq, Debug)]
        struct Sample {
            value: u32,
        }
        assert_eq!(
            read_json::<Sample>(&path).expect("default"),
            Sample::default()
        );
        write_json(&path, &Sample { value: 7 }).expect("write");
        assert!(path.is_file());
        assert_eq!(
            read_json::<Sample>(&path).expect("read"),
            Sample { value: 7 }
        );
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn import_file_copies_into_imports_and_suffixes_collisions() {
        let project_dir = tempfile::tempdir().expect("project_dir");
        let outside = tempfile::tempdir().expect("source");
        let source = outside.path().join("sales.csv");
        std::fs::write(&source, "id,amount\n1,10\n").expect("source");

        let first = import_file(project_dir.path(), &source).expect("first import");
        assert_eq!(first, "imports/sales.csv");
        assert_eq!(
            std::fs::read_to_string(project_dir.path().join(&first)).expect("copy"),
            "id,amount\n1,10\n"
        );

        let second = import_file(project_dir.path(), &source).expect("second import");
        assert_eq!(second, "imports/sales-1.csv");
        assert!(project_dir.path().join(second).is_file());
    }

    #[test]
    fn list_project_files_keeps_data_extensions_sorted() {
        let project_dir = tempfile::tempdir().expect("project_dir");
        std::fs::create_dir_all(project_dir.path().join("nested")).expect("dir");
        std::fs::write(project_dir.path().join("b.csv"), "id\n1\n").expect("csv");
        std::fs::write(project_dir.path().join("nested").join("a.json"), "{}").expect("json");
        std::fs::write(project_dir.path().join("notes.txt"), "ignore").expect("txt");

        let files = list_project_files(project_dir.path()).expect("list");
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["b.csv", "nested/a.json"]);
        assert!(files.iter().all(|file| file.bytes > 0));
        assert!(files.iter().all(|file| !file.modified_at.is_empty()));
    }
}
