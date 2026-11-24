use std::sync::Once;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::TryStreamExt;
use ledger_core::{
    ColumnInfo, ConnectionProfile, DbDriver, TestOutcome, ToolCategory, ToolResult, ToolStatus,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::any::AnyPoolOptions;
use sqlx::{Any, Column, Connection, Row, TypeInfo};

use super::{head, parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;
use crate::store;

const DEFAULT_MAX_ROWS: u32 = 10_000;
const HARD_MAX_ROWS: u32 = 50_000;
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbQueryInput {
    pub connection_id: String,
    pub sql: String,
    #[serde(default)]
    pub params: Vec<serde_json::Value>,
    #[serde(default)]
    pub max_rows: Option<u32>,
}

impl DbQueryInput {
    pub fn prepare(&self, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let connection = find_connection(ctx, &self.connection_id)?;
        if !connection.read_only {
            return Err(ToolError::InvalidRequest(String::from(
                "only read-only connections are supported",
            )));
        }
        let sql = self.sql.trim();
        if sql.is_empty() {
            return Err(ToolError::InvalidRequest(String::from(
                "SQL must not be empty",
            )));
        }
        let max_rows = self
            .max_rows
            .unwrap_or(DEFAULT_MAX_ROWS)
            .clamp(1, HARD_MAX_ROWS);
        let destination = crate::policy::destination_key(
            &connection.id,
            &ctx.credentials
                .get(&connection.credential_ref)
                .unwrap_or_else(|_| connection.credential_ref.clone()),
        );
        Ok(PreparedCall {
            tool: String::from("db.query"),
            target: destination.clone(),
            category: ToolCategory::InboundRead,
            summary: format!("在 {} 上执行只读查询", connection.label),
            impact: format!(
                "最多返回 {max_rows} 行，结果写入会话产物目录；数据库内容不会整体复制到对话"
            ),
            reversible: true,
            fields: vec![
                format!(
                    "连接：{}（{}）",
                    connection.label,
                    connection.driver.label()
                ),
                format!("SQL：{}", head(sql, 200)),
                format!("参数：{} 个", self.params.len()),
            ],
            permanent_allowed: true,
            request_hash: String::new(),
            // Ad-hoc SQL has no catalogued resource; the grant covers the
            // whole connection, the same scope as the legacy destination key.
            policy: Some(super::PolicyScope {
                connection_id: connection.id.clone(),
                resource: String::from(ledger_core::ANY_RESOURCE),
                action: ledger_core::PolicyAction::Read,
                fingerprint: destination,
            }),
        })
    }
}

pub struct DbQueryTool;

#[async_trait]
impl Tool for DbQueryTool {
    fn name(&self) -> &'static str {
        "db.query"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "db.query",
                "description": "Run a read-only SQL query against a configured database and save the result as a CSV file in the workspace. Returns row count, columns and the file path, never the data rows.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "connectionId": {
                            "type": "string",
                            "description": "Identifier from the configured connections list."
                        },
                        "sql": {
                            "type": "string",
                            "description": "A single SELECT statement."
                        },
                        "params": {
                            "type": "array",
                            "description": "Positional parameters bound to ? placeholders."
                        },
                        "maxRows": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 50000
                        }
                    },
                    "required": ["connectionId", "sql"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: DbQueryInput = parse_args(args)?;
        input.prepare(ctx)
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: DbQueryInput = parse_args(args)?;
        execute(&input, ctx, call_id).await
    }
}

fn find_connection<'a>(ctx: &'a ToolContext, id: &str) -> Result<&'a ConnectionProfile, ToolError> {
    ctx.connections
        .iter()
        .find(|connection| connection.id == id)
        .ok_or_else(|| ToolError::InvalidRequest(format!("connection `{id}` not found")))
}

pub async fn execute(
    input: &DbQueryInput,
    ctx: &ToolContext,
    call_id: &str,
) -> Result<ToolResult, ToolError> {
    let connection = find_connection(ctx, &input.connection_id)?;
    if !connection.read_only {
        return Err(ToolError::InvalidRequest(String::from(
            "only read-only connections are supported",
        )));
    }
    let dsn = ctx.credentials.get(&connection.credential_ref)?;
    validate_dsn(connection, &dsn)?;

    install_drivers();
    let pool = AnyPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(15))
        .connect(&dsn)
        .await
        .map_err(|error| ToolError::Database(sanitize(&error)))?;

    let max_rows = input
        .max_rows
        .unwrap_or(DEFAULT_MAX_ROWS)
        .clamp(1, HARD_MAX_ROWS) as u64;

    let artifact = ctx.artifact_file(call_id, "query-result.csv")?;
    let run = async {
        let mut connection_handle = pool
            .acquire()
            .await
            .map_err(|error| ToolError::Database(sanitize(&error)))?;

        if connection.driver == DbDriver::Sqlite {
            sqlx::query("PRAGMA query_only = ON")
                .execute(&mut *connection_handle)
                .await
                .map_err(|error| ToolError::Database(sanitize(&error)))?;
        }

        let mut tx = connection_handle
            .begin()
            .await
            .map_err(|error| ToolError::Database(sanitize(&error)))?;

        if connection.driver == DbDriver::Postgres {
            sqlx::query("SET TRANSACTION READ ONLY")
                .execute(&mut *tx)
                .await
                .map_err(|error| ToolError::Database(sanitize(&error)))?;
        }

        let mut query = sqlx::query(&input.sql);
        for param in &input.params {
            query = bind_json(query, param);
        }

        let mut writer = csv::WriterBuilder::new()
            .from_path(&artifact)
            .map_err(|error| ToolError::Protocol(format!("cannot write result file: {error}")))?;

        let mut rows = 0u64;
        let mut truncated = false;
        let mut columns: Vec<ColumnInfo> = Vec::new();
        let mut bytes_out = 0u64;

        {
            let mut stream = query.fetch(&mut *tx);
            while let Some(row) = stream
                .try_next()
                .await
                .map_err(|error| ToolError::Database(sanitize(&error)))?
            {
                if rows == 0 {
                    columns = row
                        .columns()
                        .iter()
                        .map(|column| ColumnInfo {
                            name: column.name().to_string(),
                            kind: column.type_info().name().to_string(),
                        })
                        .collect();
                    let header: Vec<&str> =
                        columns.iter().map(|column| column.name.as_str()).collect();
                    writer
                        .write_record(header)
                        .map_err(|error| ToolError::Protocol(format!("csv error: {error}")))?;
                    bytes_out += columns
                        .iter()
                        .map(|column| column.name.len() as u64)
                        .sum::<u64>();
                    bytes_out += columns.len() as u64;
                }

                if rows >= max_rows {
                    truncated = true;
                    break;
                }

                let mut record = Vec::with_capacity(columns.len());
                for index in 0..row.columns().len() {
                    record.push(cell(&row, index));
                }
                writer
                    .write_record(&record)
                    .map_err(|error| ToolError::Protocol(format!("csv error: {error}")))?;
                bytes_out += record.iter().map(|value| value.len() as u64).sum::<u64>();
                bytes_out += record.len() as u64;
                rows += 1;
            }
        }

        writer
            .flush()
            .map_err(|error| ToolError::Protocol(format!("csv error: {error}")))?;
        drop(writer);

        // A read-only transaction still must be closed explicitly.
        let _ = tx.rollback().await;

        Ok::<_, ToolError>((rows, columns, truncated, bytes_out))
    };

    let outcome = tokio::time::timeout(QUERY_TIMEOUT, run).await;
    pool.close().await;

    let (rows, columns, truncated, bytes_out) = match outcome {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => return Err(error),
        Err(_) => {
            return Err(ToolError::Timeout(format!(
                "query exceeded {}s",
                QUERY_TIMEOUT.as_secs()
            )))
        }
    };

    let content_hash = store::hash_file(&artifact)?;
    let bytes_out = bytes_out.max(std::fs::metadata(&artifact).map(|m| m.len()).unwrap_or(0));

    Ok(ToolResult {
        protocol: String::from(ledger_core::TOOL_PROTOCOL),
        status: ToolStatus::Succeeded,
        error_code: None,
        error_message: None,
        artifact_path: Some(ctx.relative(&artifact)),
        bytes_in: 0,
        bytes_out,
        content_hash: Some(content_hash),
        row_count: Some(rows),
        columns,
        truncated,
        status_code: None,
        text: None,
        run: None,
        duration_ms: 0,
    })
}

fn validate_dsn(connection: &ConnectionProfile, dsn: &str) -> Result<(), ToolError> {
    match connection.driver {
        DbDriver::Sqlite => {
            if !dsn.starts_with("sqlite:") {
                return Err(ToolError::InvalidRequest(String::from(
                    "SQLite DSN must start with `sqlite:`",
                )));
            }
            if !dsn.contains("mode=ro") {
                return Err(ToolError::InvalidRequest(String::from(
                    "SQLite DSN must include `mode=ro`",
                )));
            }
        }
        DbDriver::Postgres => {
            if !(dsn.starts_with("postgres://") || dsn.starts_with("postgresql://")) {
                return Err(ToolError::InvalidRequest(String::from(
                    "PostgreSQL DSN must start with `postgres://` or `postgresql://`",
                )));
            }
        }
    }
    Ok(())
}

fn bind_json<'q>(
    query: sqlx::query::Query<'q, Any, sqlx::any::AnyArguments<'q>>,
    param: &'q serde_json::Value,
) -> sqlx::query::Query<'q, Any, sqlx::any::AnyArguments<'q>> {
    match param {
        serde_json::Value::Null => query.bind(Option::<String>::None),
        serde_json::Value::Bool(value) => query.bind(*value),
        serde_json::Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                query.bind(value)
            } else if let Some(value) = number.as_u64() {
                if value <= i64::MAX as u64 {
                    query.bind(value as i64)
                } else {
                    query.bind(value as f64)
                }
            } else {
                query.bind(number.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(value) => query.bind(value.clone()),
        other => query.bind(serde_json::to_string(other).unwrap_or_default()),
    }
}

/// Renders a cell without depending on the internal `AnyValueKind` enum.
/// The Any driver narrows every column to a handful of Rust types.
fn cell(row: &sqlx::any::AnyRow, index: usize) -> String {
    if let Ok(value) = row.try_get::<Option<i64>, _>(index) {
        return value.map(|value| value.to_string()).unwrap_or_default();
    }
    if let Ok(value) = row.try_get::<Option<f64>, _>(index) {
        return value.map(|value| value.to_string()).unwrap_or_default();
    }
    if let Ok(value) = row.try_get::<Option<bool>, _>(index) {
        return value.map(|value| value.to_string()).unwrap_or_default();
    }
    if let Ok(value) = row.try_get::<Option<String>, _>(index) {
        return value.unwrap_or_default();
    }
    if let Ok(value) = row.try_get::<Option<Vec<u8>>, _>(index) {
        return value
            .map(|value| format!("<{} bytes>", value.len()))
            .unwrap_or_default();
    }
    String::from("<unsupported>")
}

fn install_drivers() {
    static ONCE: Once = Once::new();
    ONCE.call_once(sqlx::any::install_default_drivers);
}

/// Removes credentials from driver errors before they leave this module.
fn sanitize(error: &sqlx::Error) -> String {
    let mut text = error.to_string();
    for marker in ["password=", "user="] {
        if let Some(index) = text.find(marker) {
            text.truncate(index);
            text.push('…');
            break;
        }
    }
    text
}

/// Connects and runs a trivial read-only statement.
pub async fn test(
    connection: &ConnectionProfile,
    credentials: &dyn crate::credentials::CredentialStore,
) -> TestOutcome {
    let result = async {
        let dsn = credentials.get(&connection.credential_ref)?;
        validate_dsn(connection, &dsn)?;
        install_drivers();
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(8))
            .connect(&dsn)
            .await
            .map_err(|error| ToolError::Database(sanitize(&error)))?;
        if connection.driver == DbDriver::Sqlite {
            let mut handle = pool
                .acquire()
                .await
                .map_err(|error| ToolError::Database(sanitize(&error)))?;
            sqlx::query("PRAGMA query_only = ON")
                .execute(&mut *handle)
                .await
                .map_err(|error| ToolError::Database(sanitize(&error)))?;
        }
        let value = sqlx::query("SELECT 1").execute(&pool).await;
        pool.close().await;
        value.map_err(|error| ToolError::Database(sanitize(&error)))?;
        Ok::<_, ToolError>(String::from("连接可用，只读查询返回 1"))
    }
    .await;

    match result {
        Ok(detail) => TestOutcome { ok: true, detail },
        Err(error) => TestOutcome {
            ok: false,
            detail: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::{CredentialStore, MemoryStore};
    use ledger_core::ModelSettings;
    use std::sync::Arc;

    #[tokio::test]
    async fn sqlite_read_only_query_writes_csv_and_rejects_writes() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        let database = workspace.join("data.db");
        install_drivers();

        let writable = format!("sqlite://{}?mode=rwc", database.display());
        let pool = AnyPoolOptions::new()
            .max_connections(1)
            .connect(&writable)
            .await
            .expect("connect");
        sqlx::query("CREATE TABLE items (id INTEGER, name TEXT)")
            .execute(&pool)
            .await
            .expect("create");
        sqlx::query("INSERT INTO items VALUES (1, 'a'), (2, 'b')")
            .execute(&pool)
            .await
            .expect("insert");
        pool.close().await;

        let credentials = Arc::new(MemoryStore::default());
        credentials
            .set(
                "db-ref",
                &format!("sqlite://{}?mode=ro", database.display()),
            )
            .expect("store dsn");
        let connection = ConnectionProfile {
            id: String::from("local"),
            label: String::from("Local"),
            driver: DbDriver::Sqlite,
            read_only: true,
            credential_ref: String::from("db-ref"),
        };
        let artifact_dir = workspace
            .join(".ledger")
            .join("sessions")
            .join("test-session")
            .join("artifacts");
        std::fs::create_dir_all(&artifact_dir).expect("artifacts");
        let context = ToolContext {
            workspace: workspace.to_path_buf(),
            session_id: String::from("test-session"),
            artifact_dir,
            credentials,
            http: reqwest::Client::new(),
            model_settings: ModelSettings::default(),
            connections: vec![connection],
        };

        let query = DbQueryInput {
            connection_id: String::from("local"),
            sql: String::from("SELECT id, name FROM items ORDER BY id"),
            params: Vec::new(),
            max_rows: None,
        };
        let result = execute(&query, &context, "call-1").await.expect("query");
        assert_eq!(result.status, ToolStatus::Succeeded);
        assert_eq!(result.row_count, Some(2));
        assert_eq!(result.columns.len(), 2);
        let artifact = workspace.join(result.artifact_path.as_deref().expect("artifact"));
        let csv = std::fs::read_to_string(artifact).expect("csv");
        assert!(csv.contains("id,name"));
        assert!(csv.contains("1,a"));

        let write = DbQueryInput {
            connection_id: String::from("local"),
            sql: String::from("INSERT INTO items VALUES (3, 'c')"),
            params: Vec::new(),
            max_rows: None,
        };
        assert!(execute(&write, &context, "call-2").await.is_err());
    }
}
