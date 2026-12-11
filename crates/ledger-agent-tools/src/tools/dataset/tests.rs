//! Dataset-tool tests: `dataset.diff`.
//!
//! Shared fakes and helpers live in `connection::tests`; this module re-uses
//! them via `pub(crate)`.

use ledger_types::{
    Connection, ConnectionKind, DatasetRef, DiffStatus, RecordKind, RecordRef, ToolCategory,
    ToolStatus,
};
use serde_json::json;

use super::validate_diff_retry;
use crate::tools::connection::tests::*;
use crate::tools::connection::{destination, validate_extraction_retry};
use crate::tools::dataset::DiffInput;
use crate::tools::parse_args;
use crate::tools::Registry;
use ledger_workspace::error::ErrorCode;

#[tokio::test]
async fn discover_extract_and_diff_run_through_the_tools() {
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    let ctx = context(project_dir);
    let registry = Registry::with_client(fake());

    let discovered = call(
        &registry,
        &ctx,
        "connection.discover",
        json!({ "connectionId": CONNECTION }),
        "call-discover",
    )
    .await;
    assert_eq!(discovered.status, ToolStatus::Succeeded);
    let catalog = text_of(&discovered);
    assert_eq!(catalog["catalogFingerprint"], "fake-fingerprint");
    assert_eq!(catalog["resourceCount"], 1);
    assert_eq!(catalog["resources"][0]["primaryKey"][0], "id");

    let left = extract(&registry, &ctx, "call-extract-1").await;
    let right = extract(&registry, &ctx, "call-extract-2").await;

    let retried = call(
        &registry,
        &ctx,
        "connection.extract",
        json!({
            "connectionId": CONNECTION,
            "resource": "orders",
            "retryOf": { "kind": "extraction", "id": left },
        }),
        "call-extract-retry",
    )
    .await;
    assert_eq!(retried.status, ToolStatus::Succeeded);
    let retried_id = text_of(&retried)["extractionId"]
        .as_str()
        .expect("retried id")
        .to_string();
    let retried_record = ledger_workspace::extraction::load_blocking(project_dir, &retried_id)
        .expect("retried record");
    assert_eq!(
        retried_record.retry_of,
        Some(RecordRef {
            kind: RecordKind::Extraction,
            id: left.clone(),
        })
    );

    // A wrong key set fails before the worker starts and still leaves a
    // DiffRecord carrying the diff id.
    let failed = call(
        &registry,
        &ctx,
        "dataset.diff",
        json!({ "left": batch_ref(&left), "right": batch_ref(&right), "keyColumns": ["name"] }),
        "call-diff-bad",
    )
    .await;
    assert_eq!(failed.status, ToolStatus::Failed);
    assert_eq!(failed.error_code, Some(ErrorCode::KeyMismatch));
    let diff_id = text_of(&failed)["diffId"]
        .as_str()
        .expect("diff id")
        .to_string();
    // ADR-029: read diff record from ledger.db via catalog::list_diffs.
    let diffs = ledger_parquet_catalog::list_diffs(project_dir, 10).expect("list diffs");
    let record = diffs
        .iter()
        .find(|d| d.diff_id == diff_id)
        .expect("diff record");
    assert_eq!(record.status, DiffStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::KeyMismatch));

    if !prepare_worker() {
        eprintln!(
            "skipping worker diff: build ledger-tabular-engine or set LEDGER_TABULAR_ENGINE_BIN"
        );
        return;
    }

    let diff = call(
        &registry,
        &ctx,
        "dataset.diff",
        json!({ "left": batch_ref(&left), "right": batch_ref(&right), "keyColumns": ["id"] }),
        "call-diff",
    )
    .await;
    assert_eq!(
        diff.status,
        ToolStatus::Succeeded,
        "{:?}",
        diff.error_message
    );
    let summary = text_of(&diff);
    assert_eq!(summary["counts"]["added"], 1);
    assert_eq!(summary["counts"]["removed"], 1);
    assert_eq!(summary["counts"]["changed"], 1);
    assert_eq!(summary["counts"]["unchanged"], 0);
    assert_eq!(diff.row_count, Some(4));

    let artifact = project_dir.join(diff.artifact_path.as_deref().expect("artifact path"));
    assert!(artifact.is_file());
    assert!(diff
        .content_hash
        .as_deref()
        .is_some_and(|hash| hash.len() == 64));

    let succeeded_id = summary["diffId"].as_str().expect("diff id").to_string();
    let retried = call(
        &registry,
        &ctx,
        "dataset.diff",
        json!({
            "left": batch_ref(&left),
            "right": batch_ref(&right),
            "keyColumns": ["id"],
            "retryOf": { "kind": "diff", "id": succeeded_id },
        }),
        "call-diff-retry",
    )
    .await;
    assert_eq!(retried.status, ToolStatus::Succeeded);
    let retried_id = text_of(&retried)["diffId"]
        .as_str()
        .expect("retried diff id")
        .to_string();
    // ADR-029: read retried diff from ledger.db.
    let diffs = ledger_parquet_catalog::list_diffs(project_dir, 10).expect("list diffs");
    let retried_record = diffs
        .iter()
        .find(|d| d.diff_id == retried_id)
        .expect("retried diff");
    assert_eq!(
        retried_record.retry_of,
        Some(RecordRef {
            kind: RecordKind::Diff,
            id: succeeded_id.clone(),
        })
    );
}

#[tokio::test]
async fn schema_returns_only_imported_file_columns() {
    if !prepare_worker() {
        eprintln!(
            "skipping schema worker: build ledger-tabular-engine or set LEDGER_TABULAR_ENGINE_BIN"
        );
        return;
    }
    let directory = tempfile::tempdir().expect("temp");
    let project_dir = directory.path();
    let ctx = context(project_dir);
    let pool = ledger_db::open(project_dir).await.expect("open database");
    let content = ledger_db::ContentStore::new(project_dir, pool.clone())
        .await
        .expect("content store");
    let imported = content
        .put_imported(
            "import-schema",
            "booking_accounts.csv",
            "csv",
            b"phone,country\n+14155552671,US\n",
        )
        .await
        .expect("import CSV");
    let table = DatasetRef::ImportedFile {
        imported_file_id: imported.imported_file_id,
        sha256: imported.content_hash,
    };

    let result = call(
        &Registry::builtin(),
        &ctx,
        "dataset.schema",
        json!({ "table": table.clone() }),
        "call-schema",
    )
    .await;

    assert_eq!(
        result.status,
        ToolStatus::Succeeded,
        "{:?}",
        result.error_message
    );
    assert_eq!(result.dataset, Some(table));
    assert_eq!(result.artifact_path, None);
    assert_eq!(result.row_count, None);
    assert_eq!(result.text, None);
    assert_eq!(
        result
            .columns
            .iter()
            .map(|column| (column.name.as_str(), column.kind.as_str()))
            .collect::<Vec<_>>(),
        vec![("phone", "string"), ("country", "string")]
    );
    let transforms: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transform_run")
        .fetch_one(&pool)
        .await
        .expect("transform count");
    assert_eq!(transforms, 0);
}

#[test]
fn a_local_diff_is_never_granted_permanently() {
    let directory = tempfile::tempdir().expect("temp");
    let ctx = context(directory.path());
    let sha = "0".repeat(64);
    let input: DiffInput = parse_args(&json!({
        "left": { "kind": "importedFile", "importedFileId": "import-a", "sha256": sha },
        "right": { "kind": "importedFile", "importedFileId": "import-b", "sha256": sha },
    }))
    .expect("args");
    let prepared = input.prepare(&ctx).expect("prepare");
    assert_eq!(prepared.tool, "dataset.diff");
    assert_eq!(prepared.category, ToolCategory::LocalWrite);
    assert!(!prepared.permanent_allowed);
    assert!(prepared.policy.is_none());
}

#[test]
fn retry_targets_must_exist() {
    let directory = tempfile::tempdir().expect("temp");
    let ctx = context(directory.path());
    let missing = RecordRef {
        kind: RecordKind::Extraction,
        id: String::from("20260101T000000Z-abcdef"),
    };
    let error = validate_extraction_retry(&ctx, CONNECTION, "orders", Some(&missing))
        .expect_err("missing batch");
    assert_eq!(error.error_code(), ErrorCode::ResourceNotFound);

    let missing = RecordRef {
        kind: RecordKind::Diff,
        id: String::from("20260101T000000Z-abcdef"),
    };
    let error = validate_diff_retry(&ctx, Some(&missing)).expect_err("missing diff");
    assert_eq!(error.error_code(), ErrorCode::ResourceNotFound);

    let wrong_kind = RecordRef {
        kind: RecordKind::Diff,
        id: String::from("20260101T000000Z-abcdef"),
    };
    let error = validate_extraction_retry(&ctx, CONNECTION, "orders", Some(&wrong_kind))
        .expect_err("wrong kind");
    assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
}

#[test]
fn changing_an_endpoint_invalidates_the_existing_grant() {
    use ledger_settings::policy::grant_connection;
    use ledger_types::policy::{is_connection_granted, ConnectionKey};
    use ledger_types::{PolicyAction, ProjectPolicy, ANY_RESOURCE};

    let directory = tempfile::tempdir().expect("temp");
    let ctx = context(directory.path());
    ctx.credentials
        .set("http-cred", "")
        .expect("store credential");
    let mut connection = Connection {
        connection_id: String::from("http-grant01"),
        kind: ConnectionKind::Http,
        label: String::from("grant"),
        endpoint: String::from("https://example.com/a"),
        credential_ref: String::from("http-cred"),
        transport: Default::default(),
    };

    let before = destination(&connection, "");
    let mut policy = ProjectPolicy::default();
    let key = ConnectionKey {
        connection_id: connection.connection_id.clone(),
        resource: String::from(ANY_RESOURCE),
        action: PolicyAction::Read,
        fingerprint: before.clone(),
    };
    assert!(grant_connection(&mut policy, &key));
    assert!(is_connection_granted(&policy, &key));

    connection.endpoint = String::from("https://example.com/b");
    let after = destination(&connection, "");
    assert_ne!(before, after);
    assert!(!is_connection_granted(
        &policy,
        &ConnectionKey {
            fingerprint: after,
            ..key
        }
    ));
}
