//! Write-target validation (implementation spec §5.3).
//!
//! The host writes only the staging directory and result path a request names.
//! Directories must be absolute, and generated file names must stay inside
//! them: a prefix carrying a path separator, `..` or another escaping byte is
//! rejected before anything is created.

use std::path::{Component, Path, PathBuf};

use ledger_connector_protocol::{ConnectorError, ErrorCode};

/// Absolute staging directory a request allows the host to write into.
pub fn staging_dir(value: &str) -> Result<PathBuf, ConnectorError> {
    let path = Path::new(value);
    if value.is_empty() || !path.is_absolute() {
        return Err(invalid("staging directory must be an absolute path"));
    }
    if has_parent_segment(path) {
        return Err(invalid("staging directory must not contain `..`"));
    }
    Ok(path.to_path_buf())
}

/// Absolute file a `query` request allows the host to write.
pub fn result_file(value: &str) -> Result<PathBuf, ConnectorError> {
    let path = Path::new(value);
    if value.is_empty() || !path.is_absolute() || path.file_name().is_none() {
        return Err(invalid("result path must be an absolute file path"));
    }
    if has_parent_segment(path) {
        return Err(invalid("result path must not contain `..`"));
    }
    if path.is_dir() {
        return Err(invalid("result path names a directory"));
    }
    Ok(path.to_path_buf())
}

/// File inside `directory` named `<prefix>-NNNN.parquet`.
///
/// Ordinals start at 1 and stop at 9999 so the control plane can name a shard
/// without listing the directory. The prefix is control-plane input, so it is
/// checked against escaping bytes instead of being trusted.
pub fn part_file(directory: &Path, prefix: &str, ordinal: u32) -> Result<PathBuf, ConnectorError> {
    if !(1..=9999).contains(&ordinal) {
        return Err(invalid("part ordinal must be between 1 and 9999"));
    }
    if prefix.is_empty() || prefix == "." || prefix == ".." {
        return Err(invalid("file prefix must not be empty or a dot segment"));
    }
    if !prefix
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return Err(invalid(
            "file prefix may only contain ASCII letters, digits, `.`, `-` and `_`",
        ));
    }
    Ok(directory.join(format!("{prefix}-{ordinal:04}.parquet")))
}

fn has_parent_segment(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_absolute_directories_without_parent_segments_are_accepted() {
        assert!(staging_dir("/tmp/work/.ledger/extractions/_staging/x").is_ok());
        assert_eq!(
            staging_dir("relative/dir").expect_err("relative").code,
            ErrorCode::InvalidRequest
        );
        assert_eq!(
            staging_dir("/tmp/work/../escape").expect_err("escape").code,
            ErrorCode::InvalidRequest
        );
        assert!(staging_dir("").is_err());
    }

    #[test]
    fn prefixes_cannot_leave_the_staging_directory() {
        let directory = Path::new("/tmp/staging");
        assert_eq!(
            part_file(directory, "part", 1).expect("file"),
            Path::new("/tmp/staging/part-0001.parquet")
        );
        assert_eq!(
            part_file(directory, "part", 9999).expect("file"),
            Path::new("/tmp/staging/part-9999.parquet")
        );
        for ordinal in [0, 10_000] {
            assert!(
                part_file(directory, "part", ordinal).is_err(),
                "ordinal `{ordinal}` must be rejected"
            );
        }
        for prefix in ["../escape", "a/b", "..", ".", "", "a\\b", "a b"] {
            assert!(
                part_file(directory, prefix, 1).is_err(),
                "prefix `{prefix}` must be rejected"
            );
        }
    }

    #[test]
    fn result_paths_must_name_an_absolute_file() {
        assert_eq!(
            result_file("/tmp/result.parquet").expect("file"),
            Path::new("/tmp/result.parquet")
        );
        assert!(result_file("result.parquet").is_err());
        assert!(result_file("/tmp").is_err());
        assert!(result_file("/tmp/../etc").is_err());
    }
}
