use std::path::{Component, Path, PathBuf};

/// Per-project metadata directory. Single source for the settings, workspace
/// and catalog layers.
pub const LEDGER_DIR: &str = ".ledger";

pub fn ledger_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(LEDGER_DIR)
}

#[derive(Debug, thiserror::Error)]
pub enum ProjectPathError {
    #[error("absolute paths are not allowed")]
    Absolute,
    #[error("path `{0}` escapes the project_dir")]
    Escape(String),
    #[error("path must point to a file")]
    Empty,
}

/// Joins a project-relative path without allowing it to leave `root`.
/// Parent components are rejected rather than normalized so containment does
/// not depend on the process cwd or on whether the target already exists.
pub fn resolve_within(root: &Path, relative: &str) -> Result<PathBuf, ProjectPathError> {
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(ProjectPathError::Absolute);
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
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ProjectPathError::Escape(relative.to_string()));
            }
        }
    }
    if components == 0 {
        return Err(ProjectPathError::Empty);
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_direct_and_nested_parent_traversal() {
        let root = Path::new("/tmp/project");
        assert_eq!(
            resolve_within(root, "data/input.csv").expect("valid path"),
            root.join("data/input.csv")
        );
        for relative in ["../outside", "a/../../outside", "/etc/passwd", "."] {
            assert!(
                resolve_within(root, relative).is_err(),
                "{relative} must be rejected"
            );
        }
    }
}
