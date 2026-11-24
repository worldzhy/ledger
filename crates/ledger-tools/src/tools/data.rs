//! Dataset tools: `data.discover`, `data.extract` and `data.diff`
//! (ADR-011, ADR-012, ADR-013, ADR-014).

use std::sync::Arc;

use async_trait::async_trait;
use ledger_core::{
    Catalog, ColumnInfo, Connection, ConnectionKind, DiffRecord, DiffStatus, Initiator, RecordKind,
    RecordRef, Resource, TableRef, ToolCategory, ToolResult, ToolStatus,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::db::wire_connection;
use super::{parse_args, PolicyScope, PreparedCall, Tool, ToolContext};
use crate::connector_client::ConnectorClient;
use crate::dataset;
use crate::diff::{self, DiffParams};
use crate::error::{data_error, ErrorCode, ToolError};
use crate::extraction::{self, ExtractParams};
use crate::store;

/// Upper bound of the JSON summary fed back to the model.
const MAX_TEXT: usize = 8_000;

fn load_connection(ctx: &ToolContext, connection_id: &str) -> Result<Connection, ToolError> {
    store::validate_id(connection_id)?;
    let path = dataset::connection_file(&ctx.workspace, connection_id)?;
    if path.is_file() {
        return store::read_json_required(&path);
    }
    ctx.connections
        .iter()
        .find(|profile| profile.id == connection_id)
        .map(wire_connection)
        .ok_or_else(|| {
            data_error(
                ErrorCode::ResourceNotFound,
                format!("connection `{connection_id}` not found"),
            )
        })
}

fn kind_label(kind: ConnectionKind) -> &'static str {
    match kind {
        ConnectionKind::Postgres => "postgres",
        ConnectionKind::Sqlite => "sqlite",
        ConnectionKind::S3 => "s3",
        ConnectionKind::Http => "http",
        ConnectionKind::Snowflake => "snowflake",
    }
}

fn require_client(client: &dyn ConnectorClient, kind: ConnectionKind) -> Result<(), ToolError> {
    if client.health().serves(kind) {
        return Ok(());
    }
    Err(data_error(
        ErrorCode::ConnectorUnavailable,
        format!(
            "no connector is available for {}; the connector host is not wired to this build",
            kind_label(kind)
        ),
    ))
}

fn auth_for(ctx: &ToolContext, connection: &Connection) -> Result<String, ToolError> {
    if connection.credential_ref.is_empty() {
        return Ok(String::new());
    }
    ctx.credentials.get(&connection.credential_ref)
}

fn destination(ctx: &ToolContext, connection: &Connection) -> String {
    let material = ctx
        .credentials
        .get(&connection.credential_ref)
        .unwrap_or_default();
    crate::policy::destination_key(&connection.connection_id, &connection.endpoint, &material)
}

fn agent(ctx: &ToolContext, call_id: &str) -> Initiator {
    Initiator::Agent {
        session_id: ctx.session_id.clone(),
        tool_call_id: call_id.to_string(),
    }
}

fn catalog_resource(
    ctx: &ToolContext,
    connection_id: &str,
    resource: &str,
) -> Result<Resource, ToolError> {
    let path = dataset::catalog_file(&ctx.workspace, connection_id)?;
    if !path.is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "catalog is missing; run data.discover first",
        ));
    }
    let catalog: Catalog = store::read_json_required(&path)?;
    catalog
        .resources
        .into_iter()
        .find(|entry| entry.resource == resource)
        .ok_or_else(|| {
            data_error(
                ErrorCode::ResourceNotFound,
                format!("resource `{resource}` is not in the catalog"),
            )
        })
}

/// Rejects a retry reference that does not name an existing batch of the
/// same connection and resource (ADR-014).
fn validate_extraction_retry(
    ctx: &ToolContext,
    connection_id: &str,
    resource: &str,
    retry_of: Option<&RecordRef>,
) -> Result<(), ToolError> {
    let Some(target) = retry_of else {
        return Ok(());
    };
    if target.kind != RecordKind::Extraction {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "retryOf of an extraction must reference an extraction record",
        ));
    }
    let extraction_id = target.id.as_str();
    let directory =
        dataset::extraction_dir(&ctx.workspace, connection_id, resource, extraction_id)?;
    if !directory.join(dataset::MANIFEST_FILE).is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            format!("retry target `{extraction_id}` is not a batch of this resource"),
        ));
    }
    let record = dataset::read_extraction_manifest(&directory)?;
    if record.connection_id != connection_id || record.resource != resource {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            format!("retry target `{extraction_id}` belongs to another resource"),
        ));
    }
    Ok(())
}

fn validate_diff_retry(ctx: &ToolContext, retry_of: Option<&RecordRef>) -> Result<(), ToolError> {
    let Some(target) = retry_of else {
        return Ok(());
    };
    if target.kind != RecordKind::Diff {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "retryOf of a diff must reference a diff record",
        ));
    }
    let diff_id = target.id.as_str();
    store::validate_id(diff_id)?;
    let directory = dataset::diff_dir(&ctx.workspace, diff_id)?;
    if !directory.join(dataset::MANIFEST_FILE).is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            format!("retry target `{diff_id}` is not a diff record"),
        ));
    }
    Ok(())
}

/// Stored cursor of `(connection, resource)`, used when the call omits one.
fn stored_cursor(
    ctx: &ToolContext,
    connection_id: &str,
    resource: &str,
) -> Result<Option<Value>, ToolError> {
    let cursors = dataset::load_cursors(&ctx.workspace, connection_id)?;
    Ok(cursors
        .cursors
        .into_iter()
        .find(|entry| entry.resource == resource)
        .map(|entry| entry.cursor))
}

fn bounded_text(value: &Value) -> (String, bool) {
    let text = serde_json::to_string(value).unwrap_or_else(|_| String::from("{}"));
    if text.chars().count() <= MAX_TEXT {
        return (text, false);
    }
    (text.chars().take(MAX_TEXT).collect(), true)
}

fn explain(table: &TableRef) -> String {
    match table {
        TableRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => format!("批次 {connection_id}/{resource}/{extraction_id}"),
        TableRef::WorkspaceFile { path, .. } => format!("工作区文件 {path}"),
        TableRef::QueryResult { query_id, .. } => format!("查询结果 {query_id}"),
    }
}

fn table_ref_schema() -> Value {
    json!({
        "type": "object",
        "required": ["kind"],
        "properties": {
            "kind": {
                "type": "string",
                "enum": ["extractionBatch", "workspaceFile", "queryResult"]
            },
            "connectionId": { "type": "string" },
            "resource": { "type": "string" },
            "extractionId": { "type": "string" },
            "path": { "type": "string", "description": "Workspace-relative file." },
            "queryId": { "type": "string" },
            "sha256": {
                "type": "string",
                "description": "Lowercase hex digest of the exact input bytes."
            }
        }
    })
}

// ---------------------------------------------------------------- discover

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverInput {
    pub connection_id: String,
}

impl DiscoverInput {
    fn prepare(
        &self,
        ctx: &ToolContext,
        client: &dyn ConnectorClient,
    ) -> Result<PreparedCall, ToolError> {
        let connection = load_connection(ctx, &self.connection_id)?;
        require_client(client, connection.kind)?;
        Ok(PreparedCall {
            tool: String::from("data.discover"),
            target: destination(ctx, &connection),
            category: ToolCategory::InboundRead,
            summary: format!(
                "发现 {}（{}）的资源目录",
                connection.label,
                kind_label(connection.kind)
            ),
            impact: format!(
                "只读取源端元数据，写入 .ledger/connections/{}/catalog.json，不抽取数据",
                connection.connection_id
            ),
            reversible: true,
            fields: vec![
                format!("连接：{}", connection.label),
                format!("类型：{}", kind_label(connection.kind)),
                format!(
                    "端点：{}",
                    if connection.endpoint.is_empty() {
                        "未记录"
                    } else {
                        &connection.endpoint
                    }
                ),
            ],
            permanent_allowed: true,
            request_hash: String::new(),
            policy: Some(PolicyScope {
                connection_id: connection.connection_id.clone(),
                resource: String::from(ledger_core::ANY_RESOURCE),
                action: ledger_core::PolicyAction::Read,
                fingerprint: destination(ctx, &connection),
            }),
        })
    }
}

pub struct DataDiscoverTool {
    client: Arc<dyn ConnectorClient>,
}

impl DataDiscoverTool {
    pub fn new(client: Arc<dyn ConnectorClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Tool for DataDiscoverTool {
    fn name(&self) -> &'static str {
        "data.discover"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.discover",
                "description": "List the resources of a configured connection and record their schema, primary key and write mode in .ledger/connections/<id>/catalog.json. Returns the catalog fingerprint and a per-resource schema summary.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "connectionId": { "type": "string" }
                    },
                    "required": ["connectionId"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: DiscoverInput = parse_args(args)?;
        input.prepare(ctx, self.client.as_ref())
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: DiscoverInput = parse_args(args)?;
        let connection = load_connection(ctx, &input.connection_id)?;
        require_client(self.client.as_ref(), connection.kind)?;
        let auth = auth_for(ctx, &connection)?;
        let catalog =
            extraction::discover(&ctx.workspace, &connection, self.client.as_ref(), &auth).await?;

        let resources: Vec<Value> = catalog
            .resources
            .iter()
            .map(|resource| {
                json!({
                    "resource": resource.resource,
                    "kind": resource.kind,
                    "writeMode": resource.write_mode,
                    "primaryKey": resource.primary_key,
                    "columns": resource.schema.as_ref().map(|schema| {
                        schema
                            .iter()
                            .map(|column| {
                                json!({
                                    "name": column.name,
                                    "type": column.logical_type.label(),
                                    "nullable": column.nullable,
                                })
                            })
                            .collect::<Vec<_>>()
                    }),
                })
            })
            .collect();
        let (text, truncated) = bounded_text(&json!({
            "catalogFingerprint": catalog.fingerprint,
            "resourceCount": catalog.resources.len(),
            "resources": resources,
        }));

        let _ = call_id;
        Ok(ToolResult {
            protocol: String::from(ledger_core::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: None,
            bytes_in: 0,
            bytes_out: 0,
            content_hash: None,
            row_count: Some(catalog.resources.len() as u64),
            columns: Vec::new(),
            truncated,
            status_code: None,
            text: Some(text),
            run: None,
            duration_ms: 0,
        })
    }
}

// ----------------------------------------------------------------- extract

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractInput {
    pub connection_id: String,
    pub resource: String,
    #[serde(default)]
    pub cursor: Option<Value>,
    #[serde(default)]
    pub retry_of: Option<RecordRef>,
}

impl ExtractInput {
    fn prepare(
        &self,
        ctx: &ToolContext,
        client: &dyn ConnectorClient,
    ) -> Result<PreparedCall, ToolError> {
        let connection = load_connection(ctx, &self.connection_id)?;
        require_client(client, connection.kind)?;
        let resource = catalog_resource(ctx, &self.connection_id, &self.resource)?;
        validate_extraction_retry(
            ctx,
            &self.connection_id,
            &self.resource,
            self.retry_of.as_ref(),
        )?;
        let cursor = match &self.cursor {
            Some(cursor) => serde_json::to_string(cursor).unwrap_or_default(),
            None => stored_cursor(ctx, &self.connection_id, &self.resource)?
                .map(|cursor| serde_json::to_string(&cursor).unwrap_or_default())
                .unwrap_or_else(|| String::from("无（从头读取）")),
        };
        let columns = resource
            .schema
            .as_ref()
            .map(|schema| schema.len())
            .unwrap_or(0);
        Ok(PreparedCall {
            tool: String::from("data.extract"),
            target: destination(ctx, &connection),
            category: ToolCategory::InboundRead,
            summary: format!("从 {} 抽取资源 {}", connection.label, resource.resource),
            impact: format!(
                "写入 .ledger/extractions/{}/{}/{}/，行数未知（完成后回填），不改动源端",
                connection.connection_id,
                dataset::encode_resource(&resource.resource).unwrap_or_default(),
                "<extractionId>"
            ),
            reversible: true,
            fields: vec![
                format!(
                    "连接：{}（{}）",
                    connection.label,
                    kind_label(connection.kind)
                ),
                format!("资源：{}（{} 列）", resource.resource, columns),
                format!("写入模式：{:?}", resource.write_mode),
                format!(
                    "主键：{}",
                    if resource.primary_key.is_empty() {
                        String::from("无（仅支持集合比较）")
                    } else {
                        resource.primary_key.join(", ")
                    }
                ),
                format!("起始水位：{cursor}"),
            ]
            .into_iter()
            .chain(
                self.retry_of
                    .iter()
                    .map(|target| format!("重试来源：{}", target.id)),
            )
            .collect(),
            permanent_allowed: true,
            request_hash: String::new(),
            policy: Some(PolicyScope {
                connection_id: connection.connection_id.clone(),
                resource: resource.resource.clone(),
                action: ledger_core::PolicyAction::Read,
                fingerprint: destination(ctx, &connection),
            }),
        })
    }
}

pub struct DataExtractTool {
    client: Arc<dyn ConnectorClient>,
}

impl DataExtractTool {
    pub fn new(client: Arc<dyn ConnectorClient>) -> Self {
        Self { client }
    }
}

#[async_trait]
impl Tool for DataExtractTool {
    fn name(&self) -> &'static str {
        "data.extract"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.extract",
                "description": "Extract one catalogued resource into an immutable Parquet batch under .ledger/extractions and advance its cursor. Returns the extraction id, row count, byte count, content hash and the TableRef of the new batch.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "connectionId": { "type": "string" },
                        "resource": {
                            "type": "string",
                            "description": "Resource name from the catalog."
                        },
                        "cursor": {
                            "type": "object",
                            "description": "Opaque connector cursor; omit to continue from the stored cursor."
                        },
                        "retryOf": {
                            "type": "object",
                            "description": "Extraction record this call retries; it must belong to the same resource.",
                            "required": ["kind", "id"],
                            "properties": {
                                "kind": { "type": "string", "enum": ["extraction"] },
                                "id": { "type": "string" }
                            }
                        }
                    },
                    "required": ["connectionId", "resource"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: ExtractInput = parse_args(args)?;
        input.prepare(ctx, self.client.as_ref())
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: ExtractInput = parse_args(args)?;
        let connection = load_connection(ctx, &input.connection_id)?;
        require_client(self.client.as_ref(), connection.kind)?;
        let resource = catalog_resource(ctx, &input.connection_id, &input.resource)?;
        validate_extraction_retry(
            ctx,
            &input.connection_id,
            &input.resource,
            input.retry_of.as_ref(),
        )?;
        let cursor = match &input.cursor {
            Some(cursor) => Some(cursor.clone()),
            None => stored_cursor(ctx, &input.connection_id, &input.resource)?,
        };
        let auth = auth_for(ctx, &connection)?;
        let params = ExtractParams {
            connection: &connection,
            resource: &resource,
            cursor,
            initiator: agent(ctx, call_id),
            retry_of: input.retry_of.clone(),
            run_id: None,
        };
        let record =
            extraction::extract(&ctx.workspace, self.client.as_ref(), &auth, &params).await?;

        let directory = dataset::extraction_dir(
            &ctx.workspace,
            &record.connection_id,
            &record.resource,
            &record.extraction_id,
        )?;
        let artifact = record
            .files
            .first()
            .map(|file| ctx.relative(&directory.join(&file.path)));
        let sha256 = record.files.first().map(|file| file.sha256.clone());
        let dataset_ref = TableRef::ExtractionBatch {
            connection_id: record.connection_id.clone(),
            resource: record.resource.clone(),
            extraction_id: record.extraction_id.clone(),
        };
        let columns = record
            .schema
            .iter()
            .map(|column| ColumnInfo {
                name: column.name.clone(),
                kind: column.logical_type.label(),
            })
            .collect();
        let (text, truncated) = bounded_text(&json!({
            "extractionId": record.extraction_id,
            "rowCount": record.row_count,
            "bytes": record.bytes,
            "sha256": sha256,
            "logicalHash": record.logical_hash,
            "dataset": dataset_ref,
        }));

        Ok(ToolResult {
            protocol: String::from(ledger_core::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: artifact,
            bytes_in: 0,
            bytes_out: record.bytes,
            content_hash: sha256,
            row_count: Some(record.row_count),
            columns,
            truncated,
            status_code: None,
            text: Some(text),
            run: None,
            duration_ms: 0,
        })
    }
}

// -------------------------------------------------------------------- diff

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffInput {
    pub left: TableRef,
    pub right: TableRef,
    #[serde(default)]
    pub key_columns: Option<Vec<String>>,
    #[serde(default)]
    pub retry_of: Option<RecordRef>,
}

impl DiffInput {
    fn prepare(&self, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let keys = match &self.key_columns {
            Some(columns) if columns.is_empty() => String::from("集合比较（不按键）"),
            Some(columns) => columns.join(", "),
            None => String::from("取自两侧批次的声明"),
        };
        validate_diff_retry(ctx, self.retry_of.as_ref())?;
        let mut fields = vec![
            format!("左输入：{}", explain(&self.left)),
            format!("右输入：{}", explain(&self.right)),
            format!("键列：{keys}"),
        ];
        if let Some(target) = &self.retry_of {
            fields.push(format!("重试来源：{}", target.id));
        }
        Ok(PreparedCall {
            tool: String::from("data.diff"),
            target: String::from("workspace"),
            category: ToolCategory::InboundRead,
            summary: format!("比较{}与{}", explain(&self.left), explain(&self.right)),
            impact: String::from(
                "只读两侧本地输入，结果写入 .ledger/diffs/<diffId>/result.parquet，不改动输入",
            ),
            reversible: true,
            fields,
            // Local read-only diff: audited, but never granted permanently.
            permanent_allowed: false,
            request_hash: String::new(),
            policy: None,
        })
    }
}

pub struct DataDiffTool;

#[async_trait]
impl Tool for DataDiffTool {
    fn name(&self) -> &'static str {
        "data.diff"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "data.diff",
                "description": "Compare two immutable inputs record by record and write result.parquet under .ledger/diffs. keyColumns is required for workspace files and query results; an empty array means set comparison. Failures still leave a DiffRecord and return its diffId and errorCode.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "left": table_ref_schema(),
                        "right": table_ref_schema(),
                        "keyColumns": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Key columns in order; empty array means set comparison."
                        },
                        "retryOf": {
                            "type": "object",
                            "description": "Diff record this call retries; it must name an existing diff record.",
                            "required": ["kind", "id"],
                            "properties": {
                                "kind": { "type": "string", "enum": ["diff"] },
                                "id": { "type": "string" }
                            }
                        }
                    },
                    "required": ["left", "right"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: DiffInput = parse_args(args)?;
        input.prepare(ctx)
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: DiffInput = parse_args(args)?;
        validate_diff_retry(ctx, input.retry_of.as_ref())?;
        let params = DiffParams {
            left: input.left,
            right: input.right,
            key_columns: input.key_columns,
            initiator: agent(ctx, call_id),
            retry_of: input.retry_of,
        };
        let workspace = ctx.workspace.clone();
        let outcome = tokio::task::spawn_blocking(move || diff::diff(&workspace, params))
            .await
            .map_err(|error| {
                data_error(ErrorCode::Internal, format!("diff task failed: {error}"))
            })??;
        Ok(result_of(ctx, outcome.record, outcome.message))
    }
}

fn result_of(ctx: &ToolContext, record: DiffRecord, message: Option<String>) -> ToolResult {
    match record.status {
        DiffStatus::Succeeded => {
            let counts = record.counts.unwrap_or_default();
            let path = record
                .result_ref
                .clone()
                .map(|name| {
                    dataset::diff_dir(&ctx.workspace, &record.diff_id)
                        .map(|directory| ctx.relative(&directory.join(name)))
                })
                .transpose()
                .ok()
                .flatten();
            let rows = counts
                .added
                .saturating_add(counts.removed)
                .saturating_add(counts.changed.saturating_mul(2));
            let bytes_out = path
                .as_ref()
                .and_then(|relative| std::fs::metadata(ctx.workspace.join(relative)).ok())
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            let (text, truncated) = bounded_text(&json!({
                "diffId": record.diff_id,
                "keyColumns": record.key_columns,
                "counts": counts,
                "resultRef": &path,
                "logicalHash": record.logical_hash,
                "schemaDelta": record.schema_delta,
            }));
            ToolResult {
                protocol: String::from(ledger_core::TOOL_PROTOCOL),
                status: ToolStatus::Succeeded,
                error_code: None,
                error_message: None,
                artifact_path: path,
                bytes_in: 0,
                bytes_out,
                content_hash: record.result_hash,
                row_count: Some(rows),
                columns: Vec::new(),
                truncated,
                status_code: None,
                text: Some(text),
                run: None,
                duration_ms: 0,
            }
        }
        DiffStatus::Failed => {
            let code = record
                .error_code
                .unwrap_or_else(|| ErrorCode::Internal.to_string());
            let (text, truncated) = bounded_text(&json!({
                "diffId": record.diff_id,
                "status": "failed",
                "errorCode": &code,
                "keyColumns": record.key_columns,
            }));
            let mut result = ToolResult::failed(
                &code,
                message.unwrap_or_else(|| String::from("diff failed")),
                0,
            );
            result.text = Some(text);
            result.truncated = truncated;
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use ledger_core::{
        Catalog, ColumnSchema, LogicalType, ModelSettings, ResourceKind, ScalarValue, WriteMode,
    };

    use super::*;
    use crate::batch::{record_batch, BatchSink};
    use crate::connector_client::HostHealth;
    use crate::credentials::{CredentialStore, MemoryStore};
    use crate::tools::Registry;
    use ledger_connector::{ExtractRequest, ExtractResponse, QueryRequest, QueryResponse};

    /// Locks are global per (connection, resource); keep this id distinct from
    /// the extraction tests so parallel runs cannot collide.
    const CONNECTION: &str = "fake-tools01";

    fn schema() -> Vec<ColumnSchema> {
        vec![
            ColumnSchema {
                name: String::from("id"),
                logical_type: LogicalType::Int64,
                nullable: false,
            },
            ColumnSchema {
                name: String::from("name"),
                logical_type: LogicalType::String,
                nullable: true,
            },
        ]
    }

    fn row(id: i64, name: &str) -> Vec<Option<ScalarValue>> {
        vec![
            Some(ScalarValue::Int64(id)),
            Some(ScalarValue::String(name.to_string())),
        ]
    }

    /// Serves one fixed batch per `extract`, ignoring cursors.
    struct FakeConnector {
        batches: Vec<Vec<Vec<Option<ScalarValue>>>>,
        reads: AtomicUsize,
    }

    #[async_trait]
    impl ConnectorClient for FakeConnector {
        fn health(&self) -> HostHealth {
            HostHealth {
                protocol_version: ledger_connector::PROTOCOL_VERSION,
                connection_kinds: vec![ConnectionKind::Sqlite],
            }
        }

        async fn discover(
            &self,
            connection: &Connection,
            _auth: &str,
        ) -> Result<Catalog, ToolError> {
            Ok(Catalog {
                connection_id: connection.connection_id.clone(),
                resources: vec![Resource {
                    resource: String::from("orders"),
                    kind: ResourceKind::Table,
                    write_mode: WriteMode::Replace,
                    schema: Some(schema()),
                    primary_key: vec![String::from("id")],
                }],
                discovered_at: store::now(),
                fingerprint: String::from("fake-fingerprint"),
            })
        }

        async fn extract(&self, request: &ExtractRequest) -> Result<ExtractResponse, ToolError> {
            let index = self
                .reads
                .fetch_add(1, Ordering::SeqCst)
                .min(self.batches.len() - 1);
            let staging = std::path::Path::new(&request.staging_dir);
            let path = staging.join(format!("{}-0001.parquet", request.file_prefix));
            let batch = record_batch(&schema(), &self.batches[index])?;
            let mut sink = BatchSink::create(&path, &schema())?;
            sink.write(&batch)?;
            let summary = sink.finish()?;
            Ok(ExtractResponse {
                files: vec![ledger_core::BatchFile {
                    path: path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    sha256: summary.sha256,
                    row_count: summary.row_count,
                }],
                row_count: summary.row_count,
                bytes: summary.bytes,
                schema_hash: ledger_core::schema_hash(&schema())
                    .map_err(|error| data_error(ErrorCode::SchemaMismatch, error.to_string()))?,
                cursor_after: Some(json!({ "offset": index + 1 })),
            })
        }

        async fn query(&self, _request: &QueryRequest) -> Result<QueryResponse, ToolError> {
            Err(data_error(
                ErrorCode::Internal,
                "fake connector does not query",
            ))
        }
    }

    fn fake() -> Arc<dyn ConnectorClient> {
        Arc::new(FakeConnector {
            batches: vec![
                vec![row(1, "a"), row(2, "b")],
                vec![row(2, "b2"), row(3, "c")],
            ],
            reads: AtomicUsize::new(0),
        })
    }

    fn context(workspace: &Path) -> ToolContext {
        let artifact_dir = workspace
            .join(".ledger")
            .join("sessions")
            .join("test")
            .join("artifacts");
        store::ensure_dir(&artifact_dir).expect("artifacts");
        let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryStore::default());
        ToolContext {
            workspace: workspace.to_path_buf(),
            session_id: String::from("test-session"),
            artifact_dir,
            credentials,
            http: reqwest::Client::new(),
            model_settings: ModelSettings::default(),
            connections: Vec::new(),
        }
    }

    fn connection(workspace: &Path) -> Connection {
        let connection = Connection {
            connection_id: CONNECTION.to_string(),
            kind: ConnectionKind::Sqlite,
            label: String::from("fake"),
            endpoint: String::from("memory"),
            credential_ref: String::new(),
            read_only: true,
            created_at: store::now(),
        };
        store::write_json(
            &dataset::connection_file(workspace, CONNECTION).expect("path"),
            &connection,
        )
        .expect("connection");
        connection
    }

    async fn call(
        registry: &Registry,
        ctx: &ToolContext,
        tool: &str,
        args: Value,
        id: &str,
    ) -> ToolResult {
        let plan = registry
            .plan(tool, &args.to_string(), ctx)
            .unwrap_or_else(|error| panic!("{tool} plan failed: {error}"));
        plan.execute(ctx, id).await
    }

    fn text_of(result: &ToolResult) -> Value {
        serde_json::from_str(result.text.as_deref().expect("text")).expect("json text")
    }

    async fn extract(registry: &Registry, ctx: &ToolContext, id: &str) -> String {
        let result = call(
            registry,
            ctx,
            "data.extract",
            json!({ "connectionId": CONNECTION, "resource": "orders" }),
            id,
        )
        .await;
        assert_eq!(
            result.status,
            ToolStatus::Succeeded,
            "{:?}",
            result.error_message
        );
        text_of(&result)["extractionId"]
            .as_str()
            .expect("extraction id")
            .to_string()
    }

    fn batch_ref(extraction_id: &str) -> Value {
        json!({
            "kind": "extractionBatch",
            "connectionId": CONNECTION,
            "resource": "orders",
            "extractionId": extraction_id,
        })
    }

    /// The test binary lives under `target/debug/build/...`, so the worker is
    /// not adjacent to it; point the control plane at the built binary.
    fn prepare_worker() -> bool {
        if std::env::var_os("LEDGER_QUERY_BIN").is_some() {
            return true;
        }
        let name = format!("ledger-query{}", std::env::consts::EXE_SUFFIX);
        let candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug")
            .join(name);
        if !candidate.is_file() {
            return false;
        }
        std::env::set_var("LEDGER_QUERY_BIN", &candidate);
        true
    }

    #[test]
    fn dataset_tools_are_always_registered() {
        let builtin = Registry::builtin();
        for name in ["data.discover", "data.extract", "data.diff"] {
            assert!(builtin.get(name).is_some(), "{name} missing");
        }
    }

    #[test]
    fn discover_without_a_connector_is_rejected() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        connection(workspace);
        let ctx = context(workspace);
        let registry = Registry::builtin();
        let error = registry
            .plan(
                "data.discover",
                &json!({ "connectionId": CONNECTION }).to_string(),
                &ctx,
            )
            .err()
            .expect("no connector");
        assert_eq!(error.code(), ErrorCode::ConnectorUnavailable.as_str());
    }

    #[test]
    fn table_refs_serialize_with_camel_case_fields() {
        let value = serde_json::to_value(TableRef::ExtractionBatch {
            connection_id: String::from("c"),
            resource: String::from("r"),
            extraction_id: String::from("e"),
        })
        .expect("table ref");
        assert_eq!(value["kind"], "extractionBatch");
        assert_eq!(value["connectionId"], "c");
        assert!(value.get("connection_id").is_none());

        let initiator = serde_json::to_value(Initiator::Agent {
            session_id: String::from("s"),
            tool_call_id: String::from("t"),
        })
        .expect("initiator");
        assert_eq!(initiator["sessionId"], "s");
        assert_eq!(initiator["toolCallId"], "t");
    }

    #[tokio::test]
    async fn discover_extract_and_diff_run_through_the_tools() {
        let directory = tempfile::tempdir().expect("temp");
        let workspace = directory.path();
        connection(workspace);
        let ctx = context(workspace);
        let registry = Registry::with_client(fake());

        let discovered = call(
            &registry,
            &ctx,
            "data.discover",
            json!({ "connectionId": CONNECTION }),
            "call-discover",
        )
        .await;
        assert_eq!(discovered.status, ToolStatus::Succeeded);
        let catalog = text_of(&discovered);
        assert_eq!(catalog["catalogFingerprint"], "fake-fingerprint");
        assert_eq!(catalog["resourceCount"], 1);
        assert_eq!(catalog["resources"][0]["primaryKey"][0], "id");

        let left = extract(&registry, &ctx, "call-extract-1").await;
        let right = extract(&registry, &ctx, "call-extract-2").await;

        let retried = call(
            &registry,
            &ctx,
            "data.extract",
            json!({
                "connectionId": CONNECTION,
                "resource": "orders",
                "retryOf": { "kind": "extraction", "id": left },
            }),
            "call-extract-retry",
        )
        .await;
        assert_eq!(retried.status, ToolStatus::Succeeded);
        let retried_id = text_of(&retried)["extractionId"]
            .as_str()
            .expect("retried id")
            .to_string();
        let retried_record = dataset::read_extraction_manifest(
            &dataset::extraction_dir(workspace, CONNECTION, "orders", &retried_id)
                .expect("retried dir"),
        )
        .expect("retried manifest");
        assert_eq!(
            retried_record.retry_of,
            Some(RecordRef {
                kind: RecordKind::Extraction,
                id: left.clone(),
            })
        );

        // A wrong key set fails before the worker starts and still leaves a
        // DiffRecord carrying the diff id.
        let failed = call(
            &registry,
            &ctx,
            "data.diff",
            json!({ "left": batch_ref(&left), "right": batch_ref(&right), "keyColumns": ["name"] }),
            "call-diff-bad",
        )
        .await;
        assert_eq!(failed.status, ToolStatus::Failed);
        assert_eq!(
            failed.error_code.as_deref(),
            Some(ErrorCode::KeyMismatch.as_str())
        );
        let diff_id = text_of(&failed)["diffId"]
            .as_str()
            .expect("diff id")
            .to_string();
        let record =
            dataset::read_diff_manifest(&dataset::diff_dir(workspace, &diff_id).expect("diff dir"))
                .expect("manifest");
        assert_eq!(record.status, DiffStatus::Failed);
        assert_eq!(
            record.error_code.as_deref(),
            Some(ErrorCode::KeyMismatch.as_str())
        );

        if !prepare_worker() {
            eprintln!("skipping worker diff: build ledger-query or set LEDGER_QUERY_BIN");
            return;
        }

        let diff = call(
            &registry,
            &ctx,
            "data.diff",
            json!({ "left": batch_ref(&left), "right": batch_ref(&right), "keyColumns": ["id"] }),
            "call-diff",
        )
        .await;
        assert_eq!(
            diff.status,
            ToolStatus::Succeeded,
            "{:?}",
            diff.error_message
        );
        let summary = text_of(&diff);
        assert_eq!(summary["counts"]["added"], 1);
        assert_eq!(summary["counts"]["removed"], 1);
        assert_eq!(summary["counts"]["changed"], 1);
        assert_eq!(summary["counts"]["unchanged"], 0);
        assert_eq!(diff.row_count, Some(4));

        let artifact = workspace.join(diff.artifact_path.as_deref().expect("artifact path"));
        assert!(artifact.is_file());
        assert!(diff
            .content_hash
            .as_deref()
            .is_some_and(|hash| hash.len() == 64));

        let succeeded_id = summary["diffId"].as_str().expect("diff id").to_string();
        let retried = call(
            &registry,
            &ctx,
            "data.diff",
            json!({
                "left": batch_ref(&left),
                "right": batch_ref(&right),
                "keyColumns": ["id"],
                "retryOf": { "kind": "diff", "id": succeeded_id },
            }),
            "call-diff-retry",
        )
        .await;
        assert_eq!(retried.status, ToolStatus::Succeeded);
        let retried_id = text_of(&retried)["diffId"]
            .as_str()
            .expect("retried diff id")
            .to_string();
        let retried_record =
            dataset::read_diff_manifest(&dataset::diff_dir(workspace, &retried_id).expect("dir"))
                .expect("retried manifest");
        assert_eq!(
            retried_record.retry_of,
            Some(RecordRef {
                kind: RecordKind::Diff,
                id: succeeded_id.clone(),
            })
        );
    }

    #[test]
    fn a_local_diff_is_never_granted_permanently() {
        let directory = tempfile::tempdir().expect("temp");
        let ctx = context(directory.path());
        let sha = "0".repeat(64);
        let input: DiffInput = parse_args(&json!({
            "left": { "kind": "workspaceFile", "path": "a.csv", "sha256": sha },
            "right": { "kind": "workspaceFile", "path": "b.csv", "sha256": sha },
        }))
        .expect("args");
        let prepared = input.prepare(&ctx).expect("prepare");
        assert_eq!(prepared.tool, "data.diff");
        assert!(!prepared.permanent_allowed);
        assert!(prepared.policy.is_none());
    }

    #[test]
    fn retry_targets_must_exist() {
        let directory = tempfile::tempdir().expect("temp");
        let ctx = context(directory.path());
        let missing = RecordRef {
            kind: RecordKind::Extraction,
            id: String::from("20260101T000000Z-abcdef"),
        };
        let error = validate_extraction_retry(&ctx, CONNECTION, "orders", Some(&missing))
            .expect_err("missing batch");
        assert_eq!(error.code(), ErrorCode::ResourceNotFound.as_str());

        let missing = RecordRef {
            kind: RecordKind::Diff,
            id: String::from("20260101T000000Z-abcdef"),
        };
        let error = validate_diff_retry(&ctx, Some(&missing)).expect_err("missing diff");
        assert_eq!(error.code(), ErrorCode::ResourceNotFound.as_str());

        let wrong_kind = RecordRef {
            kind: RecordKind::Diff,
            id: String::from("20260101T000000Z-abcdef"),
        };
        let error = validate_extraction_retry(&ctx, CONNECTION, "orders", Some(&wrong_kind))
            .expect_err("wrong kind");
        assert_eq!(error.code(), ErrorCode::InvalidRequest.as_str());
    }

    #[test]
    fn changing_an_endpoint_invalidates_the_existing_grant() {
        use crate::policy::{grant_connection, is_connection_granted, ConnectionKey};
        use ledger_core::{PolicyAction, ProjectPolicy, ANY_RESOURCE};

        let directory = tempfile::tempdir().expect("temp");
        let ctx = context(directory.path());
        ctx.credentials
            .set("http-cred", "")
            .expect("store credential");
        let mut connection = Connection {
            connection_id: String::from("http-grant01"),
            kind: ConnectionKind::Http,
            label: String::from("grant"),
            endpoint: String::from("https://example.com/a"),
            credential_ref: String::from("http-cred"),
            read_only: true,
            created_at: store::now(),
        };

        let before = destination(&ctx, &connection);
        let mut policy = ProjectPolicy::default();
        let key = ConnectionKey {
            connection_id: connection.connection_id.clone(),
            resource: String::from(ANY_RESOURCE),
            action: PolicyAction::Read,
            fingerprint: before.clone(),
        };
        assert!(grant_connection(&mut policy, &key));
        assert!(is_connection_granted(&policy, &key));

        connection.endpoint = String::from("https://example.com/b");
        let after = destination(&ctx, &connection);
        assert_ne!(before, after);
        assert!(!is_connection_granted(
            &policy,
            &ConnectionKey {
                fingerprint: after,
                ..key
            }
        ));
    }
}
