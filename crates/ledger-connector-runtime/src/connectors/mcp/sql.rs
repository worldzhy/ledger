//! Snowflake SQL generation for MCP-backed deliveries (ADR-019, ADR-020).
//!
//! The managed MCP SQL tool takes one statement string per call and has no
//! bind parameters, so every value rides inline as a literal. Escaping is a
//! security boundary here, not a formatting detail: an identifier doubles its
//! `"`, a string literal doubles its `'`, and nothing else is transformed
//! (Snowflake treats a backslash as an ordinary character inside a string
//! literal, so doubling the quote is the complete transform).
//!
//! Every function returns one complete statement; the caller decides whether
//! to run it for measurement (dry-run counts) or for its effect (execute).

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_parquet_io::Row;
use ledger_types::{DeliverPlan, ScalarValue};

/// Quotes one SQL identifier, doubling embedded quotes.
pub(crate) fn quote_ident(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

/// Renders one target table name as a quoted, dotted identifier.
///
/// A Snowflake target is a bare table, `schema.table`, or
/// `database.schema.table`; anything else (four parts, an empty part) is
/// rejected rather than guessed at.
pub(crate) fn target(table: &str) -> Result<String, ConnectorError> {
    let parts: Vec<&str> = table.split('.').map(str::trim).collect();
    if parts.iter().any(|part| part.is_empty()) || parts.len() > 3 {
        return Err(invalid(format!(
            "target table `{table}` must be `table`, `schema.table` or `database.schema.table`"
        )));
    }
    Ok(parts
        .iter()
        .map(|part| quote_ident(part))
        .collect::<Vec<_>>()
        .join("."))
}

/// Renders one logical value as a Snowflake literal.
pub(crate) fn literal(value: &Option<ScalarValue>) -> Result<String, ConnectorError> {
    let Some(value) = value else {
        return Ok(String::from("NULL"));
    };
    Ok(match value {
        ScalarValue::Boolean(flag) => {
            if *flag {
                String::from("TRUE")
            } else {
                String::from("FALSE")
            }
        }
        ScalarValue::Int64(number) => number.to_string(),
        ScalarValue::Double(number) => double_literal(*number)?,
        ScalarValue::Decimal { unscaled, scale } => decimal_literal(*unscaled, *scale),
        ScalarValue::String(text) => string_literal(text),
        ScalarValue::Binary(bytes) => format!("TO_BINARY('{}', 'HEX')", hex(bytes)),
        ScalarValue::Date(days) => {
            let date = epoch_date(*days)?;
            format!("TO_DATE('{}')", date.format("%Y-%m-%d"))
        }
        ScalarValue::TimestampWithTimezone(micros) => {
            format!("TO_TIMESTAMP_TZ('{}')", timestamp(*micros, true)?)
        }
        ScalarValue::TimestampWithoutTimezone(micros) => {
            format!("TO_TIMESTAMP_NTZ('{}')", timestamp(*micros, false)?)
        }
    })
}

/// Renders a string as a Snowflake string literal.
fn string_literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Renders a double. Infinity and NaN have no SQL literal, so they are
/// refused instead of silently becoming text.
fn double_literal(number: f64) -> Result<String, ConnectorError> {
    if !number.is_finite() {
        return Err(ConnectorError::new(
            ErrorCode::TypeOutOfRange,
            "a double value is not finite; Snowflake has no literal for it",
        ));
    }
    Ok(format!("{number:?}"))
}

/// Renders a fixed-point decimal exactly, without a float round-trip.
fn decimal_literal(unscaled: i128, scale: i32) -> String {
    let negative = unscaled < 0;
    let digits = unscaled.unsigned_abs().to_string();
    let text = if scale <= 0 {
        let mut text = digits;
        for _ in 0..-scale {
            text.push('0');
        }
        text
    } else {
        let scale = scale as usize;
        if digits.len() > scale {
            let split = digits.len() - scale;
            format!("{}.{}", &digits[..split], &digits[split..])
        } else {
            format!("0.{}{}", "0".repeat(scale - digits.len()), digits)
        }
    };
    if negative {
        format!("-{text}")
    } else {
        text
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

fn epoch_date(days: i32) -> Result<NaiveDate, ConnectorError> {
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch date");
    epoch
        .checked_add_signed(chrono::TimeDelta::try_days(days.into()).ok_or_else(|| {
            ConnectorError::new(ErrorCode::TypeOutOfRange, "a date is outside the SQL range")
        })?)
        .ok_or_else(|| {
            ConnectorError::new(ErrorCode::TypeOutOfRange, "a date is outside the SQL range")
        })
}

/// Renders one epoch-microsecond timestamp as Snowflake expects it: a
/// `YYYY-MM-DD HH:MM:SS.ffffff` text with an explicit `+00:00` offset when the
/// value carries a timezone.
fn timestamp(micros: i64, with_timezone: bool) -> Result<String, ConnectorError> {
    let moment = DateTime::<Utc>::from_timestamp_micros(micros).ok_or_else(|| {
        ConnectorError::new(
            ErrorCode::TypeOutOfRange,
            "a timestamp is outside the SQL range",
        )
    })?;
    let naive = moment.naive_utc();
    Ok(if with_timezone {
        format!("{} +00:00", naive.format("%Y-%m-%d %H:%M:%S%.6f"))
    } else {
        naive.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
    })
}

/// Reads one planned value out of the batch row.
fn value<'a>(
    row: &'a Row,
    source_index: &HashMap<&str, usize>,
    column: &str,
) -> Result<&'a Option<ScalarValue>, ConnectorError> {
    let index = source_index.get(column).copied().ok_or_else(|| {
        invalid(format!(
            "the processed batch has no column `{column}` required by the deliver plan"
        ))
    })?;
    row.get(index).ok_or_else(|| {
        invalid(format!(
            "the processed batch row is shorter than column `{column}`"
        ))
    })
}

fn quoted_keys(plan: &DeliverPlan) -> Result<String, ConnectorError> {
    if plan.match_keys.is_empty() {
        return Err(invalid("a deliver plan requires at least one match key"));
    }
    Ok(plan
        .match_keys
        .iter()
        .map(|key| quote_ident(key))
        .collect::<Vec<_>>()
        .join(", "))
}

/// The `(v1, v2), (v3, v4), ...` tuple list for the batch's match keys.
fn key_tuples(
    plan: &DeliverPlan,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<String, ConnectorError> {
    let mut tuples = Vec::with_capacity(rows.len());
    for row in rows {
        let mut values = Vec::with_capacity(plan.match_keys.len());
        for key in &plan.match_keys {
            values.push(literal(value(row, source_index, key)?)?);
        }
        tuples.push(format!("({})", values.join(", ")));
    }
    Ok(tuples.join(", "))
}

/// `SELECT COUNT(*)` over the target rows whose match key is listed.
pub(crate) fn listed_count(
    target: &str,
    plan: &DeliverPlan,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<String, ConnectorError> {
    Ok(format!(
        "SELECT COUNT(*) FROM {target} WHERE ({}) IN ({})",
        quoted_keys(plan)?,
        key_tuples(plan, rows, source_index)?
    ))
}

/// `SELECT COUNT(*)` over the target rows whose match key is not listed.
pub(crate) fn not_listed_count(
    target: &str,
    plan: &DeliverPlan,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<String, ConnectorError> {
    Ok(format!(
        "SELECT COUNT(*) FROM {target} WHERE ({}) NOT IN ({})",
        quoted_keys(plan)?,
        key_tuples(plan, rows, source_index)?
    ))
}

/// `SELECT COUNT(*)` over the whole target table.
pub(crate) fn table_count(target: &str) -> String {
    format!("SELECT COUNT(*) FROM {target}")
}

/// The before-image read for a listed delete or update (ADR-028).
pub(crate) fn snapshot_listed(
    target: &str,
    plan: &DeliverPlan,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<String, ConnectorError> {
    Ok(format!(
        "SELECT * FROM {target} WHERE ({}) IN ({})",
        quoted_keys(plan)?,
        key_tuples(plan, rows, source_index)?
    ))
}

/// The before-image read for a whole-table delete (ADR-028).
pub(crate) fn snapshot_all(target: &str) -> String {
    format!("SELECT * FROM {target}")
}

/// `INSERT` one batch row.
pub(crate) fn insert_statement(
    target: &str,
    plan: &DeliverPlan,
    row: &Row,
    source_index: &HashMap<&str, usize>,
) -> Result<String, ConnectorError> {
    let mut columns = Vec::with_capacity(plan.column_map.len());
    let mut values = Vec::with_capacity(plan.column_map.len());
    for mapping in &plan.column_map {
        columns.push(quote_ident(&mapping.target));
        values.push(literal(value(row, source_index, &mapping.source)?)?);
    }
    Ok(format!(
        "INSERT INTO {target} ({}) VALUES ({})",
        columns.join(", "),
        values.join(", ")
    ))
}

/// `UPDATE` the target row one batch row matches.
pub(crate) fn update_statement(
    target: &str,
    plan: &DeliverPlan,
    row: &Row,
    source_index: &HashMap<&str, usize>,
) -> Result<String, ConnectorError> {
    let mut assignments = Vec::with_capacity(plan.column_map.len());
    for mapping in &plan.column_map {
        assignments.push(format!(
            "{} = {}",
            quote_ident(&mapping.target),
            literal(value(row, source_index, &mapping.source)?)?
        ));
    }
    // Validate the key list before emitting the `WHERE` clause.
    quoted_keys(plan)?;
    let mut conditions = Vec::with_capacity(plan.match_keys.len());
    for key in &plan.match_keys {
        conditions.push(format!(
            "{} = {}",
            quote_ident(key),
            literal(value(row, source_index, key)?)?
        ));
    }
    Ok(format!(
        "UPDATE {target} SET {} WHERE {}",
        assignments.join(", "),
        conditions.join(" AND ")
    ))
}

/// `MERGE` one batch row: update on a match-key hit, insert otherwise.
///
/// Snowflake has no `ON CONFLICT`; `MERGE` is the dialect's upsert. The source
/// is a one-row `SELECT` carrying every mapped value, so the statement needs no
/// staging table.
pub(crate) fn upsert_statement(
    target: &str,
    plan: &DeliverPlan,
    row: &Row,
    source_index: &HashMap<&str, usize>,
) -> Result<String, ConnectorError> {
    quoted_keys(plan)?;
    // The source row must carry the match keys even when the column map does
    // not re-list them: a key is part of the row being written.
    let mut columns: Vec<&str> = Vec::new();
    for mapping in &plan.column_map {
        if !columns.contains(&mapping.target.as_str()) {
            columns.push(&mapping.target);
        }
    }
    for key in &plan.match_keys {
        if !columns.contains(&key.as_str()) {
            columns.push(key);
        }
    }

    let mut source = Vec::with_capacity(columns.len());
    for column in &columns {
        source.push(format!(
            "{} AS {}",
            literal(value(row, source_index, column)?)?,
            quote_ident(column)
        ));
    }

    let mut on = Vec::with_capacity(plan.match_keys.len());
    let mut assignments = Vec::new();
    for key in &plan.match_keys {
        on.push(format!(
            "target.{} = source.{}",
            quote_ident(key),
            quote_ident(key)
        ));
    }
    for mapping in &plan.column_map {
        if plan.match_keys.contains(&mapping.target) {
            continue;
        }
        assignments.push(format!(
            "target.{} = source.{}",
            quote_ident(&mapping.target),
            quote_ident(&mapping.target)
        ));
    }

    let mut statement = format!(
        "MERGE INTO {target} AS target USING (SELECT {}) AS source ON {}",
        source.join(", "),
        on.join(" AND ")
    );
    if !assignments.is_empty() {
        statement.push_str(&format!(
            " WHEN MATCHED THEN UPDATE SET {}",
            assignments.join(", ")
        ));
    }
    let inserted = columns
        .iter()
        .map(|column| quote_ident(column))
        .collect::<Vec<_>>()
        .join(", ");
    let inserted_values = columns
        .iter()
        .map(|column| format!("source.{}", quote_ident(column)))
        .collect::<Vec<_>>()
        .join(", ");
    statement.push_str(&format!(
        " WHEN NOT MATCHED THEN INSERT ({inserted}) VALUES ({inserted_values})"
    ));
    Ok(statement)
}

/// `DELETE` the target rows the batch lists.
pub(crate) fn delete_listed(
    target: &str,
    plan: &DeliverPlan,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<String, ConnectorError> {
    Ok(format!(
        "DELETE FROM {target} WHERE ({}) IN ({})",
        quoted_keys(plan)?,
        key_tuples(plan, rows, source_index)?
    ))
}

/// `DELETE` every target row the batch does not list.
pub(crate) fn delete_not_listed(
    target: &str,
    plan: &DeliverPlan,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<String, ConnectorError> {
    Ok(format!(
        "DELETE FROM {target} WHERE ({}) NOT IN ({})",
        quoted_keys(plan)?,
        key_tuples(plan, rows, source_index)?
    ))
}

/// `DELETE` every row in the target table.
pub(crate) fn delete_all(target: &str) -> String {
    format!("DELETE FROM {target}")
}

fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::DeliverColumnMap;

    fn plan() -> DeliverPlan {
        DeliverPlan {
            connection_id: String::from("snowflake"),
            target_table: String::from("DB.S.T"),
            strategy: ledger_types::WriteStrategy::InsertListed,
            match_keys: vec![String::from("id")],
            column_map: vec![
                DeliverColumnMap {
                    source: String::from("id"),
                    target: String::from("id"),
                },
                DeliverColumnMap {
                    source: String::from("name"),
                    target: String::from("name"),
                },
            ],
        }
    }

    fn row(values: Vec<Option<ScalarValue>>) -> Row {
        values
    }

    fn indexes() -> HashMap<&'static str, usize> {
        HashMap::from([("id", 0), ("name", 1)])
    }

    #[test]
    fn identifiers_double_their_quotes() {
        assert_eq!(quote_ident("id"), "\"id\"");
        assert_eq!(quote_ident("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(target("DB.S.T").expect("target"), "\"DB\".\"S\".\"T\"");
        assert_eq!(target("s.t").expect("target"), "\"s\".\"t\"");
        assert!(target("a.b.c.d").is_err());
        assert!(target("a..b").is_err());
    }

    #[test]
    fn string_literals_double_single_quotes_only() {
        assert_eq!(string_literal("O'Brien"), "'O''Brien'");
        assert_eq!(string_literal("back\\slash"), "'back\\slash'");
        assert_eq!(string_literal("a''b"), "'a''''b'");
    }

    #[test]
    fn every_scalar_variant_renders_a_literal() {
        assert_eq!(literal(&None).expect("null"), "NULL");
        assert_eq!(
            literal(&Some(ScalarValue::Boolean(true))).expect("bool"),
            "TRUE"
        );
        assert_eq!(literal(&Some(ScalarValue::Int64(-7))).expect("int"), "-7");
        assert_eq!(
            literal(&Some(ScalarValue::Double(12.5))).expect("double"),
            "12.5"
        );
        assert!(literal(&Some(ScalarValue::Double(f64::NAN))).is_err());
        assert_eq!(
            literal(&Some(ScalarValue::Decimal {
                unscaled: -1234,
                scale: 2
            }))
            .expect("decimal"),
            "-12.34"
        );
        assert_eq!(
            literal(&Some(ScalarValue::Decimal {
                unscaled: 5,
                scale: 3
            }))
            .expect("decimal"),
            "0.005"
        );
        assert_eq!(
            literal(&Some(ScalarValue::Binary(vec![0x48, 0x69]))).expect("binary"),
            "TO_BINARY('4869', 'HEX')"
        );
        // 2024-01-02 is 19724 days after the epoch.
        assert_eq!(
            literal(&Some(ScalarValue::Date(19724))).expect("date"),
            "TO_DATE('2024-01-02')"
        );
        // 2024-01-02T03:04:05Z in microseconds.
        let micros = 1_704_164_645_000_000;
        assert_eq!(
            literal(&Some(ScalarValue::TimestampWithTimezone(micros))).expect("tz"),
            "TO_TIMESTAMP_TZ('2024-01-02 03:04:05.000000 +00:00')"
        );
        assert_eq!(
            literal(&Some(ScalarValue::TimestampWithoutTimezone(micros))).expect("ntz"),
            "TO_TIMESTAMP_NTZ('2024-01-02 03:04:05.000000')"
        );
    }

    #[test]
    fn insert_and_update_inline_their_values() {
        let batch = vec![row(vec![
            Some(ScalarValue::Int64(1)),
            Some(ScalarValue::String(String::from("O'Brien"))),
        ])];
        assert_eq!(
            insert_statement("\"DB\".\"S\".\"T\"", &plan(), &batch[0], &indexes()).expect("insert"),
            "INSERT INTO \"DB\".\"S\".\"T\" (\"id\", \"name\") VALUES (1, 'O''Brien')"
        );
        assert_eq!(
            update_statement("\"DB\".\"S\".\"T\"", &plan(), &batch[0], &indexes()).expect("update"),
            "UPDATE \"DB\".\"S\".\"T\" SET \"id\" = 1, \"name\" = 'O''Brien' WHERE \"id\" = 1"
        );
        assert_eq!(
            listed_count("\"DB\".\"S\".\"T\"", &plan(), &batch, &indexes()).expect("count"),
            "SELECT COUNT(*) FROM \"DB\".\"S\".\"T\" WHERE (\"id\") IN ((1))"
        );
    }

    #[test]
    fn upsert_is_a_snowflake_merge() {
        let batch = vec![row(vec![
            Some(ScalarValue::Int64(1)),
            Some(ScalarValue::String(String::from("alpha"))),
        ])];
        assert_eq!(
            upsert_statement("\"DB\".\"S\".\"T\"", &plan(), &batch[0], &indexes()).expect("merge"),
            "MERGE INTO \"DB\".\"S\".\"T\" AS target \
             USING (SELECT 1 AS \"id\", 'alpha' AS \"name\") AS source \
             ON target.\"id\" = source.\"id\" \
             WHEN MATCHED THEN UPDATE SET target.\"name\" = source.\"name\" \
             WHEN NOT MATCHED THEN INSERT (\"id\", \"name\") VALUES (source.\"id\", source.\"name\")"
        );
    }

    #[test]
    fn delete_statements_list_or_clear_the_table() {
        let batch = vec![
            row(vec![Some(ScalarValue::Int64(1)), None]),
            row(vec![Some(ScalarValue::Int64(2)), None]),
        ];
        assert_eq!(
            delete_listed("\"T\"", &plan(), &batch, &indexes()).expect("delete"),
            "DELETE FROM \"T\" WHERE (\"id\") IN ((1), (2))"
        );
        assert_eq!(
            delete_not_listed("\"T\"", &plan(), &batch, &indexes()).expect("delete"),
            "DELETE FROM \"T\" WHERE (\"id\") NOT IN ((1), (2))"
        );
        assert_eq!(delete_all("\"T\""), "DELETE FROM \"T\"");
        assert_eq!(table_count("\"T\""), "SELECT COUNT(*) FROM \"T\"");
    }

    #[test]
    fn a_missing_source_column_is_refused() {
        let sparse = HashMap::from([("id", 0)]);
        let batch = vec![row(vec![Some(ScalarValue::Int64(1))])];
        let error = insert_statement("\"T\"", &plan(), &batch[0], &sparse)
            .expect_err("missing name column");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }
}
