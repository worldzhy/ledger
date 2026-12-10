//! Guards the example01 dedupe example (use case 1).
//!
//! The example flow is the production path and runs inside the container with
//! pyarrow. This test exercises the dependency-free `--check` mode, which uses
//! the same normalization and classification code.

use std::path::PathBuf;
use std::process::Command;

fn example_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/example01")
}

#[test]
fn solidcore_example_classifies_shared_emails() {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("python3 is unavailable; skipping the example check");
        return;
    }

    let output = Command::new("python3")
        .current_dir(example_root())
        .args([
            "scripts/resolve_accounts.py",
            "--check",
            "--imports",
            "imports",
        ])
        .output()
        .expect("run the example");
    assert!(
        output.status.success(),
        "example failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let summary: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("summary is JSON");
    assert_eq!(summary["accounts"], 12);
    assert_eq!(summary["groups"], 6);
    assert_eq!(summary["samePersonAccounts"], 4);
    assert_eq!(summary["sharedEmailAccounts"], 5);
    assert_eq!(summary["undeterminedAccounts"], 2);
    assert_eq!(summary["singleAccounts"], 1);

    assert_eq!(
        summary["classifications"]["billing_accounts:1"],
        "same_person"
    );
    assert_eq!(
        summary["classifications"]["booking_accounts:9"],
        "same_person"
    );
    assert_eq!(
        summary["classifications"]["booking_accounts:12"],
        "undetermined"
    );
    assert_eq!(
        summary["groups_detail"]["office@example.com"],
        "shared_email"
    );
    assert_eq!(
        summary["groups_detail"]["family@example.com"],
        "shared_email"
    );
}
