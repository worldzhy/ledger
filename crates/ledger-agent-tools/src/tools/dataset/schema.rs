//! Read-only column metadata for an already committed dataset.

use async_trait::async_trait;
use ledger_types::{ColumnInfo, DatasetRef, ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    dataset_ref_schema, explain, logical_label, parse_args, PreparedCall, Tool, ToolContext,
};
use crate::error::ToolError;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DatasetSchemaInput {
    table: DatasetRef,
}

pub struct DatasetSchemaTool;

#[async_trait]
impl Tool for DatasetSchemaTool {
    fn name(&self) -> &'static str {
        "dataset.schema"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "dataset.schema",
                "description": "Inspect one committed dataset and return only its column names and logical types. Supports imported CSV, TSV, XLSX/XLS and Parquet, extraction batches and transform results through the same DatasetRef accepted by candidate DAG nodes. Use this before writing a transformation when the input schema is not already known. Returns no data rows, creates no lasting file or TransformRecord, and never compares datasets; do not use dataset.diff or project.read for schema inspection.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "table": dataset_ref_schema()
                    },
                    "required": ["table"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn approval_required(&self) -> bool {
        false
    }

    fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: DatasetSchemaInput = parse_args(args)?;
        Ok(PreparedCall {
            tool: String::from("dataset.schema"),
            target: explain(&input.table),
            category: ToolCategory::LocalRead,
            summary: format!("读取{}的列结构", explain(&input.table)),
            impact: String::from("只返回列名和逻辑类型，不读取数据行到会话，不创建转换记录"),
            reversible: true,
            fields: vec![String::from("范围：列结构元数据，无数据行")],
            permanent_allowed: false,
            request_hash: String::new(),
            policy: None,
        })
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: DatasetSchemaInput = parse_args(args)?;
        let project_dir = ctx.project_dir.clone();
        let table = input.table;
        let schema = tokio::task::spawn_blocking({
            let table = table.clone();
            move || ledger_workspace::schema::inspect(&project_dir, &table).map_err(ToolError::from)
        })
        .await
        .map_err(|error| ToolError::Engine(format!("schema inspection failed: {error}")))??;

        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: None,
            dataset: Some(table),
            bytes_in: 0,
            bytes_out: 0,
            content_hash: None,
            row_count: None,
            columns: schema
                .iter()
                .map(|column| ColumnInfo {
                    name: column.name.clone(),
                    kind: String::from(logical_label(&column.logical_type)),
                })
                .collect(),
            truncated: false,
            status_code: None,
            text: None,
            run: None,
            duration_ms: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_settings::credentials::MemoryStore;

    #[test]
    fn schema_tool_is_chat_exposed_without_execution_approval() {
        let directory = tempfile::tempdir().expect("temp dir");
        let ctx = ToolContext::load(
            directory.path(),
            &directory.path().join("global"),
            &directory.path().join("model.json"),
            "schema-test",
            std::sync::Arc::new(MemoryStore::default()),
            reqwest::Client::new(),
        )
        .expect("context");
        let tool = DatasetSchemaTool;
        assert!(tool.chat_exposed());
        assert!(!tool.approval_required());
        let plan = crate::tools::Registry::builtin()
            .plan(
                "dataset.schema",
                &json!({
                    "table": {
                        "kind": "importedFile",
                        "importedFileId": "import-a",
                        "sha256": "0".repeat(64),
                    }
                })
                .to_string(),
                &ctx,
            )
            .expect("schema plan");
        assert!(!plan.approval_required());
        assert_eq!(plan.prepared().category, ToolCategory::LocalRead);
    }
}
