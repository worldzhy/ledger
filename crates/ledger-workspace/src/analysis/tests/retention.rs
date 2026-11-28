use super::*;

#[test]
fn retention_keeps_analyses_still_referenced_as_inputs() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    for index in 0..(RETAINED_ANALYSES_PER_PROJECT + 2) {
        let id = format!("a{index:02}");
        let target = dir(project_dir, &id);
        fs::create_dir_all(&target).expect("dir");
        store::write_json(
            &target.join(MANIFEST_FILE),
            &stored_record(&id, &format!("2026-01-01T00:{index:02}:00Z"), Vec::new()),
        )
        .expect("write");
    }

    // The oldest record is an input of the newest one and must survive.
    let oldest = String::from("a00");
    let newest = format!("a{:02}", RETAINED_ANALYSES_PER_PROJECT + 1);
    let target = dir(project_dir, &newest);
    store::write_json(
        &target.join(MANIFEST_FILE),
        &stored_record(
            &newest,
            "2026-01-02T00:00:00Z",
            vec![AnalysisInput::AnalysisResult {
                analysis_id: oldest.clone(),
                semantic_hash: String::from("h"),
            }],
        ),
    )
    .expect("write");

    prune_analyses(project_dir).expect("prune");

    assert!(dir(project_dir, &oldest).join(MANIFEST_FILE).is_file());
    assert!(!dir(project_dir, "a01").join(MANIFEST_FILE).is_file());
}
