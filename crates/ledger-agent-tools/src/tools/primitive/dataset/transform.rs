//! Local-DuckDB SQL over already-extracted data.
//!
//! Unlike `connection.preview`, this tool targets `DatasetRef` inputs
//! (extraction batches, transform results, project files) and always creates
//! a `TransformRecord` of kind `adhoc` in ledger.db. The result is staged
//! through `ledger_workspace::query`, committed into the transform directory,
//! and a CSV mirror is written to the session artifact directory so the
//! caller can open the data locally.

use async_trait::async_trait;
use ledger_types::{
    cell_text, ColumnInfo, ColumnSchema, LogicalType, ToolCategory, ToolResult, ToolStatus,
    TransformInput, TransformRecord,
};
use ledger_workspace::query::{query as run_query, QueryParams};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{agent, head, parse_args, table_ref_schema, PreparedCall, Tool, ToolContext};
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
            category: ToolCategory::LocalRead,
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
                        .map(|input| match input {
                            TransformInput::Table { alias: Some(alias), .. } => alias.as_str(),
                            _ => "-",
                        })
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

impl DatasetTransformTool {
    pub fn new() -> Self {
        Self
    }
}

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
                "description": "Run a read-only DuckDB SQL pass over locally committed data (extraction batches, transform results or workspace files). Creates an ad-hoc TransformRecord in ledger.db so the result can be piped into downstream DAG nodes. Returns row count, columns and the CSV artifact path, never the data rows.",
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
                                    "table": table_ref_schema()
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
        let (columns, values) = read_result(&ctx.project_dir, &record)?;

        let artifact = ctx.artifact_file(call_id, "query-result.csv")?;
        write_csv(&artifact, &columns, &values)?;

        let content_hash = ledger_workspace::store::hash_file(&artifact)
            .map_err(|e| ToolError::Protocol(format!("cannot hash CSV artifact: {e}")))?;
        let bytes_out = std::fs::metadata(&artifact).map(|m| m.len()).unwrap_or(0);
        let truncated = record
            .row_count
            .map(|r| r as u64 >= max_rows)
            .unwrap_or(false);

        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: Some(ctx.relative(&artifact)),
            bytes_in: 0,
            bytes_out,
            content_hash: Some(content_hash),
            row_count: record.row_count.map(|r| r as u64),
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

fn read_result(
    project_dir: &std::path::Path,
    record: &TransformRecord,
) -> Result<
    (
        Vec<ColumnSchema>,
        Vec<Vec<Option<ledger_types::ScalarValue>>>,
    ),
    ToolError,
> {
    let result_ref = record
        .result_ref
        .as_deref()
        .ok_or_else(|| ToolError::Protocol(String::from("record has no registered result")))?;
    let path = ledger_workspace::transform::dir(project_dir, &record.transform_id).join(result_ref);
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
        let record: Vec<String> = row.iter().map(|cell| cell_text(cell)).collect();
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
    use ledger_workspace::credentials::MemoryStore;

    #[test]
    fn schema_declares_data_query() {
        let tool = DatasetTransformTool::new();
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
        }
    }
}
