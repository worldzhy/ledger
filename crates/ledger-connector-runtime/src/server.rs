//! Line loop and concurrent command dispatch (implementation spec §5.1, §5.2,
//! §5.5).
//!
//! One request per line is read; each valid request runs in its own task so a
//! long extraction cannot block a `cancel` line. Responses may arrive out of
//! order and are correlated by `requestId`.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::task::Poll;
use std::time::Duration;

use ledger_connector_protocol::{
    CancelResponse, ConnectorError, ErrorCode, ExtractRequest, ExtractResponse, HealthResponse,
    QueryMode, QueryRequest, QueryResponse, Request, RequestEnvelope, Response, ResponseEnvelope,
    PROTOCOL_VERSION,
};
use ledger_parquet_io::{read_schema, BatchSink};
use ledger_types::{BatchFile, ConnectionKind, EncodingError};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{watch, Mutex as AsyncMutex, OwnedMutexGuard};
use tokio::task::{JoinError, JoinSet};
use tokio::time::Instant;

use crate::connector::{
    batch_failure, Connector, ExtractionRequest, QueryRequest as ConnectorQueryRequest, QuerySink,
    ResolvedAuth,
};
use crate::paths;
use crate::registry::Registry;

mod dispatch;

#[cfg(test)]
pub(crate) use dispatch::FileCleanup;

/// Reads one request per line until EOF, answering each valid line from its own
/// task.
pub async fn serve<R, W>(reader: R, writer: W, registry: Arc<Registry>) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let writer = Arc::new(AsyncMutex::new(writer));
    let state = Arc::new(InFlight::default());
    let mut tasks = JoinSet::new();
    let mut lines = reader.lines();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {
                    break;
                };
                if line.trim().is_empty() {
                    continue;
                }
                // The budget is counted from the moment this line was read, not
                // from when a worker gets to it.
                let started_at = Instant::now();
                match prepare(&line) {
                    Prepared::Respond(response) => write_response(&writer, &response).await?,
                    Prepared::Run {
                        request_id,
                        deadline_ms,
                        request,
                    } => {
                        let registry = Arc::clone(&registry);
                        let state = Arc::clone(&state);
                        tasks.spawn(async move {
                            run_with(
                                request_id,
                                deadline_ms,
                                started_at,
                                *request,
                                &registry,
                                &state,
                            )
                            .await
                        });
                    }
                }
            }
            Some(joined) = tasks.join_next(), if !tasks.is_empty() => {
                write_response(&writer, &joined_response(joined)).await?;
            }
        }
    }
    // A closed input still owes a response for every request already read.
    while let Some(joined) = tasks.join_next().await {
        write_response(&writer, &joined_response(joined)).await?;
    }
    Ok(())
}

/// Handles one request line outside `serve`; used by tests and one-shot callers.
///
/// Never fails: every outcome is a response line so the control plane can
/// record the attempt.
pub async fn handle(line: &str, registry: &Registry) -> ResponseEnvelope {
    let started_at = Instant::now();
    let state = Arc::new(InFlight::default());
    match prepare(line) {
        Prepared::Respond(response) => response,
        Prepared::Run {
            request_id,
            deadline_ms,
            request,
        } => {
            run_with(
                request_id,
                deadline_ms,
                started_at,
                *request,
                registry,
                &state,
            )
            .await
        }
    }
}

enum Prepared {
    Respond(ResponseEnvelope),
    Run {
        request_id: String,
        deadline_ms: Option<u64>,
        // Boxed: `Request` carries the largest response/request variants, and
        // the enum otherwise spends a few hundred bytes on every line.
        request: Box<Request>,
    },
}

fn prepare(line: &str) -> Prepared {
    let envelope: RequestEnvelope = match serde_json::from_str(line) {
        Ok(envelope) => envelope,
        Err(error) => {
            return Prepared::Respond(ResponseEnvelope::failed(
                None,
                invalid(format!("invalid request envelope: {error}")),
            ))
        }
    };
    let request_id = envelope.request_id.clone();
    if envelope.version != PROTOCOL_VERSION {
        return Prepared::Respond(ResponseEnvelope::failed(
            Some(request_id),
            ConnectorError::new(
                ErrorCode::VersionUnsupported,
                format!(
                    "unsupported protocol version {}; this host speaks version {PROTOCOL_VERSION}",
                    envelope.version
                ),
            ),
        ));
    }
    Prepared::Run {
        request_id,
        deadline_ms: envelope.deadline_ms,
        request: Box::new(envelope.request),
    }
}

async fn run_with(
    request_id: String,
    deadline_ms: Option<u64>,
    started_at: Instant,
    request: Request,
    registry: &Registry,
    state: &Arc<InFlight>,
) -> ResponseEnvelope {
    let (mut cancel, _registration) = match state.register(&request_id) {
        Ok(registration) => registration,
        Err(error) => return ResponseEnvelope::failed(Some(request_id), error),
    };
    let deadline = deadline_ms.map(|milliseconds| started_at + Duration::from_millis(milliseconds));

    // A panic in connector code becomes this request's `INTERNAL` response
    // instead of aborting the host.
    let result = catch_panic(run_command(request, registry, state, &mut cancel, deadline)).await;
    match result {
        Ok(response) => ResponseEnvelope::succeeded(request_id, response),
        Err(error) => ResponseEnvelope::failed(Some(request_id), error),
    }
}

async fn run_command(
    request: Request,
    registry: &Registry,
    state: &Arc<InFlight>,
    cancel: &mut watch::Receiver<bool>,
    deadline: Option<Instant>,
) -> Result<Response, ConnectorError> {
    let pending = dispatch::dispatch(request, registry, state);
    match deadline {
        Some(deadline) => tokio::select! {
            biased;
            _ = cancel.changed() => Err(cancelled()),
            result = tokio::time::timeout_at(deadline, pending) => match result {
                Ok(result) => result,
                Err(_) => Err(ConnectorError::new(
                    ErrorCode::Timeout,
                    "connector request exceeded its deadline",
                )),
            },
        },
        None => tokio::select! {
            biased;
            _ = cancel.changed() => Err(cancelled()),
            result = pending => result,
        },
    }
}

/// Polls a future while containing panics, so the task keeps its request id.
async fn catch_panic<F>(future: F) -> Result<Response, ConnectorError>
where
    F: Future<Output = Result<Response, ConnectorError>>,
{
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|context| {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            future.as_mut().poll(context)
        })) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(result)) => Poll::Ready(result),
            Err(_) => Poll::Ready(Err(ConnectorError::new(
                ErrorCode::Internal,
                "connector request panicked",
            ))),
        }
    })
    .await
}

fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}

fn cancelled() -> ConnectorError {
    ConnectorError::new(ErrorCode::Cancelled, "connector request was cancelled")
}

fn io_error(error: std::io::Error) -> ConnectorError {
    ConnectorError::new(ErrorCode::Internal, error.to_string())
}

fn encoding_error(error: EncodingError) -> ConnectorError {
    let code = match error {
        EncodingError::TypeMismatch | EncodingError::ScaleMismatch => ErrorCode::TypeMismatch,
        _ => ErrorCode::SchemaMismatch,
    };
    ConnectorError::new(code, error.to_string())
}

async fn write_response<W>(
    writer: &AsyncMutex<W>,
    response: &ResponseEnvelope,
) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    let mut body = serde_json::to_string(response).map_err(std::io::Error::other)?;
    body.push('\n');
    let mut writer = writer.lock().await;
    writer.write_all(body.as_bytes()).await?;
    writer.flush().await
}

fn joined_response(joined: Result<ResponseEnvelope, JoinError>) -> ResponseEnvelope {
    match joined {
        Ok(response) => response,
        Err(error) if error.is_panic() => ResponseEnvelope::failed(
            None,
            ConnectorError::new(ErrorCode::Internal, "connector request panicked"),
        ),
        Err(error) => ResponseEnvelope::failed(
            None,
            ConnectorError::new(
                ErrorCode::Internal,
                format!("connector request task failed: {error}"),
            ),
        ),
    }
}

/// Requests currently running and the per-connection write locks.
#[derive(Default)]
struct InFlight {
    requests: StdMutex<HashMap<String, watch::Sender<bool>>>,
    connections: StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl InFlight {
    /// Registers a request and returns its cancel channel plus a guard that
    /// deregisters on drop.
    fn register(
        self: &Arc<Self>,
        request_id: &str,
    ) -> Result<(watch::Receiver<bool>, Registration), ConnectorError> {
        let mut requests = self.requests.lock().expect("in-flight map poisoned");
        if requests.contains_key(request_id) {
            return Err(invalid(format!(
                "request `{request_id}` is already in flight"
            )));
        }
        let (sender, receiver) = watch::channel(false);
        requests.insert(request_id.to_string(), sender);
        Ok((
            receiver,
            Registration {
                state: Arc::clone(self),
                request_id: request_id.to_string(),
            },
        ))
    }

    fn cancel(&self, request_id: &str) -> bool {
        let requests = self.requests.lock().expect("in-flight map poisoned");
        requests
            .get(request_id)
            .map(|sender| sender.send(true).is_ok())
            .unwrap_or(false)
    }

    /// One request per connection at a time; a second one reports `READ_BUSY`
    /// instead of queueing behind a source that may be slow.
    async fn lock_connection(
        self: &Arc<Self>,
        connection_id: &str,
    ) -> Result<OwnedMutexGuard<()>, ConnectorError> {
        let lock = {
            let mut connections = self.connections.lock().expect("connection map poisoned");
            Arc::clone(connections.entry(connection_id.to_string()).or_default())
        };
        lock.try_lock_owned().map_err(|_| {
            ConnectorError::new(
                ErrorCode::ReadBusy,
                format!("connection `{connection_id}` already has a request in flight"),
            )
        })
    }
}

struct Registration {
    state: Arc<InFlight>,
    request_id: String,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.state
            .requests
            .lock()
            .expect("in-flight map poisoned")
            .remove(&self.request_id);
    }
}

#[cfg(test)]
mod tests;
