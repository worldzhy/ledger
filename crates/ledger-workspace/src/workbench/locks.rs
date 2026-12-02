use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::error::{workspace_error, ErrorCode, WorkspaceError};

/// Process-wide locks keyed by `(connectionId, resource)`.
pub struct ResourceLocks {
    pub(super) guards: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl ResourceLocks {
    pub fn global() -> &'static ResourceLocks {
        static LOCKS: OnceLock<ResourceLocks> = OnceLock::new();
        LOCKS.get_or_init(|| ResourceLocks {
            guards: Mutex::new(HashMap::new()),
        })
    }

    /// Acquires the resource lock without waiting; a busy resource reports
    /// `READ_BUSY` instead of queueing (implementation spec §10).
    pub fn try_acquire(
        &self,
        connection_id: &str,
        resource: &str,
    ) -> Result<OwnedMutexGuard<()>, WorkspaceError> {
        self.try_acquire_key(
            format!("{connection_id}\u{0}{resource}"),
            "another extraction is running for this resource",
        )
    }

    /// `discover` is serialized per connection (implementation spec §10).
    pub fn try_acquire_discover(
        &self,
        connection_id: &str,
    ) -> Result<OwnedMutexGuard<()>, WorkspaceError> {
        self.try_acquire_key(
            format!("{connection_id}\u{0}\u{1}discover"),
            "another discover is running for this connection",
        )
    }

    fn try_acquire_key(
        &self,
        key: String,
        busy: &'static str,
    ) -> Result<OwnedMutexGuard<()>, WorkspaceError> {
        let mutex = {
            let mut guards = self
                .guards
                .lock()
                .map_err(|_| workspace_error(ErrorCode::Internal, "lock registry poisoned"))?;
            guards
                .entry(key)
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        mutex
            .try_lock_owned()
            .map_err(|_| workspace_error(ErrorCode::ReadBusy, busy))
    }
}
