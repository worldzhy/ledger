use ledger_agent_runtime::deps;
use ledger_agent_runtime::detect::probe;
use ledger_agent_runtime::execute::execute;
use ledger_agent_runtime::image::ensure_image;
use ledger_types::{EngineKind, NetworkPolicy, ResourceLimits, RunRecord, RunRequest};

/// Python dependency assembly across two runs. Requires a running Docker
/// engine and network access for the first install.
///
/// Run with:
/// `cargo test -p ledger-agent-runtime --test deps_docker -- --ignored --nocapture`
#[test]
#[ignore]
fn python_dependency_install_is_cached_between_runs() {
    let candidate = probe(EngineKind::Docker);
    assert!(
        candidate.available,
        "docker is not available: {}",
        candidate.detail
    );
    let image = ensure_image(EngineKind::Docker).expect("image");

    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(workspace.path().join("requirements.txt"), "six==1.16.0\n")
        .expect("requirements");
    let deps_root = tempfile::tempdir().expect("deps");

    let first = run(
        &candidate.version,
        &image.digest,
        workspace.path(),
        deps_root.path(),
    );

    let info = first.dependencies.clone().expect("dependencies");
    assert_eq!(info.manifest_path, "requirements.txt");
    assert_eq!(info.lock_path, "requirements.lock");
    assert!(!info.cache_hit, "first run must assemble");
    assert!(info.lock_log.is_some(), "lock was generated");
    assert!(info.install_log.is_some(), "first run must install");
    assert_eq!(info.lock_hash.len(), 64);
    assert_eq!(
        first.dependency_lock_hash.as_deref(),
        Some(info.lock_hash.as_str())
    );
    assert!(workspace.path().join("requirements.lock").is_file());

    assert_eq!(
        first.exit_code,
        Some(0),
        "stderr: {:?}",
        first.stderr.inline
    );
    assert!(first
        .stdout
        .inline
        .as_deref()
        .unwrap_or_default()
        .contains("1.16.0"));
    assert!(deps_root.path().join(&info.cache_key).is_dir());

    let mount = first
        .mounts
        .iter()
        .find(|mount| mount.container_path == deps::DEPS_CONTAINER_ROOT)
        .expect("deps mount");
    assert!(mount.read_only);

    // The second run needs no network: the cache entry is complete.
    let second = run(
        &candidate.version,
        &image.digest,
        workspace.path(),
        deps_root.path(),
    );
    let cached = second.dependencies.clone().expect("dependencies");
    assert!(cached.cache_hit, "second run must hit the cache");
    assert_eq!(cached.cache_key, info.cache_key);
    assert_eq!(cached.lock_hash, info.lock_hash);
    assert!(cached.lock_log.is_none());
    assert!(cached.install_log.is_none());
    assert_eq!(
        second.exit_code,
        Some(0),
        "stderr: {:?}",
        second.stderr.inline
    );
    assert!(second
        .stdout
        .inline
        .as_deref()
        .unwrap_or_default()
        .contains("1.16.0"));
}

fn run(
    engine_version: &str,
    image_digest: &str,
    workspace: &std::path::Path,
    deps_root: &std::path::Path,
) -> RunRecord {
    let request = RunRequest {
        project_dir: workspace.to_string_lossy().to_string(),
        command: String::from("python3 -c \"import six; print(six.__version__)\""),
        network: NetworkPolicy::Disabled,
        limits: ResourceLimits::default(),
        task_id: None,
        run_id: None,
    };
    execute(
        EngineKind::Docker,
        engine_version,
        ledger_agent_runtime::image::BASE_IMAGE,
        image_digest,
        deps_root,
        &request,
    )
    .expect("execute")
}

/// The `pyproject.toml` path uses `uv lock` plus `uv sync --frozen` against a
/// read-only assembly source.
///
/// Run with:
/// `cargo test -p ledger-agent-runtime --test deps_docker -- --ignored --nocapture`
#[test]
#[ignore]
fn pyproject_dependency_install_uses_uv_lock() {
    let candidate = probe(EngineKind::Docker);
    assert!(
        candidate.available,
        "docker is not available: {}",
        candidate.detail
    );
    let image = ensure_image(EngineKind::Docker).expect("image");

    let workspace = tempfile::tempdir().expect("workspace");
    std::fs::write(
        workspace.path().join("pyproject.toml"),
        "[project]\nname = \"demo\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\ndependencies = [\"six==1.16.0\"]\n",
    )
    .expect("pyproject");
    let deps_root = tempfile::tempdir().expect("deps");

    let first = run(
        &candidate.version,
        &image.digest,
        workspace.path(),
        deps_root.path(),
    );
    let info = first.dependencies.clone().expect("dependencies");
    assert_eq!(info.manifest_path, "pyproject.toml");
    assert_eq!(info.lock_path, "uv.lock");
    assert!(!info.cache_hit);
    assert!(workspace.path().join("uv.lock").is_file());
    assert_eq!(
        first.exit_code,
        Some(0),
        "stderr: {:?}",
        first.stderr.inline
    );
    assert!(first
        .stdout
        .inline
        .as_deref()
        .unwrap_or_default()
        .contains("1.16.0"));

    let second = run(
        &candidate.version,
        &image.digest,
        workspace.path(),
        deps_root.path(),
    );
    let cached = second.dependencies.expect("dependencies");
    assert!(cached.cache_hit);
    assert!(cached.install_log.is_none());
    assert_eq!(
        second.exit_code,
        Some(0),
        "stderr: {:?}",
        second.stderr.inline
    );
}
