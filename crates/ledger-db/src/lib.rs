//! Per-project SQLite metadata store (ADR-029).
//!
//! Every project gets one `ledger.db` under its root. Parquet files live
//! alongside in a content-addressed `parquet/` directory; this crate owns
//! the metadata tables and the blob store's index.

mod analysis_dag;
mod analysis_run;
mod apply_run;
mod connection;
mod error;
mod extraction;
mod migrate;
mod parquet_store;

pub use analysis_dag::{insert as insert_analysis_dag, get as get_analysis_dag, AnalysisDagRow};
pub use analysis_run::{
    insert as insert_analysis_run, get as get_analysis_run, list as list_analysis_runs_db,
    update_review as update_analysis_run_review, AnalysisRunRow,
};
pub use apply_run::{insert as insert_apply_run, get as get_apply_run, ApplyRunRow};
pub use connection::{get as get_connection, upsert as upsert_connection, ConnectionRow};
pub use error::{DbError, Result};
pub use extraction::{insert as insert_extraction, get as get_extraction, list as list_extractions_db, ExtractionRow};
pub use migrate::MIGRATIONS;
pub use parquet_store::ParquetStore;

use std::path::Path;

use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;

/// Opens (or creates) the project's `ledger.db` and runs pending migrations.
///
/// `project_root` is the project directory itself — ADR-029 removed the
/// `.ledger/` shell layer, so the db file sits directly at
/// `<project_root>/ledger.db`.
pub async fn open(project_root: &Path) -> Result<SqlitePool> {
    std::fs::create_dir_all(project_root).map_err(|error| {
        DbError::Io(format!("cannot create project root `{project_root:?}`: {error}"))
    })?;
    let db_path = project_root.join("ledger.db");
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
    // If we're already inside a tokio runtime, we cannot block_on safely —
    // a sync caller on a runtime worker would deadlock (worker held by the
    // blocking call, no thread left to drive the runtime). Mirror callers
    // are best-effort, so we skip the write instead. True async callers go
    // through [`open`] directly.
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err(DbError::Other(
            "run_sync called inside an async runtime; use open() + await instead".to_string(),
        ));
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(|error| DbError::Other(format!("runtime build failed: {error}")))?;
    let project_root = project_root.to_path_buf();
    runtime.block_on(async move {
        let pool = open(&project_root).await?;
        op(pool).await
    })
}
