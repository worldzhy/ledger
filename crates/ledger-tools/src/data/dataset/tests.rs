use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use ledger_core::{
    Catalog, DiffRecord, DiffStatus, ExtractionRecord, ExtractionStatus, Initiator, QueryRecord,
    QueryStatus, TableRef,
};

use super::*;
use crate::error::ErrorCode;
use crate::store;

#[test]
fn resources_are_encoded_into_one_safe_segment() {
    assert_eq!(
        encode_resource("public.orders").expect("encoded"),
        "public.orders"
    );
    let encoded = encode_resource("s3://bucket/a b/").expect("encoded");
    assert!(!encoded.contains('/'));
    assert!(encoded.starts_with("s3%3A%2F%2Fbucket%2Fa%20b%2F"));
    assert_eq!(encode_resource("..").expect("encoded"), "%2E%2E");
    assert!(encode_resource("").is_err());
}

#[test]
fn extraction_paths_follow_the_layout() {
    let workspace = Path::new("/tmp/work");
    let path = extraction_dir(
        workspace,
        "fake-abc123",
        "orders",
        "20260101T000000Z-abcdef",
    )
    .expect("path");
    assert_eq!(
        path,
        Path::new("/tmp/work/.ledger/extractions/fake-abc123/orders/20260101T000000Z-abcdef")
    );
    assert!(extraction_staging_dir(workspace, "20260101T000000Z-abcdef")
        .expect("staging")
        .ends_with(".ledger/extractions/_staging/20260101T000000Z-abcdef"));
}

#[test]
fn commit_moves_staging_and_refuses_existing_target() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let staging = extraction_staging_dir(workspace, "20260101T000000Z-abcdef").expect("staging");
    store::ensure_dir(&staging).expect("dir");
    fs::write(staging.join("part-0001.parquet"), b"data").expect("file");
    let target = extraction_dir(
        workspace,
        "fake-abc123",
        "orders",
        "20260101T000000Z-abcdef",
    )
    .expect("target");
    commit_staging(&staging, &target).expect("commit");
    assert!(target.join("part-0001.parquet").is_file());
    assert!(!staging.exists());

    store::ensure_dir(&staging).expect("dir again");
    let error = commit_staging(&staging, &target).expect_err("conflict");
    assert_eq!(error.code(), ErrorCode::WriteConflict.as_str());
}

#[test]
fn stale_staging_without_manifest_is_cleaned() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let stale = extraction_staging_dir(workspace, "20260101T000000Z-aaaaaa").expect("staging");
    store::ensure_dir(&stale).expect("dir");
    let old = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
    fs::File::open(&stale)
        .expect("open")
        .set_modified(old)
        .expect("mtime");

    let kept = extraction_staging_dir(workspace, "20260101T000000Z-bbbbbb").expect("staging");
    store::ensure_dir(&kept).expect("dir");
    fs::write(kept.join(MANIFEST_FILE), b"{}").expect("manifest");

    cleanup_stale_staging(workspace).expect("cleanup");
    assert!(!stale.exists());
    assert!(kept.exists());
}

#[test]
fn stale_query_staging_is_cleaned() {
    let directory = tempfile::tempdir().expect("temp");
    let stale = query_staging_dir(directory.path(), "20260101T000000Z-cccccc").expect("staging");
    store::ensure_dir(&stale).expect("dir");
    fs::write(stale.join(RESULT_FILE), b"partial").expect("partial");
    let old = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
    fs::File::open(&stale)
        .expect("open")
        .set_modified(old)
        .expect("mtime");

    cleanup_stale_staging(directory.path()).expect("cleanup");
    assert!(!stale.exists());
}

#[test]
fn query_results_require_a_successful_manifest_and_matching_hashes() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let query_id = "20260101T000000Z-dddddd";
    let query = query_dir(workspace, query_id).expect("query dir");
    store::ensure_dir(&query).expect("dir");
    let result = query.join(RESULT_FILE);
    fs::write(&result, b"rows").expect("result");
    let hash = store::hash_file(&result).expect("hash");
    write_query_manifest(
        &query,
        &QueryRecord {
            query_id: query_id.to_string(),
            sql: String::from("SELECT 1"),
            inputs: Vec::new(),
            max_rows: 10_000,
            status: QueryStatus::Succeeded,
            schema: Some(Vec::new()),
            row_count: Some(1),
            bytes: Some(4),
            result_ref: Some(RESULT_FILE.to_string()),
            result_hash: Some(hash.clone()),
            error_code: None,
            initiated_by: Initiator::Manual,
            started_at: String::from("2026-01-01T00:00:00Z"),
            finished_at: String::from("2026-01-01T00:00:00Z"),
        },
    )
    .expect("manifest");
    let reference = TableRef::QueryResult {
        query_id: query_id.to_string(),
        sha256: hash,
    };
    assert_eq!(
        resolve_table_ref(workspace, &reference).expect("resolved"),
        result
    );

    let wrong_reference = TableRef::QueryResult {
        query_id: query_id.to_string(),
        sha256: String::from("00"),
    };
    let error = resolve_table_ref(workspace, &wrong_reference).expect_err("wrong hash");
    assert_eq!(error.code(), ErrorCode::InputChanged.as_str());

    fs::write(&result, b"tampered").expect("tamper");
    let error = resolve_table_ref(workspace, &reference).expect_err("tampered");
    assert_eq!(error.code(), ErrorCode::InputChanged.as_str());

    let failed_id = "20260102T000000Z-eeeeee";
    let failed = query_dir(workspace, failed_id).expect("failed dir");
    store::ensure_dir(&failed).expect("dir");
    let mut record = read_query_manifest(&query).expect("record");
    record.query_id = failed_id.to_string();
    record.status = QueryStatus::Failed;
    record.result_ref = None;
    record.result_hash = None;
    write_query_manifest(&failed, &record).expect("failed manifest");
    let error = resolve_table_ref(
        workspace,
        &TableRef::QueryResult {
            query_id: failed_id.to_string(),
            sha256: String::from("00"),
        },
    )
    .expect_err("failed query");
    assert_eq!(error.code(), ErrorCode::ResourceNotFound.as_str());
}

#[test]
fn diff_records_block_cleanup_of_their_inputs() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let reference = TableRef::WorkspaceFile {
        path: String::from("data/left.parquet"),
        sha256: String::from("00"),
    };
    let diff_id = "20260101T000000Z-abcdef";
    let diff = diff_dir(workspace, diff_id).expect("dir");
    store::ensure_dir(&diff).expect("dir");
    let record = DiffRecord {
        diff_id: diff_id.to_string(),
        left: reference.clone(),
        right: reference.clone(),
        key_columns: None,
        schema_delta: None,
        counts: None,
        result_ref: None,
        result_hash: None,
        logical_hash: None,
        status: DiffStatus::Failed,
        error_code: Some(ErrorCode::InputChanged.to_string()),
        initiated_by: Initiator::Manual,
        retry_of: None,
        started_at: String::from("2026-01-01T00:00:00Z"),
        finished_at: String::from("2026-01-01T00:00:00Z"),
    };
    write_diff_manifest(&diff, &record).expect("manifest");

    assert!(referenced_by_diff(workspace, &reference).expect("check"));
    assert!(ensure_not_referenced(workspace, &reference).is_err());
    assert!(!referenced_by_diff(
        workspace,
        &TableRef::WorkspaceFile {
            path: String::from("data/other.parquet"),
            sha256: String::from("11"),
        }
    )
    .expect("check"));
}

#[test]
fn resource_locks_report_busy_instead_of_queueing() {
    let locks = ResourceLocks {
        guards: Mutex::new(HashMap::new()),
    };
    let guard = locks.try_acquire("fake-abc123", "orders").expect("first");
    let error = locks
        .try_acquire("fake-abc123", "orders")
        .expect_err("busy");
    assert_eq!(error.code(), ErrorCode::ReadBusy.as_str());
    drop(guard);
    assert!(locks.try_acquire("fake-abc123", "orders").is_ok());
}

fn write_batch(
    workspace: &Path,
    connection_id: &str,
    resource: &str,
    extraction_id: &str,
    started_at: &str,
    status: ExtractionStatus,
) -> TableRef {
    let directory =
        extraction_dir(workspace, connection_id, resource, extraction_id).expect("batch dir");
    store::ensure_dir(&directory).expect("dir");
    let record = ExtractionRecord {
        extraction_id: extraction_id.to_string(),
        connection_id: connection_id.to_string(),
        resource: resource.to_string(),
        write_mode: ledger_core::WriteMode::Replace,
        status,
        primary_key: vec![String::from("id")],
        schema: Vec::new(),
        row_count: 2,
        bytes: 128,
        files: vec![ledger_core::BatchFile {
            path: String::from("part-0001.parquet"),
            sha256: String::from("00"),
            row_count: 2,
        }],
        logical_hash: String::from("hash"),
        cursor_before: None,
        cursor_after: None,
        initiated_by: Initiator::Manual,
        retry_of: None,
        run_id: None,
        started_at: started_at.to_string(),
        finished_at: started_at.to_string(),
    };
    write_extraction_manifest(&directory, &record).expect("manifest");
    TableRef::ExtractionBatch {
        connection_id: connection_id.to_string(),
        resource: resource.to_string(),
        extraction_id: extraction_id.to_string(),
    }
}

fn write_diff(
    workspace: &Path,
    diff_id: &str,
    started_at: &str,
    left: TableRef,
    right: TableRef,
    status: DiffStatus,
    result: Option<(&str, &str)>,
) -> PathBuf {
    let directory = diff_dir(workspace, diff_id).expect("diff dir");
    store::ensure_dir(&directory).expect("dir");
    let (result_ref, result_hash) = match result {
        Some((reference, hash)) => (Some(reference.to_string()), Some(hash.to_string())),
        None => (None, None),
    };
    let record = DiffRecord {
        diff_id: diff_id.to_string(),
        left,
        right,
        key_columns: None,
        schema_delta: None,
        counts: None,
        result_ref,
        result_hash,
        logical_hash: None,
        status,
        error_code: None,
        initiated_by: Initiator::Manual,
        retry_of: None,
        started_at: started_at.to_string(),
        finished_at: started_at.to_string(),
    };
    write_diff_manifest(&directory, &record).expect("manifest");
    directory
}

#[test]
fn lists_extractions_newest_first_and_skips_staging() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    write_batch(
        workspace,
        "fake-abc123",
        "orders",
        "20260101T000000Z-aaaaaa",
        "2026-01-01T00:00:00Z",
        ExtractionStatus::Committed,
    );
    write_batch(
        workspace,
        "fake-abc123",
        "orders",
        "20260102T000000Z-bbbbbb",
        "2026-01-02T00:00:00Z",
        ExtractionStatus::Failed,
    );
    write_batch(
        workspace,
        "fake-def456",
        "users",
        "20260103T000000Z-cccccc",
        "2026-01-03T00:00:00Z",
        ExtractionStatus::Committed,
    );
    let staging = extraction_staging_dir(workspace, "20260104T000000Z-dddddd").expect("staging");
    store::ensure_dir(&staging).expect("dir");
    write_extraction_manifest(
        &staging,
        &ExtractionRecord {
            extraction_id: String::from("20260104T000000Z-dddddd"),
            connection_id: String::from("fake-abc123"),
            resource: String::from("orders"),
            write_mode: ledger_core::WriteMode::Replace,
            status: ExtractionStatus::Committed,
            primary_key: Vec::new(),
            schema: Vec::new(),
            row_count: 0,
            bytes: 0,
            files: Vec::new(),
            logical_hash: String::new(),
            cursor_before: None,
            cursor_after: None,
            initiated_by: Initiator::Manual,
            retry_of: None,
            run_id: None,
            started_at: String::from("2026-01-04T00:00:00Z"),
            finished_at: String::from("2026-01-04T00:00:00Z"),
        },
    )
    .expect("staging manifest");

    let all = list_extractions(workspace, None, None, 50).expect("list");
    assert_eq!(all.len(), 3, "staging batches stay hidden");
    assert_eq!(all[0].extraction_id, "20260103T000000Z-cccccc");
    assert_eq!(all[2].extraction_id, "20260101T000000Z-aaaaaa");
    assert_eq!(all[1].status, ExtractionStatus::Failed);
    assert_eq!(all[0].files, 1);
    assert_eq!(
        all[0].table,
        TableRef::ExtractionBatch {
            connection_id: String::from("fake-def456"),
            resource: String::from("users"),
            extraction_id: String::from("20260103T000000Z-cccccc"),
        }
    );

    let of_connection =
        list_extractions(workspace, Some("fake-abc123"), None, 50).expect("connection");
    assert_eq!(of_connection.len(), 2);
    let of_resource = list_extractions(workspace, None, Some("users"), 50).expect("resource");
    assert_eq!(of_resource.len(), 1);
    let limited = list_extractions(workspace, None, None, 1).expect("limit");
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].extraction_id, "20260103T000000Z-cccccc");
}

#[test]
fn lists_diffs_newest_first_and_skips_staging() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let left = TableRef::WorkspaceFile {
        path: String::from("data/left.parquet"),
        sha256: String::from("00"),
    };
    write_diff(
        workspace,
        "20260101T000000Z-abcdef",
        "2026-01-01T00:00:00Z",
        left.clone(),
        left.clone(),
        DiffStatus::Succeeded,
        None,
    );
    write_diff(
        workspace,
        "20260102T000000Z-abcdef",
        "2026-01-02T00:00:00Z",
        left.clone(),
        left.clone(),
        DiffStatus::Failed,
        None,
    );
    store::ensure_dir(&diff_staging_dir(workspace, "20260103T000000Z-abcdef").expect("staging"))
        .expect("dir");

    let diffs = list_diffs(workspace, 50).expect("list");
    assert_eq!(diffs.len(), 2);
    assert_eq!(diffs[0].diff_id, "20260102T000000Z-abcdef");
    assert_eq!(list_diffs(workspace, 1).expect("limit").len(), 1);
}

#[test]
fn deleting_a_batch_that_a_diff_references_reports_read_busy() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let batch = write_batch(
        workspace,
        "fake-abc123",
        "orders",
        "20260101T000000Z-aaaaaa",
        "2026-01-01T00:00:00Z",
        ExtractionStatus::Committed,
    );
    let diff_id = "20260102T000000Z-abcdef";
    write_diff(
        workspace,
        diff_id,
        "2026-01-02T00:00:00Z",
        batch.clone(),
        batch.clone(),
        DiffStatus::Succeeded,
        None,
    );

    let error = delete_extraction(workspace, &batch).expect_err("referenced");
    assert_eq!(error.code(), ErrorCode::ReadBusy.as_str());

    delete_diff(workspace, diff_id).expect("delete diff");
    assert!(!diff_dir(workspace, diff_id).expect("dir").exists());
    delete_extraction(workspace, &batch).expect("delete batch");
    assert!(!extraction_dir(
        workspace,
        "fake-abc123",
        "orders",
        "20260101T000000Z-aaaaaa"
    )
    .expect("dir")
    .exists());

    let error = delete_extraction(workspace, &batch).expect_err("gone");
    assert_eq!(error.code(), ErrorCode::ResourceNotFound.as_str());
    let error = delete_diff(workspace, diff_id).expect_err("gone");
    assert_eq!(error.code(), ErrorCode::ResourceNotFound.as_str());
}

#[test]
fn resolve_diff_result_checks_the_recorded_hash() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let left = TableRef::WorkspaceFile {
        path: String::from("data/left.parquet"),
        sha256: String::from("00"),
    };
    let diff_id = "20260101T000000Z-abcdef";
    let diff = write_diff(
        workspace,
        diff_id,
        "2026-01-01T00:00:00Z",
        left.clone(),
        left.clone(),
        DiffStatus::Succeeded,
        Some(("result.parquet", "placeholder")),
    );
    let result = diff.join(RESULT_FILE);
    fs::write(&result, b"rows").expect("result");
    let mut record = read_diff_manifest(&diff).expect("manifest");
    record.result_hash = Some(store::sha256_hex(b"rows"));
    write_diff_manifest(&diff, &record).expect("manifest");

    assert_eq!(
        resolve_diff_result(workspace, diff_id).expect("resolved"),
        result
    );

    fs::write(&result, b"tampered").expect("tamper");
    let error = resolve_diff_result(workspace, diff_id).expect_err("changed");
    assert_eq!(error.code(), ErrorCode::InputChanged.as_str());

    let failed_id = "20260102T000000Z-abcdef";
    write_diff(
        workspace,
        failed_id,
        "2026-01-02T00:00:00Z",
        left.clone(),
        left,
        DiffStatus::Failed,
        None,
    );
    let error = resolve_diff_result(workspace, failed_id).expect_err("failed");
    assert_eq!(error.code(), ErrorCode::ResourceNotFound.as_str());
}

#[test]
fn catalog_reads_only_after_discovery() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    assert!(read_catalog(workspace, "fake-abc123")
        .expect("missing")
        .is_none());

    let catalog = Catalog {
        connection_id: String::from("fake-abc123"),
        resources: Vec::new(),
        discovered_at: String::from("2026-01-01T00:00:00Z"),
        fingerprint: String::from("fingerprint"),
    };
    store::write_json(
        &catalog_file(workspace, "fake-abc123").expect("path"),
        &catalog,
    )
    .expect("write");
    assert_eq!(
        read_catalog(workspace, "fake-abc123")
            .expect("present")
            .expect("catalog"),
        catalog
    );
}

#[test]
fn extraction_retention_keeps_twenty_per_resource_and_protects_references() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();
    let connection = "fake-abc123";
    let resource = "orders";

    let mut ids = Vec::new();
    for index in 0..(RETAINED_BATCHES_PER_RESOURCE + 2) {
        let id = format!("20260101T0000{index:02}Z-{index:06}");
        write_batch(
            workspace,
            connection,
            resource,
            &id,
            &format!("2026-01-01T00:{index:02}:00Z"),
            ExtractionStatus::Committed,
        );
        ids.push(id);
    }

    // The oldest batch is still an input of a diff record and must survive.
    let protected = TableRef::ExtractionBatch {
        connection_id: connection.to_string(),
        resource: resource.to_string(),
        extraction_id: ids[0].clone(),
    };
    write_diff(
        workspace,
        "20260102T000000Z-ref000",
        "2026-01-02T00:00:00Z",
        protected.clone(),
        protected,
        DiffStatus::Succeeded,
        None,
    );

    prune_extractions(workspace).expect("prune");

    let batches = list_extractions(workspace, Some(connection), Some(resource), 100).expect("list");
    assert_eq!(batches.len(), RETAINED_BATCHES_PER_RESOURCE + 1);
    assert!(batches.iter().any(|batch| batch.extraction_id == ids[0]));
    assert!(!batches.iter().any(|batch| batch.extraction_id == ids[1]));
}

#[test]
fn query_retention_keeps_fifty_per_project_and_protects_references() {
    let directory = tempfile::tempdir().expect("temp");
    let workspace = directory.path();

    let mut ids = Vec::new();
    for index in 0..(RETAINED_QUERIES_PER_PROJECT + 2) {
        let id = format!("20260101T0000{index:02}Z-{index:06}");
        let query = query_dir(workspace, &id).expect("query dir");
        store::ensure_dir(&query).expect("dir");
        let hash = store::sha256_hex(format!("rows-{index}").as_bytes());
        write_query_manifest(
            &query,
            &QueryRecord {
                query_id: id.clone(),
                sql: String::from("SELECT 1"),
                inputs: Vec::new(),
                max_rows: 10_000,
                status: QueryStatus::Succeeded,
                schema: Some(Vec::new()),
                row_count: Some(1),
                bytes: Some(4),
                result_ref: Some(RESULT_FILE.to_string()),
                result_hash: Some(hash),
                error_code: None,
                initiated_by: Initiator::Manual,
                started_at: format!("2026-01-01T00:{index:02}:00Z"),
                finished_at: format!("2026-01-01T00:{index:02}:00Z"),
            },
        )
        .expect("manifest");
        ids.push(id);
    }

    let oldest = query_dir(workspace, &ids[0]).expect("dir");
    let hash = read_query_manifest(&oldest).expect("record").result_hash;
    let protected = TableRef::QueryResult {
        query_id: ids[0].clone(),
        sha256: hash.expect("hash"),
    };
    write_diff(
        workspace,
        "20260102T000000Z-reqqqq",
        "2026-01-02T00:00:00Z",
        protected.clone(),
        protected,
        DiffStatus::Succeeded,
        None,
    );

    prune_queries(workspace).expect("prune");

    assert!(query_dir(workspace, &ids[0]).expect("dir").is_dir());
    assert!(!query_dir(workspace, &ids[1]).expect("dir").is_dir());
    let remaining = fs::read_dir(queries_root(workspace))
        .expect("list")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .filter(|entry| entry.file_name() != "_staging")
        .count();
    assert_eq!(remaining, RETAINED_QUERIES_PER_PROJECT + 1);
}
