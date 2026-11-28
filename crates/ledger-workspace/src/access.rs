//! Watermark helper for extraction续跑 (ADR-024 decision one).
//!
//! The data-plane prologue (connection/credential/resource resolution) has
//! moved to `ledger_connector_client::access`. This module only retains the
//! watermark read, which belongs to the workbench domain.

use std::path::Path;

use serde_json::Value;

use crate::dataset;
use crate::error::DataError;

/// Stored watermark of `(connection, resource)`, used when a call omits one.
pub fn stored_watermark(
    workspace: &Path,
    connection_id: &str,
    resource: &str,
) -> Result<Option<Value>, DataError> {
    dataset::get_watermark(workspace, connection_id, resource)
}
