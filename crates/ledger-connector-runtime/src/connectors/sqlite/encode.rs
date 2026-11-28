//! SQLite ↔ ADR-015 type mapping, cell decoding, and driver-error mapping.
//!
//! SQLite has no static column types, so only declarations with an
//! unambiguous affinity are catalogued: integer, real, text, blob and
//! boolean. Numeric, date/time and untyped columns are skipped together with
//! their table instead of being coerced lossily.

use sqlx::sqlite::SqliteRow;
use sqlx::{Column, Row as SqlRow, TypeInfo, ValueRef};

use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_types::{ColumnSchema, LogicalType, ScalarValue};

/// Maps a declared SQLite type to a canonical logical type.
///
/// Only explicit affinities are accepted. `NUMERIC`/`DECIMAL`, date/time and
/// empty declarations stay unsupported so extraction never silently loses
/// precision or meaning.
pub(crate) fn column_type(declared: &str) -> Option<LogicalType> {
    let base = declared
        .split('(')
        .next()
        .unwrap_or(declared)
        .trim()
        .to_ascii_lowercase();
    if base.is_empty() {
        return None;
    }
    if base.contains("bool") {
        Some(LogicalType::Boolean)
    } else if base.contains("int") {
        Some(LogicalType::Int64)
    } else if base.contains("char") || base.contains("clob") || base.contains("text") {
        Some(LogicalType::String)
    } else if base.contains("blob") {
        Some(LogicalType::Binary)
    } else if base.contains("real") || base.contains("floa") || base.contains("doub") {
        Some(LogicalType::Double)
    } else {
        None
    }
}

/// Builds the result schema from a row's declared column types.
pub(crate) fn schema_of_row(row: &SqliteRow) -> Result<Vec<ColumnSchema>, ConnectorError> {
    let mut columns = Vec::with_capacity(row.columns().len());
    for (index, column) in row.columns().iter().enumerate() {
        let declared = column.type_info().name();
        // Prefer the declared type so a boolean or text column keeps its
        // canonical type; expressions only expose the runtime type.
        let source = if declared == "NULL" {
            row.try_get_raw(index)
                .map(|value| value.type_info().name().to_string())
                .unwrap_or_else(|_| String::from("NULL"))
        } else {
            declared.to_string()
        };
        let Some(logical_type) = column_type(&source) else {
            return Err(unsupported_column(column.name(), &source));
        };
        columns.push(ColumnSchema {
            name: column.name().to_string(),
            logical_type,
            // Result metadata does not declare nullability.
            nullable: true,
        });
    }
    Ok(columns)
}

/// Builds the query result schema from the column metadata of an empty result.
pub(crate) fn schema_of_definition(
    definitions: &[sqlx::sqlite::SqliteColumn],
) -> Result<Vec<ColumnSchema>, ConnectorError> {
    let mut columns = Vec::with_capacity(definitions.len());
    for definition in definitions {
        let declared = definition.type_info().name();
        let Some(logical_type) = column_type(declared) else {
            return Err(unsupported_column(definition.name(), declared));
        };
        columns.push(ColumnSchema {
            name: definition.name().to_string(),
            logical_type,
            // Result metadata does not declare nullability.
            nullable: true,
        });
    }
    Ok(columns)
}

fn unsupported_column(name: &str, declared: &str) -> ConnectorError {
    ConnectorError::new(
        ErrorCode::UnsupportedType,
        format!("query column `{name}` has unsupported type `{declared}`"),
    )
}

/// Reads one cell and normalizes it to the expected logical type.
pub(crate) fn decode(
    row: &SqliteRow,
    index: usize,
    expected: &LogicalType,
) -> Result<Option<ScalarValue>, ConnectorError> {
    let column = &row.columns()[index];
    let mismatch = || {
        let actual = row
            .try_get_raw(index)
            .map(|value| value.type_info().name().to_string())
            .unwrap_or_else(|_| String::from("unknown"));
        ConnectorError::new(
            ErrorCode::TypeMismatch,
            format!(
                "column `{}` has type `{actual}`, expected {}",
                column.name(),
                label(expected)
            ),
        )
    };
    match expected {
        LogicalType::Boolean => match get_at::<bool>(row, index) {
            Ok(value) => Ok(value.map(ScalarValue::Boolean)),
            Err(_) => Err(mismatch()),
        },
        LogicalType::Int64 => match get_at::<i64>(row, index) {
            Ok(value) => Ok(value.map(ScalarValue::Int64)),
            Err(_) => Err(mismatch()),
        },
        LogicalType::Double => match get_at::<f64>(row, index) {
            Ok(value) => Ok(value.map(ScalarValue::Double)),
            Err(_) => Err(mismatch()),
        },
        LogicalType::String => match get_at::<String>(row, index) {
            Ok(value) => Ok(value.map(ScalarValue::String)),
            Err(_) => Err(mismatch()),
        },
        LogicalType::Binary => match get_at::<Vec<u8>>(row, index) {
            Ok(value) => Ok(value.map(ScalarValue::Binary)),
            Err(_) => Err(mismatch()),
        },
        other => Err(ConnectorError::new(
            ErrorCode::UnsupportedType,
            format!(
                "column `{}` cannot be decoded as {} from SQLite",
                column.name(),
                label(other)
            ),
        )),
    }
}

/// Reads one cell by column name and boxes it as an `Option`.
pub(crate) fn get<T>(row: &SqliteRow, column: &str) -> Result<Option<T>, ConnectorError>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite>,
{
    row.try_get::<Option<T>, _>(column).map_err(db_error)
}

/// Reads one cell by index and boxes it as an `Option`.
pub(crate) fn get_at<T>(row: &SqliteRow, index: usize) -> Result<Option<T>, ConnectorError>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite>,
{
    row.try_get::<Option<T>, _>(index).map_err(db_error)
}

/// Quotes a SQLite identifier with double quotes.
pub(crate) fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

/// Human label for a logical type (error messages, mismatch reports).
pub(crate) fn label(logical: &LogicalType) -> &'static str {
    match logical {
        LogicalType::Boolean => "boolean",
        LogicalType::Int64 => "int64",
        LogicalType::Double => "double",
        LogicalType::Decimal { .. } => "decimal",
        LogicalType::String => "string",
        LogicalType::Binary => "binary",
        LogicalType::Date => "date",
        LogicalType::TimestampWithTimezone => "timestampWithTimezone",
        LogicalType::TimestampWithoutTimezone => "timestampWithoutTimezone",
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}

/// Maps driver failures onto the shared vocabulary.
pub(crate) fn db_error(error: sqlx::Error) -> ConnectorError {
    let code = match &error {
        sqlx::Error::Database(database) => match database.code().as_deref() {
            // SQLITE_READONLY
            Some("8") => ErrorCode::Unauthorized,
            // SQLITE_CONSTRAINT
            Some("19") => ErrorCode::InvalidRequest,
            // SQLITE_BUSY, SQLITE_LOCKED, SQLITE_CANTOPEN
            Some("5") | Some("6") | Some("14") => ErrorCode::Unreachable,
            _ => ErrorCode::Internal,
        },
        sqlx::Error::Io(_) | sqlx::Error::Protocol(_) | sqlx::Error::PoolTimedOut => {
            ErrorCode::Unreachable
        }
        sqlx::Error::Configuration(_) => ErrorCode::InvalidRequest,
        _ => ErrorCode::Internal,
    };
    ConnectorError::new(code, error.to_string())
}
