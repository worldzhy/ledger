//! Snowflake ↔ ADR-015 type mapping and API value conversion.
//!
//! Snowflake returns every value as text over the REST SQL API, so `convert`
//! parses the text into the declared logical type. [`decimal_from_text`] is
//! `pub(super)` so the MCP adapter can reuse the same fixed-point rules for
//! structured JSON numbers (ADR-020 decision five).

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde_json::{json, Value};

use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_types::{ColumnSchema, LogicalType, ScalarValue};

use super::session::invalid;

/// Maps an INFORMATION_SCHEMA data type onto an ADR-015 logical type.
pub(crate) fn column_type(
    data_type: &str,
    precision: Option<u32>,
    scale: Option<i32>,
) -> Option<LogicalType> {
    Some(match data_type.to_ascii_uppercase().as_str() {
        "NUMBER" | "FIXED" | "DECIMAL" | "NUMERIC" => {
            let precision = precision?;
            let scale = scale.unwrap_or(0);
            if !(1..=38).contains(&precision) || scale < 0 {
                return None;
            }
            if scale == 0 && precision <= 18 {
                LogicalType::Int64
            } else {
                LogicalType::Decimal { precision, scale }
            }
        }
        "INT" | "INTEGER" | "BIGINT" | "SMALLINT" | "TINYINT" | "BYTEINT" => LogicalType::Int64,
        "REAL" | "FLOAT" | "FLOAT4" | "FLOAT8" | "DOUBLE" | "DOUBLE PRECISION" => {
            LogicalType::Double
        }
        "TEXT" | "VARCHAR" | "CHAR" | "CHARACTER" | "STRING" => LogicalType::String,
        "BOOLEAN" => LogicalType::Boolean,
        "DATE" => LogicalType::Date,
        "TIME" => LogicalType::String,
        "TIMESTAMP_NTZ" | "DATETIME" => LogicalType::TimestampWithoutTimezone,
        "TIMESTAMP" | "TIMESTAMP_LTZ" | "TIMESTAMP_TZ" => LogicalType::TimestampWithTimezone,
        "BINARY" | "VARBINARY" => LogicalType::Binary,
        "VARIANT" | "OBJECT" | "ARRAY" => LogicalType::String,
        _ => return None,
    })
}

/// Converts one API value into the logical type declared by discovery.
pub(crate) fn convert(
    value: &Value,
    column: &ColumnSchema,
) -> Result<Option<ScalarValue>, ConnectorError> {
    let Some(text) = text(value) else {
        return Ok(None);
    };
    let mismatch = || {
        ConnectorError::new(
            ErrorCode::TypeMismatch,
            format!(
                "column `{}` is not a valid {}",
                column.name,
                label(&column.logical_type)
            ),
        )
    };
    Ok(Some(match column.logical_type {
        LogicalType::Boolean => match text.to_ascii_lowercase().as_str() {
            "true" => ScalarValue::Boolean(true),
            "false" => ScalarValue::Boolean(false),
            _ => return Err(mismatch()),
        },
        LogicalType::Int64 => match text.parse::<i64>() {
            Ok(value) => ScalarValue::Int64(value),
            Err(_) if is_integer_literal(&text) => {
                return Err(ConnectorError::new(
                    ErrorCode::TypeOutOfRange,
                    format!("column `{}` holds an integer above Int64", column.name),
                ));
            }
            Err(_) => return Err(mismatch()),
        },
        LogicalType::Double => text
            .parse::<f64>()
            .map(ScalarValue::Double)
            .map_err(|_| mismatch())?,
        LogicalType::Decimal { precision, scale } => decimal_from_text(&text, precision, scale)?,
        LogicalType::String => ScalarValue::String(text),
        LogicalType::Binary => ScalarValue::Binary(hex(&text).ok_or_else(mismatch)?),
        LogicalType::Date => {
            let value = NaiveDate::parse_from_str(&text, "%Y-%m-%d").map_err(|_| mismatch())?;
            let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch date");
            ScalarValue::Date(
                i32::try_from(value.signed_duration_since(epoch).num_days()).map_err(|_| {
                    ConnectorError::new(ErrorCode::TypeOutOfRange, "date is out of range")
                })?,
            )
        }
        LogicalType::TimestampWithoutTimezone => {
            let value = NaiveDateTime::parse_from_str(&text, "%Y-%m-%d %H:%M:%S%.f")
                .map_err(|_| mismatch())?;
            ScalarValue::TimestampWithoutTimezone(value.and_utc().timestamp_micros())
        }
        LogicalType::TimestampWithTimezone => {
            let value = DateTime::parse_from_str(&text, "%Y-%m-%d %H:%M:%S%.f %z")
                .map_err(|_| mismatch())?;
            ScalarValue::TimestampWithTimezone(value.with_timezone(&Utc).timestamp_micros())
        }
    }))
}

/// Parses a fixed-point number into the declared precision and scale.
///
/// `pub(crate)` so the MCP adapter can reuse the same decimal normalization for
/// structured JSON numbers (ADR-020 decision five: the MCP path consumes
/// JSON scalars directly, but the fixed-point rules are shared). The mod.rs
/// re-exports this as `connectors::snowflake::decimal_from_text` to preserve
/// the pre-split path mcp.rs already used.
pub(crate) fn decimal_from_text(
    text: &str,
    precision: u32,
    scale: i32,
) -> Result<ScalarValue, ConnectorError> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (integer, fraction) = match body.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (body, ""),
    };
    if integer.is_empty() && fraction.is_empty()
        || !integer.chars().all(|c| c.is_ascii_digit())
        || !fraction.chars().all(|c| c.is_ascii_digit())
    {
        return Err(ConnectorError::new(
            ErrorCode::TypeMismatch,
            format!("`{text}` is not a decimal number"),
        ));
    }
    let scale = usize::try_from(scale).map_err(|_| {
        ConnectorError::new(
            ErrorCode::TypeMismatch,
            "negative decimal scales are unsupported",
        )
    })?;
    if fraction.len() > scale {
        return Err(ConnectorError::new(
            ErrorCode::TypeOutOfRange,
            format!("`{text}` has more fractional digits than the declared scale"),
        ));
    }
    let mut digits = if integer.is_empty() {
        String::from("0")
    } else {
        integer.to_string()
    };
    digits.push_str(fraction);
    digits.extend(std::iter::repeat_n('0', scale - fraction.len()));
    let unscaled: i128 = digits.parse().map_err(|_| {
        ConnectorError::new(
            ErrorCode::TypeOutOfRange,
            format!("`{text}` does not fit the declared decimal"),
        )
    })?;
    let unscaled = if negative { -unscaled } else { unscaled };
    let magnitude = unscaled.unsigned_abs().to_string().len() as u32;
    if magnitude > precision {
        return Err(ConnectorError::new(
            ErrorCode::TypeOutOfRange,
            format!("`{text}` needs {magnitude} digits but the column declares {precision}"),
        ));
    }
    Ok(ScalarValue::Decimal {
        unscaled,
        scale: scale as i32,
    })
}

fn is_integer_literal(text: &str) -> bool {
    let body = text.strip_prefix('-').unwrap_or(text);
    !body.is_empty() && body.chars().all(|c| c.is_ascii_digit())
}

pub(crate) fn hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    let mut chars = text.chars();
    while let (Some(high), Some(low)) = (chars.next(), chars.next()) {
        bytes.push(u8::from_str_radix(&format!("{high}{low}"), 16).ok()?);
    }
    Some(bytes)
}

/// Reads one API cell, allowing both string and scalar encodings.
pub(crate) fn text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(value) => Some(value.clone()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(value) => Some(value.to_string()),
        Value::Array(_) | Value::Object(_) => Some(value.to_string()),
    }
}

pub(crate) fn cell(row: &[Value], index: usize) -> Result<&Value, ConnectorError> {
    row.get(index).ok_or_else(|| {
        ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            "Snowflake returned a row shorter than its metadata",
        )
    })
}

pub(crate) fn number(value: &Value) -> Option<u32> {
    match value {
        Value::Number(number) => number.as_u64().and_then(|value| u32::try_from(value).ok()),
        Value::String(value) => value.parse().ok(),
        _ => None,
    }
}

pub(crate) fn signed(value: &Value) -> Option<i32> {
    match value {
        Value::Number(number) => number.as_i64().and_then(|value| i32::try_from(value).ok()),
        Value::String(value) => value.parse().ok(),
        _ => None,
    }
}

pub(crate) fn text_binding(value: &str) -> Value {
    json!({ "1": { "type": "TEXT", "value": value } })
}

pub(crate) fn split_resource(resource: &str) -> Result<(&str, &str, &str), ConnectorError> {
    let parts = resource.split('.').collect::<Vec<_>>();
    match parts.as_slice() {
        [database, schema, table]
            if !database.is_empty() && !schema.is_empty() && !table.is_empty() =>
        {
            Ok((database, schema, table))
        }
        _ => Err(invalid(format!(
            "resource `{resource}` must be `database.schema.table`"
        ))),
    }
}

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
