//! Per-project SQLite metadata store (ADR-029).
//!
//! Every project gets one `ledger.db` under its root. Parquet files live
//! alongside in a content-addressed `parquet/` directory; this crate owns
//! the metadata tables and the blob store's index.

mod analysis_dag;
mod analysis_run;
mod apply_run;
mod error;
mod extraction;
mod migrate;
mod parquet_store;

pub use analysis_dag::{insert as insert_analysis_dag, get as get_analysis_dag, AnalysisDagRow};
pub use analysis_run::{insert as insert_analysis_run, get as get_analysis_run, AnalysisRunRow};
pub use apply_run::{insert as insert_apply_run, get as get_apply_run, ApplyRunRow};
pub use error::{DbError, Result};
pub use extraction::{insert as insert_extraction, get as get_extraction, ExtractionRow};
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
