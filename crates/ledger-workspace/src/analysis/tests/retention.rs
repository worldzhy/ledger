use super::*;

/// ADR-029: retention reads records from ledger.db. The tests seed rows
/// directly into the DB as exploring-phase task_run rows instead of writing
/// manifest.json shards.
fn seed_record(project_dir: &Path, id: &str, started_at: &str, inputs: Vec<AnalysisInput>) {
    let record = stored_record(id, started_at, inputs);
    let project_dir_owned = project_dir.to_path_buf();
    let id_owned = id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let record = record.clone();
        Box::pin(async move {
            let row = ledger_db::TaskRunRow {
                task_run_id: record.analysis_id.clone(),
                task_id: None,
                phase: "exploring".to_string(),
                status: "failed".to_string(),
                inputs: Some(
                    serde_json::to_value(&record.inputs)
                        .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                ),
                initiated_by: serde_json::to_value(&record.initiated_by)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                retry_of: None,
                started_at: record.started_at.clone(),
                finished_at: Some(record.finished_at.clone()),
                error_code: Some("internal".to_string()),
                flow_name: Some(record.flow.name.clone()),
                script_hash: Some(record.flow.script_hash.clone()),
                param_hash: Some(record.flow.param_hash.clone()),
                requires_review: Some(record.flow.requires_review),
                schema: None,
                row_count: None,
                result_hash: None,
                semantic_hash: record.semantic_hash.clone(),
                evidence_hash: None,
                result_ref: None,
                evidence_ref: None,
                review_counts: None,
                plan: None,
                approved_row_impact: None,
                rerun_row_impact: None,
                second_gate_passed: None,
                written_rows: None,
                reconciliation: None,
                dag_state: None,
                source_ref: None,
            };
            ledger_db::insert_task_run(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(())
        })
    })
    .expect("seed row");
    fs::create_dir_all(dir(project_dir, &id_owned)).expect("dir");
}

fn delete_record(project_dir: &Path, id: &str) {
    let project_dir = project_dir.to_path_buf();
    let id = id.to_string();
    ledger_db::run_sync(&project_dir, move |pool| {
        let id = id.clone();
        Box::pin(async move {
            let _ = ledger_db::delete_task_run(&pool, &id).await;
            Ok(())
        })
    })
    .expect("delete row");
}

fn record_exists(project_dir: &Path, id: &str) -> bool {
    let project_dir = project_dir.to_path_buf();
    let id = id.to_string();
    ledger_db::run_sync(&project_dir, move |pool| {
        let id = id.clone();
        Box::pin(async move {
            let row = ledger_db::get_task_run(&pool, &id).await.expect("get");
            Ok(row.is_some())
        })
    })
    .expect("query")
}

/// Seeds `RETAINED_ANALYSES_PER_PROJECT + 2` records and replaces the newest
/// one so it declares `inputs`. Retention then runs; the oldest record and the
/// second-oldest (`a01`) differ only by being referenced / unreferenced.
fn seed_and_prune(project_dir: &Path, inputs: Vec<AnalysisInput>) -> (String, String) {
    let count = RETAINED_ANALYSES_PER_PROJECT + 2;
    for index in 0..count {
        seed_record(
            project_dir,
            &format!("a{index:02}"),
            &format!("2026-01-01T00:{index:02}:00Z"),
            Vec::new(),
        );
    }

    // The oldest record is referenced by the newest one. Because insert is not
    // upsert, delete the newest row first and then re-seed it with inputs.
    let oldest = String::from("a00");
    let newest = format!("a{:02}", count - 1);
    delete_record(project_dir, &newest);
    seed_record(project_dir, &newest, "2026-01-02T00:00:00Z", inputs);
    prune_analyses(project_dir).expect("prune");
    (oldest, newest)
}

fn assert_retention_outcome(project_dir: &Path, oldest: &str) {
    // Oldest survives because the newest references it.
    assert!(
        record_exists(project_dir, oldest),
        "referenced record must survive retention"
    );

    // a01 is unreferenced and beyond retention → DB row gone, dir removed.
    assert!(
        !record_exists(project_dir, "a01"),
        "unreferenced a01 should be pruned from DB"
    );
    assert!(!dir(project_dir, "a01").is_dir());
}

#[test]
fn retention_keeps_analyses_still_referenced_as_inputs() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path().to_path_buf();

    let (oldest, _newest) = seed_and_prune(
        &project_dir,
        vec![AnalysisInput::AnalysisResult {
            analysis_id: String::from("a00"),
            semantic_hash: String::from("h"),
        }],
    );
    assert_retention_outcome(&project_dir, &oldest);
}

/// ADR-038: a DAG transform declares its upstream product as a
/// [`DatasetRef::TransformResult`] table rather than an `AnalysisResult` input,
/// so retention must resolve that identity too — otherwise an upstream record
/// disappears while a downstream record still cites it.
#[test]
fn retention_keeps_transforms_referenced_as_downstream_inputs() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path().to_path_buf();

    let (oldest, _newest) = seed_and_prune(
        &project_dir,
        vec![AnalysisInput::Table {
            table: DatasetRef::TransformResult {
                transform_id: String::from("a00"),
                semantic_hash: String::from("h"),
            },
        }],
    );
    assert_retention_outcome(&project_dir, &oldest);
}
