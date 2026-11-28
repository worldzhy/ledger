//! SQLite connector (ADR-011, ADR-015).
//!
//! Tables are catalogued from `sqlite_master` and read as full snapshots.
//! SQLite has no static column types, so only declarations with an unambiguous
//! affinity are catalogued: integer, real, text, blob and boolean. Numeric,
//! date/time and untyped columns are skipped together with their table instead
//! of being coerced lossily.
//!
//! The connector host for this dialect is split into submodules mirroring the
//! postgres connector:
//!
//! * [`connect`]  — connection builder driven by [`ledger_types::ActivityKind`].
//! * [`encode`]   — ADR-015 type mapping, cell decoding, driver-error mapping.
//! * [`extract`]  — catalog discovery and snapshot extraction (ADR-011).
//! * [`query`]    — ad-hoc SQL execution.
//! * [`write_back`] — write-back strategies (`UpdateListed` / `InsertListed`
//!   implemented; composite and delete strategies return not-implemented).

mod connect;
mod encode;
mod extract;
mod query;
mod write_back;

#[cfg(test)]
mod tests;

use async_trait::async_trait;
use ledger_connector_protocol::ConnectorError;
use ledger_parquet_io::BatchSink;
use ledger_types::{Catalog, Connection, ConnectionKind};

use crate::connector::{
    Connector, ExtractOutcome, ExtractionRequest, QueryOutcome, QueryRequest, QuerySink,
    ResolvedAuth, WriteBackOutcome, WriteBackRequest,
};

/// SQLite table connector.
pub struct Sqlite;

#[async_trait]
impl Connector for Sqlite {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Sqlite
    }

    async fn discover(
        &self,
        connection: &Connection,
        auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        extract::discover(connection, auth).await
    }

    async fn extract(
        &self,
        request: &ExtractionRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut BatchSink,
    ) -> Result<ExtractOutcome, ConnectorError> {
        extract::extract(request, auth, sink).await
    }

    async fn query(
        &self,
        request: &QueryRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut QuerySink,
    ) -> Result<QueryOutcome, ConnectorError> {
        query::query(request, auth, sink).await
    }

    async fn write_back(
        &self,
        request: &WriteBackRequest<'_>,
        auth: &ResolvedAuth,
    ) -> Result<WriteBackOutcome, ConnectorError> {
        write_back::dispatch(request, auth).await
    }
}
