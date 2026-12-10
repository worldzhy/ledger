//! Extraction batch domain models (ADR-011, ADR-014).
//!
//! An [`ExtractionRecord`] is the authority manifest of one pulled batch;
//! [`ExtractionBatchSummary`] is the workbench read model derived from it.
//! [`DatasetRef`] names what a diff or query reads — it can point back to an
//! extraction batch, a workspace file, a query result, or a transform result
//! (ADR-038: a transform product is a first-class dataset).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::logical::{ColumnSchema, WriteMode};
use super::refs::{Initiator, RecordRef};

/// One file of an extraction batch (ADR-011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BatchFile {
    /// Path relative to the batch directory.
    pub path: String,
    pub sha256: String,
    pub row_count: u64,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ExtractionStatus {
    Committed,
    Failed,
}

/// Authority record of one extraction batch (ledger.db `extraction` row).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExtractionRecord {
    pub extraction_id: String,
    pub connection_id: String,
    pub resource: String,
    pub write_mode: WriteMode,
    pub status: ExtractionStatus,
    /// Primary key fixed at write time; empty means keyless.
    #[serde(default)]
    pub primary_key: Vec<String>,
    /// Normalized schema fixed at write time.
    pub schema: Vec<ColumnSchema>,
    pub row_count: u64,
    pub bytes: u64,
    pub files: Vec<BatchFile>,
    /// Parquet file hash: blob address + integrity (ADR-032, dual-hash).
    /// None for failed rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_hash: Option<String>,
    /// Logical rows hash (schema + primary_key + rows): dedup only.
    /// None for failed rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermark_before: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermark_after: Option<serde_json::Value>,
    pub initiated_by: Initiator,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<RecordRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_run_id: Option<String>,
    pub started_at: String,
    pub finished_at: String,
}

/// Opaque incremental watermark owned by one connector (ADR-011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExtractionWatermark {
    pub connection_id: String,
    pub resource: String,
    pub watermark: serde_json::Value,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_extraction_id: Option<String>,
}

/// What a diff reads (ADR-013 decision one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum DatasetRef {
    ExtractionBatch {
        connection_id: String,
        resource: String,
        extraction_id: String,
    },
    ImportedFile {
        imported_file_id: String,
        sha256: String,
    },
    ProjectFile {
        path: String,
        sha256: String,
    },
    /// A product of one transform run (ADR-038). `semantic_hash` is the
    /// transform's semantic identity — implementation plus input dataset
    /// identities — so it stays stable across re-runs and column review.
    TransformResult {
        transform_id: String,
        semantic_hash: String,
    },
    /// A backup blob captured by a deliver dry-run (ADR-032). This is the
    /// input source for a restore: a deliver whose input is a backup restores
    /// the target table to the state captured at dry-run time.
    Backup {
        backup_id: String,
        sha256: String,
    },
}

/// Read model of one extraction batch for the workbench list and for picking
/// diff inputs.
///
/// The manifest stays authoritative; this drops watermarks and file details and
/// carries the [`DatasetRef`] that preview and diff commands accept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ExtractionBatchSummary {
    pub extraction_id: String,
    pub connection_id: String,
    pub resource: String,
    pub write_mode: WriteMode,
    pub status: ExtractionStatus,
    pub row_count: u64,
    pub bytes: u64,
    pub primary_key: Vec<String>,
    pub files: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_hash: Option<String>,
    pub started_at: String,
    pub finished_at: String,
    pub table: DatasetRef,
}

impl ExtractionBatchSummary {
    pub fn from_record(record: &ExtractionRecord) -> Self {
        Self {
            extraction_id: record.extraction_id.clone(),
            connection_id: record.connection_id.clone(),
            resource: record.resource.clone(),
            write_mode: record.write_mode,
            status: record.status,
            row_count: record.row_count,
            bytes: record.bytes,
            primary_key: record.primary_key.clone(),
            files: record.files.len() as u64,
            file_hash: record.file_hash.clone(),
            started_at: record.started_at.clone(),
            finished_at: record.finished_at.clone(),
            table: DatasetRef::ExtractionBatch {
                connection_id: record.connection_id.clone(),
                resource: record.resource.clone(),
                extraction_id: record.extraction_id.clone(),
            },
        }
    }
}
