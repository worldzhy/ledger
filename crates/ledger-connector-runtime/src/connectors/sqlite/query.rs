//! Ad-hoc SQL query execution with named JSON parameters.

use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::Executor;

use ledger_connector_protocol::ConnectorError;
use ledger_types::{ActivityKind, ColumnSchema};

use crate::connector::{
    batch_failure, QueryOutcome, QueryRequest, QuerySink, ResolvedAuth, RowStream,
};

use super::connect::connect;
use super::encode::{db_error, decode, schema_of_definition, schema_of_row};

/// Executes one ad-hoc SQL query and streams its rows into the sink.
pub(crate) async fn query(
    request: &QueryRequest<'_>,
    auth: &ResolvedAuth,
    sink: &mut QuerySink,
) -> Result<QueryOutcome, ConnectorError> {
    let mut database = connect(request.connection, auth, ActivityKind::Analysis).await?;
    let mut query = sqlx::query(request.sql);
    for param in &request.params {
        query = bind_param(query, param)?;
    }
    let mut rows = query.fetch(&mut database);
    let mut columns: Option<Vec<ColumnSchema>> = None;
    let mut stream: Option<RowStream> = None;
    let mut written = 0u64;
    let mut truncated = false;

    while let Some(row) = rows.try_next().await.map_err(db_error)? {
        if columns.is_none() {
            let declared = schema_of_row(&row)?;
            sink.begin(&declared).map_err(batch_failure)?;
            stream = Some(RowStream::new());
            columns = Some(declared);
        }
        if written >= request.max_rows {
            truncated = true;
            break;
        }
        let declared = columns.as_ref().expect("schema was just declared");
        let mut values = Vec::with_capacity(declared.len());
        for (index, column) in declared.iter().enumerate() {
            values.push(decode(&row, index, &column.logical_type)?);
        }
        written += 1;
        let declared_owned = declared.clone();
        stream
            .as_mut()
            .expect("stream follows schema declaration")
            .push(values, |rows| {
                sink.write(&declared_owned, rows).map_err(batch_failure)?;
                Ok(rows.len() as u64)
            })?;
    }
    drop(rows);

    let declared = match columns {
        Some(columns) => columns,
        None => {
            // No row arrived, so the column list comes from the prepared
            // statement instead.
            let described = database.describe(request.sql).await.map_err(db_error)?;
            let columns = schema_of_definition(described.columns())?;
            sink.begin(&columns).map_err(batch_failure)?;
            columns
        }
    };
    if let Some(stream) = stream {
        stream.finish(|rows| {
            sink.write(&declared, rows).map_err(batch_failure)?;
            Ok(rows.len() as u64)
        })?;
    }

    Ok(QueryOutcome { truncated })
}

/// Binds one JSON parameter positionally (`?` placeholders).
///
/// Scalars keep their native type; arrays and objects travel as JSON text and
/// null as text NULL.
///
/// For the deliver path that binds already-typed [`ScalarValue`]s
/// without a JSON round-trip, see [`super::mutate::bind_scalar`].
fn bind_param<'q>(
    query: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>,
    param: &'q Value,
) -> Result<sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>, ConnectorError>
{
    Ok(match param {
        Value::Null => query.bind(Option::<String>::None),
        Value::Bool(value) => query.bind(*value),
        Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                query.bind(value)
            } else if let Some(value) = number.as_u64() {
                if value <= i64::MAX as u64 {
                    query.bind(value as i64)
                } else {
                    query.bind(value as f64)
                }
            } else {
                match number.as_f64() {
                    Some(value) => query.bind(value),
                    None => {
                        return Err(super::encode::invalid(
                            "numeric parameter is not representable",
                        ))
                    }
                }
            }
        }
        Value::String(value) => query.bind(value.clone()),
        other => query.bind(sqlx::types::Json(other.clone())),
    })
}
