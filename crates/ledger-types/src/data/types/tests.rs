//! Round-trip tests for the cross-module types (serde contracts, snake_case
//! review labels, camelCase transform record keys).

use serde_json::json;

use super::refs::{Initiator, RecordKind};
use super::transform::{
    ReviewCounts, ReviewStatus, TransformInput, TransformKind, TransformRecord, TransformStatus,
};

#[test]
fn review_status_labels_are_snake_case() {
    assert_eq!(ReviewStatus::Pending.label(), "pending");
    assert_eq!(ReviewStatus::Accepted.label(), "accepted");
    assert_eq!(ReviewStatus::Rejected.label(), "rejected");
    assert_eq!(ReviewStatus::Deferred.label(), "deferred");
}

#[test]
fn review_status_serializes_to_its_label() {
    for (status, label) in [
        (ReviewStatus::Pending, "pending"),
        (ReviewStatus::Accepted, "accepted"),
        (ReviewStatus::Rejected, "rejected"),
        (ReviewStatus::Deferred, "deferred"),
    ] {
        assert_eq!(serde_json::to_value(status).unwrap(), json!(label));
    }
}

#[test]
fn record_kind_includes_transform() {
    assert_eq!(
        serde_json::to_value(RecordKind::Transform).unwrap(),
        json!("transform")
    );
}

#[test]
fn transform_record_uses_camel_case_keys_and_round_trips() {
    let record = TransformRecord {
        transform_id: "a1".into(),
        kind: TransformKind::Declared,
        node_id: Some("phone-dedupe".into()),
        parent_run_id: Some("run1".into()),
        name: "phone-dedupe".into(),
        implementation: "SELECT 1".into(),
        script_hash: "sha".into(),
        requires_review: true,
        inputs: vec![TransformInput {
            table: super::extraction::DatasetRef::TransformResult {
                transform_id: "a0".into(),
                semantic_hash: "lh".into(),
            },
            alias: None,
        }],
        schema: None,
        row_count: Some(2),
        bytes: Some(1024),
        result_ref: Some("result.parquet".into()),
        result_hash: Some("rh".into()),
        semantic_hash: Some("lh".into()),
        evidence_ref: Some("evidence.parquet".into()),
        review_counts: Some(ReviewCounts {
            pending: 2,
            accepted: 0,
            rejected: 0,
            deferred: 0,
        }),
        status: TransformStatus::Succeeded,
        error_code: None,
        initiated_by: Initiator::Agent {
            session_id: "s1".into(),
            tool_call_id: "tc1".into(),
        },
        retry_of: None,
        max_rows: None,
        started_at: "t0".into(),
        finished_at: "t1".into(),
    };

    let value = serde_json::to_value(&record).unwrap();
    assert_eq!(value["transformId"], "a1");
    assert_eq!(value["kind"], "declared");
    assert_eq!(value["parentRunId"], "run1");
    assert_eq!(value["requiresReview"], true);
    assert_eq!(value["inputs"][0]["table"]["kind"], "transformResult");
    assert_eq!(value["reviewCounts"]["pending"], 2);
    assert_eq!(value["status"], "succeeded");
    // Optional fields serialize as null or are absent; round-trip must still restore None.
    assert!(value.get("schema").is_none_or(|v| v.is_null()));

    let decoded: TransformRecord = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(&decoded).unwrap(), value);
}
