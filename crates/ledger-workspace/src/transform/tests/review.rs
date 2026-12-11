use super::*;

#[test]
fn registers_reviewable_result_with_pending_counts() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    assert_eq!(record.status, TransformStatus::Succeeded);
    assert_eq!(record.row_count, Some(2));
    assert!(record.result_hash.is_some());
    assert!(record.evidence_hash.is_some());
    assert!(record.semantic_hash.is_some());
    assert_eq!(record.script_hash.len(), 64);
    let counts = record.review_counts.expect("review counts");
    assert_eq!(counts.review_pending, 2);
    assert_eq!(
        counts.accepted + counts.rejected + counts.resolution_pending + counts.resolved,
        0
    );

    // The status column is appended and initialized to pending.
    let result_path =
        ledger_parquet_catalog::resolve_transform_result(project_dir, &record.transform_id)
            .expect("result path");
    let schema = ledger_parquet_io::read_schema(&result_path).expect("schema");
    assert!(schema
        .iter()
        .any(|column| column.name == REVIEW_STATUS_COLUMN));
    assert!(schema
        .iter()
        .any(|column| column.name == DETERMINATION_COLUMN));
    let (_, rows) = ledger_parquet_io::read_table(&result_path).expect("rows");
    let status_index = schema
        .iter()
        .position(|column| column.name == REVIEW_STATUS_COLUMN)
        .expect("status column");
    assert!(rows.iter().all(|row| matches!(
        row[status_index].as_ref(),
        Some(ScalarValue::String(label)) if label == "pending"
    )));

    let listed = list(project_dir).expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].transform_id, record.transform_id);
    assert_eq!(record.reviewable_columns, ["email"]);
    let loaded = load(project_dir, &record.transform_id).expect("load");
    assert_eq!(loaded.result_hash, record.result_hash);
    assert_eq!(loaded.reviewable_columns, ["email"]);

    assert!(result_path.is_file());
    assert!(!project_dir
        .join(".ledger/transforms")
        .join(&record.transform_id)
        .exists());
}

#[test]
fn registration_rejects_a_reviewable_column_missing_from_the_result() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let result = project_dir.join("outputs/result.parquet");
    let evidence = project_dir.join("outputs/evidence.parquet");
    write_reviewable_result(&result);
    write_evidence(&evidence, &["r1", "r2"]);
    seed_declared_run(project_dir, "run-1");

    let attempt = register_transform(
        project_dir,
        RegisterTransform {
            node_id: "transform-1",
            task_run_id: "run-1",
            result_path: &result,
            evidence_path: Some(&evidence),
            implementation: "SELECT 1",
            inputs: Vec::new(),
            requires_review: true,
            reviewable_columns: vec![String::from("missing")],
            retry_of: None,
            started_at: "2026-01-01T00:00:00Z",
            finished_at: "2026-01-01T00:00:01Z",
        },
    )
    .expect("registration returns a failed attempt");

    assert_eq!(attempt.record.status, TransformStatus::Failed);
    assert_eq!(attempt.record.error_code, Some(ErrorCode::InvalidRequest));
    assert!(attempt.record.result_hash.is_none());
    assert!(attempt
        .message
        .as_deref()
        .unwrap_or_default()
        .contains("does not exist"));
}

#[test]
fn reviewable_result_without_row_ids_gets_derived_ids() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let result = project_dir.join("outputs/result.parquet");
    let evidence = project_dir.join("outputs/evidence.parquet");
    write_parquet(&result);
    write_positional_evidence(&evidence, &["domain match", "domain match"]);

    let record =
        register_output(project_dir, Some(result), Some(evidence), Vec::new(), true).record;

    assert_eq!(record.status, TransformStatus::Succeeded);
    assert_eq!(record.row_count, Some(2));
    let result_path =
        ledger_parquet_catalog::resolve_transform_result(project_dir, &record.transform_id)
            .expect("result path");
    let schema = ledger_parquet_io::read_schema(&result_path).expect("schema");
    assert!(schema
        .iter()
        .any(|column| column.name == REVIEW_ROW_ID_COLUMN));
    assert_eq!(record.review_counts.expect("counts").review_pending, 2);
}

#[test]
fn reviewable_result_requires_evidence_file() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let result = project_dir.join("outputs/result.parquet");
    write_reviewable_result(&result);

    let record = register_output(project_dir, Some(result), None, Vec::new(), true).record;

    assert_eq!(record.status, TransformStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::ResourceNotFound));
    assert!(record.result_hash.is_none());
}

#[test]
fn reviewable_result_requires_evidence_for_every_row() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let result = project_dir.join("outputs/result.parquet");
    let evidence = project_dir.join("outputs/evidence.parquet");
    write_reviewable_result(&result);
    write_evidence(&evidence, &["r1"]);

    let record =
        register_output(project_dir, Some(result), Some(evidence), Vec::new(), true).record;

    assert_eq!(record.status, TransformStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::ResourceNotFound));
}

#[test]
fn review_actions_update_counts_and_audit() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    let updated = apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Review(ReviewAction::Accept),
        Some("duplicate email"),
    )
    .expect("accept");
    assert_eq!(updated.result_hash, record.result_hash);
    assert_eq!(updated.evidence_hash, record.evidence_hash);
    let counts = updated.review_counts.expect("counts");
    assert_eq!(counts.accepted, 1);
    assert_eq!(counts.review_pending, 1);

    let rejected = apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r2")],
        EntryAction::Review(ReviewAction::Reject),
        None,
    )
    .expect("reject");
    let counts = rejected.review_counts.expect("counts");
    assert_eq!(counts.accepted, 1);
    assert_eq!(counts.rejected, 1);
    assert_eq!(counts.review_pending, 0);

    // Audit lines are appended in order and are never rewritten.
    let entries = review_entries(project_dir, &record.transform_id).expect("entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].row_id, "r1");
    assert_eq!(entries[0].action, EntryAction::Review(ReviewAction::Accept));
    assert_eq!(entries[0].actor, REVIEW_ACTOR);
    assert_eq!(entries[0].result_hash, record.result_hash.clone().unwrap());
    assert_eq!(entries[0].sequence, 0);
    assert_eq!(entries[1].sequence, 1);
    assert_eq!(entries[0].note.as_deref(), Some("duplicate email"));
    assert_eq!(entries[1].row_id, "r2");
    assert_eq!(entries[1].action, EntryAction::Review(ReviewAction::Reject));

    let reloaded = load(project_dir, &record.transform_id).expect("reload");
    assert_eq!(reloaded.review_counts.expect("counts").accepted, 1);
}

#[test]
fn review_rejects_unknown_rows_and_empty_selection() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    assert!(apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("missing")],
        EntryAction::Review(ReviewAction::Reject),
        None,
    )
    .is_err());
    assert!(apply_entry_action(
        project_dir,
        &record.transform_id,
        &[],
        EntryAction::Review(ReviewAction::Reject),
        None,
    )
    .is_err());
    let counts = load(project_dir, &record.transform_id)
        .expect("reload")
        .review_counts
        .expect("counts");
    assert_eq!(counts.review_pending, 2);
    assert!(review_entries(project_dir, &record.transform_id)
        .expect("entries")
        .is_empty());
}

#[test]
fn non_reviewable_results_reject_review_actions() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));
    let record = register_output(project_dir, None, None, Vec::new(), false).record;

    assert!(record.review_counts.is_none());
    assert!(apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Review(ReviewAction::Accept),
        None,
    )
    .is_err());
}

#[test]
fn non_reviewable_flow_has_no_review_counts() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));

    let record = register_output(project_dir, None, None, Vec::new(), false).record;

    assert!(record.review_counts.is_none());
    assert_eq!(record.row_count, Some(2));
}

#[test]
fn reviewed_subset_blocks_until_every_row_is_terminal() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Review(ReviewAction::Accept),
        None,
    )
    .expect("accept r1");
    let error = reviewed_subset(project_dir, &record.transform_id)
        .expect_err("one pending row must block the load");
    assert!(
        error.to_string().contains("awaiting review"),
        "unexpected error: {error}"
    );

    apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r2")],
        EntryAction::Review(ReviewAction::Accept),
        None,
    )
    .expect("accept r2");
    let path = reviewed_subset(project_dir, &record.transform_id)
        .expect("gate clears")
        .expect("reviewable transform");
    assert!(path.starts_with(ledger_parquet_catalog::tmp_root(project_dir)));
    let (columns, rows) = ledger_parquet_io::read_table(&path).expect("read subset");
    assert_eq!(rows.len(), 2);
    assert!(columns
        .iter()
        .all(|column| column.name != REVIEW_ROW_ID_COLUMN
            && column.name != REVIEW_STATUS_COLUMN
            && column.name != DETERMINATION_COLUMN));
}

#[test]
fn non_reviewable_transform_has_no_gate() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));
    let record = register_output(project_dir, None, None, Vec::new(), false).record;

    assert_eq!(
        reviewed_subset(project_dir, &record.transform_id).expect("gate"),
        None
    );
}

#[test]
fn takeover_transitions_to_resolution() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    // Takeover moves a determined row to resolution.
    let updated = apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Takeover,
        None,
    )
    .expect("takeover");
    let counts = updated.review_counts.expect("counts");
    assert_eq!(counts.resolution_pending, 1);
    assert_eq!(counts.review_pending, 1);

    // Resolve the taken-over row.
    let resolved = apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Resolution(ResolutionAction::Resolve {
            column: "email".into(),
            value: "same_person".into(),
        }),
        None,
    )
    .expect("resolve");
    let counts = resolved.review_counts.expect("counts");
    assert_eq!(counts.resolved, 1);
    assert_eq!(counts.review_pending, 1);
}

#[test]
fn resolve_rejects_undeclared_and_missing_columns_without_appending_audit() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let result = project_dir.join("outputs/result.parquet");
    let evidence = project_dir.join("outputs/evidence.parquet");
    write_table_file(
        &result,
        &[
            text_column(REVIEW_ROW_ID_COLUMN),
            text_column("email"),
            text_column("name"),
        ],
        &[
            vec![text("r1"), text("a@x.com"), text("Alice")],
            vec![text("r2"), text("a@x.com"), text("Alicia")],
        ],
    );
    write_evidence(&evidence, &["r1", "r2"]);
    let record =
        register_output(project_dir, Some(result), Some(evidence), Vec::new(), true).record;
    apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Takeover,
        None,
    )
    .expect("takeover");

    for column in ["name", "missing"] {
        let error = apply_entry_action(
            project_dir,
            &record.transform_id,
            &[String::from("r1")],
            EntryAction::Resolution(ResolutionAction::Resolve {
                column: String::from(column),
                value: String::from("corrected"),
            }),
            None,
        )
        .expect_err("Resolve target must be declared and present");
        assert!(
            error.to_string().contains("column"),
            "unexpected error: {error}"
        );
    }

    let entries = review_entries(project_dir, &record.transform_id).expect("entries");
    assert_eq!(entries.len(), 1, "only the takeover may be audited");
    assert_eq!(entries[0].action, EntryAction::Takeover);
    let counts = load(project_dir, &record.transform_id)
        .expect("reload")
        .review_counts
        .expect("counts");
    assert_eq!(counts.resolved, 0);
    assert_eq!(counts.resolution_pending, 1);
}

#[test]
fn revert_returns_to_initial_state() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    // Accept then revert.
    apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Review(ReviewAction::Accept),
        None,
    )
    .expect("accept");
    let reverted = apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Revert,
        None,
    )
    .expect("revert");
    let counts = reverted.review_counts.expect("counts");
    assert_eq!(counts.review_pending, 2);
    assert_eq!(counts.accepted, 0);
}

#[test]
fn rejected_row_can_resolve_directly() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    // Reject then resolve (auto-flow, no takeover needed).
    apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Review(ReviewAction::Reject),
        None,
    )
    .expect("reject");
    let resolved = apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Resolution(ResolutionAction::Resolve {
            column: "email".into(),
            value: "shared_email".into(),
        }),
        None,
    )
    .expect("resolve");
    let counts = resolved.review_counts.expect("counts");
    assert_eq!(counts.resolved, 1);
    assert_eq!(counts.review_pending, 1);
}

#[test]
fn reviewed_subset_applies_resolve_values() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);

    // Accept r1, reject r2, then resolve with a corrected value.
    apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Review(ReviewAction::Accept),
        None,
    )
    .expect("accept r1");
    apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r2")],
        EntryAction::Review(ReviewAction::Reject),
        None,
    )
    .expect("reject r2");
    apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r2")],
        EntryAction::Resolution(ResolutionAction::Resolve {
            column: "email".into(),
            value: "corrected@x.com".into(),
        }),
        None,
    )
    .expect("resolve r2");

    let path = reviewed_subset(project_dir, &record.transform_id)
        .expect("gate clears")
        .expect("reviewable transform");
    assert!(path.starts_with(ledger_parquet_catalog::tmp_root(project_dir)));
    let (columns, rows) = ledger_parquet_io::read_table(&path).expect("read subset");
    assert_eq!(rows.len(), 2);

    // The email column should contain the resolve value for r2.
    let email_index = columns
        .iter()
        .position(|column| column.name == "email")
        .expect("email column");
    let r2_row = rows
        .iter()
        .find(|row| {
            row.iter()
                .any(|cell| matches!(cell, Some(ScalarValue::String(v)) if v == "corrected@x.com"))
        })
        .expect("resolved row with corrected value");
    assert!(
        matches!(&r2_row[email_index], Some(ScalarValue::String(v)) if v == "corrected@x.com"),
        "resolved row should have corrected email"
    );
}

#[test]
fn reviewed_subset_rejects_a_historical_invalid_resolve_target() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    let record = register_reviewable(project_dir);
    apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r1")],
        EntryAction::Takeover,
        None,
    )
    .expect("takeover");
    apply_entry_action(
        project_dir,
        &record.transform_id,
        &[String::from("r2")],
        EntryAction::Review(ReviewAction::Accept),
        None,
    )
    .expect("accept r2");
    let transform_id = record.transform_id.clone();
    let result_hash = record.result_hash.clone().expect("result hash");
    ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::review::append(&pool, &transform_id, &result_hash, |_existing, _next| {
                Ok(vec![ledger_db::review::ReviewEntryDraft {
                    row_id: String::from("r1"),
                    action: EntryAction::Resolution(ResolutionAction::Resolve {
                        column: String::from("missing"),
                        value: String::from("corrected"),
                    }),
                    actor: String::from(REVIEW_ACTOR),
                    at: String::from("2026-01-01T00:00:02Z"),
                    note: None,
                }])
            })
            .await?;
            Ok(())
        })
    })
    .expect("seed historical invalid entry");

    let error = reviewed_subset(project_dir, &record.transform_id)
        .expect_err("an invalid historical override must fail closed");
    assert!(
        error.to_string().contains("not declared as reviewable"),
        "unexpected error: {error}"
    );
}
