//! Per-project SQLite metadata store (ADR-029).
//!
//! Every project gets one `ledger.db` under its root. Parquet files live
//! alongside in a content-addressed `parquet/` directory; this crate owns
//! the metadata tables and the blob store's index.

mod analysis_dag;
mod backup;
mod connection;
mod diff_run;
mod error;
mod extraction;
mod migrate;
mod parquet_store;
mod query_run;
mod task;
mod extraction_watermark;
mod task_run;

pub use analysis_dag::{
    insert as insert_analysis_dag, get as get_analysis_dag, list_by_task as list_analysis_dags_by_task,
    AnalysisDagRow,
};
pub use backup::{attach_run, delete as delete_backup, get as get_backup, insert as insert_backup, list as list_backups, BackupRow};
pub use connection::{get as get_connection, upsert as upsert_connection, ConnectionRow};
pub use diff_run::{
    delete as delete_diff_run, insert as insert_diff_run, get as get_diff_run,
    list as list_diff_runs, DiffRunRow,
};
pub use error::{DbError, Result};
pub use extraction::{
    count_by_file_hash, delete as delete_extraction, insert as insert_extraction,
    get as get_extraction, list as list_extractions, ExtractionRow,
};
pub use migrate::MIGRATIONS;
pub use parquet_store::ParquetStore;
pub use query_run::{
    delete as delete_query_run, insert as insert_query_run, get as get_query_run,
    list as list_query_runs, QueryRunRow,
};
pub use extraction_watermark::{
    get as get_watermark, list_for_connection as list_watermarks, upsert as upsert_watermark,
    ExtractionWatermarkRow,
};
pub use task::{
    delete as delete_task, insert as insert_task, get as get_task, list as list_tasks,
    update_status as update_task_status, TaskRow,
};
pub use task_run::{
    delete as delete_task_run, get as get_task_run, insert as insert_task_run,
    list_by_phase as list_task_runs_by_phase, update_approval as update_task_run_approval,
    update_review as update_task_run_review, update_status as update_task_run_status,
    TaskRunPhase, TaskRunRow,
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

/// Opens (or creates) the project's `ledger.db` and runs pending migrations.
///
/// `project_dir` is the user-selected project directory. The db file lives
/// at `~/.ledger/projects/<project-dir-name>/ledger.db` (or under
/// `$LEDGER_HOME` in tests).
pub async fn open(project_dir: &Path) -> Result<SqlitePool> {
    let root = project_ledger_root(project_dir);
    std::fs::create_dir_all(&root).map_err(|error| {
        DbError::Io(format!("cannot create ledger root `{root:?}`: {error}"))
    })?;
    let db_path = root.join("ledger.db");
    let options = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1) // SQLite: single writer, serialize all access
        .connect_with(options)
        .await
        .map_err(|error| DbError::Connection(format!("{error}")))?;
    migrate::run(&pool).await?;
    Ok(pool)
}

/// Synchronous entry: opens the db on a short-lived dedicated runtime and runs
/// `op` to completion. Used by legacy sync callers (analysis registration,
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
