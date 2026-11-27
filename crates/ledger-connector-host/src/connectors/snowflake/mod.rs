//! Snowflake connector over the REST SQL API.
//!
//! One connection is one schema: discovery lists the tables of the schema in
//! the credential file, extraction reads a full snapshot of one table, and
//! results are downloaded partition by partition. Authentication is a
//! programmatic access token (PAT); no native driver is involved.
//!
//! Snowflake native connector is read-only by construction: write-back runs
//! through the MCP transport (ADR-020), not the native REST path. This
//! connector does not implement `write_back`, so a write-back attempt on the
//! native transport fails at the trait level with `InvalidRequest`.
//!
//! Submodule map:
//! * [`session`] — credentials, HTTP session, statement execution, response
//!   classification.
//! * [`encode`] — ADR-015 type mapping, API value conversion, cell helpers.
//! * [`read`]   — catalog discovery and snapshot extraction.

mod encode;
mod read;
mod session;

use async_trait::async_trait;
use ledger_batch::BatchSink;
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_core::{Catalog, Connection, ConnectionKind};

use crate::connector::{
    Connector, ExtractionRequest, QueryOutcome, QueryRequest, QuerySink, ReadOutcome, ResolvedAuth,
};

// Re-export `decimal_from_text` so the MCP adapter can reach it through the
// `connectors::snowflake::decimal_from_text` path it already uses (ADR-020
// decision five: the MCP path reuses the Snowflake fixed-point rules).
pub(crate) use encode::decimal_from_text;

/// Snowflake SQL API connector.
pub struct Snowflake;

#[async_trait]
impl Connector for Snowflake {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Snowflake
    }

    async fn discover(
        &self,
        connection: &Connection,
        auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        read::discover(connection, auth).await
    }

    async fn read(
        &self,
        request: &ExtractionRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut BatchSink,
    ) -> Result<ReadOutcome, ConnectorError> {
        read::read(request, auth, sink).await
    }

    async fn query(
        &self,
        _request: &QueryRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut QuerySink,
    ) -> Result<QueryOutcome, ConnectorError> {
        Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "Snowflake connections support discovery and extraction only",
        ))
    }
}

#[cfg(test)]
mod tests;
