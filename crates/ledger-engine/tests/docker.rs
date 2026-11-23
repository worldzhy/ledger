use ledger_core::RunRequest;
use ledger_engine::detect::probe;
use ledger_engine::execute::execute;
use ledger_engine::image::ensure_image;
use ledger_engine::selfcheck::run_self_check;

/// Full container chain. Requires a running Docker engine and network access
/// for the first image build.
///
/// Run with:
/// `cargo test -p ledger-engine --test docker -- --ignored --nocapture`
#[test]
#[ignore]
fn docker_end_to_end() {
    let candidate = probe(ledger_core::EngineKind::Docker);
    assert!(candidate.available, "docker is not available: {}", candidate.detail);

    let image = ensure_image(ledger_core::EngineKind::Docker).expect("image");
    let report = run_self_check(
        ledger_core::EngineKind::Docker,
        &candidate.version,
        ledger_engine::image::BASE_IMAGE,
        &image.digest,
    );
    assert!(report.passed, "self-check failed: {report:#?}");

    let workspace = tempfile::tempdir().expect("workspace");
    let request = RunRequest {
        workspace: workspace.path().to_string_lossy().to_string(),
        command: String::from("printf 'hello' > result.txt && printf 'done'"),
        network: ledger_core::NetworkPolicy::Disabled,
        limits: ledger_core::ResourceLimits::default(),
    };
    let record = execute(
        ledger_core::EngineKind::Docker,
        &candidate.version,
        ledger_engine::image::BASE_IMAGE,
        &image.digest,
        &request,
    )
    .expect("execute");

    assert_eq!(record.exit_code, Some(0), "stderr: {:?}", record.stderr.inline);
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
}
