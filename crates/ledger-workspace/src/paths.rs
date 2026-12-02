//! Workspace-relative path validation and resolution shared by tools and
//! host-side data reads.

use std::path::{Component, Path, PathBuf};

use crate::error::WorkspaceError;

pub fn validate_relative(raw: &str) -> Result<PathBuf, WorkspaceError> {
    validate_relative_with(raw, false)
}

/// Validates a project_dir-relative path.
///
/// `allow_ledger` exists for host-only previews of internal artifacts such as
/// diff results; tools never set it and `.git` stays blocked either way.
fn validate_relative_with(raw: &str, allow_ledger: bool) -> Result<PathBuf, WorkspaceError> {
    if raw.trim().is_empty() {
        return Err(WorkspaceError::InvalidRequest(String::from(
            "path must not be empty",
        )));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(WorkspaceError::InvalidRequest(format!(
            "{raw} 必须是工作区相对路径"
        )));
    }
    let mut first: Option<String> = None;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                if first.is_none() {
                    first = Some(part.to_string_lossy().to_string());
                }
            }
            _ => {
                return Err(WorkspaceError::InvalidRequest(format!(
                    "{raw} 不能包含 .、.. 或根前缀"
                )))
            }
        }
    }
    let blocked = match first.as_deref() {
        Some(".git") => true,
        Some(".ledger") => !allow_ledger,
        _ => false,
    };
    if blocked {
        return Err(WorkspaceError::Denied(format!(
            "{raw} 位于受保护目录，工具不可访问"
        )));
    }
    Ok(path.to_path_buf())
}

pub fn resolve_existing(root: &Path, raw: &str) -> Result<(PathBuf, String), WorkspaceError> {
    resolve_existing_with(root, raw, false)
}

/// Resolves a host-only preview target; `.ledger` artifacts are readable.
pub fn resolve_existing_internal(
    root: &Path,
    raw: &str,
) -> Result<(PathBuf, String), WorkspaceError> {
    resolve_existing_with(root, raw, true)
}

fn resolve_existing_with(
    root: &Path,
    raw: &str,
    allow_ledger: bool,
) -> Result<(PathBuf, String), WorkspaceError> {
    let relative = validate_relative_with(raw, allow_ledger)?;
    let root = root.canonicalize()?;
    let full = root.join(&relative);
    let canonical = full
        .canonicalize()
        .map_err(|_| WorkspaceError::InvalidRequest(format!("{raw} 不存在")))?;
    if !canonical.starts_with(&root) {
        return Err(WorkspaceError::Denied(format!("{raw} 越出工作区")));
    }
    if !canonical.is_file() {
        return Err(WorkspaceError::InvalidRequest(format!("{raw} 不是文件")));
    }
    Ok((canonical, relative.to_string_lossy().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_that_escape_or_touch_internal_directories() {
        for raw in [
            "../secret",
            "/etc/passwd",
            ".ledger/runs",
            ".git/config",
            "./a",
        ] {
            assert!(validate_relative(raw).is_err(), "{raw} should be rejected");
        }
        assert!(validate_relative("data/out.csv").is_ok());
    }
}
