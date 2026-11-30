//! Orchestration-tool tests: `data.deliver` and `data.diff`.
//!
//! Shared fakes and helpers live in `primitive::data::tests`; this module
//! re-uses them via `pub(crate)`.

use std::path::Path;

use ledger_types::{
    Connection, ConnectionKind, DiffStatus, RecordKind, RecordRef, TableRef, ToolResult,
    ToolStatus,
};
use serde_json::{json, Value};

use super::super::super::primitive::data::tests::*;
use super::super::super::primitive::data::{destination, validate_extraction_retry};
use super::super::super::parse_args;
use super::validate_diff_retry;
use crate::tools::business::orchestration::DiffInput;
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
        "data.discover",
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
        "data.extract",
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
        "data.diff",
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
    let record = diffs.iter().find(|d| d.diff_id == diff_id).expect("diff record");
    assert_eq!(record.status, DiffStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::KeyMismatch));

    if !prepare_worker() {
        eprintln!("skipping worker diff: build ledger-tabular-engine or set LEDGER_QUERY_BIN");
        return;
    }

    let diff = call(
        &registry,
        &ctx,
        "data.diff",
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
        "data.diff",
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
    let retried_record = diffs.iter().find(|d| d.diff_id == retried_id).expect("retried diff");
    assert_eq!(
        retried_record.retry_of,
        Some(RecordRef {
            kind: RecordKind::Diff,
            id: succeeded_id.clone(),
        })
    );
}

#[test]
fn a_local_diff_is_never_granted_permanently() {
    let directory = tempfile::tempdir().expect("temp");
    let ctx = context(directory.path());
    let sha = "0".repeat(64);
    let input: DiffInput = parse_args(&json!({
        "left": { "kind": "projectFile", "path": "a.csv", "sha256": sha },
        "right": { "kind": "projectFile", "path": "b.csv", "sha256": sha },
    }))
    .expect("args");
    let prepared = input.prepare(&ctx).expect("prepare");
    assert_eq!(prepared.tool, "data.diff");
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
    use crate::policy::{grant_connection, is_connection_granted, ConnectionKey};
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

// --- TR-1.1: `data.deliver` fail-closed entry branches -----------------
//
// The tool must reject malformed inputs before it ever touches the connector
// host. These tests pin the three entry guards so a future refactor cannot
// silently widen the accepted input set.

/// A non-extractionBatch source (projectFile / queryResult) is rejected
/// before any connector call. The rejection happens at different layers per
/// pass — pinning both so a refactor cannot silently reorder them:
///
/// * `dryRun` builds the plan inside `prepare()`, so `source_schema()`
///   rejects the wrong source kind **at plan time** (agent never sees a
///   `ToolResult`).
/// * `execute` reads the frozen pending snapshot; its `prepare()` does not
///   rebuild the plan, so the wrong source kind is rejected **at execute
///   time** and surfaces as `ToolStatus::Failed` with `InvalidRequest`.
#[tokio::test]
async fn apply_rejects_non_extraction_batch_source() {
    let directory = tempfile::tempdir().expect("temp");
    let ctx = context(directory.path());
    let registry = Registry::with_client(fake());

    let source = json!({ "kind": "projectFile", "path": "outputs/result.parquet", "sha256": "0".repeat(64) });
    let base = json!({
        "source": source,
        "connectionId": CONNECTION,
        "targetTable": "orders",
    });

    // dryRun: rejected at plan time.
    let mut dry_run_args = base.clone();
    dry_run_args["mode"] = json!("dryRun");
    let dry_run = call_or_plan_error(
        &registry,
        &ctx,
        "data.deliver",
        dry_run_args,
        "call-wb-source-dryrun",
    )
    .await;
    let error = dry_run.expect_err("dryRun must refuse non-extractionBatch at plan time");
    assert_eq!(error.error_code(), ErrorCode::InvalidRequest);

    // execute: rejected at execute time.
    let mut execute_args = base.clone();
    execute_args["mode"] = json!("execute");
    let execute = call_or_plan_error(
        &registry,
        &ctx,
        "data.deliver",
        execute_args,
        "call-wb-source-execute",
    )
    .await
    .unwrap_or_else(|error| {
        panic!("execute prepare must succeed for structurally valid input: {error}")
    });
    assert_eq!(execute.status, ToolStatus::Failed);
    assert_eq!(execute.error_code, Some(ErrorCode::InvalidRequest));
}

/// A target table whose catalog entry declares no schema must be rejected
/// with InvalidRequest: the approval card's constrained dropdown needs real
/// columns, and building a draft plan against `schema: None` would silently
/// produce an empty column map.
#[tokio::test]
async fn apply_rejects_target_table_without_schema() {
    // Use a connection id that does not collide with `CONNECTION` —
    // `data.discover` holds a global lock per connection id, and running
    // this test alongside `discover_extract_and_diff_run_through_the_tools`
    // on the same id would make one of them fail with "another discover is
    // running for this connection".
    const WB_CONNECTION: &str = "fake-wb-no-schema";

    let directory = tempfile::tempdir().expect("temp");
    let mut ctx = context(directory.path());
    // Swap in a unique connection id so the per-connection discover lock
    // does not collide with `discover_extract_and_diff_run_through_the_tools`
    // which also uses `CONNECTION`.
    ctx.connections = vec![Connection {
        connection_id: String::from(WB_CONNECTION),
        ..profile()
    }];
    let registry = Registry::with_client(fake());

    // Discover first so catalog.json lands on disk; then extract to obtain a
    // fully-formed source manifest. `context()` already injects the
    // connection record, so no save_connections is needed.
    let discovered = call(
        &registry,
        &ctx,
        "data.discover",
        json!({ "connectionId": WB_CONNECTION }),
        "call-wb-discover",
    )
    .await;
    assert_eq!(
        discovered.status,
        ToolStatus::Succeeded,
        "discover must succeed before extract: {:?}",
        discovered.error_message
    );
    // Drive extract directly instead of the shared `extract()` helper, which
    // hardcodes `CONNECTION`.
    let extracted = call(
        &registry,
        &ctx,
        "data.extract",
        json!({ "connectionId": WB_CONNECTION, "resource": "orders" }),
        "call-wb-extract-no-schema",
    )
    .await;
    assert_eq!(
        extracted.status,
        ToolStatus::Succeeded,
        "extract must succeed: {:?}",
        extracted.error_message
    );
    let extraction_id = text_of(&extracted)["extractionId"]
        .as_str()
        .expect("extraction id")
        .to_string();

    // Overwrite the catalog on disk with a schema-less entry for `orders`.
    // catalog_resource() reads from this file, not from a live connector
    // call.
    let catalog_path = ctx
        .project_dir
        .join(".ledger")
        .join("connections")
        .join(WB_CONNECTION)
        .join("catalog.json");
    std::fs::write(
        &catalog_path,
        serde_json::to_vec_pretty(&serde_json::json!({
            "connectionId": WB_CONNECTION,
            "resources": [{
                "resource": "orders",
                "kind": "table",
                "writeMode": "replace",
                "primaryKey": [],
                "schema": null,
            }],
            "discoveredAt": "2026-01-01T00:00:00Z",
            "fingerprint": "no-schema-fp",
        }))
        .expect("catalog json"),
    )
    .expect("catalog file");

    let outcome = call_or_plan_error(
        &registry,
        &ctx,
        "data.deliver",
        json!({
            "source": {
                "kind": "extractionBatch",
                "connectionId": WB_CONNECTION,
                "resource": "orders",
                "extractionId": extraction_id,
            },
            "connectionId": WB_CONNECTION,
            "targetTable": "orders",
            "mode": "dryRun",
        }),
        "call-wb-no-target-schema",
    )
    .await;
    let error = outcome.expect_err("schema-less target must be rejected");
    assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
    assert!(
        error.to_string().contains("declares no schema"),
        "unexpected message: {error}"
    );
}
