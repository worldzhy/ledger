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
        // The second statement tries to erase the ledger directory, which is
        // mounted read-only and must survive.
        command: String::from(
            "printf 'hello' > result.txt && rm -rf /workspace/.ledger; printf 'done'",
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
    assert!(workspace.path().join("result.txt").is_file());
    assert!(workspace
        .path()
        .join(".ledger")
        .join("runs")
        .join(&record.id)
        .join("run.json")
        .is_file());

    assert_eq!(record.mounts.len(), 2);
    let ledger_mount = record
        .mounts
        .iter()
        .find(|mount| mount.container_path == "/workspace/.ledger")
        .expect("ledger mount");
    assert!(ledger_mount.read_only);

    let snapshot = record.snapshot.clone().expect("snapshot");
    assert_eq!(snapshot.file_count, 0);
    assert!(std::path::Path::new(&snapshot.path).is_dir());

    ledger_agent_runtime::snapshot::restore(workspace.path(), &snapshot).expect("restore");
    assert!(!workspace.path().join("result.txt").exists());
    assert!(workspace
        .path()
        .join(".ledger")
        .join("runs")
        .join(&record.id)
        .join("run.json")
        .is_file());
}
