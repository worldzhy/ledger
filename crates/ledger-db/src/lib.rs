//! Per-project SQLite metadata store (ADR-029).
//!
//! Every project gets one `ledger.db` under its root. Parquet files live
//! alongside in a content-addressed `parquet/` directory; this crate owns
//! the metadata tables and the blob store's index.

mod backup;
mod connection;
mod deliverable;
mod diff_run;
mod error;
mod extraction;
mod extraction_watermark;
mod parquet_store;
mod task;
mod task_run;
mod transform_run;

pub use backup::{
    attach_run, delete as delete_backup, get as get_backup, insert as insert_backup,
    list as list_backups, BackupRow,
};
pub use connection::{get as get_connection, upsert as upsert_connection, ConnectionRow};
pub use deliverable::{
    approve as approve_deliverable, cancel_pending as cancel_pending_deliverables,
    delete_by_run as delete_deliverables, get as get_deliverable, list_by_run as list_deliverables,
    list_for_runs as list_deliverables_for_runs, mark_status as mark_deliverable_status,
    record_measurement as record_deliverable, stamp_executed as stamp_deliverable_executed,
    DeliverableRow, APPROVED as DELIVERABLE_APPROVED,
    AWAITING_CONFIRMATION as DELIVERABLE_AWAITING, CANCELLED as DELIVERABLE_CANCELLED,
    COMPLETED as DELIVERABLE_COMPLETED, FAILED as DELIVERABLE_FAILED,
    RUNNING as DELIVERABLE_RUNNING,
};
pub use diff_run::{
    delete as delete_diff_run, get as get_diff_run, insert as insert_diff_run,
    list as list_diff_runs, DiffRunRow,
};
pub use error::{DbError, Result};
pub use extraction::{
    count_by_file_hash, delete as delete_extraction, get as get_extraction,
    insert as insert_extraction, list as list_extractions, ExtractionRow,
};
pub use extraction_watermark::{
    get as get_watermark, list_for_connection as list_watermarks, upsert as upsert_watermark,
    ExtractionWatermarkRow,
};
pub use parquet_store::ParquetStore;
pub use task::{
    can_transition as task_can_transition, delete as delete_task, finalize as finalize_task,
    get as get_task, insert as insert_task, list as list_tasks, set_pinned as set_task_pinned,
    update_dag as update_task_dag, update_status as update_task_status, TaskRow,
};
pub use task_run::{
    delete as delete_task_run, get as get_task_run, insert as insert_task_run,
    list_by_phase as list_task_runs_by_phase, list_by_status as list_task_runs_by_status,
    list_by_task_id as list_task_runs_by_task, update_approval as update_task_run_approval,
    update_dag_state as update_task_run_dag_state, update_status as update_task_run_status,
    TaskRunPhase, TaskRunRow,
};
pub use transform_run::{
    delete as delete_transform_run, get as get_transform_run, insert as insert_transform_run,
    list as list_transform_runs, list_by_kind as list_transform_runs_by_kind,
    update_review as update_transform_review, TransformRunRow,
};

use std::path::{Path, PathBuf};

use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;

/// Resolves the per-project ledger root (ADR-029). Mirrors
/// `ledger_settings::ledger_dir` — kept local to avoid pulling that crate
/// into ledger-db's dependency graph.
fn project_ledger_root(project_dir: &Path) -> PathBuf {
    let name = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("default")
        .to_string();
    let root = match std::env::var_os("LEDGER_HOME") {
        Some(home) => PathBuf::from(home),
        None => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".ledger")
        }
    };
    root.join("projects").join(name)
}

/// Current schema version stamped into `PRAGMA user_version`.
///
/// Dev stage: bump this whenever `schema.sql` changes. Mismatch on open
/// triggers a full delete-and-rebuild — data is disposable until external
/// testing. When we go live, freeze this as baseline 0001 and switch back
/// to incremental migrations.
pub const SCHEMA_VERSION: i64 = 8;

/// Opens (or creates) the project's `ledger.db`.
///
/// `project_dir` is the user-selected project directory. The db file lives
/// at `~/.ledger/projects/<project-dir-name>/ledger.db` (or under
/// `$LEDGER_HOME` in tests).
///
/// If the existing db's `PRAGMA user_version` does not match
/// [`SCHEMA_VERSION`], the file is deleted and rebuilt from scratch — we
/// are pre-launch and project rows are disposable.
pub async fn open(project_dir: &Path) -> Result<SqlitePool> {
    let root = project_ledger_root(project_dir);
    std::fs::create_dir_all(&root)
        .map_err(|error| DbError::Io(format!("cannot create ledger root `{root:?}`: {error}")))?;
    let db_path = root.join("ledger.db");
    if db_path.exists() && !db_schema_matches(&db_path).await {
        std::fs::remove_file(&db_path).map_err(|error| {
            DbError::Io(format!(
                "cannot remove stale ledger.db `{db_path:?}`: {error}"
            ))
        })?;
    }
    let options = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1) // SQLite: single writer, serialize all access
        .connect_with(options)
        .await
        .map_err(|error| DbError::Connection(format!("{error}")))?;
    ensure_schema(&pool).await?;
    Ok(pool)
}

/// Opens the db read-only and checks its `PRAGMA user_version`.
async fn db_schema_matches(db_path: &Path) -> bool {
    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .read_only(true)
        .foreign_keys(true);
    let Ok(pool) = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
    else {
        return false;
    };
    let row: std::result::Result<(i64,), _> =
        sqlx::query_as("PRAGMA user_version").fetch_one(&pool).await;
    matches!(row, Ok((v,)) if v == SCHEMA_VERSION)
}

/// Creates tables if they do not exist yet, then stamps user_version.
async fn ensure_schema(pool: &SqlitePool) -> Result<()> {
    let row: (i64,) = sqlx::query_as("PRAGMA user_version")
        .fetch_one(pool)
        .await?;
    if row.0 != SCHEMA_VERSION {
        // Fresh db (or just-deleted stale one): run the consolidated schema.
        sqlx::query(include_str!("schema.sql"))
            .execute(pool)
            .await
            .map_err(|error| DbError::Connection(format!("schema init failed: {error}")))?;
        sqlx::query(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// Synchronous entry: opens the db on a short-lived dedicated runtime and runs
/// `op` to completion. Used by legacy sync callers (transform registration,
/// workbench) that cannot await. Do **not** call from within an async task —
/// use [`open`] directly.
pub fn run_sync<T>(
    project_root: &Path,
    op: impl FnOnce(SqlitePool) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send>>
        + Send
        + 'static,
) -> Result<T>
where
    T: Send + 'static,
{
    // Run on a fresh OS thread. If the caller is inside a tokio runtime
    // (e.g. a sync function invoked from an `async fn` under `#[tokio::test]`),
    // tokio refuses `block_on` on the current thread regardless of whether
    // we create a new Runtime — we have to move off the runtime's thread.
    let project_root = project_root.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(r) => r,
            Err(error) => {
                let _ = tx.send(Err(DbError::Other(format!(
                    "runtime build failed: {error}"
                ))));
                return;
            }
        };
        let result = runtime.block_on(async move {
            let pool = open(&project_root).await?;
            op(pool).await
        });
        let _ = tx.send(result);
    });
    rx.recv()
        .map_err(|error| DbError::Other(format!("handoff join failed: {error}")))?
}
