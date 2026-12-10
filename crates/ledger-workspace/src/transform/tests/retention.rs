use super::*;

/// ADR-029: retention reads records from ledger.db. The tests seed rows
/// directly into the DB as `transform_run` rows instead of running the
/// registration path.
fn seed_record(project_dir: &Path, id: &str, started_at: &str, inputs: Vec<TransformInput>) {
    seed_record_with_hash(project_dir, id, started_at, inputs, None);
}

fn seed_record_with_hash(
    project_dir: &Path,
    id: &str,
    started_at: &str,
    inputs: Vec<TransformInput>,
    semantic_hash: Option<&str>,
) {
    let mut record = stored_record(id, started_at, inputs);
    record.semantic_hash = semantic_hash.map(str::to_string);
    let project_dir_owned = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let record = record.clone();
        Box::pin(async move {
            let row = ledger_db::TransformRunRow {
                transform_id: record.transform_id.clone(),
                kind: record.kind.as_str().to_string(),
                node_id: record.node_id.clone(),
                parent_run_id: record.parent_run_id.clone(),
                name: record.name.clone(),
                implementation: record.implementation.clone(),
                script_hash: record.script_hash.clone(),
                inputs: serde_json::to_value(&record.inputs)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                requires_review: record.requires_review,
                reviewable_columns: serde_json::to_value(&record.reviewable_columns)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                status: record.status.as_str().to_string(),
                error_code: Some("internal".to_string()),
                initiated_by: serde_json::to_value(&record.initiated_by)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                retry_of: None,
                schema: None,
                row_count: None,
                bytes: None,
                result_hash: None,
                semantic_hash: record.semantic_hash.clone(),
                evidence_hash: None,
                max_rows: None,
                started_at: record.started_at.clone(),
                finished_at: record.finished_at.clone(),
            };
            ledger_db::insert_transform_run(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(())
        })
    })
    .expect("seed row");
}

fn delete_record(project_dir: &Path, id: &str) {
    let project_dir = project_dir.to_path_buf();
    let id = id.to_string();
    ledger_db::run_sync(&project_dir, move |pool| {
        let id = id.clone();
        Box::pin(async move {
            let _ = ledger_db::delete_transform_run(&pool, &id).await;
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
            let row = ledger_db::get_transform_run(&pool, &id).await.expect("get");
            Ok(row.is_some())
        })
    })
    .expect("query")
}

/// Seeds one finalized task whose frozen DAG names `dataset` as its load input.
fn seed_task_referencing(project_dir: &Path, dataset: serde_json::Value) {
    let dag = serde_json::json!({
        "nodes": [{
            "kind": "load",
            "id": "load-1",
            "input": { "kind": "dataset", "dataset": dataset },
            "delivery": {
                "connectionId": "conn",
                "targetTable": "public.customers",
                "strategy": "updateListed",
            },
        }],
        "edges": [],
    });
    let project_dir = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::insert_task(
                &pool,
                &ledger_db::TaskRow {
                    task_id: String::from("task-1"),
                    name: String::from("deliver"),
                    command: String::from("deliver"),
                    network: String::from("deny"),
                    origin_run_id: String::from("run-1"),
                    provenance: None,
                    description: String::from("Deliver the transformed dataset"),
                    description_revision: 0,
                    dag: Some(dag),
                    dag_description_revision: Some(0),
                    status: String::from("deliverable"),
                    pinned: false,
                    created_at: String::from("2026-01-01T00:00:00Z"),
                },
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(())
        })
    })
    .expect("seed task");
}

/// Seeds `RETAINED_TRANSFORMS_PER_PROJECT + 2` records and replaces the newest
/// one so it declares `inputs`. Retention then runs; the oldest record and the
/// second-oldest (`a01`) differ only by being referenced / unreferenced.
fn seed_and_prune(project_dir: &Path, inputs: Vec<TransformInput>) -> (String, String) {
    let count = RETAINED_TRANSFORMS_PER_PROJECT + 2;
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
    prune_transforms(project_dir).expect("prune");
    (oldest, newest)
}

fn assert_retention_outcome(project_dir: &Path, oldest: &str) {
    // Oldest survives because the newest references it.
    assert!(
        record_exists(project_dir, oldest),
        "referenced record must survive retention"
    );

    // a01 is unreferenced and beyond retention → DB row gone.
    assert!(
        !record_exists(project_dir, "a01"),
        "unreferenced a01 should be pruned from DB"
    );
}

#[test]
fn retention_keeps_transforms_still_referenced_as_inputs() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path().to_path_buf();

    let (oldest, _newest) = seed_and_prune(
        &project_dir,
        vec![TransformInput {
            table: DatasetRef::TransformResult {
                transform_id: String::from("a00"),
                semantic_hash: String::from("h"),
            },
            alias: None,
        }],
    );
    assert_retention_outcome(&project_dir, &oldest);
}

/// ADR-038: a DAG transform declares its upstream product as a
/// [`DatasetRef::TransformResult`] table rather than an `TransformResult` input,
/// so retention must resolve that identity too — otherwise an upstream record
/// disappears while a downstream record still cites it.
#[test]
fn retention_keeps_transforms_referenced_as_downstream_inputs() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path().to_path_buf();

    let (oldest, _newest) = seed_and_prune(
        &project_dir,
        vec![TransformInput {
            table: DatasetRef::TransformResult {
                transform_id: String::from("a00"),
                semantic_hash: String::from("h"),
            },
            alias: None,
        }],
    );
    assert_retention_outcome(&project_dir, &oldest);
}

/// A finalized task DAG pins the product it delivers: re-running the task
/// resolves the source again, so retention must keep it even though no other
/// transform cites it.
#[test]
fn retention_keeps_transforms_a_finalized_task_delivers() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path().to_path_buf();
    let count = RETAINED_TRANSFORMS_PER_PROJECT + 2;
    for index in 0..count {
        seed_record_with_hash(
            &project_dir,
            &format!("a{index:02}"),
            &format!("2026-01-01T00:{index:02}:00Z"),
            Vec::new(),
            Some("h"),
        );
    }
    seed_task_referencing(
        &project_dir,
        serde_json::json!({
            "kind": "transformResult",
            "transformId": "a00",
            "semanticHash": "h",
        }),
    );

    prune_transforms(&project_dir).expect("prune");

    assert!(
        record_exists(&project_dir, "a00"),
        "a product a finalized task delivers must survive retention"
    );
    assert!(!record_exists(&project_dir, "a01"));
}

#[test]
fn retention_keeps_transforms_with_review_audit_entries() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path().to_path_buf();
    let reviewed = register_reviewable(&project_dir);
    apply_entry_action(
        &project_dir,
        &reviewed.transform_id,
        &[String::from("r1")],
        EntryAction::Review(ReviewAction::Accept),
        None,
    )
    .expect("review entry");
    for index in 0..RETAINED_TRANSFORMS_PER_PROJECT {
        seed_record(
            &project_dir,
            &format!("a{index:02}"),
            &format!("2026-02-01T00:{index:02}:00Z"),
            Vec::new(),
        );
    }

    prune_transforms(&project_dir).expect("reviewed transform must be skipped, not deleted");

    assert!(record_exists(&project_dir, &reviewed.transform_id));
    assert_eq!(
        review_entries(&project_dir, &reviewed.transform_id)
            .expect("review entries")
            .len(),
        1
    );
}

#[test]
fn retention_propagates_transform_delete_failures() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path().to_path_buf();
    for index in 0..=RETAINED_TRANSFORMS_PER_PROJECT {
        seed_record(
            &project_dir,
            &format!("a{index:02}"),
            &format!("2026-01-01T00:{index:02}:00Z"),
            Vec::new(),
        );
    }
    let project = project_dir.clone();
    ledger_db::run_sync(&project, move |pool| {
        Box::pin(async move {
            sqlx::query(
                "CREATE TRIGGER reject_retention_delete
                 BEFORE DELETE ON transform_run
                 WHEN OLD.transform_id = 'a00'
                 BEGIN SELECT RAISE(ABORT, 'retention blocked'); END",
            )
            .execute(&pool)
            .await?;
            Ok(())
        })
    })
    .expect("protect oldest transform");

    let error = prune_transforms(&project_dir).expect_err("delete failure must be reported");

    assert!(error.to_string().contains("retention blocked"));
    assert!(record_exists(&project_dir, "a00"));
}
