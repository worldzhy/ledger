//! Independent container Run persistence (ADR-044).
//!
//! Structured run state, verification, rules and snapshot metadata commit in
//! one transaction. Stdout/stderr contents stay in their log files; readers
//! return their paths and the runtime hydrates bounded output previews.

use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::{Row, SqlitePool};

use ledger_types::{
    Artifact, ArtifactChange, CheckRuleResult, CheckStatus, DependencyInfo, EngineKind,
    GeneratedFile, MountSpec, NetworkPolicy, OutputStream, RunRecord, SnapshotGranularity,
    SnapshotInfo, VerificationResult,
};

use crate::error::{DbError, Result};

/// The workspace domain captured by one snapshot file entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotFileKind {
    Root,
    Generated,
}

impl SnapshotFileKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Generated => "generated",
        }
    }

    fn from_stored(value: &str) -> Result<Self> {
        match value {
            "root" => Ok(Self::Root),
            "generated" => Ok(Self::Generated),
            _ => Err(DbError::Decode(format!(
                "snapshot_file.kind: unknown value `{value}`"
            ))),
        }
    }
}

/// One logical file version fixed by a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotFileRow {
    pub kind: SnapshotFileKind,
    pub logical_path: String,
    pub content_hash: String,
}

const SELECT_COLS: &str = concat!(
    "run_id, started_at, finished_at, duration_ms, engine, engine_version, ",
    "image, image_digest, network, limits, command, task_id, working_directory, ",
    "exit_code, timed_out, stdout_path, stderr_path, content_hash, ",
    "dependency_lock_hash, dependencies, deliver"
);

/// Inserts a complete run and all owned records atomically.
///
/// `snapshot_files` may include both root files and immutable Generated
/// versions. Supplying entries without `record.snapshot` is rejected.
pub async fn insert(
    pool: &SqlitePool,
    record: &RunRecord,
    snapshot_files: &[SnapshotFileRow],
) -> Result<()> {
    insert_with_generated(pool, record, snapshot_files, &[], &[]).await
}

/// Inserts a Run and applies all of its Generated current changes in one
/// transaction. Immutable objects must already have been staged.
pub async fn insert_with_generated(
    pool: &SqlitePool,
    record: &RunRecord,
    snapshot_files: &[SnapshotFileRow],
    generated_files: &[GeneratedFile],
    generated_deletions: &[String],
) -> Result<()> {
    if record.snapshot.is_none() && !snapshot_files.is_empty() {
        return Err(DbError::Other(
            "snapshot files require snapshot metadata".to_string(),
        ));
    }

    let dependencies = record
        .dependencies
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let deliver = record
        .deliver
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let limits = serde_json::to_string(&record.limits)?;

    let mut transaction = pool.begin().await?;
    sqlx::query(&format!(
        "INSERT INTO run ({SELECT_COLS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    ))
    .bind(&record.id)
    .bind(&record.started_at)
    .bind(&record.finished_at)
    .bind(stored_u64(record.duration_ms, "run.duration_ms")?)
    .bind(engine_kind(record.engine))
    .bind(&record.engine_version)
    .bind(&record.image)
    .bind(&record.image_digest)
    .bind(network_policy(record.network))
    .bind(limits)
    .bind(&record.command)
    .bind(&record.task_id)
    .bind(&record.working_directory)
    .bind(record.exit_code)
    .bind(record.timed_out)
    .bind(&record.stdout.path)
    .bind(&record.stderr.path)
    .bind(&record.content_hash)
    .bind(&record.dependency_lock_hash)
    .bind(dependencies)
    .bind(deliver)
    .execute(&mut *transaction)
    .await?;

    for (ordinal, mount) in record.mounts.iter().enumerate() {
        sqlx::query("INSERT INTO run_mount (run_id, ordinal, mount) VALUES (?, ?, ?)")
            .bind(&record.id)
            .bind(stored_usize(ordinal, "run_mount.ordinal")?)
            .bind(serde_json::to_string(mount)?)
            .execute(&mut *transaction)
            .await?;
    }

    for artifact in &record.artifacts {
        sqlx::query(
            "INSERT INTO run_artifact (run_id, path, size_bytes, content_hash, change)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&record.id)
        .bind(&artifact.path)
        .bind(stored_u64(artifact.size_bytes, "run_artifact.size_bytes")?)
        .bind(&artifact.content_hash)
        .bind(artifact_change(artifact.change))
        .execute(&mut *transaction)
        .await?;
    }

    if let Some(verification) = &record.verification {
        sqlx::query(
            "INSERT INTO run_verification
                (run_id, rules_hash, rules, applicable, passed, evaluated_at, duration_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&record.id)
        .bind(&verification.rules_hash)
        .bind(&verification.rules_snapshot)
        .bind(verification.applicable)
        .bind(verification.passed)
        .bind(&verification.evaluated_at)
        .bind(stored_u64(
            verification.duration_ms,
            "run_verification.duration_ms",
        )?)
        .execute(&mut *transaction)
        .await?;

        for rule in &verification.rules {
            sqlx::query(
                "INSERT INTO run_rule_result (run_id, ordinal, rule, target, status, detail)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&record.id)
            .bind(stored_usize(rule.index, "run_rule_result.ordinal")?)
            .bind(&rule.rule)
            .bind(&rule.target)
            .bind(check_status(rule.status))
            .bind(&rule.detail)
            .execute(&mut *transaction)
            .await?;
        }
    }

    if let Some(snapshot) = &record.snapshot {
        sqlx::query(
            "INSERT INTO snapshot
                (snapshot_id, run_id, granularity, path, file_count, total_bytes)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&snapshot.id)
        .bind(&record.id)
        .bind(snapshot_granularity(snapshot.granularity))
        .bind(&snapshot.path)
        .bind(stored_u64(snapshot.file_count, "snapshot.file_count")?)
        .bind(stored_u64(snapshot.total_bytes, "snapshot.total_bytes")?)
        .execute(&mut *transaction)
        .await?;

        for file in snapshot_files {
            sqlx::query(
                "INSERT INTO snapshot_file (snapshot_id, kind, logical_path, content_hash)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(&snapshot.id)
            .bind(file.kind.as_str())
            .bind(&file.logical_path)
            .bind(&file.content_hash)
            .execute(&mut *transaction)
            .await?;
        }
    }

    crate::content::commit_run_generated(
        &mut transaction,
        &record.id,
        generated_files,
        generated_deletions,
    )
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// Fetches one run with mounts, artifacts, verification and snapshot metadata.
/// Log previews are deliberately empty; the runtime loads them with a bound.
pub async fn get(pool: &SqlitePool, run_id: &str) -> Result<Option<RunRecord>> {
    let row = sqlx::query(&format!("SELECT {SELECT_COLS} FROM run WHERE run_id = ?"))
        .bind(run_id)
        .fetch_optional(pool)
        .await?;
    match row {
        Some(row) => record_from_row(pool, &row).await.map(Some),
        None => Ok(None),
    }
}

/// Lists runs newest first, with the same owned records as [`get`].
pub async fn list(pool: &SqlitePool, limit: usize) -> Result<Vec<RunRecord>> {
    let rows = sqlx::query(&format!(
        "SELECT {SELECT_COLS} FROM run ORDER BY started_at DESC, run_id DESC LIMIT ?"
    ))
    .bind(limit.min(i64::MAX as usize) as i64)
    .fetch_all(pool)
    .await?;
    let mut records = Vec::with_capacity(rows.len());
    for row in &rows {
        records.push(record_from_row(pool, row).await?);
    }
    Ok(records)
}

/// Captures the current Generated logical versions before a run starts.
pub async fn current_generated_snapshot_files(pool: &SqlitePool) -> Result<Vec<SnapshotFileRow>> {
    let rows =
        sqlx::query("SELECT logical_path, current_hash FROM generated_file ORDER BY logical_path")
            .fetch_all(pool)
            .await?;
    rows.iter()
        .map(|row| {
            Ok(SnapshotFileRow {
                kind: SnapshotFileKind::Generated,
                logical_path: row.try_get("logical_path")?,
                content_hash: row.try_get("current_hash")?,
            })
        })
        .collect()
}

/// Returns the root and Generated logical versions fixed by a snapshot.
pub async fn list_snapshot_files(
    pool: &SqlitePool,
    snapshot_id: &str,
) -> Result<Vec<SnapshotFileRow>> {
    let rows = sqlx::query(
        "SELECT kind, logical_path, content_hash FROM snapshot_file
         WHERE snapshot_id = ? ORDER BY kind, logical_path",
    )
    .bind(snapshot_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(SnapshotFileRow {
                kind: SnapshotFileKind::from_stored(row.try_get("kind")?)?,
                logical_path: row.try_get("logical_path")?,
                content_hash: row.try_get("content_hash")?,
            })
        })
        .collect()
}

async fn record_from_row(pool: &SqlitePool, row: &sqlx::sqlite::SqliteRow) -> Result<RunRecord> {
    let run_id: String = row.try_get("run_id")?;
    let engine: String = row.try_get("engine")?;
    let network: String = row.try_get("network")?;
    let limits: String = row.try_get("limits")?;
    let dependencies: Option<String> = row.try_get("dependencies")?;
    let deliver: Option<String> = row.try_get("deliver")?;

    let mount_rows = sqlx::query("SELECT mount FROM run_mount WHERE run_id = ? ORDER BY ordinal")
        .bind(&run_id)
        .fetch_all(pool)
        .await?;
    let mounts = mount_rows
        .iter()
        .map(|row| {
            let json: String = row.try_get("mount")?;
            decode_json("run_mount.mount", &json)
        })
        .collect::<Result<Vec<MountSpec>>>()?;

    let artifact_rows = sqlx::query(
        "SELECT path, size_bytes, content_hash, change FROM run_artifact
         WHERE run_id = ? ORDER BY path",
    )
    .bind(&run_id)
    .fetch_all(pool)
    .await?;
    let artifacts = artifact_rows
        .iter()
        .map(|row| {
            let change: String = row.try_get("change")?;
            Ok(Artifact {
                path: row.try_get("path")?,
                size_bytes: read_u64(row, "size_bytes", "run_artifact.size_bytes")?,
                content_hash: row.try_get("content_hash")?,
                change: decode_enum("run_artifact.change", &change)?,
            })
        })
        .collect::<Result<Vec<Artifact>>>()?;

    let verification_row = sqlx::query(
        "SELECT run_id, rules_hash, rules, applicable, passed, evaluated_at, duration_ms
         FROM run_verification WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_optional(pool)
    .await?;
    let verification = match verification_row {
        Some(row) => Some(verification_from_row(pool, &row).await?),
        None => None,
    };

    let snapshot_row = sqlx::query(
        "SELECT snapshot_id, granularity, path, file_count, total_bytes
         FROM snapshot WHERE run_id = ?",
    )
    .bind(&run_id)
    .fetch_optional(pool)
    .await?;
    let snapshot = snapshot_row
        .as_ref()
        .map(|row| {
            let granularity: String = row.try_get("granularity")?;
            Ok::<SnapshotInfo, DbError>(SnapshotInfo {
                id: row.try_get("snapshot_id")?,
                granularity: decode_enum("snapshot.granularity", &granularity)?,
                path: row.try_get("path")?,
                file_count: read_u64(row, "file_count", "snapshot.file_count")?,
                total_bytes: read_u64(row, "total_bytes", "snapshot.total_bytes")?,
            })
        })
        .transpose()?;

    Ok(RunRecord {
        id: run_id,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        duration_ms: read_u64(row, "duration_ms", "run.duration_ms")?,
        engine: decode_enum("run.engine", &engine)?,
        engine_version: row.try_get("engine_version")?,
        image: row.try_get("image")?,
        image_digest: row.try_get("image_digest")?,
        mounts,
        network: decode_enum("run.network", &network)?,
        limits: decode_json("run.limits", &limits)?,
        command: row.try_get("command")?,
        task_id: row.try_get("task_id")?,
        working_directory: row.try_get("working_directory")?,
        exit_code: row.try_get("exit_code")?,
        timed_out: row.try_get("timed_out")?,
        stdout: stored_stream(row.try_get("stdout_path")?),
        stderr: stored_stream(row.try_get("stderr_path")?),
        artifacts,
        content_hash: row.try_get("content_hash")?,
        dependency_lock_hash: row.try_get("dependency_lock_hash")?,
        snapshot,
        dependencies: dependencies
            .as_deref()
            .map(|json| decode_json::<DependencyInfo>("run.dependencies", json))
            .transpose()?,
        verification,
        deliver: deliver
            .as_deref()
            .map(|json| decode_json("run.deliver", json))
            .transpose()?,
    })
}

async fn verification_from_row(
    pool: &SqlitePool,
    row: &sqlx::sqlite::SqliteRow,
) -> Result<VerificationResult> {
    let run_id: String = row.try_get("run_id")?;
    let rule_rows = sqlx::query(
        "SELECT ordinal, rule, target, status, detail FROM run_rule_result
         WHERE run_id = ? ORDER BY ordinal",
    )
    .bind(&run_id)
    .fetch_all(pool)
    .await?;
    let rules = rule_rows
        .iter()
        .map(|row| {
            let status: String = row.try_get("status")?;
            Ok(CheckRuleResult {
                index: read_usize(row, "ordinal", "run_rule_result.ordinal")?,
                rule: row.try_get("rule")?,
                target: row.try_get("target")?,
                status: decode_enum("run_rule_result.status", &status)?,
                detail: row.try_get("detail")?,
            })
        })
        .collect::<Result<Vec<CheckRuleResult>>>()?;

    Ok(VerificationResult {
        rules_hash: row.try_get("rules_hash")?,
        rules_snapshot: row.try_get("rules")?,
        applicable: row.try_get("applicable")?,
        passed: row.try_get("passed")?,
        evaluated_at: row.try_get("evaluated_at")?,
        duration_ms: read_u64(row, "duration_ms", "run_verification.duration_ms")?,
        rules,
    })
}

fn stored_stream(path: String) -> OutputStream {
    OutputStream {
        path,
        inline: None,
        bytes: 0,
    }
}

fn decode_json<T: DeserializeOwned>(column: &str, json: &str) -> Result<T> {
    serde_json::from_str(json)
        .map_err(|error| DbError::Decode(format!("{column}: invalid JSON: {error}")))
}

fn decode_enum<T: DeserializeOwned>(column: &str, value: &str) -> Result<T> {
    serde_json::from_value(Value::String(value.to_string()))
        .map_err(|error| DbError::Decode(format!("{column}: {error}")))
}

fn engine_kind(value: EngineKind) -> &'static str {
    match value {
        EngineKind::Docker => "docker",
        EngineKind::Podman => "podman",
    }
}

fn network_policy(value: NetworkPolicy) -> &'static str {
    match value {
        NetworkPolicy::Enabled => "enabled",
        NetworkPolicy::Disabled => "disabled",
    }
}

fn artifact_change(value: ArtifactChange) -> &'static str {
    match value {
        ArtifactChange::Created => "created",
        ArtifactChange::Modified => "modified",
        ArtifactChange::Deleted => "deleted",
    }
}

fn check_status(value: CheckStatus) -> &'static str {
    match value {
        CheckStatus::Passed => "passed",
        CheckStatus::Failed => "failed",
        CheckStatus::Error => "error",
    }
}

fn snapshot_granularity(value: SnapshotGranularity) -> &'static str {
    match value {
        SnapshotGranularity::Full => "full",
    }
}

fn stored_u64(value: u64, column: &str) -> Result<i64> {
    i64::try_from(value).map_err(|_| DbError::Other(format!("{column} exceeds SQLite INTEGER")))
}

fn stored_usize(value: usize, column: &str) -> Result<i64> {
    i64::try_from(value).map_err(|_| DbError::Other(format!("{column} exceeds SQLite INTEGER")))
}

fn read_u64(row: &sqlx::sqlite::SqliteRow, name: &str, column: &str) -> Result<u64> {
    let value: i64 = row.try_get(name)?;
    u64::try_from(value).map_err(|_| DbError::Decode(format!("{column}: negative value {value}")))
}

fn read_usize(row: &sqlx::sqlite::SqliteRow, name: &str, column: &str) -> Result<usize> {
    let value: i64 = row.try_get(name)?;
    usize::try_from(value)
        .map_err(|_| DbError::Decode(format!("{column}: invalid ordinal {value}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{DependencyKind, ResourceLimits};

    fn record(id: &str) -> RunRecord {
        RunRecord {
            id: id.to_string(),
            started_at: "2026-12-09T00:00:00Z".to_string(),
            finished_at: "2026-12-09T00:00:01Z".to_string(),
            duration_ms: 1000,
            engine: EngineKind::Docker,
            engine_version: "28.5.1".to_string(),
            image: "ledger:latest".to_string(),
            image_digest: "sha256:test".to_string(),
            mounts: vec![MountSpec {
                host_path: "/project".to_string(),
                container_path: "/workspace".to_string(),
                read_only: false,
            }],
            network: NetworkPolicy::Disabled,
            limits: ResourceLimits::default(),
            command: "python transform.py".to_string(),
            task_id: Some("task-independent-of-task-run".to_string()),
            working_directory: "/workspace".to_string(),
            exit_code: Some(0),
            timed_out: false,
            stdout: OutputStream {
                path: "/project/.ledger/runs/run-1/stdout.log".to_string(),
                inline: Some("out".to_string()),
                bytes: 3,
            },
            stderr: OutputStream {
                path: "/project/.ledger/runs/run-1/stderr.log".to_string(),
                inline: Some("err".to_string()),
                bytes: 3,
            },
            artifacts: vec![
                Artifact {
                    path: "created.txt".to_string(),
                    size_bytes: 4,
                    content_hash: "a".repeat(64),
                    change: ArtifactChange::Created,
                },
                Artifact {
                    path: "deleted.txt".to_string(),
                    size_bytes: 0,
                    content_hash: String::new(),
                    change: ArtifactChange::Deleted,
                },
            ],
            content_hash: "c".repeat(64),
            dependency_lock_hash: Some("d".repeat(64)),
            snapshot: Some(SnapshotInfo {
                id: id.to_string(),
                granularity: SnapshotGranularity::Full,
                path: format!("/project/.ledger/snapshots/{id}"),
                file_count: 1,
                total_bytes: 4,
            }),
            dependencies: Some(DependencyInfo {
                kind: DependencyKind::Python,
                manifest_path: "requirements.txt".to_string(),
                lock_path: "uv.lock".to_string(),
                lock_hash: "d".repeat(64),
                platform: "linux/arm64".to_string(),
                package_index: "https://pypi.org/simple".to_string(),
                cache_key: "cache".to_string(),
                cache_hit: true,
                duration_ms: 5,
                lock_log: None,
                install_log: None,
            }),
            verification: Some(VerificationResult {
                rules_hash: "e".repeat(64),
                rules_snapshot: "{\"rules\":[{\"equals\":1,\"type\":\"rowCount\"}]}".to_string(),
                applicable: true,
                passed: false,
                evaluated_at: "2026-12-09T00:00:01Z".to_string(),
                duration_ms: 2,
                rules: vec![CheckRuleResult {
                    index: 0,
                    rule: "rowCount".to_string(),
                    target: "table.csv".to_string(),
                    status: CheckStatus::Failed,
                    detail: "actual 0, expected 1".to_string(),
                }],
            }),
            deliver: None,
        }
    }

    #[tokio::test]
    async fn complete_run_roundtrip_and_snapshot_file_contract() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        let record = record("run-1");
        let files = vec![
            SnapshotFileRow {
                kind: SnapshotFileKind::Root,
                logical_path: "input.csv".to_string(),
                content_hash: "a".repeat(64),
            },
            SnapshotFileRow {
                kind: SnapshotFileKind::Generated,
                logical_path: "reports/result.csv".to_string(),
                content_hash: "b".repeat(64),
            },
        ];
        insert(&pool, &record, &files).await.expect("insert");

        let loaded = get(&pool, "run-1").await.expect("get").expect("record");
        assert_eq!(loaded.id, record.id);
        assert_eq!(loaded.mounts.len(), 1);
        assert_eq!(
            serde_json::to_value(&loaded.artifacts).expect("artifacts json"),
            serde_json::to_value(&record.artifacts).expect("artifacts json")
        );
        assert!(loaded.dependencies.is_some());
        assert_eq!(
            serde_json::to_value(&loaded.verification).expect("verification json"),
            serde_json::to_value(&record.verification).expect("verification json")
        );
        assert_eq!(
            serde_json::to_value(&loaded.snapshot).expect("snapshot json"),
            serde_json::to_value(&record.snapshot).expect("snapshot json")
        );
        assert_eq!(loaded.stdout.path, record.stdout.path);
        assert_eq!(loaded.stdout.inline, None);
        assert_eq!(
            list_snapshot_files(&pool, "run-1").await.expect("files"),
            vec![files[1].clone(), files[0].clone()]
        );

        let task_run_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_run")
            .fetch_one(&pool)
            .await
            .expect("count task_run");
        assert_eq!(task_run_count, 0, "Run must not create a task_run");
    }

    #[tokio::test]
    async fn list_is_bounded_and_newest_first() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        insert(&pool, &record("run-old"), &[]).await.expect("old");
        let mut newer = record("run-new");
        newer.started_at = "2026-12-09T00:01:00Z".to_string();
        newer.snapshot = None;
        insert(&pool, &newer, &[]).await.expect("new");

        let records = list(&pool, 1).await.expect("list");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, "run-new");
    }

    #[tokio::test]
    async fn generated_snapshot_capture_uses_current_logical_versions() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        sqlx::query(
            "INSERT INTO generated_file_version
                (logical_path, content_hash, size_bytes, created_at)
             VALUES ('report.csv', ?, 4, '2026-12-09T00:00:00Z')",
        )
        .bind("a".repeat(64))
        .execute(&pool)
        .await
        .expect("version");
        sqlx::query(
            "INSERT INTO generated_file
                (logical_path, current_hash, size_bytes, source, updated_at)
             VALUES ('report.csv', ?, 4, 'agent', '2026-12-09T00:00:00Z')",
        )
        .bind("a".repeat(64))
        .execute(&pool)
        .await
        .expect("current");

        assert_eq!(
            current_generated_snapshot_files(&pool)
                .await
                .expect("capture"),
            vec![SnapshotFileRow {
                kind: SnapshotFileKind::Generated,
                logical_path: "report.csv".to_string(),
                content_hash: "a".repeat(64),
            }]
        );
    }

    #[tokio::test]
    async fn invalid_snapshot_file_rolls_back_run_and_generated_changes() {
        let directory = tempfile::tempdir().expect("tempdir");
        let pool = crate::open(directory.path()).await.expect("open");
        let store = crate::ContentStore::new(directory.path(), pool.clone())
            .await
            .expect("store");
        let modified_before = store
            .put_generated("modified.txt", b"old", "test", None, None)
            .await
            .expect("old modified current");
        let deleted_before = store
            .put_generated("deleted.txt", b"keep", "test", None, None)
            .await
            .expect("deleted current");
        let modified_after = store
            .stage_run_generated("modified.txt", b"new", "run-rollback")
            .await
            .expect("stage modified");
        let created_after = store
            .stage_run_generated("created.txt", b"created", "run-rollback")
            .await
            .expect("stage created");
        let files = [SnapshotFileRow {
            kind: SnapshotFileKind::Root,
            logical_path: "bad.txt".to_string(),
            content_hash: "not-a-sha256".to_string(),
        }];

        insert_with_generated(
            &pool,
            &record("run-rollback"),
            &files,
            &[modified_after.clone(), created_after.clone()],
            &[deleted_before.logical_path.clone()],
        )
        .await
        .expect_err("invalid hash must fail");

        assert!(get(&pool, "run-rollback").await.expect("get").is_none());
        let artifacts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM run_artifact")
            .fetch_one(&pool)
            .await
            .expect("count");
        assert_eq!(artifacts, 0);
        assert_eq!(
            store
                .get_generated("modified.txt")
                .await
                .expect("modified current")
                .expect("present")
                .current_hash,
            modified_before.current_hash
        );
        assert_eq!(
            store
                .get_generated("deleted.txt")
                .await
                .expect("deleted current")
                .expect("deletion rolled back")
                .current_hash,
            deleted_before.current_hash
        );
        assert!(store
            .get_generated("created.txt")
            .await
            .expect("created current")
            .is_none());
        assert!(store
            .generated_version(&modified_after.logical_path, &modified_after.current_hash)
            .await
            .expect("modified version")
            .is_none());
        assert!(store
            .generated_version(&created_after.logical_path, &created_after.current_hash)
            .await
            .expect("created version")
            .is_none());
    }
}
