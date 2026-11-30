//! PostgreSQL connection builder.
//!
//! One entry point: [`connect`]. It reads the [`ActivityKind`] stamp and opens
//! the connection with the matching access mode:
//!
//! * [`ActivityKind::Analysis`] — read-only runs (`SET default_transaction_read_only = on`).
//! * [`ActivityKind::Deliver`] — stamped deliver runs only; the control plane
//!   gates the activity-kind stamp before dispatch, so this path is never reached
//!   by an `Analysis`-stamped pass.
//!
//! Binding the access mode to `ActivityKind` keeps the connection's permission
//! model aligned with ADR-028 (write is a property of the activity, not of
//! the stored connection).

use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::Connection as SqlConnection;

use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_types::{ActivityKind, Connection};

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

/// Opens a PostgreSQL connection with the access mode implied by `activity_kind`.
///
/// * [`ActivityKind::Analysis`] — the connection runs inside
///   `default_transaction_read_only` (ADR-028), so any
///   connection can safely serve it.
/// * [`ActivityKind::Deliver`] — the connection stays read-write; only stamped
///   deliver passes use this variant.
pub(crate) async fn connect(
    connection: &Connection,
    auth: &ResolvedAuth,
    activity_kind: ActivityKind,
) -> Result<PgConnection, ConnectorError> {
    let options = options(connection, auth)?;
    let mut database = tokio::time::timeout(CONNECT_TIMEOUT, PgConnection::connect_with(&options))
        .await
        .map_err(|_| ConnectorError::new(ErrorCode::Timeout, "connecting to PostgreSQL timed out"))?
        .map_err(db_error)?;
    if activity_kind == ActivityKind::Analysis {
        sqlx::query("SET default_transaction_read_only = on")
            .execute(&mut database)
            .await
            .map_err(db_error)?;
    }
    Ok(database)
}
