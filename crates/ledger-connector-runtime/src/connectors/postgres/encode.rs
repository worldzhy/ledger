//! PostgreSQL value/type encoding helpers shared across the connector.
//!
//! Every read (discover, extract, query, snapshot) and every write
//! (write-back bind) funnels values through the ADR-015 logical type set
//! here. Keeping these in one module means the host never has to convert
//! logical values — the dialect does it once, at the boundary.

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use sqlx::postgres::PgRow;
use sqlx::types::BigDecimal;
use sqlx::{Column, Row as SqlRow, TypeInfo};

use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_types::{ColumnSchema, LogicalType, ScalarValue};

/// Maps a PostgreSQL type name to an ADR-015 logical type, or `None` when it
/// is outside the v1 set.
pub(crate) fn column_type(name: &str, modifier: i32) -> Option<LogicalType> {
    Some(match name {
        "bool" => LogicalType::Boolean,
        "int2" | "int4" | "int8" => LogicalType::Int64,
        "float4" | "float8" => LogicalType::Double,
        "numeric" => decimal_type(modifier)?,
        "text" | "varchar" | "bpchar" | "name" => LogicalType::String,
        "bytea" => LogicalType::Binary,
        "date" => LogicalType::Date,
        "timestamp" => LogicalType::TimestampWithoutTimezone,
        "timestamptz" => LogicalType::TimestampWithTimezone,
        _ => return None,
    })
}

/// Declared precision and scale of a `numeric` column.
///
/// An unconstrained `numeric` has no precision, so it stays outside the v1
/// logical type set instead of being guessed.
pub(crate) fn decimal_type(modifier: i32) -> Option<LogicalType> {
    if modifier < 4 {
        return None;
    }
    let adjusted = modifier - 4;
    let precision = ((adjusted >> 16) & 0xFFFF) as u32;
    let raw_scale = adjusted & 0x7FF;
    let scale = if raw_scale & 0x400 != 0 {
        raw_scale - 0x800
    } else {
        raw_scale
    };
    if !(1..=38).contains(&precision) || !(-128..=127).contains(&scale) {
        return None;
    }
    Some(LogicalType::Decimal { precision, scale })
}

/// Infers the query result schema from the first row's column metadata,
/// observing each decimal's actual scale from its first value.
pub(crate) fn schema_of_row(row: &PgRow) -> Result<Vec<ColumnSchema>, ConnectorError> {
    let mut scales = Vec::with_capacity(row.columns().len());
    for index in 0..row.columns().len() {
        let scale = row
            .try_get::<Option<BigDecimal>, _>(index)
            .ok()
            .flatten()
            // sqlx reports decimal scale in multiples of four and keeps
            // trailing zeros, so the normalized value is the narrowest scale
            // that still represents the same number exactly.
            .map(|value| value.normalized().as_bigint_and_exponent().1 as i32)
            .unwrap_or(0);
        scales.push(scale);
    }
    schema_of_definition(row.columns(), |index| scales[index])
}

/// Builds the query result schema from column metadata. `scale_of` supplies the
/// observed decimal scale; metadata does not carry `typmod`.
pub(crate) fn schema_of_definition<F>(
    definitions: &[sqlx::postgres::PgColumn],
    scale_of: F,
) -> Result<Vec<ColumnSchema>, ConnectorError>
where
    F: Fn(usize) -> i32,
{
    let mut columns = Vec::with_capacity(definitions.len());
    for (index, definition) in definitions.iter().enumerate() {
        let name = definition.name().to_string();
        // `type_info().name()` reports SQL names in upper case (`INT8`).
        let pg = definition.type_info().name().to_ascii_lowercase();
        let logical_type = match pg.as_str() {
            "numeric" => LogicalType::Decimal {
                precision: 38,
                scale: scale_of(index),
            },
            other => match column_type(other, -1) {
                Some(LogicalType::Decimal { .. }) => LogicalType::Decimal {
                    precision: 38,
                    scale: scale_of(index),
                },
                Some(logical_type) => logical_type,
                None => {
                    return Err(ConnectorError::new(
                        ErrorCode::UnsupportedType,
                        format!("query column `{name}` has unsupported type `{other}`"),
                    ))
                }
            },
        };
        columns.push(ColumnSchema {
            name,
            logical_type,
            // Result metadata does not declare nullability.
            nullable: true,
        });
    }
    Ok(columns)
}

/// Reads one cell and normalizes it to the expected logical type.
pub(crate) fn decode(
    row: &PgRow,
    index: usize,
    expected: &LogicalType,
) -> Result<Option<ScalarValue>, ConnectorError> {
    let column = &row.columns()[index];
    // `type_info().name()` reports SQL names in upper case (`INT8`).
    let pg = column.type_info().name().to_ascii_lowercase();
    let mismatch = || {
        ConnectorError::new(
            ErrorCode::TypeMismatch,
            format!(
                "column `{}` has type `{pg}`, expected {}",
                column.name(),
                label(expected)
            ),
        )
    };
    match expected {
        LogicalType::Boolean => match pg.as_str() {
            "bool" => Ok(get_at::<bool>(row, index)?.map(ScalarValue::Boolean)),
            _ => Err(mismatch()),
        },
        LogicalType::Int64 => match pg.as_str() {
            "int2" => Ok(get_at::<i16>(row, index)?.map(|value| ScalarValue::Int64(value.into()))),
            "int4" => Ok(get_at::<i32>(row, index)?.map(|value| ScalarValue::Int64(value.into()))),
            "int8" => Ok(get_at::<i64>(row, index)?.map(ScalarValue::Int64)),
            _ => Err(mismatch()),
        },
        LogicalType::Double => match pg.as_str() {
            "float4" => {
                Ok(get_at::<f32>(row, index)?.map(|value| ScalarValue::Double(value.into())))
            }
            "float8" => Ok(get_at::<f64>(row, index)?.map(ScalarValue::Double)),
            _ => Err(mismatch()),
        },
        LogicalType::Decimal { precision, scale } => match pg.as_str() {
            "numeric" => Ok(get_at::<BigDecimal>(row, index)?
                .map(|value| decimal(value, *precision, *scale))
                .transpose()?),
            _ => Err(mismatch()),
        },
        LogicalType::String => match pg.as_str() {
            "text" | "varchar" | "bpchar" | "name" => {
                Ok(get_at::<String>(row, index)?.map(ScalarValue::String))
            }
            _ => Err(mismatch()),
        },
        LogicalType::Binary => match pg.as_str() {
            "bytea" => Ok(get_at::<Vec<u8>>(row, index)?.map(ScalarValue::Binary)),
            _ => Err(mismatch()),
        },
        LogicalType::Date => match pg.as_str() {
            "date" => Ok(get_at::<NaiveDate>(row, index)?
                .map(|value| {
                    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch date");
                    let days = value.signed_duration_since(epoch).num_days();
                    i32::try_from(days)
                        .map(ScalarValue::Date)
                        .map_err(|_| out_of_range("date"))
                })
                .transpose()?),
            _ => Err(mismatch()),
        },
        LogicalType::TimestampWithoutTimezone => match pg.as_str() {
            "timestamp" => Ok(get_at::<NaiveDateTime>(row, index)?.map(|value| {
                ScalarValue::TimestampWithoutTimezone(value.and_utc().timestamp_micros())
            })),
            _ => Err(mismatch()),
        },
        LogicalType::TimestampWithTimezone => match pg.as_str() {
            "timestamptz" => Ok(get_at::<DateTime<Utc>>(row, index)?
                .map(|value| ScalarValue::TimestampWithTimezone(value.timestamp_micros()))),
            _ => Err(mismatch()),
        },
    }
}

/// Normalizes a decimal value to the schema's precision and scale.
pub(crate) fn decimal(
    value: BigDecimal,
    precision: u32,
    scale: i32,
) -> Result<ScalarValue, ConnectorError> {
    let rescaled = value.with_scale(scale as i64);
    let (unscaled, _) = rescaled.as_bigint_and_exponent();
    let unscaled = i128::try_from(unscaled).map_err(|_| out_of_range("decimal"))?;
    let digits = if unscaled == 0 {
        1
    } else {
        unscaled.unsigned_abs().to_string().len() as u32
    };
    if digits > precision {
        return Err(ConnectorError::new(
            ErrorCode::TypeOutOfRange,
            format!("decimal value needs {digits} digits but the column declares {precision}"),
        ));
    }
    Ok(ScalarValue::Decimal { unscaled, scale })
}

pub(crate) fn get<T>(row: &PgRow, column: &str) -> Result<Option<T>, ConnectorError>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
{
    row.try_get::<Option<T>, _>(column).map_err(db_error)
}

pub(crate) fn get_at<T>(row: &PgRow, index: usize) -> Result<Option<T>, ConnectorError>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
{
    row.try_get::<Option<T>, _>(index).map_err(db_error)
}

/// Splits `schema.table` into its two parts.
pub(crate) fn split_resource(resource: &str) -> Result<(&str, &str), ConnectorError> {
    match resource.split_once('.') {
        Some((schema, table)) if !schema.is_empty() && !table.is_empty() => Ok((schema, table)),
        _ => Err(invalid(format!(
            "resource `{resource}` must be `schema.table`"
        ))),
    }
}

/// Quotes one SQL identifier, doubling embedded quotes.
pub(crate) fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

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

pub(crate) fn out_of_range(what: &str) -> ConnectorError {
    ConnectorError::new(
        ErrorCode::TypeOutOfRange,
        format!("a {what} value is outside the ADR-015 range"),
    )
}

/// Maps driver failures onto the shared vocabulary and removes credentials
/// from the message before it leaves the host.
pub(crate) fn db_error(error: sqlx::Error) -> ConnectorError {
    let code = match &error {
        sqlx::Error::Database(database) => match database.code().as_deref() {
            Some(sqlstate) if sqlstate.starts_with("28") => ErrorCode::Unauthorized,
            Some(sqlstate) if sqlstate.starts_with("42") => ErrorCode::InvalidRequest,
            _ => ErrorCode::Internal,
        },
        sqlx::Error::Io(_)
        | sqlx::Error::Protocol(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::PoolTimedOut => ErrorCode::Unreachable,
        _ => ErrorCode::Internal,
    };
    let mut text = error.to_string();
    for marker in ["password=", "user="] {
        if let Some(index) = text.find(marker) {
            text.truncate(index);
            text.push_str("<redacted>");
            break;
        }
    }
    ConnectorError::new(code, text)
}
