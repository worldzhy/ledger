//! Catalog discovery and snapshot extraction for Snowflake.
//!
//! Tables are listed from `INFORMATION_SCHEMA.COLUMNS`; any table that
//! contains an unsupported column type is dropped from the catalog so
//! extraction never silently loses precision.

use std::collections::{BTreeMap, HashSet};

use chrono::{SecondsFormat, Utc};

use ledger_batch::{record_batch, BatchSink};
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_core::{
    sha256_hex, Catalog, ColumnSchema, Connection, Resource, ResourceKind, WriteMode,
};

use crate::connector::{batch_failure, ExtractOutcome, ExtractionRequest, ResolvedAuth, RowStream};

use super::encode::{
    cell, column_type, convert, number, quote, signed, split_resource, text, text_binding,
};
use super::session::{invalid, session, Credentials};

/// Discovers user tables with an unambiguous affinity and returns their catalog.
pub(crate) async fn discover(
    connection: &Connection,
    auth: &ResolvedAuth,
) -> Result<Catalog, ConnectorError> {
    // Transport routing (Direct vs Mcp) is resolved at the dispatch layer,
    // so this connector only owns the direct path.
    let credentials = Credentials::parse(auth)?;
    let client = session(&connection.endpoint, &credentials)?;

    let columns = client
        .execute(
            &format!(
                "SELECT table_name, column_name, data_type, numeric_precision, numeric_scale, is_nullable \
                 FROM {}.INFORMATION_SCHEMA.COLUMNS \
                 WHERE table_schema = ? ORDER BY table_name, ordinal_position",
                quote(&credentials.database)
            ),
            Some(text_binding(&credentials.schema)),
        )
        .await?;

    let mut tables: BTreeMap<String, Vec<ColumnSchema>> = BTreeMap::new();
    let mut unsupported: HashSet<String> = HashSet::new();
    for row in &columns.rows {
        let Some(table) = text(cell(row, 0)?) else {
            continue;
        };
        let Some(name) = text(cell(row, 1)?) else {
            continue;
        };
        if table.contains('.') || name.contains('.') {
            continue;
        }
        if unsupported.contains(&table) {
            continue;
        }
        let data_type = text(cell(row, 2)?).unwrap_or_default();
        let precision = number(cell(row, 3)?);
        let scale = signed(cell(row, 4)?);
        let nullable = text(cell(row, 5)?)
            .map(|value| value.eq_ignore_ascii_case("YES"))
            .unwrap_or(true);
        let Some(logical_type) = column_type(&data_type, precision, scale) else {
            unsupported.insert(table);
            continue;
        };
        tables.entry(table).or_default().push(ColumnSchema {
            name,
            logical_type,
            nullable,
        });
    }
    for table in unsupported {
        tables.remove(&table);
    }

    let primary_keys = client
        .execute(
            &format!(
                "SELECT tc.table_name, kcu.column_name \
                 FROM {}.INFORMATION_SCHEMA.TABLE_CONSTRAINTS AS tc \
                 JOIN {}.INFORMATION_SCHEMA.KEY_COLUMN_USAGE AS kcu \
                   ON kcu.constraint_name = tc.constraint_name \
                  AND kcu.constraint_schema = tc.constraint_schema \
                 WHERE tc.constraint_type = 'PRIMARY KEY' AND tc.table_schema = ? \
                 ORDER BY tc.table_name, kcu.ordinal_position",
                quote(&credentials.database),
                quote(&credentials.database)
            ),
            Some(text_binding(&credentials.schema)),
        )
        .await?;
    let mut keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in &primary_keys.rows {
        let Some(table) = text(cell(row, 0)?) else {
            continue;
        };
        if let Some(name) = text(cell(row, 1)?) {
            keys.entry(table).or_default().push(name);
        }
    }

    let mut resources = Vec::with_capacity(tables.len());
    for (table, columns) in tables {
        if columns.is_empty() {
            continue;
        }
        resources.push(Resource {
            resource: format!("{}.{}.{}", credentials.database, credentials.schema, table),
            kind: ResourceKind::Table,
            write_mode: WriteMode::Replace,
            schema: Some(columns),
            primary_key: keys.remove(&table).unwrap_or_default(),
        });
    }

    let fingerprint = sha256_hex(&serde_json::to_vec(&resources).map_err(|error| {
        ConnectorError::new(
            ErrorCode::Internal,
            format!("catalog encoding failed: {error}"),
        )
    })?);
    Ok(Catalog {
        connection_id: connection.connection_id.clone(),
        resources,
        discovered_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        fingerprint,
    })
}

/// Extracts a full snapshot of one table into the sink.
pub(crate) async fn extract(
    request: &ExtractionRequest<'_>,
    auth: &ResolvedAuth,
    sink: &mut BatchSink,
) -> Result<ExtractOutcome, ConnectorError> {
    if request.schema.is_empty() {
        return Err(invalid("extraction requires a non-empty schema"));
    }
    let credentials = Credentials::parse(auth)?;
    let client = session(&request.connection.endpoint, &credentials)?;
    let (database, schema, table) = split_resource(request.resource)?;

    let projection = request
        .schema
        .iter()
        .map(|column| format!("TO_VARCHAR({})", quote(&column.name)))
        .collect::<Vec<_>>()
        .join(", ");
    // Replace resources are read as one full snapshot; a stored cursor is
    // not applied.
    let statement = format!(
        "SELECT {projection} FROM {}.{}.{}",
        quote(database),
        quote(schema),
        quote(table)
    );
    let result = client.execute(&statement, None).await?;

    let schema = request.schema;
    let mut stream = RowStream::new();
    for row in &result.rows {
        if row.len() != schema.len() {
            return Err(ConnectorError::new(
                ErrorCode::TypeMismatch,
                format!(
                    "row has {} values but the schema declares {}",
                    row.len(),
                    schema.len()
                ),
            ));
        }
        let mut values = Vec::with_capacity(schema.len());
        for (index, column) in schema.iter().enumerate() {
            values.push(convert(cell(row, index)?, column)?);
        }
        stream.push(values, |rows| {
            let batch = record_batch(schema, rows).map_err(batch_failure)?;
            sink.write(&batch).map_err(batch_failure)?;
            Ok(rows.len() as u64)
        })?;
    }
    stream.finish(|rows| {
        let batch = record_batch(schema, rows).map_err(batch_failure)?;
        sink.write(&batch).map_err(batch_failure)?;
        Ok(rows.len() as u64)
    })?;
    Ok(ExtractOutcome::default())
}
