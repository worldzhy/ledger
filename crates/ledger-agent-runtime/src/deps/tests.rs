use super::*;

fn workspace_with_requirements() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("workspace");
    fs::write(directory.path().join("requirements.txt"), "six==1.16.0\n").expect("requirements");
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
fn every_assembly_container_is_labeled_for_reclaim() {
    let args = assembly_args(
        "ledger-deps-lock-x",
        "img:tag",
        ResourceLimits::default(),
        &[],
        &[],
        "true",
    );
    assert!(args
        .join(" ")
        .contains(&format!("--label {}", crate::reclaim::owner_label())));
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
