//! Ordered, immutable row-level review log (ADR-040 / ADR-044).

use ledger_types::{EntryAction, ReviewEntry};
use sqlx::{Row, SqlitePool};

use crate::error::{DbError, Result};

/// Review entry fields supplied by the caller. The repository assigns the
/// transform identity, result hash and contiguous sequence inside the append
/// transaction.
#[derive(Debug, Clone)]
pub struct ReviewEntryDraft {
    pub row_id: String,
    pub action: EntryAction,
    pub actor: String,
    pub at: String,
    pub note: Option<String>,
}

fn row_from(row: &sqlx::sqlite::SqliteRow) -> Result<ReviewEntry> {
    let action = serde_json::from_value(row.try_get("action")?)?;
    let sequence: i64 = row.try_get("sequence")?;
    Ok(ReviewEntry {
        transform_id: row.try_get("transform_id")?,
        sequence: u64::try_from(sequence)
            .map_err(|_| DbError::Decode(format!("negative review sequence {sequence}")))?,
        result_hash: row.try_get("result_hash")?,
        row_id: row.try_get("row_id")?,
        action,
        actor: row.try_get("actor")?,
        at: row.try_get("at")?,
        note: row.try_get("note")?,
    })
}

async fn list_on(
    executor: &mut sqlx::SqliteConnection,
    transform_id: &str,
) -> Result<Vec<ReviewEntry>> {
    let rows = sqlx::query(
        "SELECT transform_id, sequence, result_hash, row_id, action, actor, at, note
         FROM review_entry WHERE transform_id = ? ORDER BY sequence ASC",
    )
    .bind(transform_id)
    .fetch_all(executor)
    .await?;
    rows.iter().map(row_from).collect()
}

/// Lists one transform's complete review log in sequence order.
pub async fn list(pool: &SqlitePool, transform_id: &str) -> Result<Vec<ReviewEntry>> {
    let mut connection = pool.acquire().await?;
    list_on(&mut connection, transform_id).await
}

/// Returns whether a transform has an audit log that retention must preserve.
pub async fn has_entries(pool: &SqlitePool, transform_id: &str) -> Result<bool> {
    let exists = sqlx::query("SELECT EXISTS(SELECT 1 FROM review_entry WHERE transform_id = ?)")
        .bind(transform_id)
        .fetch_one(pool)
        .await?
        .try_get::<i64, _>(0)?;
    Ok(exists != 0)
}

/// Validates and appends a batch in one transaction. `prepare` receives the
/// ordered log visible to the transaction and the next sequence; returning an
/// error rolls back the whole batch.
pub async fn append(
    pool: &SqlitePool,
    transform_id: &str,
    result_hash: &str,
    prepare: impl FnOnce(&[ReviewEntry], u64) -> Result<Vec<ReviewEntryDraft>>,
) -> Result<Vec<ReviewEntry>> {
    let mut transaction = pool.begin().await?;
    let existing = list_on(&mut transaction, transform_id).await?;
    let next_sequence = existing.last().map(|entry| entry.sequence + 1).unwrap_or(0);
    let drafts = prepare(&existing, next_sequence)?;
    if drafts.is_empty() {
        return Err(DbError::Conflict(String::from(
            "review batch must contain at least one entry",
        )));
    }

    let mut appended = Vec::with_capacity(drafts.len());
    for (offset, draft) in drafts.into_iter().enumerate() {
        let sequence = next_sequence + offset as u64;
        let action = serde_json::to_value(&draft.action)?;
        sqlx::query(
            "INSERT INTO review_entry (
                transform_id, sequence, result_hash, row_id, action, actor, at, note
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(transform_id)
        .bind(sequence as i64)
        .bind(result_hash)
        .bind(&draft.row_id)
        .bind(&action)
        .bind(&draft.actor)
        .bind(&draft.at)
        .bind(&draft.note)
        .execute(&mut *transaction)
        .await?;
        appended.push(ReviewEntry {
            transform_id: transform_id.to_string(),
            sequence,
            result_hash: result_hash.to_string(),
            row_id: draft.row_id,
            action: draft.action,
            actor: draft.actor,
            at: draft.at,
            note: draft.note,
        });
    }
    transaction.commit().await?;
    Ok(appended)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TransformRunRow;
    use ledger_types::ReviewAction;

    fn hash(byte: u8) -> String {
        format!("{:02x}", byte).repeat(32)
    }

    async fn seed_transform(pool: &SqlitePool, result_hash: &str) {
        sqlx::query("INSERT INTO parquet (sha256, size_bytes, created_at) VALUES (?, 0, 'now')")
            .bind(result_hash)
            .execute(pool)
            .await
            .expect("seed parquet");
        seed_transform_run(pool, result_hash).await;
    }

    async fn seed_transform_run(pool: &SqlitePool, result_hash: &str) {
        crate::insert_transform_run(
            pool,
            &TransformRunRow {
                transform_id: String::from("transform-1"),
                task_id: String::from("task-1"),
                node_id: String::from("transform"),
                parent_run_id: String::from("run-1"),
                name: String::from("transform"),
                implementation: String::from("SELECT 1"),
                script_hash: String::from("script"),
                inputs: serde_json::json!([]),
                requires_review: true,
                reviewable_columns: serde_json::json!([]),
                status: String::from("succeeded"),
                error_code: None,
                initiated_by: serde_json::json!({"kind":"manual"}),
                retry_of: None,
                schema: None,
                row_count: Some(1),
                bytes: Some(0),
                result_hash: Some(result_hash.to_string()),
                semantic_hash: Some(hash(2)),
                evidence_hash: None,
                started_at: String::from("2026-01-01T00:00:00Z"),
                finished_at: String::from("2026-01-01T00:00:01Z"),
            },
        )
        .await
        .expect("seed transform");
    }

    fn draft(row_id: &str) -> ReviewEntryDraft {
        ReviewEntryDraft {
            row_id: row_id.to_string(),
            action: EntryAction::Review(ReviewAction::Accept),
            actor: String::from("local"),
            at: String::from("2026-01-01T00:00:02Z"),
            note: None,
        }
    }

    #[tokio::test]
    async fn append_assigns_ordered_sequences_and_rolls_back_validation_failure() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        let result_hash = hash(1);
        seed_transform(&pool, &result_hash).await;

        let appended = append(&pool, "transform-1", &result_hash, |existing, next| {
            assert!(existing.is_empty());
            assert_eq!(next, 0);
            Ok(vec![draft("r1"), draft("r2")])
        })
        .await
        .expect("append");
        assert_eq!(
            appended
                .iter()
                .map(|entry| entry.sequence)
                .collect::<Vec<_>>(),
            [0, 1]
        );

        let error = append(&pool, "transform-1", &result_hash, |existing, next| {
            assert_eq!(existing.len(), 2);
            assert_eq!(next, 2);
            Err(DbError::Conflict(String::from("illegal action")))
        })
        .await
        .expect_err("validation failure");
        assert!(matches!(error, DbError::Conflict(_)));
        assert_eq!(list(&pool, "transform-1").await.expect("list").len(), 2);
    }
}
