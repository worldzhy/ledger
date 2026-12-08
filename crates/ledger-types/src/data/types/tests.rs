//! Round-trip tests for the cross-module types (serde contracts, snake_case
//! labels, camelCase transform record keys).

use serde_json::json;

use super::refs::{Initiator, RecordKind};
use super::transform::{
    Determination, EntryAction, ResolutionAction, ResolutionState, ReviewAction, ReviewCounts,
    ReviewState, RowState, TransformInput, TransformKind, TransformRecord, TransformStatus,
};

#[test]
fn review_state_labels_are_snake_case() {
    assert_eq!(ReviewState::Pending.label(), "pending");
    assert_eq!(ReviewState::Accepted.label(), "accepted");
    assert_eq!(ReviewState::Rejected.label(), "rejected");
}

#[test]
fn resolution_state_labels_are_snake_case() {
    assert_eq!(ResolutionState::Pending.label(), "pending");
    assert_eq!(ResolutionState::Resolved.label(), "resolved");
}

#[test]
fn determination_labels_are_snake_case() {
    assert_eq!(Determination::Determined.label(), "determined");
    assert_eq!(Determination::Undetermined.label(), "undetermined");
}

#[test]
fn review_state_serializes_to_its_label() {
    for (state, label) in [
        (ReviewState::Pending, "pending"),
        (ReviewState::Accepted, "accepted"),
        (ReviewState::Rejected, "rejected"),
    ] {
        assert_eq!(serde_json::to_value(state).unwrap(), json!(label));
    }
}

#[test]
fn entry_action_serializes_correctly() {
    let accept = EntryAction::Review(ReviewAction::Accept);
    let reject = EntryAction::Review(ReviewAction::Reject);
    let takeover = EntryAction::Takeover;
    let revert = EntryAction::Revert;
    let resolve = EntryAction::Resolution(ResolutionAction::Resolve {
        column: "classification".into(),
        value: "same_person".into(),
    });

    assert!(serde_json::to_value(&accept).is_ok());
    assert!(serde_json::to_value(&reject).is_ok());
    assert!(serde_json::to_value(&takeover).is_ok());
    assert!(serde_json::to_value(&revert).is_ok());
    assert!(serde_json::to_value(&resolve).is_ok());
}

#[test]
fn row_state_terminal_check() {
    assert!(!RowState::ReviewPending.is_terminal());
    assert!(RowState::Accepted.is_terminal());
    assert!(!RowState::Rejected.is_terminal());
    assert!(!RowState::ResolutionPending.is_terminal());
    assert!(RowState::Resolved.is_terminal());
}

#[test]
fn derive_row_state_initial() {
    use super::transform::derive_row_state;
    assert_eq!(
        derive_row_state(Determination::Determined, None),
        RowState::ReviewPending
    );
    assert_eq!(
        derive_row_state(Determination::Undetermined, None),
        RowState::ResolutionPending
    );
}

#[test]
fn derive_row_state_revert() {
    use super::transform::derive_row_state;
    assert_eq!(
        derive_row_state(Determination::Determined, Some(&EntryAction::Revert)),
        RowState::ReviewPending
    );
    assert_eq!(
        derive_row_state(Determination::Undetermined, Some(&EntryAction::Revert)),
        RowState::ResolutionPending
    );
}

#[test]
fn stored_transform_enums_reject_unknown_values() {
    assert_eq!(
        TransformKind::from_stored("declared"),
        Ok(TransformKind::Declared)
    );
    assert_eq!(
        TransformStatus::from_stored("succeeded"),
        Ok(TransformStatus::Succeeded)
    );
    assert!(TransformKind::from_stored("future-kind").is_err());
    assert!(TransformStatus::from_stored("future-status").is_err());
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
        reviewable_columns: vec!["classification".into()],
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
            review_pending: 2,
            accepted: 0,
            rejected: 0,
            resolution_pending: 0,
            resolved: 0,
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
    assert_eq!(value["reviewableColumns"], json!(["classification"]));
    assert_eq!(value["inputs"][0]["table"]["kind"], "transformResult");
    assert_eq!(value["reviewCounts"]["reviewPending"], 2);
    assert_eq!(value["status"], "succeeded");
    assert!(value.get("schema").is_none_or(|v| v.is_null()));

    let decoded: TransformRecord = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(&decoded).unwrap(), value);
}
