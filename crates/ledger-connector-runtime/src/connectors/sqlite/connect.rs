//! SQLite connection builder.
//!
//! One entry point: [`connect`]. It reads the [`ActivityKind`] stamp and opens
//! the connection with the matching access mode:
//!
//! * [`ActivityKind::Analysis`] — read-only runs (`.read_only(true)` +
//!   `PRAGMA query_only = ON`).
//! * [`ActivityKind::Deliver`] — stamped deliver runs only.
//!
//! Same pattern as `postgres::connect`, so callers of both dialects see one
//! convention (ADR-028: write is a property of the activity).

use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::Connection as SqlConnection;

use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_types::{ActivityKind, Connection};

use crate::connector::ResolvedAuth;

use super::encode::{db_error, invalid};

/// A connection attempt should fail visibly, not stall the host.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Opens a SQLite connection with the access mode implied by `activity_kind`.
///
/// * [`ActivityKind::Analysis`] — the database is opened with `.read_only(true)`
///   and `PRAGMA query_only = ON` (ADR-028), so any
///   connection can safely serve it.
/// * [`ActivityKind::Deliver`] — the database stays read-write; only stamped
///   deliver passes use this variant.
pub(crate) async fn connect(
    connection: &Connection,
    auth: &ResolvedAuth,
    activity_kind: ActivityKind,
) -> Result<SqliteConnection, ConnectorError> {
    let material = auth.material.trim();
    let dsn = if material.is_empty() {
        connection.endpoint.trim()
    } else {
        material
    };
    if dsn.is_empty() {
        return Err(invalid("the connection has no database path"));
    }
    let mut options = SqliteConnectOptions::from_str(dsn)
        .map_err(|error| invalid(format!("invalid SQLite DSN: {error}")))?;
    if activity_kind == ActivityKind::Analysis {
        options = options.read_only(true);
    }
    let mut database =
        tokio::time::timeout(CONNECT_TIMEOUT, SqliteConnection::connect_with(&options))
            .await
            .map_err(|_| {
                ConnectorError::new(
                    ErrorCode::Unreachable,
                    "the SQLite database did not open within the timeout",
                )
            })?
            .map_err(db_error)?;
    if activity_kind == ActivityKind::Analysis {
        sqlx::query("PRAGMA query_only = ON")
            .execute(&mut database)
            .await
            .map_err(db_error)?;
    }
    Ok(database)
}
