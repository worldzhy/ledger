//! PostgreSQL connection builders.
//!
//! Two entry points:
//!
//! * [`connect`] — read-only runs (`SET default_transaction_read_only = on`).
//! * [`connect_writable`] — stamped write-back runs only; the control plane
//!   gates the run-type stamp before dispatch, so this path is never reached
//!   by an `Analysis`-stamped pass.

use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::Connection as SqlConnection;

use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_core::Connection;

use crate::connector::ResolvedAuth;

use super::encode::{db_error, invalid};

/// A connection attempt should fail visibly, not stall the host.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Parses the DSN from the connection endpoint or the resolved auth material.
fn options(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<PgConnectOptions, ConnectorError> {
    let material = auth.material.trim();
    let dsn = if material.is_empty() {
        connection.endpoint.trim()
    } else {
        material
    };
    if !(dsn.starts_with("postgres://") || dsn.starts_with("postgresql://")) {
        return Err(invalid(
            "PostgreSQL DSN must start with `postgres://` or `postgresql://`",
        ));
    }
    dsn.parse()
        .map_err(|_| invalid("the PostgreSQL DSN could not be parsed"))
}

/// Builds the read-only connection a request may use.
///
/// Every read-only run opens the target inside `default_transaction_read_only`
/// (ADR-019 decision three), so this path is safe for any connection.
pub(crate) async fn connect(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<PgConnection, ConnectorError> {
    let options = options(connection, auth)?;
    let mut database = tokio::time::timeout(CONNECT_TIMEOUT, PgConnection::connect_with(&options))
        .await
        .map_err(|_| ConnectorError::new(ErrorCode::Timeout, "connecting to PostgreSQL timed out"))?
        .map_err(db_error)?;
    sqlx::query("SET default_transaction_read_only = on")
        .execute(&mut database)
        .await
        .map_err(db_error)?;
    Ok(database)
}

/// Builds a writable connection — the counterpart of [`connect`] for
/// write-back. The read-only `connect()` helper forces
/// `default_transaction_read_only` on, so stamped write-back passes need
/// this variant.
pub(crate) async fn connect_writable(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<PgConnection, ConnectorError> {
    let options = options(connection, auth)?;
    let database = tokio::time::timeout(CONNECT_TIMEOUT, PgConnection::connect_with(&options))
        .await
        .map_err(|_| ConnectorError::new(ErrorCode::Timeout, "connecting to PostgreSQL timed out"))?
        .map_err(db_error)?;
    Ok(database)
}
