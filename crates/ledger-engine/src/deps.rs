use std::fs::{self, File, OpenOptions};
use std::io::copy;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use chrono::Utc;
use ledger_core::{
    DependencyInfo, DependencyKind, EngineKind, MountSpec, OutputStream, ResourceLimits,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use walkdir::WalkDir;

use crate::command::{self, tail};
use crate::container::{self, read_stream, Outcome};
use crate::error::{format_command, EngineError};
use crate::workspace;

/// Bump when the assembly logic changes; it participates in the cache key.
const INSTALLER_VERSION: &str = concat!("ledger-deps/", env!("CARGO_PKG_VERSION"));

/// Container path reserved for the prepared environment.
pub const DEPS_CONTAINER_ROOT: &str = "/opt/ledger/deps";

/// Interpreter baked into the base image; uv must never download its own.
const PYTHON: &str = "/usr/bin/python3";
const VENV: &str = "/opt/ledger/deps/venv";
const UV_CACHE_DIR: &str = "/tmp/uv-cache";
const DEFAULT_PACKAGE_INDEX: &str = "https://pypi.org/simple";
const PACKAGE_INDEX_ENV: &str = "LEDGER_PYPI_INDEX";
const MARKER_FILE: &str = "deps.json";
const DEPS_TIMEOUT: Duration = Duration::from_secs(900);

/// Upper bound for assembled environments. Cleanup removes the least recently
/// used entries, so a busy project does not evict its own cache.
const CACHE_LIMIT_BYTES: u64 = 10 * 1024 * 1024 * 1024;

/// Python manifest styles understood by the assembler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManifestKind {
    PyProject,
    Requirements,
}

impl ManifestKind {
    fn manifest_file(self) -> &'static str {
        match self {
            ManifestKind::PyProject => "pyproject.toml",
            ManifestKind::Requirements => "requirements.txt",
        }
    }

    fn lock_file(self) -> &'static str {
        match self {
            ManifestKind::PyProject => "uv.lock",
            ManifestKind::Requirements => "requirements.lock",
        }
    }
}

/// Marker written into a published cache entry.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheMarker {
    cache_key: String,
    lock_hash: String,
    platform: String,
    package_index: String,
    installed_at: String,
}

/// Makes sure the project dependencies exist in the cache (ADR-003).
///
/// Returns `None` when the workspace has no supported manifest. A cache miss
/// runs two short-lived containers: one to generate or refresh the lock file,
/// one to build the virtual environment inside a staging directory.
pub fn ensure(
    engine: EngineKind,
    image: &str,
    image_digest: &str,
    workspace_root: &Path,
    deps_root: &Path,
    run_directory: &Path,
    limits: ResourceLimits,
) -> Result<Option<DependencyInfo>, EngineError> {
    let Some(manifest) = detect_manifest(workspace_root)? else {
        return Ok(None);
    };

    fs::create_dir_all(deps_root)?;
    let started = Instant::now();

    let lock_path = workspace_root.join(manifest.lock_file());
    let lock_log = if lock_is_fresh(workspace_root, manifest) {
        None
    } else {
        Some(generate_lock(
            engine,
            image,
            workspace_root,
            run_directory,
            limits,
            manifest,
        )?)
    };
    let lock_hash = workspace::hash_file(&lock_path)?;

    let platform = image_platform(engine, image)?;
    let package_index = package_index();
    let key = cache_key(
        INSTALLER_VERSION,
        &lock_hash,
        image_digest,
        &platform,
        &package_index,
    );

    let mut install_log = None;
    let cache_hit = entry_is_ready(deps_root, &key);
    if cache_hit {
        // The marker mtime is the recency signal for eviction.
        touch_entry(deps_root, &key);
    } else {
        install_log = Some(install(
            engine,
            image,
            workspace_root,
            deps_root,
            run_directory,
            limits,
            manifest,
            &key,
            &platform,
            &package_index,
            &lock_hash,
        )?);
    }

    // Only a miss can grow the cache; cleanup is best effort and never fails
    // the run that triggered it.
    if !cache_hit {
        prune_cache(deps_root, CACHE_LIMIT_BYTES, &key);
    }

    Ok(Some(DependencyInfo {
        kind: DependencyKind::Python,
        manifest_path: manifest.manifest_file().to_string(),
        lock_path: manifest.lock_file().to_string(),
        lock_hash,
        platform,
        package_index,
        cache_key: key,
        cache_hit,
        duration_ms: started.elapsed().as_millis() as u64,
        lock_log,
        install_log,
    }))
}

/// Picks the manifest to trust: `pyproject.toml` with a `[project]` table
/// first, then `requirements.txt`.
fn detect_manifest(root: &Path) -> Result<Option<ManifestKind>, EngineError> {
    let pyproject = root.join(ManifestKind::PyProject.manifest_file());
    if pyproject.is_file() {
        let text = fs::read_to_string(&pyproject)?;
        if let Ok(value) = text.parse::<toml::Value>() {
            if value.get("project").is_some() {
                return Ok(Some(ManifestKind::PyProject));
            }
        }
    }

    if root
        .join(ManifestKind::Requirements.manifest_file())
        .is_file()
    {
        return Ok(Some(ManifestKind::Requirements));
    }
    Ok(None)
}

/// A lock is reusable only when it is at least as new as its manifest.
fn lock_is_fresh(root: &Path, manifest: ManifestKind) -> bool {
    let lock = fs::metadata(root.join(manifest.lock_file()));
    let source = fs::metadata(root.join(manifest.manifest_file()));
    match (
        lock.and_then(|meta| meta.modified()),
        source.and_then(|meta| meta.modified()),
    ) {
        (Ok(lock), Ok(source)) => lock >= source,
        _ => false,
    }
}

fn generate_lock(
    engine: EngineKind,
    image: &str,
    workspace_root: &Path,
    run_directory: &Path,
    limits: ResourceLimits,
    manifest: ManifestKind,
) -> Result<OutputStream, EngineError> {
    let log_path = run_directory.join("deps-lock.log");
    let command = match manifest {
        ManifestKind::PyProject => format!("uv lock --python {PYTHON}"),
        ManifestKind::Requirements => format!(
            "uv pip compile requirements.txt --generate-hashes --python {PYTHON} -o requirements.lock"
        ),
    };

    let source = run_directory.join("deps-source-lock");
    prepare_source(workspace_root, &source, manifest, false)?;
    let mounts = source_mounts(&source, false);
    let name = container_name("lock");
    let args = assembly_args(&name, image, limits, &mounts, &[], &command);
    let outcome = match run_stage(engine, &args, &name, &log_path) {
        Ok(outcome) => outcome,
        Err(error) => {
            let _ = fs::remove_dir_all(&source);
            return Err(error);
        }
    };
    if outcome.exit_code != Some(0) || outcome.timed_out {
        let _ = fs::remove_dir_all(&source);
        return Err(stage_error("dependency lock", &outcome, &log_path));
    }

    let generated = source.join(manifest.lock_file());
    if !generated.is_file() {
        let _ = fs::remove_dir_all(&source);
        return Err(EngineError::DependencyFailed(format!(
            "dependency lock did not produce `{}`; log: {}",
            generated.display(),
            log_path.display()
        )));
    }
    fs::copy(&generated, workspace_root.join(manifest.lock_file()))?;
    let _ = fs::remove_dir_all(&source);

    read_stream(&log_path)
}

#[allow(clippy::too_many_arguments)]
fn install(
    engine: EngineKind,
    image: &str,
    workspace_root: &Path,
    deps_root: &Path,
    run_directory: &Path,
    limits: ResourceLimits,
    manifest: ManifestKind,
    key: &str,
    platform: &str,
    package_index: &str,
    lock_hash: &str,
) -> Result<OutputStream, EngineError> {
    let staging = deps_root.join(format!(".staging-{}", short_id()));
    fs::create_dir_all(&staging)?;

    let log_path = run_directory.join("deps-install.log");
    let name = container_name("install");
    let command = match manifest {
        ManifestKind::PyProject => format!(
            "uv sync --frozen --no-install-project --project /workspace --python {PYTHON}"
        ),
        ManifestKind::Requirements => format!(
            "uv venv {VENV} --python {PYTHON} && uv pip sync requirements.lock --require-hashes --python {VENV}/bin/python"
        ),
    };

    let source = run_directory.join("deps-source-install");
    prepare_source(workspace_root, &source, manifest, true)?;
    let mut mounts = source_mounts(&source, true);
    mounts.push(MountSpec {
        host_path: staging.to_string_lossy().to_string(),
        container_path: String::from(DEPS_CONTAINER_ROOT),
        read_only: false,
    });

    let env = vec![
        ("UV_PYTHON_DOWNLOADS", String::from("never")),
        ("UV_CACHE_DIR", String::from(UV_CACHE_DIR)),
        ("UV_LINK_MODE", String::from("copy")),
        ("UV_PROJECT_ENVIRONMENT", String::from(VENV)),
        ("UV_DEFAULT_INDEX", package_index.to_string()),
        ("UV_INDEX_URL", package_index.to_string()),
    ];
    let args = assembly_args(&name, image, limits, &mounts, &env, &command);
    let outcome = run_stage(engine, &args, &name, &log_path);
    let _ = fs::remove_dir_all(&source);
    let outcome = outcome?;

    let published = staging.join("venv").join("bin").join("python");
    if outcome.exit_code != Some(0) || outcome.timed_out || !exists(&published) {
        let _ = fs::remove_dir_all(&staging);
        return Err(stage_error("dependency install", &outcome, &log_path));
    }

    let marker = CacheMarker {
        cache_key: key.to_string(),
        lock_hash: lock_hash.to_string(),
        platform: platform.to_string(),
        package_index: package_index.to_string(),
        installed_at: Utc::now().to_rfc3339(),
    };
    fs::write(
        staging.join(MARKER_FILE),
        serde_json::to_string_pretty(&marker)?,
    )?;

    let target = deps_root.join(key);
    if let Err(error) = fs::rename(&staging, &target) {
        let _ = fs::remove_dir_all(&staging);
        if !target.is_dir() {
            return Err(EngineError::Io(error));
        }
    }

    read_stream(&log_path)
}

/// Copies only the manifest (and optionally the lock) into an isolated
/// assembly directory.
///
/// The business workspace is never mounted while the assembly container has
/// network access (ADR-002).
fn prepare_source(
    workspace_root: &Path,
    source_dir: &Path,
    manifest: ManifestKind,
    include_lock: bool,
) -> Result<(), EngineError> {
    fs::create_dir_all(source_dir)?;
    fs::copy(
        workspace_root.join(manifest.manifest_file()),
        source_dir.join(manifest.manifest_file()),
    )?;

    let lock = workspace_root.join(manifest.lock_file());
    if include_lock && lock.is_file() {
        fs::copy(&lock, source_dir.join(manifest.lock_file()))?;
    }
    Ok(())
}

fn source_mounts(source_dir: &Path, read_only: bool) -> Vec<MountSpec> {
    vec![MountSpec {
        host_path: source_dir.to_string_lossy().to_string(),
        container_path: String::from("/workspace"),
        read_only,
    }]
}

fn assembly_args(
    name: &str,
    image: &str,
    limits: ResourceLimits,
    mounts: &[MountSpec],
    env: &[(&str, String)],
    command: &str,
) -> Vec<String> {
    let mut args = vec![
        String::from("run"),
        String::from("--rm"),
        String::from("--name"),
        name.to_string(),
        String::from("--cap-drop"),
        String::from("ALL"),
        String::from("--memory"),
        format!("{}m", limits.memory_bytes / (1024 * 1024)),
        String::from("--cpus"),
        format!("{}", limits.cpu_count),
    ];
    for mount in mounts {
        args.push(String::from("--volume"));
        args.push(format!(
            "{}:{}:{}",
            mount.host_path,
            mount.container_path,
            if mount.read_only { "ro" } else { "rw" }
        ));
    }
    args.push(String::from("--workdir"));
    args.push(String::from("/workspace"));
    for (key, value) in env {
        args.push(String::from("--env"));
        args.push(format!("{key}={value}"));
    }
    args.push(image.to_string());
    args.push(String::from("/bin/sh"));
    args.push(String::from("-lc"));
    args.push(command.to_string());
    args
}

fn run_stage(
    engine: EngineKind,
    args: &[String],
    name: &str,
    log_path: &Path,
) -> Result<Outcome, EngineError> {
    let stderr_path = log_path.with_extension("stderr");
    let outcome = container::run(engine, args, name, DEPS_TIMEOUT, log_path, &stderr_path)?;

    let mut log = OpenOptions::new().append(true).open(log_path)?;
    if let Ok(mut stderr) = File::open(&stderr_path) {
        copy(&mut stderr, &mut log)?;
    }
    let _ = fs::remove_file(&stderr_path);
    Ok(outcome)
}

fn stage_error(stage: &str, outcome: &Outcome, log_path: &Path) -> EngineError {
    let content = fs::read_to_string(log_path).unwrap_or_default();
    EngineError::DependencyFailed(format!(
        "{stage} failed (exit={:?}, timed_out={}); log: {}; tail:\n{}",
        outcome.exit_code,
        outcome.timed_out,
        log_path.display(),
        tail(&content, 2000)
    ))
}

fn image_platform(engine: EngineKind, image: &str) -> Result<String, EngineError> {
    let args: Vec<String> = [
        "image",
        "inspect",
        "--format",
        "{{.Os}}/{{.Architecture}}",
        image,
    ]
    .iter()
    .map(|value| value.to_string())
    .collect();
    let output = command::output(engine.binary(), &args)?;
    if !output.status.success() {
        return Err(EngineError::CommandFailed {
            command: format_command(engine.binary(), &args),
            detail: command::text(&output.stderr),
        });
    }
    Ok(command::text(&output.stdout))
}

fn package_index() -> String {
    std::env::var(PACKAGE_INDEX_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| String::from(DEFAULT_PACKAGE_INDEX))
}

/// `SHA-256(installerVersion + lockHash + imageDigest + platform + packageIndex)`.
fn cache_key(
    installer_version: &str,
    lock_hash: &str,
    image_digest: &str,
    platform: &str,
    package_index: &str,
) -> String {
    let mut hasher = Sha256::new();
    for field in [
        installer_version,
        lock_hash,
        image_digest,
        platform,
        package_index,
    ] {
        hasher.update(field.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

/// A cache entry counts as ready only with a matching marker and a venv.
fn entry_is_ready(deps_root: &Path, key: &str) -> bool {
    let entry = deps_root.join(key);
    let marker = match fs::read_to_string(entry.join(MARKER_FILE)) {
        Ok(text) => text,
        Err(_) => return false,
    };
    let marker: CacheMarker = match serde_json::from_str(&marker) {
        Ok(marker) => marker,
        Err(_) => return false,
    };
    marker.cache_key == key && exists(&entry.join("venv").join("bin").join("python"))
}

/// Records that an entry was used, so eviction prefers older ones.
fn touch_entry(deps_root: &Path, key: &str) {
    let marker = deps_root.join(key).join(MARKER_FILE);
    if let Ok(file) = OpenOptions::new().write(true).open(marker) {
        let _ = file.set_modified(SystemTime::now());
    }
}

struct CacheEntry {
    path: PathBuf,
    bytes: u64,
    used: SystemTime,
}

/// Drops least recently used entries until the cache fits `limit`.
///
/// `keep` is the entry the current run needs; it is never evicted even when it
/// alone exceeds the limit. Failures are ignored: cleanup must not fail a run.
fn prune_cache(deps_root: &Path, limit: u64, keep: &str) {
    let Ok(mut entries) = cache_entries(deps_root) else {
        return;
    };
    let mut total: u64 = entries.iter().map(|entry| entry.bytes).sum();
    if total <= limit {
        return;
    }

    entries.sort_by(|left, right| left.used.cmp(&right.used));
    for entry in entries {
        if total <= limit {
            break;
        }
        if entry
            .path
            .file_name()
            .is_some_and(|name| name.to_string_lossy() == keep)
        {
            continue;
        }
        if fs::remove_dir_all(&entry.path).is_ok() {
            total = total.saturating_sub(entry.bytes);
        }
    }
}

fn cache_entries(deps_root: &Path) -> std::io::Result<Vec<CacheEntry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(deps_root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        // In-flight staging directories are not published cache entries.
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        // The venv contains symlinks pointing at container paths; count only
        // regular files and never follow links.
        let bytes = WalkDir::new(&path)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|item| item.file_type().is_file())
            .filter_map(|item| item.metadata().ok())
            .map(|metadata| metadata.len())
            .sum();
        let used = fs::metadata(path.join(MARKER_FILE))
            .and_then(|metadata| metadata.modified())
            .or_else(|_| entry.metadata().and_then(|metadata| metadata.modified()))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        entries.push(CacheEntry { path, bytes, used });
    }
    Ok(entries)
}

/// Follows no symlinks: the venv interpreter points at a container path.
fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn container_name(stage: &str) -> String {
    format!("ledger-deps-{stage}-{}", short_id())
}

fn short_id() -> String {
    let suffix = Uuid::new_v4().simple().to_string();
    suffix[..8].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_with_requirements() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("workspace");
        fs::write(directory.path().join("requirements.txt"), "six==1.16.0\n")
            .expect("requirements");
        directory
    }

    #[test]
    fn pyproject_with_project_table_wins_over_requirements() {
        let directory = workspace_with_requirements();
        fs::write(
            directory.path().join("pyproject.toml"),
            "[project]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .expect("pyproject");

        assert_eq!(
            detect_manifest(directory.path()).expect("detect"),
            Some(ManifestKind::PyProject)
        );
    }

    #[test]
    fn pyproject_without_project_table_falls_back_to_requirements() {
        let directory = workspace_with_requirements();
        fs::write(
            directory.path().join("pyproject.toml"),
            "[tool.ruff]\nline-length = 100\n",
        )
        .expect("pyproject");

        assert_eq!(
            detect_manifest(directory.path()).expect("detect"),
            Some(ManifestKind::Requirements)
        );
    }

    #[test]
    fn no_manifest_skips_assembly() {
        let directory = tempfile::tempdir().expect("workspace");
        assert_eq!(detect_manifest(directory.path()).expect("detect"), None);
    }

    #[test]
    fn assembly_source_contains_only_manifests_and_lock() {
        let directory = workspace_with_requirements();
        fs::write(
            directory.path().join("customers.csv"),
            "id,name\n1,secret\n",
        )
        .expect("business data");
        fs::write(directory.path().join(".env"), "TOKEN=secret\n").expect("secrets");
        let source = tempfile::tempdir().expect("source");

        prepare_source(
            directory.path(),
            source.path(),
            ManifestKind::Requirements,
            true,
        )
        .expect("prepare");
        assert_eq!(entry_names(source.path()), vec!["requirements.txt"]);

        fs::write(directory.path().join("requirements.lock"), "six==1.16.0\n").expect("lock");
        prepare_source(
            directory.path(),
            source.path(),
            ManifestKind::Requirements,
            true,
        )
        .expect("prepare");
        assert_eq!(
            entry_names(source.path()),
            vec!["requirements.lock", "requirements.txt"]
        );

        let source_without_lock = tempfile::tempdir().expect("source");
        prepare_source(
            directory.path(),
            source_without_lock.path(),
            ManifestKind::Requirements,
            false,
        )
        .expect("prepare");
        assert_eq!(
            entry_names(source_without_lock.path()),
            vec!["requirements.txt"]
        );
    }

    fn entry_names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(directory)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .to_string()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn cache_key_reacts_to_every_field() {
        let base = cache_key(
            "v1",
            "lock",
            "sha256:a",
            "linux/arm64",
            "https://pypi.org/simple",
        );
        assert_eq!(base.len(), 64);

        for changed in [
            cache_key(
                "v2",
                "lock",
                "sha256:a",
                "linux/arm64",
                "https://pypi.org/simple",
            ),
            cache_key(
                "v1",
                "lock2",
                "sha256:a",
                "linux/arm64",
                "https://pypi.org/simple",
            ),
            cache_key(
                "v1",
                "lock",
                "sha256:b",
                "linux/arm64",
                "https://pypi.org/simple",
            ),
            cache_key(
                "v1",
                "lock",
                "sha256:a",
                "linux/amd64",
                "https://pypi.org/simple",
            ),
            cache_key(
                "v1",
                "lock",
                "sha256:a",
                "linux/arm64",
                "https://mirror/simple",
            ),
        ] {
            assert_ne!(base, changed);
        }
    }

    #[test]
    fn lock_is_stale_without_a_lock_file() {
        let directory = workspace_with_requirements();
        assert!(!lock_is_fresh(directory.path(), ManifestKind::Requirements));

        fs::write(directory.path().join("requirements.lock"), "six==1.16.0\n").expect("lock");
        assert!(lock_is_fresh(directory.path(), ManifestKind::Requirements));
    }

    #[test]
    fn cache_entry_requires_a_matching_marker_and_interpreter() {
        let deps = tempfile::tempdir().expect("deps");
        let key = "abc";
        assert!(!entry_is_ready(deps.path(), key));

        let entry = deps.path().join(key);
        fs::create_dir_all(entry.join("venv").join("bin")).expect("venv");
        fs::write(entry.join("venv").join("bin").join("python"), "").expect("python");
        fs::write(
            entry.join(MARKER_FILE),
            r#"{"cacheKey":"other","lockHash":"l","platform":"linux/arm64","packageIndex":"i","installedAt":""}"#,
        )
        .expect("marker");
        assert!(!entry_is_ready(deps.path(), key));

        fs::write(
            entry.join(MARKER_FILE),
            r#"{"cacheKey":"abc","lockHash":"l","platform":"linux/arm64","packageIndex":"i","installedAt":""}"#,
        )
        .expect("marker");
        assert!(entry_is_ready(deps.path(), key));

        fs::remove_file(entry.join("venv").join("bin").join("python")).expect("remove");
        assert!(!entry_is_ready(deps.path(), key));
    }

    fn write_entry(deps_root: &Path, key: &str, payload: usize, used: SystemTime) {
        let directory = deps_root.join(key);
        fs::create_dir_all(&directory).expect("entry");
        fs::write(directory.join(MARKER_FILE), "{}").expect("marker");
        fs::write(directory.join("payload.bin"), vec![0u8; payload]).expect("payload");
        OpenOptions::new()
            .write(true)
            .open(directory.join(MARKER_FILE))
            .expect("marker")
            .set_modified(used)
            .expect("mtime");
    }

    #[test]
    fn prune_evicts_least_recently_used_entries() {
        let deps = tempfile::tempdir().expect("deps");
        let now = SystemTime::now();
        write_entry(deps.path(), "old", 60, now - Duration::from_secs(300));
        write_entry(deps.path(), "mid", 60, now - Duration::from_secs(200));
        write_entry(deps.path(), "new", 60, now - Duration::from_secs(100));

        prune_cache(deps.path(), 130, "new");

        assert!(!deps.path().join("old").exists());
        assert!(deps.path().join("mid").exists());
        assert!(deps.path().join("new").exists());
    }

    #[test]
    fn prune_keeps_the_entry_in_use_and_skips_staging() {
        let deps = tempfile::tempdir().expect("deps");
        let now = SystemTime::now();
        write_entry(deps.path(), "current", 200, now);
        write_entry(deps.path(), "other", 200, now - Duration::from_secs(60));
        fs::create_dir_all(deps.path().join(".staging-inflight")).expect("staging");

        prune_cache(deps.path(), 100, "current");

        assert!(deps.path().join("current").exists());
        assert!(!deps.path().join("other").exists());
        assert!(deps.path().join(".staging-inflight").is_dir());
    }
}
