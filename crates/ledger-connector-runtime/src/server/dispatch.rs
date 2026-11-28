//! Command dispatch: health, cancel, discover, extract, query and write-back.

use ledger_connector_protocol::{
    CallToolRequest, CallToolResponse, RestoreRequest, WriteBackRequest, WriteBackResponse,
};
use ledger_types::ActivityKind;

pub(crate) async fn dispatch(
    request: Request,
    registry: &Registry,
    state: &Arc<InFlight>,
) -> Result<Response, ConnectorError> {
    match request {
        Request::Health => Ok(Response::Health(HealthResponse {
            protocol_version: PROTOCOL_VERSION,
            connection_kinds: registry.kinds(),
        })),
        Request::Cancel(request) => Ok(Response::Cancel(CancelResponse {
            cancelled: state.cancel(&request.request_id),
        })),
        Request::Discover(request) => {
            let _guard = state
                .lock_connection(&request.connection.connection_id)
                .await?;
            let connector = transport_connector(registry, &request.connection)?;
            let catalog = connector
                .discover(&request.connection, &auth(&request.auth))
                .await?;
            Ok(Response::Discover(catalog))
        }
        Request::Extract(request) => {
            let _guard = state
                .lock_connection(&request.connection.connection_id)
                .await?;
            extract(registry, request).await.map(Response::Extract)
        }
        Request::Query(request) => {
            let _guard = state
                .lock_connection(&request.connection.connection_id)
                .await?;
            query(registry, request).await.map(Response::Query)
        }
        Request::WriteBack(request) => {
            let _guard = state
                .lock_connection(&request.connection.connection_id)
                .await?;
            write_back(registry, request).await.map(Response::WriteBack)
        }
        Request::Restore(request) => {
            let _guard = state
                .lock_connection(&request.connection.connection_id)
                .await?;
            restore(registry, request).await.map(Response::Restore)
        }
        Request::CallTool(request) => {
            let _guard = state
                .lock_connection(&request.connection.connection_id)
                .await?;
            call_tool(registry, request).await.map(Response::CallTool)
        }
    }
}

async fn call_tool(
    registry: &Registry,
    request: CallToolRequest,
) -> Result<CallToolResponse, ConnectorError> {
    let connector = transport_connector(registry, &request.connection)?;
    let outcome = connector
        .call_tool(
            &crate::connector::CallToolRequest {
                connection: &request.connection,
                name: &request.name,
                arguments: &request.arguments,
            },
            &auth(&request.auth),
        )
        .await?;
    Ok(CallToolResponse {
        content: outcome.content,
        is_error: outcome.is_error,
    })
}

async fn write_back(
    registry: &Registry,
    request: WriteBackRequest,
) -> Result<WriteBackResponse, ConnectorError> {
    // ADR-028: write access is granted only for a genuine apply run. A pass
    // that arrives stamped `Analysis` never opens a writable connection,
    // whatever mode it asks for. Failing closed here — at the control-plane
    // boundary — so a forged or misrouted writeBack request cannot reach the
    // connector with write privileges.
    if request.activity_kind != ActivityKind::Apply {
        return Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "a write-back pass must be stamped as an apply activity; analysis activities may not open a writable connection",
        ));
    }
    let connector = transport_connector(registry, &request.connection)?;
    let outcome = connector
        .write_back(
            &crate::connector::WriteBackRequest {
                connection: &request.connection,
                plan: &request.plan,
                mode: request.mode,
                batch_dir: &request.batch_dir,
                snapshot_dir: request.snapshot_dir.as_deref(),
            },
            &auth(&request.auth),
        )
        .await?;
    Ok(WriteBackResponse {
        mode: request.mode,
        affected_rows: outcome.affected_rows,
        written_rows: outcome.written_rows,
        inserted_rows: outcome.inserted_rows,
        updated_rows: outcome.updated_rows,
        deleted_rows: outcome.deleted_rows,
        before_image_path: outcome.before_image_path,
    })
}

/// Restore dispatch (ADR-028 decision one): fail-closed on Analysis, then
/// hand the snapshot parquet path and plan to the connector.
async fn restore(
    registry: &Registry,
    request: RestoreRequest,
) -> Result<WriteBackResponse, ConnectorError> {
    if request.activity_kind != ActivityKind::Apply {
        return Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "a restore pass must be stamped as an apply activity; analysis activities may not open a writable connection",
        ));
    }
    let connector = transport_connector(registry, &request.connection)?;
    let outcome = connector
        .restore(
            &crate::connector::RestoreRequest {
                connection: &request.connection,
                plan: &request.plan,
                snapshot_path: &request.snapshot_path,
            },
            &auth(&request.auth),
        )
        .await?;
    Ok(WriteBackResponse {
        mode: ledger_connector_protocol::WriteBackMode::Execute,
        affected_rows: outcome.affected_rows,
        written_rows: outcome.written_rows,
        inserted_rows: outcome.inserted_rows,
        updated_rows: outcome.updated_rows,
        deleted_rows: outcome.deleted_rows,
        before_image_path: outcome.before_image_path,
    })
}

async fn extract(
    registry: &Registry,
    request: ExtractRequest,
) -> Result<ExtractResponse, ConnectorError> {
    let connector = transport_connector(registry, &request.connection)?;
    if request.schema.is_empty() {
        return Err(invalid("extract requires a non-empty canonical schema"));
    }
    let staging = paths::staging_dir(&request.staging_dir)?;
    let part = paths::part_file(&staging, &request.file_prefix, 1)?;
    let file_name = part
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| ConnectorError::new(ErrorCode::Internal, "part file has no usable name"))?
        .to_string();
    std::fs::create_dir_all(&staging).map_err(io_error)?;

    // Removing on drop also covers a request aborted by cancel or deadline:
    // the sink is dropped at the same point and the guard then deletes the
    // partial shard.
    let mut cleanup = FileCleanup::new(part.clone());
    let mut sink = BatchSink::create_with_max_rows(&part, &request.schema, Some(request.max_rows))
        .map_err(batch_failure)?;
    let extraction = ExtractionRequest {
        connection: &request.connection,
        resource: &request.resource,
        schema: &request.schema,
        watermark: request.watermark.as_ref(),
    };
    // The sink rejects a batch that would cross the cap before writing it, so
    // the connector stops early instead of producing the rest of the source.
    let outcome = connector
        .extract(&extraction, &auth(&request.auth), &mut sink)
        .await?;
    let summary = sink.finish().map_err(batch_failure)?;

    // Report the schema actually written; the control plane reads it back and
    // compares (implementation spec §5.3).
    let actual = read_schema(&part).map_err(batch_failure)?;
    let schema_hash = ledger_types::schema_hash(&actual).map_err(encoding_error)?;
    cleanup.disarm();

    Ok(ExtractResponse {
        files: vec![BatchFile {
            path: file_name,
            sha256: summary.sha256,
            row_count: summary.row_count,
        }],
        row_count: summary.row_count,
        bytes: summary.bytes,
        schema_hash,
        watermark_after: outcome.watermark_after,
    })
}

async fn query(
    registry: &Registry,
    request: QueryRequest,
) -> Result<QueryResponse, ConnectorError> {
    let connector = transport_connector(registry, &request.connection)?;
    let result_path = paths::result_file(request.output.path())?;
    let max_rows = request.output.max_rows();
    let mode = request.output.mode();
    let mut cleanup = FileCleanup::new(result_path.clone());
    let mut sink = QuerySink::new(result_path, max_rows);
    let outcome = connector
        .query(
            &ConnectorQueryRequest {
                connection: &request.connection,
                sql: &request.sql,
                params: request.params.clone(),
                max_rows,
                mode,
            },
            &auth(&request.auth),
            &mut sink,
        )
        .await?;
    let written = sink.finish().map_err(batch_failure)?;

    // A materialized result that stopped early is a cap violation even when the
    // connector never tried to write the extra row.
    if mode == QueryMode::Materialized && outcome.truncated {
        return Err(ConnectorError::new(
            ErrorCode::TooLarge,
            format!("query returned more rows than the {max_rows} row cap"),
        ));
    }
    cleanup.disarm();

    let summary = written.summary;
    Ok(match mode {
        QueryMode::Preview => QueryResponse::Preview {
            columns: written.columns,
            row_count: summary.row_count,
            bytes: summary.bytes,
            truncated: outcome.truncated,
            sha256: summary.sha256,
        },
        QueryMode::Materialized => QueryResponse::Materialized {
            columns: written.columns,
            row_count: summary.row_count,
            bytes: summary.bytes,
            sha256: summary.sha256,
        },
    })
}

fn connector(
    registry: &Registry,
    kind: ConnectionKind,
) -> Result<&Arc<dyn Connector>, ConnectorError> {
    registry.find(kind).ok_or_else(|| {
        ConnectorError::new(
            ErrorCode::ConnectorUnavailable,
            format!("no connector is registered for {kind:?}"),
        )
    })
}

/// Resolves the connector that owns one request by transport first, then by
/// kind.
///
/// A connection whose transport is `Mcp` is delegated to the universal MCP
/// source regardless of its kind (ADR-020 decision two: transport is chosen
/// per connection, never per resource or action). This keeps Snowflake-MCP,
/// Postgres-MCP and every other kind-MCP combination on the same code path
/// instead of special-casing one kind inside its own connector.
fn transport_connector<'a>(
    registry: &'a Registry,
    connection: &ledger_types::Connection,
) -> Result<&'a dyn Connector, ConnectorError> {
    if matches!(
        connection.transport,
        ledger_types::ConnectionTransport::Mcp { .. }
    ) {
        return Ok(&crate::connectors::mcp::McpSource);
    }
    Ok(connector(registry, connection.kind)?.as_ref())
}

fn auth(value: &serde_json::Value) -> ResolvedAuth {
    ResolvedAuth {
        material: match value {
            serde_json::Value::Null => String::new(),
            serde_json::Value::String(material) => material.clone(),
            other => other.to_string(),
        },
    }
}

/// Deletes a partial output file unless the request committed.
pub(crate) struct FileCleanup {
    path: Option<PathBuf>,
}

impl FileCleanup {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    pub(crate) fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for FileCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            // A missing file is already clean; an unremovable one cannot be
            // reported without replacing the primary failure, and it has no
            // manifest or record, so the control plane never reads it.
            let _ = std::fs::remove_file(&path);
        }
    }
}

use super::*;
