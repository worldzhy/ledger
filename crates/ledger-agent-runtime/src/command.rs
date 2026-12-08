use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::{Command, Output};

use ledger_types::EngineKind;

/// Resolves a container engine for desktop processes whose PATH omits the
/// standard package-manager locations. An explicit PATH entry always wins.
pub fn resolve_engine_program(engine: EngineKind) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    find_engine_program(
        engine,
        engine_search_paths(engine, std::env::var_os("PATH"), home),
    )
}

/// Builds a container engine command using the same resolution everywhere.
pub fn engine_command(engine: EngineKind) -> Command {
    Command::new(resolve_engine_program(engine))
}

fn find_engine_program(engine: EngineKind, paths: Vec<PathBuf>) -> PathBuf {
    paths
        .into_iter()
        .map(|directory| directory.join(engine.binary()))
        .find(|candidate| is_executable(candidate))
        .unwrap_or_else(|| PathBuf::from(engine.binary()))
}

fn engine_search_paths(
    engine: EngineKind,
    path: Option<OsString>,
    home: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = path
        .as_ref()
        .map(|value| std::env::split_paths(value).collect())
        .unwrap_or_default();
    #[cfg(target_os = "macos")]
    {
        paths.push(PathBuf::from("/usr/local/bin"));
        paths.push(PathBuf::from("/opt/homebrew/bin"));
        if let Some(home) = home {
            paths.push(home.join(".local/bin"));
            if engine == EngineKind::Docker {
                paths.push(home.join(".docker/bin"));
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (engine, home);
    }
    paths
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.is_file()
}

/// Runs a host command and collects its output.
pub fn output(binary: impl AsRef<OsStr>, args: &[String]) -> std::io::Result<Output> {
    Command::new(binary).args(args).output()
}

/// Decodes a captured byte stream and trims surrounding whitespace.
pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

/// Keeps the last `max_chars` characters of a string.
pub fn tail(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    text.chars().skip(count - max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn engine_resolution_searches_beyond_a_minimal_desktop_path() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("temporary engine directory");
        let executable = directory.path().join("docker");
        std::fs::write(&executable, "#!/bin/sh\n").expect("write engine fixture");
        let mut permissions = std::fs::metadata(&executable)
            .expect("engine metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&executable, permissions).expect("make engine executable");

        let resolved = find_engine_program(
            EngineKind::Docker,
            vec![
                PathBuf::from("/path/without/docker"),
                directory.path().to_path_buf(),
            ],
        );
        assert_eq!(resolved, executable);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_fallbacks_include_docker_desktop_and_homebrew_locations() {
        let paths = engine_search_paths(
            EngineKind::Docker,
            Some(OsString::from("/usr/bin:/bin:/usr/sbin:/sbin")),
            Some(PathBuf::from("/Users/example")),
        );
        assert_eq!(paths[0], PathBuf::from("/usr/bin"));
        assert!(paths.contains(&PathBuf::from("/usr/local/bin")));
        assert!(paths.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(paths.contains(&PathBuf::from("/Users/example/.docker/bin")));
    }
}
