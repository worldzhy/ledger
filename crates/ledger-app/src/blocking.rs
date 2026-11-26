//! Blocking work bridged onto the async runtime.

use crate::Error;

/// Runs one blocking task and maps a panicked or cancelled task to a failure.
pub(crate) async fn blocking<T, F>(task: F) -> Result<T, Error>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|error| Error::internal(error.to_string()))
}
