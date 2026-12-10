use ledger_agent_runtime::detect::probe;
use ledger_agent_runtime::execute::execute;
use ledger_agent_runtime::image::ensure_image;
use ledger_agent_runtime::selfcheck::run_self_check;
use ledger_types::RunRequest;

/// Full container chain. Requires a running Docker engine and network access
/// for the first image build.
///
/// Run with:
/// `cargo test -p ledger-agent-runtime --test docker -- --ignored --nocapture`
#[test]
#[ignore]
fn docker_end_to_end() {
    let candidate = probe(ledger_types::EngineKind::Docker);
    assert!(
        candidate.available,
        "docker is not available: {}",
        candidate.detail
    );

    let image = ensure_image(ledger_types::EngineKind::Docker).expect("image");
    let report = run_self_check(
        ledger_types::EngineKind::Docker,
        &candidate.version,
        ledger_agent_runtime::image::BASE_IMAGE,
        &image.digest,
    );
    assert!(report.passed, "self-check failed: {report:#?}");

    let workspace = tempfile::tempdir().expect("workspace");
    let deps = tempfile::tempdir().expect("deps");
    let request = RunRequest {
        project_dir: workspace.path().to_string_lossy().to_string(),
        // Only the Generated staging workdir is writable; writes to the project
        // root and the surrounding .ledger mount must fail.
        command: String::from(
            "set -e; printf 'hello' > result.txt; ! printf 'root' > /workspace/forbidden.txt; ! printf 'ledger' > /workspace/.ledger/forbidden.txt; printf 'done'",
        ),
        network: ledger_types::NetworkPolicy::Disabled,
        limits: ledger_types::ResourceLimits::default(),
        task_id: None,
        run_id: None,
    };
    let record = execute(
        ledger_types::EngineKind::Docker,
        &candidate.version,
        ledger_agent_runtime::image::BASE_IMAGE,
        &image.digest,
        deps.path(),
        &request,
    )
    .expect("execute");

    assert_eq!(
        record.exit_code,
        Some(0),
        "stderr: {:?}",
        record.stderr.inline
    );
    assert_eq!(record.artifacts.len(), 1);
    assert_eq!(record.artifacts[0].path, "result.txt");
    assert!(!workspace.path().join("result.txt").exists());
    assert!(!workspace.path().join("forbidden.txt").exists());
    assert!(!workspace.path().join(".ledger/forbidden.txt").exists());
    assert!(!workspace
        .path()
        .join(".ledger/generated/tmp")
        .join(&record.id)
        .exists());
    assert!(workspace.path().join(".ledger/ledger.db").is_file());
    assert!(!workspace
        .path()
        .join(".ledger")
        .join("runs")
        .join(&record.id)
        .join("run.json")
        .exists());

    assert_eq!(record.mounts.len(), 3);
    let root_mount = record
        .mounts
        .iter()
        .find(|mount| mount.container_path == "/workspace")
        .expect("root mount");
    assert!(root_mount.read_only);
    let ledger_mount = record
        .mounts
        .iter()
        .find(|mount| mount.container_path == "/workspace/.ledger")
        .expect("ledger mount");
    assert!(ledger_mount.read_only);
    let generated_mount = record
        .mounts
        .iter()
        .find(|mount| mount.container_path.ends_with(&record.id))
        .expect("Generated staging mount");
    assert!(!generated_mount.read_only);
    assert_eq!(record.working_directory, generated_mount.container_path);

    let content_root = workspace.path().to_path_buf();
    let content_hash = record.artifacts[0].content_hash.clone();
    let generated_path = ledger_db::run_sync(workspace.path(), move |pool| {
        Box::pin(async move {
            let store = ledger_db::ContentStore::new(&content_root, pool).await?;
            store.generated_path("result.txt", &content_hash).await
        })
    })
    .expect("resolve committed Generated version");
    assert_eq!(
        std::fs::read_to_string(generated_path).expect("content"),
        "hello"
    );

    let snapshot = record.snapshot.clone().expect("snapshot");
    assert_eq!(snapshot.file_count, 0);
    assert!(std::path::Path::new(&snapshot.path).is_dir());

    let snapshot_id = snapshot.id.clone();
    let snapshot_files = ledger_db::run_sync(workspace.path(), move |pool| {
        Box::pin(async move { ledger_db::list_run_snapshot_files(&pool, &snapshot_id).await })
    })
    .expect("snapshot manifest");
    ledger_agent_runtime::snapshot::restore(workspace.path(), &snapshot, &snapshot_files)
        .expect("restore");
    assert!(!workspace.path().join("result.txt").exists());
    assert!(workspace.path().join(".ledger/ledger.db").is_file());
    assert!(!workspace
        .path()
        .join(".ledger")
        .join("runs")
        .join(&record.id)
        .join("run.json")
        .exists());
}

/// Orphan reclaim: a container whose process was killed must be removable
/// knowing only its owner label.
///
/// Run with:
/// `cargo test -p ledger-agent-runtime --test docker -- --ignored --exact docker_reclaim_removes_labeled_containers`
#[test]
#[ignore]
fn docker_reclaim_removes_labeled_containers() {
    use std::process::Command;

    use ledger_agent_runtime::reclaim::{owner_label, reclaim_orphans};
    use ledger_types::EngineKind;

    let candidate = probe(EngineKind::Docker);
    assert!(
        candidate.available,
        "docker is not available: {}",
        candidate.detail
    );
    let _image = ensure_image(EngineKind::Docker).expect("image");

    // Stand-in for the container a killed process leaves behind: detached, so
    // it survives the command that started it and `--rm` cannot fire.
    let name = format!(
        "ledger-reclaim-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis()
    );
    let started = Command::new(EngineKind::Docker.binary())
        .args([
            "run",
            "--detach",
            "--rm",
            "--name",
            &name,
            "--label",
            &owner_label(),
            ledger_agent_runtime::image::BASE_IMAGE,
            "sleep",
            "60",
        ])
        .output()
        .expect("start container");
    assert!(
        started.status.success(),
        "could not start container: {}",
        String::from_utf8_lossy(&started.stderr)
    );

    let removed = reclaim_orphans(EngineKind::Docker).expect("reclaim");
    assert!(!removed.is_empty(), "reclaim removed nothing");

    let remaining = Command::new(EngineKind::Docker.binary())
        .args([
            "ps",
            "--all",
            "--quiet",
            "--filter",
            &format!("name={name}"),
        ])
        .output()
        .expect("list containers");
    assert!(
        String::from_utf8_lossy(&remaining.stdout).trim().is_empty(),
        "container {name} survived reclaim"
    );
}
