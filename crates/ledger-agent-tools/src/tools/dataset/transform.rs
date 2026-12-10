//! Local-DuckDB SQL over already-extracted data.
//!
//! Unlike `connection.preview`, this tool targets `DatasetRef` inputs
//! (extraction batches, transform results, imported files) and always creates
//! a `TransformRecord` of kind `adhoc` in ledger.db. The result is staged
//! through `ledger_workspace::query`, committed into the content-addressed
//! parquet catalog, and a CSV mirror is written to the session artifact
//! directory so the caller can open the data locally.

use async_trait::async_trait;
use ledger_types::{
    cell_text, ColumnInfo, ColumnSchema, DatasetRef, LogicalType, ToolCategory, ToolResult,
    ToolStatus, TransformInput, TransformRecord,
};
use ledger_workspace::query::{query as run_query, QueryParams};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{agent, dataset_ref_schema, head, parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;

mod validate;

pub use validate::validate_inputs;

const DEFAULT_MAX_ROWS: u64 = 10_000;
const HARD_MAX_ROWS: u64 = 50_000;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataQueryInput {
    pub sql: String,
    pub inputs: Vec<TransformInput>,
    #[serde(default)]
    pub max_rows: Option<u64>,
}

impl DataQueryInput {
    pub fn prepare(&self, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let sql = self.sql.trim();
        if sql.is_empty() {
            return Err(ToolError::InvalidRequest(String::from(
                "SQL must not be empty",
            )));
        }
        validate_inputs(&self.inputs)?;
        let max_rows = self
            .max_rows
            .unwrap_or(DEFAULT_MAX_ROWS)
            .clamp(1, HARD_MAX_ROWS);
        Ok(PreparedCall {
            tool: String::from("dataset.transform"),
            target: ctx.project_dir.to_string_lossy().into_owned(),
            category: ToolCategory::LocalWrite,
            summary: format!("对本地 {} 个输入执行只读查询", self.inputs.len()),
            impact: format!(
                "最多返回 {max_rows} 行，结果写入会话产物目录；同时生成 TransformRecord 供后续 DAG 使用"
            ),
            reversible: true,
            fields: vec![
                format!(
                    "输入别名：{}",
                    self.inputs
                        .iter()
                        .map(|input| input.alias.as_deref().unwrap_or("-"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                format!("SQL：{}", head(sql, 200)),
                format!("最大行数：{}", max_rows),
            ],
            permanent_allowed: true,
            request_hash: String::new(),
            policy: None,
        })
    }
}

pub struct DatasetTransformTool;

#[async_trait]
impl Tool for DatasetTransformTool {
    fn name(&self) -> &'static str {
        "dataset.transform"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "dataset.transform",
                "description": "Run a read-only DuckDB SQL pass over locally committed data (extraction batches, transform results or imported files referenced by importedFileId and sha256). Creates an ad-hoc TransformRecord. Returns row count, columns and dataset, a TransformResult DatasetRef that can be passed directly as a later dataset.transform inputs[].table or DAG input. Never returns data rows. The UI-only CSV artifactPath is withheld from the model; its computePath is only for local compute.run processing, never project.read. Do not repeat equivalent queries to inspect invisible rows; use deterministic final SQL for the requested transformation.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "sql": {
                            "type": "string",
                            "description": "A single SELECT statement. Aliases from the `inputs` array are available as table names."
                        },
                        "inputs": {
                            "type": "array",
                            "minItems": 1,
                            "items": {
                                "type": "object",
                                "required": ["alias", "table"],
                                "properties": {
                                    "alias": {
                                        "type": "string",
                                        "description": "SQL table name for this input; must start with a letter or underscore."
                                    },
                                    "table": dataset_ref_schema()
                                }
                            }
                        },
                        "maxRows": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 50000
                        }
                    },
                    "required": ["sql", "inputs"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: DataQueryInput = parse_args(args)?;
        input.prepare(ctx)
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: DataQueryInput = parse_args(args)?;
        validate_inputs(&input.inputs)?;
        let max_rows = input
            .max_rows
            .unwrap_or(DEFAULT_MAX_ROWS)
            .clamp(1, HARD_MAX_ROWS);

        let outcome = run_query(
            &ctx.project_dir,
            QueryParams {
                sql: input.sql,
                inputs: input.inputs.clone(),
                max_rows,
                initiator: agent(ctx, call_id),
            },
        )
        .map_err(|e| ToolError::Database(format!("query worker failure: {e}")))?;

        if outcome.record.status == ledger_types::TransformStatus::Failed {
            let message = outcome
                .message
                .clone()
                .unwrap_or_else(|| String::from("query worker reported failure"));
            return Err(ToolError::Protocol(message));
        }

        let record = outcome.record;
        let dataset = transform_dataset(&record)?;
        let (columns, values) = read_result(&ctx.project_dir, &record)?;

        let artifact = ctx.artifact_file(call_id, "query-result.csv")?;
        write_csv(&artifact, &columns, &values)?;

        let content_hash = ledger_workspace::store::hash_file(&artifact)
            .map_err(|e| ToolError::Protocol(format!("cannot hash CSV artifact: {e}")))?;
        let bytes_out = std::fs::metadata(&artifact).map(|m| m.len()).unwrap_or(0);
        let truncated = record
            .row_count
            .map(|rows| rows >= max_rows)
            .unwrap_or(false);

        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: Some(ctx.relative(&artifact)),
            dataset: Some(dataset),
            bytes_in: 0,
            bytes_out,
            content_hash: Some(content_hash),
            row_count: record.row_count,
            columns: columns
                .iter()
                .map(|column| ColumnInfo {
                    name: column.name.clone(),
                    kind: String::from(logical_label(&column.logical_type)),
                })
                .collect(),
            truncated,
            status_code: None,
            text: None,
            run: None,
            duration_ms: 0,
        })
    }
}

fn transform_dataset(record: &TransformRecord) -> Result<DatasetRef, ToolError> {
    let semantic_hash = record
        .semantic_hash
        .clone()
        .ok_or_else(|| ToolError::Protocol(String::from("record has no semantic hash")))?;
    Ok(DatasetRef::TransformResult {
        transform_id: record.transform_id.clone(),
        semantic_hash,
    })
}

/// Materialized result read back from the registered parquet: columns plus one
/// cell vector per row (`None` for null).
type ResultRows = (
    Vec<ColumnSchema>,
    Vec<Vec<Option<ledger_types::ScalarValue>>>,
);

fn read_result(
    project_dir: &std::path::Path,
    record: &TransformRecord,
) -> Result<ResultRows, ToolError> {
    let result_hash = record
        .result_hash
        .as_deref()
        .ok_or_else(|| ToolError::Protocol(String::from("record has no result hash")))?;
    let path = ledger_parquet_catalog::resolve_parquet_hash(project_dir, result_hash)
        .map_err(|e| ToolError::Protocol(format!("cannot resolve transform result: {e}")))?;
    ledger_parquet_io::read_table(&path)
        .map_err(|e| ToolError::Protocol(format!("cannot read transform result: {e}")))
}

fn write_csv(
    path: &std::path::Path,
    columns: &[ColumnSchema],
    rows: &[Vec<Option<ledger_types::ScalarValue>>],
) -> Result<(), ToolError> {
    let mut writer = csv::WriterBuilder::new()
        .from_path(path)
        .map_err(|e| ToolError::Protocol(format!("cannot write CSV artifact: {e}")))?;
    writer
        .write_record(columns.iter().map(|c| c.name.as_str()))
        .map_err(|e| ToolError::Protocol(format!("csv header error: {e}")))?;
    for row in rows {
        let record: Vec<String> = row.iter().map(cell_text).collect();
        writer
            .write_record(record)
            .map_err(|e| ToolError::Protocol(format!("csv row error: {e}")))?;
    }
    writer
        .flush()
        .map_err(|e| ToolError::Protocol(format!("csv flush error: {e}")))
}

fn logical_label(logical: &LogicalType) -> &'static str {
    match logical {
        LogicalType::Boolean => "boolean",
        LogicalType::Int64 => "int64",
        LogicalType::Double => "double",
        LogicalType::Decimal { .. } => "decimal",
        LogicalType::String => "string",
        LogicalType::Binary => "binary",
        LogicalType::Date => "date",
        LogicalType::TimestampWithTimezone => "timestampWithTimezone",
        LogicalType::TimestampWithoutTimezone => "timestampWithoutTimezone",
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use ledger_settings::credentials::MemoryStore;

    #[test]
    fn schema_declares_data_query() {
        let tool = DatasetTransformTool;
        assert_eq!(tool.name(), "dataset.transform");
        assert!(tool.chat_exposed());
        let schema = tool.schema();
        assert_eq!(schema["function"]["name"], "dataset.transform");
        assert!(schema["function"]["parameters"]["properties"]
            .get("sql")
            .is_some());
        assert!(schema["function"]["parameters"]["properties"]
            .get("inputs")
            .is_some());
        let table = &schema["function"]["parameters"]["properties"]["inputs"]["items"]
            ["properties"]["table"];
        assert!(table["properties"]["kind"]["enum"]
            .as_array()
            .expect("dataset kinds")
            .iter()
            .any(|kind| kind == "importedFile"));
        assert!(table["properties"].get("importedFileId").is_some());
        let description = schema["function"]["description"]
            .as_str()
            .expect("description");
        assert!(description.contains("TransformResult DatasetRef"));
        assert!(description.contains("never project.read"));
        assert!(description.contains("Do not repeat equivalent queries"));
    }

    #[test]
    fn transform_output_is_classified_as_local_write() {
        let sha = "0".repeat(64);
        let input: DataQueryInput = parse_args(&json!({
            "sql": "SELECT 1",
            "inputs": [{
                "table": { "kind": "importedFile", "importedFileId": "import-a", "sha256": sha },
                "alias": "source"
            }]
        }))
        .expect("args");
        let tmp = tempfile::tempdir().unwrap();
        let ctx = make_ctx(tmp.path());

        let prepared = input.prepare(&ctx).expect("prepare");
        assert_eq!(prepared.category, ToolCategory::LocalWrite);
    }

    #[test]
    fn empty_sql_is_rejected() {
        let input = DataQueryInput {
            sql: String::from("   "),
            inputs: vec![],
            max_rows: None,
        };
        let tmp = tempfile::tempdir().unwrap();
        let ctx = make_ctx(tmp.path());
        assert!(input.prepare(&ctx).is_err());
    }

    #[test]
    fn empty_inputs_is_rejected() {
        let input = DataQueryInput {
            sql: String::from("SELECT 1"),
            inputs: vec![],
            max_rows: None,
        };
        let tmp = tempfile::tempdir().unwrap();
        let ctx = make_ctx(tmp.path());
        assert!(input.prepare(&ctx).is_err());
    }

    fn transform_record(result_hash: Option<String>) -> TransformRecord {
        TransformRecord {
            transform_id: String::from("transform-test"),
            kind: ledger_types::TransformKind::Adhoc,
            node_id: None,
            parent_run_id: None,
            name: String::from("adhoc"),
            implementation: String::from("SELECT 1"),
            script_hash: String::from("script-hash"),
            requires_review: false,
            reviewable_columns: Vec::new(),
            inputs: Vec::new(),
            schema: None,
            row_count: Some(1),
            bytes: None,
            result_hash,
            semantic_hash: Some(String::from("semantic-hash")),
            evidence_hash: None,
            review_counts: None,
            status: ledger_types::TransformStatus::Succeeded,
            error_code: None,
            initiated_by: ledger_types::Initiator::Manual,
            retry_of: None,
            max_rows: Some(10_000),
            started_at: String::from("2026-12-09T00:00:00Z"),
            finished_at: String::from("2026-12-09T00:00:00Z"),
        }
    }

    #[test]
    fn successful_result_exposes_a_reusable_transform_dataset_ref() {
        let record = transform_record(Some(String::from("result-hash")));
        let dataset = transform_dataset(&record).expect("dataset ref");
        assert_eq!(
            dataset,
            DatasetRef::TransformResult {
                transform_id: String::from("transform-test"),
                semantic_hash: String::from("semantic-hash"),
            }
        );
        assert_eq!(
            serde_json::to_value(dataset).expect("dataset json"),
            json!({
                "kind": "transformResult",
                "transformId": "transform-test",
                "semanticHash": "semantic-hash",
            })
        );

        let mut missing = record;
        missing.semantic_hash = None;
        assert!(transform_dataset(&missing).is_err());
    }

    #[test]
    fn read_result_resolves_the_result_hash_through_the_parquet_catalog() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let columns = vec![ColumnSchema {
            name: String::from("id"),
            logical_type: LogicalType::Int64,
            nullable: false,
        }];
        let rows = vec![vec![Some(ledger_types::ScalarValue::Int64(42))]];
        let source = project_dir.join("staging.parquet");
        let mut sink =
            ledger_parquet_io::BatchSink::create(&source, &columns).expect("create parquet sink");
        sink.write(&ledger_parquet_io::record_batch(&columns, &rows).expect("record batch"))
            .expect("write row");
        let summary = sink.finish().expect("finish parquet");
        let committed = ledger_parquet_catalog::parquet_file(project_dir, &summary.sha256)
            .expect("catalog path");
        std::fs::create_dir_all(committed.parent().expect("catalog parent"))
            .expect("create catalog directory");
        std::fs::rename(&summary.path, &committed).expect("commit parquet");

        let (actual_columns, actual_rows) =
            read_result(project_dir, &transform_record(Some(summary.sha256)))
                .expect("read content-addressed result");
        assert_eq!(actual_columns, columns);
        assert!(actual_rows.len() == rows.len());
        assert!(actual_rows.iter().zip(&rows).all(|(actual, expected)| {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .zip(expected)
                    .all(|(actual, expected)| match (actual, expected) {
                        (Some(actual), Some(expected)) => actual.value_eq(expected),
                        (None, None) => true,
                        _ => false,
                    })
        }));

        let error = read_result(project_dir, &transform_record(None))
            .expect_err("a successful result requires its content hash");
        assert!(error.to_string().contains("no result hash"));
    }

    fn make_ctx(project_dir: &std::path::Path) -> ToolContext {
        ToolContext {
            project_dir: project_dir.to_path_buf(),
            global_root: project_dir.to_path_buf(),
            session_id: String::from("session-test"),
            artifact_dir: project_dir.join("artifacts"),
            credentials: Arc::new(MemoryStore::default()),
            http: reqwest::Client::new(),
            model_settings: ledger_types::ModelSettings::default(),
            connections: vec![],
            current_task: None,
        }
    }
}
