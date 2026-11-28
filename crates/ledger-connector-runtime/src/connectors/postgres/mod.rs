//! PostgreSQL connector (ADR-011, ADR-015).
//!
//! Tables are catalogued from `pg_catalog`, read as full snapshots and queried
//! read-only. Every value is normalized to the logical types of ADR-015 before
//! it reaches the host's Parquet sink; the control plane never converts.
//!
//! Tables with a column outside the logical type set (arrays, enums, domains,
//! unbounded numerics) are left out of the catalog instead of failing the whole
//! discovery.
//!
//! The module is split by responsibility:
//!
//! * [`connect`]  — read-only / writable connection builders.
//! * [`encode`]   — ADR-015 logical type mapping, decode, identifier quoting.
//! * [`extract`]  — catalog discovery and full-table extraction (ADR-011).
//! * [`query`]    — ad-hoc query execution with truncation.
//! * [`write_back`] — the eight [`WriteStrategy`] implementations.
//! * [`tests`]    — unit tests for the type/quoting helpers.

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
    ResolvedAuth, RestoreRequest, WriteBackOutcome, WriteBackRequest,
};

/// Postgres table connector.
pub struct Postgres;

#[async_trait]
impl Connector for Postgres {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Postgres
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

    async fn restore(
        &self,
        request: &RestoreRequest<'_>,
        auth: &ResolvedAuth,
    ) -> Result<WriteBackOutcome, ConnectorError> {
        write_back::restore_dispatch(request, auth).await
    }
}
