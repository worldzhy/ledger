use super::*;

/// ADR-029: retention reads records from ledger.db. The test seeds rows
/// directly into the DB as exploring-phase task_run rows instead of writing
/// manifest.json shards.
#[test]
fn retention_keeps_analyses_still_referenced_as_inputs() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path().to_path_buf();

    // Seed one task_run row into ledger.db and create the on-disk dir.
    let seed =
        |project_dir: &std::path::Path, id: &str, started_at: &str, inputs: Vec<AnalysisInput>| {
            let record = stored_record(id, started_at, inputs);
            let project_dir_owned = project_dir.to_path_buf();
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
            fs::create_dir_all(dir(project_dir, id)).expect("dir");
        };

    let count = RETAINED_ANALYSES_PER_PROJECT + 2;
    for index in 0..count {
        let id = format!("a{index:02}");
        seed(
            &project_dir,
            &id,
            &format!("2026-01-01T00:{index:02}:00Z"),
            Vec::new(),
        );
    }

    // The newest row (a51) references the oldest (a00). Because insert is not
    // upsert, delete the duplicate first then re-seed with inputs.
    let oldest = String::from("a00");
    let newest = format!("a{:02}", count - 1);
    {
        let newest_del = newest.clone();
        let project_dir = project_dir.clone();
        ledger_db::run_sync(&project_dir, move |pool| {
            let newest_del = newest_del.clone();
            Box::pin(async move {
                let _ = ledger_db::delete_task_run(&pool, &newest_del).await;
                Ok(())
            })
        })
        .expect("delete newest");
    }
    seed(
        &project_dir,
        &newest,
        "2026-01-02T00:00:00Z",
        vec![AnalysisInput::AnalysisResult {
            analysis_id: oldest.clone(),
            semantic_hash: String::from("h"),
        }],
    );

    prune_analyses(&project_dir).expect("prune");

    // Oldest survives because the newest references it.
    {
        let oldest_q = oldest.clone();
        let project_dir = project_dir.clone();
        let surviving = ledger_db::run_sync(&project_dir, move |pool| {
            let oldest_q = oldest_q.clone();
            Box::pin(async move {
                let row = ledger_db::get_task_run(&pool, &oldest_q)
                    .await
                    .expect("get");
                Ok(row.is_some())
            })
        })
        .expect("query");
        assert!(
            surviving,
            "oldest referenced analysis must survive retention"
        );
    }

    // a01 is unreferenced and beyond retention → DB row gone, dir removed.
    {
        let project_dir = project_dir.clone();
        let pruned = ledger_db::run_sync(&project_dir, move |pool| {
            Box::pin(async move {
                let row = ledger_db::get_task_run(&pool, "a01").await.expect("get");
                Ok(row.is_none())
            })
        })
        .expect("query");
        assert!(pruned, "unreferenced a01 should be pruned from DB");
        assert!(!dir(&project_dir, "a01").is_dir());
    }
}
