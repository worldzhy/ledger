use super::*;

#[test]
fn registers_reviewable_result_with_pending_counts() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    assert_eq!(record.status, AnalysisStatus::Succeeded);
    assert_eq!(record.row_count, Some(2));
    assert_eq!(record.result_ref.as_deref(), Some(RESULT_FILE));
    assert_eq!(record.evidence_ref.as_deref(), Some(EVIDENCE_FILE));
    assert!(record.result_hash.is_some());
    assert!(record.semantic_hash.is_some());
    assert_eq!(record.flow.script_hash.len(), 64);
    let counts = record.review_counts.expect("review counts");
    assert_eq!(counts.pending, 2);
    assert_eq!(counts.accepted + counts.rejected + counts.deferred, 0);

    // The status column is appended and initialized to pending.
    let schema =
        ledger_parquet_io::read_schema(&dir(project_dir, &record.analysis_id).join(RESULT_FILE))
            .expect("schema");
    assert!(schema
        .iter()
        .any(|column| column.name == REVIEW_STATUS_COLUMN));
    let (_, rows) =
        ledger_parquet_io::read_table(&dir(project_dir, &record.analysis_id).join(RESULT_FILE))
            .expect("rows");
    let status_index = schema
        .iter()
        .position(|column| column.name == REVIEW_STATUS_COLUMN)
        .expect("status column");
    assert!(rows.iter().all(|row| matches!(
        row[status_index].as_ref(),
        Some(ScalarValue::String(label)) if label == ReviewStatus::Pending.label()
    )));

    let listed = list(project_dir).expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].analysis_id, record.analysis_id);
    let loaded = load(project_dir, &record.analysis_id).expect("load");
    assert_eq!(loaded.result_ref, record.result_ref);

    // Artifacts are copied into the ledger-owned analysis directory.
    assert!(dir(project_dir, &record.analysis_id)
        .join(RESULT_FILE)
        .is_file());
}

#[test]
fn reviewable_result_requires_row_ids() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    // Same candidate rows, but no stable id column.
    write_parquet(&project_dir.join("outputs/result.parquet"));
    write_evidence(&project_dir.join("outputs/evidence.parquet"), &["r1", "r2"]);

    let record = register_from_run(
        project_dir,
        &analysis_spec(true),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register")
    .record;

    assert_eq!(record.status, AnalysisStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::InvalidRequest));
    assert!(record.result_ref.is_none());
    assert!(record.review_counts.is_none());
}

#[test]
fn reviewable_result_requires_evidence_file() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_reviewable_result(&project_dir.join("outputs/result.parquet"));

    let record = register_from_run(
        project_dir,
        &analysis_spec(true),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register")
    .record;

    assert_eq!(record.status, AnalysisStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::ResourceNotFound));
    assert!(record.result_ref.is_none());
}

#[test]
fn reviewable_result_requires_evidence_for_every_row() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_reviewable_result(&project_dir.join("outputs/result.parquet"));
    write_evidence(&project_dir.join("outputs/evidence.parquet"), &["r1"]);

    let record = register_from_run(
        project_dir,
        &analysis_spec(true),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register")
    .record;

    assert_eq!(record.status, AnalysisStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::ResourceNotFound));
}

#[test]
fn review_actions_update_status_counts_and_audit() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    let updated = set_review_status(
        project_dir,
        &record.analysis_id,
        &[String::from("r1")],
        ReviewStatus::Accepted,
        Some("同一邮箱重复"),
    )
    .expect("accept");
    let counts = updated.review_counts.expect("counts");
    assert_eq!(counts.accepted, 1);
    assert_eq!(counts.pending, 1);

    let deferred = set_review_status(
        project_dir,
        &record.analysis_id,
        &[String::from("r2")],
        ReviewStatus::Deferred,
        None,
    )
    .expect("defer");
    let counts = deferred.review_counts.expect("counts");
    assert_eq!(counts.accepted, 1);
    assert_eq!(counts.deferred, 1);
    assert_eq!(counts.pending, 0);

    // Audit lines are appended in order and are never rewritten.
    let entries = review_entries(project_dir, &record.analysis_id).expect("entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].row_id, "r1");
    assert_eq!(entries[0].action, ReviewStatus::Accepted);
    assert_eq!(entries[0].actor, REVIEW_ACTOR);
    assert_eq!(entries[0].result_ref, RESULT_FILE);
    assert_eq!(entries[0].note.as_deref(), Some("同一邮箱重复"));
    assert_eq!(entries[1].row_id, "r2");
    assert_eq!(entries[1].action, ReviewStatus::Deferred);

    // The manifest reflects the new counts, and the status column agrees.
    let reloaded = load(project_dir, &record.analysis_id).expect("reload");
    assert_eq!(reloaded.review_counts.expect("counts").accepted, 1);

    prepare_worker();
    let preview = preview(
        project_dir,
        &record.analysis_id,
        Some(ReviewStatus::Accepted),
        None,
    )
    .expect("preview");
    assert_eq!(preview.rows.len(), 1);
    assert_eq!(preview.rows[0][0], "r1");
}

#[test]
fn review_rejects_pending_and_unknown_rows() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    assert!(set_review_status(
        project_dir,
        &record.analysis_id,
        &[String::from("r1")],
        ReviewStatus::Pending,
        None,
    )
    .is_err());
    assert!(set_review_status(
        project_dir,
        &record.analysis_id,
        &[String::from("missing")],
        ReviewStatus::Rejected,
        None,
    )
    .is_err());
    assert!(set_review_status(
        project_dir,
        &record.analysis_id,
        &[],
        ReviewStatus::Rejected,
        None,
    )
    .is_err());
    // Failed actions leave the record untouched.
    let counts = load(project_dir, &record.analysis_id)
        .expect("reload")
        .review_counts
        .expect("counts");
    assert_eq!(counts.pending, 2);
    assert!(review_entries(project_dir, &record.analysis_id)
        .expect("entries")
        .is_empty());
}

#[test]
fn non_reviewable_results_reject_review_actions() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));
    let record = register_from_run(
        project_dir,
        &analysis_spec(false),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register")
    .record;

    assert!(record.review_counts.is_none());
    assert!(set_review_status(
        project_dir,
        &record.analysis_id,
        &[String::from("r1")],
        ReviewStatus::Accepted,
        None,
    )
    .is_err());
}

#[test]
fn non_reviewable_flow_has_no_review_counts() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));

    let record = register_from_run(
        project_dir,
        &analysis_spec(false),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register")
    .record;

    assert!(record.review_counts.is_none());
    assert_eq!(record.row_count, Some(2));
}
