use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_types::{ColumnSchema, LogicalType, ScalarValue};
use serde_json::Value;

use super::{error::invalid, transport::CallToolResult};

/// Pulls the tabular payload out of a data tool's content blocks.
///
/// Snowflake-style servers return rows inside one `data` block shaped as
/// `{"rows": [[...], ...]}`; other data servers may inline an `Array` block.
/// Anything else is a shape we cannot materialize.
pub(super) fn extract_rows(result: &CallToolResult) -> Result<Vec<Vec<Value>>, ConnectorError> {
    rows_of(result).ok_or_else(|| {
        ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            "the MCP data tool returned no materializable rows",
        )
    })
}

/// The row payload of a tool result, when it carries one.
pub(super) fn rows_of(result: &CallToolResult) -> Option<Vec<Vec<Value>>> {
    for block in &result.content {
        // Preferred shape: an object carrying a `rows` array of arrays.
        if let Some(rows) = block.get("rows").and_then(Value::as_array) {
            return Some(
                rows.iter()
                    .map(|row| row.as_array().cloned().unwrap_or_default())
                    .collect(),
            );
        }
        // Fallback: the block itself is an array of arrays.
        if let Some(rows) = block.as_array() {
            let rows: Vec<Vec<Value>> = rows
                .iter()
                .map(|row| row.as_array().cloned().unwrap_or_default())
                .collect();
            if !rows.is_empty() {
                return Some(rows);
            }
        }
    }
    None
}

/// Column names the server volunteered alongside the rows, in order.
///
/// Snowflake-style servers may describe the result set as
/// `{"columns": [{"name": "ID"}, ...], "rows": [...]}`; a server that returns
/// bare rows leaves this empty and the caller falls back to positional names.
fn reported_columns(result: &CallToolResult) -> Option<Vec<String>> {
    for block in &result.content {
        let Some(columns) = block.get("columns").and_then(Value::as_array) else {
            continue;
        };
        let names: Option<Vec<String>> = columns
            .iter()
            .map(|column| {
                column
                    .get("name")
                    .and_then(Value::as_str)
                    .or_else(|| column.as_str())
                    .map(str::to_string)
            })
            .collect();
        if names.is_some() {
            return names;
        }
    }
    None
}

/// Infers the canonical schema of a schema-on-read result set.
///
/// This is the same shape-first inference every schema-on-read reader does
/// (DuckDB `read_json_auto`, Spark `inferSchema`): the observed JSON scalars
/// decide each column's logical type, a column that saw a null becomes
/// nullable, and a mixed column widens to `String` rather than losing values.
pub(super) fn infer_columns(
    result: &CallToolResult,
    rows: &[Vec<Value>],
) -> Result<Vec<ColumnSchema>, ConnectorError> {
    let reported = reported_columns(result);
    let width = rows
        .first()
        .map(Vec::len)
        .or_else(|| reported.as_ref().map(Vec::len))
        .unwrap_or(0);
    if width == 0 {
        return Err(invalid(
            "the MCP data tool returned no rows and described no columns, so the batch shape is unknown",
        ));
    }
    if rows.iter().any(|row| row.len() != width) {
        return Err(invalid(
            "the MCP data tool returned rows of differing widths",
        ));
    }
    let names =
        reported.unwrap_or_else(|| (1..=width).map(|index| format!("column_{index}")).collect());

    let mut columns = Vec::with_capacity(width);
    for (index, name) in names.iter().enumerate() {
        let mut nullable = false;
        let mut saw_bool = false;
        let mut saw_int = false;
        let mut saw_float = false;
        let mut saw_text = false;
        for row in rows {
            match &row[index] {
                Value::Null => nullable = true,
                Value::Bool(_) => saw_bool = true,
                Value::Number(number) => {
                    if number.as_i64().is_some() {
                        saw_int = true;
                    } else {
                        saw_float = true;
                    }
                }
                Value::String(_) | Value::Array(_) | Value::Object(_) => saw_text = true,
            }
        }
        let logical_type = if saw_text {
            LogicalType::String
        } else if saw_float {
            LogicalType::Double
        } else if saw_int {
            LogicalType::Int64
        } else if saw_bool {
            LogicalType::Boolean
        } else {
            // Every value was null: only a text column can hold nulls alone.
            LogicalType::String
        };
        columns.push(ColumnSchema {
            name: name.clone(),
            logical_type,
            nullable,
        });
    }
    Ok(columns)
}

/// Maps one structured JSON scalar onto the ADR-015 logical type the
/// connection schema declared.
pub(super) fn convert(
    value: &Value,
    column: &ColumnSchema,
) -> Result<Option<ScalarValue>, ConnectorError> {
    if value.is_null() {
        return Ok(None);
    }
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
        LogicalType::Boolean => match value {
            Value::Bool(boolean) => ScalarValue::Boolean(*boolean),
            Value::String(text) => match text.to_ascii_lowercase().as_str() {
                "true" => ScalarValue::Boolean(true),
                "false" => ScalarValue::Boolean(false),
                _ => return Err(mismatch()),
            },
            _ => return Err(mismatch()),
        },
        LogicalType::Int64 => match value {
            Value::Number(number) => number
                .as_i64()
                .map(ScalarValue::Int64)
                .ok_or_else(mismatch)?,
            Value::String(text) => text
                .parse::<i64>()
                .map(ScalarValue::Int64)
                .map_err(|_| mismatch())?,
            _ => return Err(mismatch()),
        },
        LogicalType::Double => match value {
            Value::Number(number) => number
                .as_f64()
                .map(ScalarValue::Double)
                .ok_or_else(mismatch)?,
            Value::String(text) => text
                .parse::<f64>()
                .map(ScalarValue::Double)
                .map_err(|_| mismatch())?,
            _ => return Err(mismatch()),
        },
        LogicalType::Decimal { precision, scale } => match value {
            Value::Number(number) => decimal_from_number(number, precision, scale)?,
            Value::String(text) => {
                crate::connectors::snowflake::decimal_from_text(text, precision, scale)?
            }
            _ => return Err(mismatch()),
        },
        LogicalType::String => ScalarValue::String(match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(boolean) => boolean.to_string(),
            Value::Array(_) | Value::Object(_) => value.to_string(),
            Value::Null => String::new(),
        }),
        LogicalType::Binary => match value {
            Value::String(text) => ScalarValue::Binary(hex(text).ok_or_else(mismatch)?),
            _ => return Err(mismatch()),
        },
        LogicalType::Date => match value {
            Value::String(text) => {
                let parsed =
                    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| mismatch())?;
                let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch date");
                ScalarValue::Date(
                    i32::try_from(parsed.signed_duration_since(epoch).num_days()).map_err(
                        |_| ConnectorError::new(ErrorCode::TypeOutOfRange, "date is out of range"),
                    )?,
                )
            }
            _ => return Err(mismatch()),
        },
        LogicalType::TimestampWithoutTimezone => match value {
            Value::String(text) => {
                let parsed = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
                    .or_else(|_| {
                        chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
                    })
                    .map_err(|_| mismatch())?;
                ScalarValue::TimestampWithoutTimezone(parsed.and_utc().timestamp_micros())
            }
            _ => return Err(mismatch()),
        },
        LogicalType::TimestampWithTimezone => match value {
            Value::String(text) => {
                let parsed = chrono::DateTime::parse_from_rfc3339(text)
                    .or_else(|_| chrono::DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f %z"))
                    .map_err(|_| mismatch())?;
                ScalarValue::TimestampWithTimezone(
                    parsed.with_timezone(&chrono::Utc).timestamp_micros(),
                )
            }
            _ => return Err(mismatch()),
        },
    }))
}

/// Converts a JSON number into the declared decimal precision and scale.
fn decimal_from_number(
    number: &serde_json::Number,
    precision: u32,
    scale: i32,
) -> Result<ScalarValue, ConnectorError> {
    let text = number.to_string();
    crate::connectors::snowflake::decimal_from_text(&text, precision, scale)
}

fn hex(text: &str) -> Option<Vec<u8>> {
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

fn label(logical: &LogicalType) -> &'static str {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rows_are_pulled_from_either_content_shape() {
        let wrapped = CallToolResult {
            content: vec![json!({ "rows": [[1, "a"], [2, "b"]] })],
            is_error: false,
        };
        let rows = extract_rows(&wrapped).expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].len(), 2);
        assert_eq!(rows[0][0], json!(1));
        assert_eq!(rows[0][1], json!("a"));

        let inline = CallToolResult {
            content: vec![json!([[9, "z"]])],
            is_error: false,
        };
        let rows = extract_rows(&inline).expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], json!(9));
    }
}
