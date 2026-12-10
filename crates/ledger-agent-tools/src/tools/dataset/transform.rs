//! Execute an immutable conversational transform over committed datasets.

use std::sync::Arc;

use async_trait::async_trait;
use ledger_types::{
    ColumnInfo, DatasetRef, LogicalType, ToolCategory, ToolResult, ToolStatus, TransformInput,
    TransformRecord, TransformScript,
};
use ledger_workspace::query::{execute as run_transform, QueryParams};
use ledger_workspace::transform_runner::{
    TransformRunError, TransformRunOutcome, TransformRunRequest, TransformRunner,
};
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
    pub script_id: String,
    pub inputs: Vec<TransformInput>,
    #[serde(default)]
    pub max_rows: Option<u64>,
}

impl DataQueryInput {
    pub fn prepare(&self, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        if self.script_id.trim().is_empty() {
            return Err(ToolError::InvalidRequest(String::from(
                "scriptId must not be empty",
            )));
        }
        validate_inputs(&self.inputs)?;
        let max_rows = self
            .max_rows
            .unwrap_or(DEFAULT_MAX_ROWS)
            .clamp(1, HARD_MAX_ROWS);
        let (script, source) = load_script(ctx, &self.script_id)?;
        let approval_basis = json!({
            "scriptId": script.script_id,
            "scriptHash": script.script_hash,
            "inputs": self.inputs,
            "maxRows": max_rows,
        });
        let request_hash = ledger_types::sha256_hex(
            serde_json::to_string(&approval_basis)
                .map_err(|error| ToolError::Protocol(error.to_string()))?
                .as_bytes(),
        );
        Ok(PreparedCall {
            tool: String::from("dataset.transform"),
            target: script.script_id.clone(),
            category: ToolCategory::LocalWrite,
            summary: format!(
                "执行 {} 转换 {}，读取本地 {} 个输入",
                script.language.as_str(),
                script.name,
                self.inputs.len()
            ),
            impact: format!(
                "最多返回 {max_rows} 行，结果写入统一 Parquet catalog；同时生成 TransformRecord 供后续转换或 DAG 使用"
            ),
            reversible: true,
            fields: vec![
                format!("脚本：{} ({})", script.name, script.script_id),
                format!("Script Hash：{}", script.script_hash),
                format!(
                    "输入别名：{}",
                    self.inputs
                        .iter()
                        .map(|input| input.alias.as_deref().unwrap_or("-"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                format!("源码：{}", head(&source, 200)),
                format!("最大行数：{}", max_rows),
            ],
            permanent_allowed: false,
            request_hash,
            policy: None,
        })
    }
}

pub struct DatasetTransformTool {
    runner: Option<Arc<dyn TransformRunner>>,
}

impl DatasetTransformTool {
    pub fn new(runner: Option<Arc<dyn TransformRunner>>) -> Self {
        Self { runner }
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
                "description": "Execute a previously written TransformScript by scriptId over locally committed datasets. Call script.write first and ask for execution approval through this tool; do not put SQL or Python source in this call. Supports SQL and Python, creates a named ad-hoc TransformRecord and a unified Parquet result, and returns a reusable TransformResult DatasetRef with row, column, hash and byte metadata. Never returns data rows and does not create CSV or session files. Do not repeat equivalent transforms to inspect invisible rows.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "scriptId": {
                            "type": "string",
                            "description": "The scriptId returned by script.write. Its immutable source and scriptHash are bound into this approval."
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
                                        "description": "Input alias; must start with a letter or underscore. SQL exposes it as a table name."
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
                    "required": ["scriptId", "inputs"]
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
        let (script, source) = load_script(ctx, &input.script_id)?;
        let unavailable = UnavailableTransformRunner;
        let runner = self.runner.as_deref().unwrap_or(&unavailable);

        let outcome = run_transform(
            &ctx.project_dir,
            runner,
            QueryParams {
                script,
                source,
                inputs: input.inputs.clone(),
                max_rows,
                initiator: agent(ctx, call_id),
            },
        )
        .await
        .map_err(|e| ToolError::Database(format!("transform worker failure: {e}")))?;

        if outcome.record.status == ledger_types::TransformStatus::Failed {
            let message = outcome
                .message
                .clone()
                .unwrap_or_else(|| String::from("transform worker reported failure"));
            return Err(ToolError::Protocol(message));
        }

        transform_result(outcome.record)
    }
}

fn load_script(ctx: &ToolContext, script_id: &str) -> Result<(TransformScript, String), ToolError> {
    let project_dir = ctx.project_dir.clone();
    let script_id = script_id.to_string();
    ledger_db::run_sync(&project_dir.clone(), move |pool| {
        Box::pin(async move {
            let content = ledger_db::ContentStore::new(&project_dir, pool).await?;
            let script = content
                .get_transform_script(&script_id)
                .await?
                .ok_or_else(|| {
                    ledger_db::DbError::NotFound(format!("transform script `{script_id}`"))
                })?;
            let source = content.transform_script_source(&script.script_id).await?;
            Ok((script, source))
        })
    })
    .map_err(|error| ToolError::InvalidRequest(error.to_string()))
}

struct UnavailableTransformRunner;

#[async_trait]
impl TransformRunner for UnavailableTransformRunner {
    async fn run(
        &self,
        _request: TransformRunRequest,
    ) -> Result<TransformRunOutcome, TransformRunError> {
        Err(TransformRunError::new(
            "Python transforms require the application transform runner",
        ))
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

fn transform_result(record: TransformRecord) -> Result<ToolResult, ToolError> {
    let dataset = transform_dataset(&record)?;
    let columns = record
        .schema
        .as_deref()
        .ok_or_else(|| ToolError::Protocol(String::from("record has no result schema")))?;
    let max_rows = record.max_rows.unwrap_or(DEFAULT_MAX_ROWS);
    let truncated = record
        .row_count
        .map(|rows| rows >= max_rows)
        .unwrap_or(false);

    Ok(ToolResult {
        protocol: String::from(ledger_types::TOOL_PROTOCOL),
        status: ToolStatus::Succeeded,
        error_code: None,
        error_message: None,
        artifact_path: None,
        dataset: Some(dataset),
        bytes_in: 0,
        bytes_out: record.bytes.unwrap_or(0),
        content_hash: record.result_hash.clone(),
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
    use super::*;
    use ledger_settings::credentials::MemoryStore;
    use ledger_types::ScriptLanguage;

    #[test]
    fn schema_declares_script_execution() {
        let tool = DatasetTransformTool::new(None);
        assert_eq!(tool.name(), "dataset.transform");
        assert!(tool.chat_exposed());
        let schema = tool.schema();
        let properties = &schema["function"]["parameters"]["properties"];
        assert!(properties.get("scriptId").is_some());
        assert!(properties.get("sql").is_none());
        assert!(properties.get("inputs").is_some());
        let table = &properties["inputs"]["items"]["properties"]["table"];
        assert!(table["properties"]["kind"]["enum"]
            .as_array()
            .expect("dataset kinds")
            .iter()
            .any(|kind| kind == "importedFile"));
        let description = schema["function"]["description"]
            .as_str()
            .expect("description");
        assert!(description.contains("TransformResult DatasetRef"));
        assert!(description.contains("does not create CSV or session files"));
        assert!(description.contains("Call script.write first"));
    }

    #[test]
    fn empty_inputs_are_rejected_before_script_lookup() {
        let input = DataQueryInput {
            script_id: String::from("script-1"),
            inputs: vec![],
            max_rows: None,
        };
        let tmp = tempfile::tempdir().unwrap();
        let ctx = make_ctx(tmp.path());
        assert!(input.prepare(&ctx).is_err());
    }

    #[test]
    fn approval_binds_script_hash_inputs_and_row_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = make_ctx(tmp.path());
        let source = "SELECT * FROM source";
        let project_dir = tmp.path().to_path_buf();
        let pool = ledger_db::run_sync(&project_dir.clone(), move |pool| {
            Box::pin(async move {
                let content = ledger_db::ContentStore::new(&project_dir, pool).await?;
                content
                    .put_transform_script(
                        "script-1",
                        "format-phone-us",
                        ScriptLanguage::Sql,
                        source,
                        "test",
                    )
                    .await
            })
        })
        .expect("write script");
        let sha = "0".repeat(64);
        let input = DataQueryInput {
            script_id: pool.script_id.clone(),
            inputs: vec![TransformInput {
                table: DatasetRef::ImportedFile {
                    imported_file_id: String::from("import-a"),
                    sha256: sha,
                },
                alias: Some(String::from("source")),
            }],
            max_rows: Some(25),
        };
        let prepared = input.prepare(&ctx).expect("prepare");
        assert_eq!(prepared.category, ToolCategory::LocalWrite);
        assert!(!prepared.permanent_allowed);
        assert!(prepared
            .fields
            .iter()
            .any(|field| field.contains(&pool.script_hash)));
        let expected = ledger_types::sha256_hex(
            serde_json::to_string(&json!({
                "scriptId": pool.script_id,
                "scriptHash": pool.script_hash,
                "inputs": input.inputs,
                "maxRows": 25,
            }))
            .unwrap()
            .as_bytes(),
        );
        assert_eq!(prepared.request_hash, expected);
    }

    fn transform_record(result_hash: Option<String>) -> TransformRecord {
        TransformRecord {
            transform_id: String::from("transform-test"),
            kind: ledger_types::TransformKind::Adhoc,
            node_id: None,
            parent_run_id: None,
            name: String::from("format-phone-us"),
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
        let mut missing = record;
        missing.semantic_hash = None;
        assert!(transform_dataset(&missing).is_err());
    }

    #[test]
    fn transform_result_exposes_only_a_dataset_and_parquet_metadata() {
        let mut record = transform_record(Some(String::from("result-hash")));
        record.schema = Some(vec![ledger_types::ColumnSchema {
            name: String::from("id"),
            logical_type: LogicalType::Int64,
            nullable: false,
        }]);
        record.bytes = Some(128);
        let result = transform_result(record).expect("transform result");
        assert_eq!(result.artifact_path, None);
        assert_eq!(result.bytes_out, 128);
        assert_eq!(result.content_hash.as_deref(), Some("result-hash"));
        assert_eq!(result.row_count, Some(1));
        assert_eq!(result.columns.len(), 1);
        assert_eq!(
            result.dataset,
            Some(DatasetRef::TransformResult {
                transform_id: String::from("transform-test"),
                semantic_hash: String::from("semantic-hash"),
            })
        );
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
