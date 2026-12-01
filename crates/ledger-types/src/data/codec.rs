//! Canonical schema and value encoding (ADR-015 decision four).
//!
//! This module is the single source of truth for the bytes hashed into
//! `logicalHash`. Any change to the layout below requires bumping
//! [`ENCODING_VERSION`] and refreshing the golden samples.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::types::{
    ChangeKind, ColumnSchema, LogicalType, ScalarValue, SchemaDelta, SchemaDeltaEntry,
};

/// Version of the canonical byte layout.
pub const ENCODING_VERSION: u32 = 1;

/// Failures of canonical encoding. They never reach the model verbatim.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
pub enum EncodingError {
    #[error("duplicate column `{0}`")]
    DuplicateColumn(String),
    #[error("duplicate key column `{0}`")]
    DuplicateKeyColumn(String),
    #[error("value type does not match column type")]
    TypeMismatch,
    #[error("decimal scale does not match the column declaration")]
    ScaleMismatch,
    #[error("row width does not match the schema")]
    RowWidth,
    #[error("schema hash must be 64 lowercase hex characters")]
    InvalidSchemaHash,
}

pub(crate) fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn encode_type_params(out: &mut Vec<u8>, logical_type: &LogicalType) {
    if let LogicalType::Decimal { precision, scale } = logical_type {
        out.extend_from_slice(&precision.to_be_bytes());
        out.extend_from_slice(&scale.to_be_bytes());
    }
}

/// Canonical bytes of one schema: columns sorted by name, names
/// length-prefixed, logical type tag and type parameters. Nullability and
/// column order do not participate (ADR-015 decision four).
pub fn canonical_schema_bytes(columns: &[ColumnSchema]) -> Result<Vec<u8>, EncodingError> {
    let mut sorted: Vec<&ColumnSchema> = columns.iter().collect();
    sorted.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
    for pair in sorted.windows(2) {
        if pair[0].name == pair[1].name {
            return Err(EncodingError::DuplicateColumn(pair[0].name.clone()));
        }
    }
    let mut out = Vec::new();
    for column in sorted {
        put_bytes(&mut out, column.name.as_bytes());
        out.push(column.logical_type.tag());
        encode_type_params(&mut out, &column.logical_type);
    }
    Ok(out)
}

/// SHA-256 of the canonical schema bytes, lowercase hex.
pub fn schema_hash(columns: &[ColumnSchema]) -> Result<String, EncodingError> {
    let bytes = canonical_schema_bytes(columns)?;
    Ok(sha256_hex(&bytes))
}

/// Key column names sorted by UTF-8 bytes; duplicates are rejected because
/// they would make identity ambiguous (ADR-013 decision two).
pub fn normalize_key_columns(columns: &[String]) -> Result<Vec<String>, EncodingError> {
    let mut sorted = columns.to_vec();
    sorted.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
    for pair in sorted.windows(2) {
        if pair[0] == pair[1] {
            return Err(EncodingError::DuplicateKeyColumn(pair[0].clone()));
        }
    }
    Ok(sorted)
}

/// Union schema of a diff result: shared columns keep their type, one-sided
/// columns become nullable, order is by column name (ADR-013 decision five).
pub fn union_schema(
    left: &[ColumnSchema],
    right: &[ColumnSchema],
) -> Result<Vec<ColumnSchema>, EncodingError> {
    let mut merged: BTreeMap<&[u8], (ColumnSchema, bool, bool)> = BTreeMap::new();
    for (column, side) in left
        .iter()
        .map(|column| (column, 0usize))
        .chain(right.iter().map(|column| (column, 1usize)))
    {
        let key = column.name.as_bytes();
        match merged.get_mut(key) {
            None => {
                let mut present = (false, false);
                if side == 0 {
                    present.0 = true;
                } else {
                    present.1 = true;
                }
                merged.insert(key, (column.clone(), present.0, present.1));
            }
            Some((existing, seen_left, seen_right)) => {
                if existing.logical_type != column.logical_type {
                    return Err(EncodingError::TypeMismatch);
                }
                existing.nullable = existing.nullable || column.nullable;
                if side == 0 {
                    *seen_left = true;
                } else {
                    *seen_right = true;
                }
            }
        }
    }
    let mut columns: Vec<ColumnSchema> = merged
        .into_values()
        .map(|(mut column, seen_left, seen_right)| {
            // A one-sided column is filled with NULL on the other side, so the
            // result column must be nullable.
            if !seen_left || !seen_right {
                column.nullable = true;
            }
            column
        })
        .collect();
    columns.sort_by(|left, right| left.name.as_bytes().cmp(right.name.as_bytes()));
    Ok(columns)
}

/// Columns present on one side only, each list sorted by name.
pub fn schema_delta(
    left: &[ColumnSchema],
    right: &[ColumnSchema],
) -> Result<SchemaDelta, EncodingError> {
    let left_names: BTreeMap<&str, &LogicalType> = left
        .iter()
        .map(|column| (column.name.as_str(), &column.logical_type))
        .collect();
    let right_names: BTreeMap<&str, &LogicalType> = right
        .iter()
        .map(|column| (column.name.as_str(), &column.logical_type))
        .collect();
    let mut left_only = Vec::new();
    let mut right_only = Vec::new();
    for column in left {
        if !right_names.contains_key(column.name.as_str()) {
            left_only.push(SchemaDeltaEntry {
                name: column.name.clone(),
                logical_type: column.logical_type.clone(),
            });
        }
    }
    for column in right {
        if !left_names.contains_key(column.name.as_str()) {
            right_only.push(SchemaDeltaEntry {
                name: column.name.clone(),
                logical_type: column.logical_type.clone(),
            });
        }
    }
    left_only.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    right_only.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    Ok(SchemaDelta {
        left_only,
        right_only,
    })
}

fn value_bytes(column: &LogicalType, value: &ScalarValue) -> Result<Vec<u8>, EncodingError> {
    let bytes = match (column, value) {
        (LogicalType::Boolean, ScalarValue::Boolean(value)) => vec![u8::from(*value)],
        (LogicalType::Int64, ScalarValue::Int64(value)) => value.to_be_bytes().to_vec(),
        (LogicalType::Double, ScalarValue::Double(value)) => {
            normalized_double_bits(*value).to_be_bytes().to_vec()
        }
        (
            LogicalType::Decimal { scale, .. },
            ScalarValue::Decimal {
                unscaled,
                scale: value_scale,
            },
        ) => {
            if scale != value_scale {
                return Err(EncodingError::ScaleMismatch);
            }
            let mut bytes = unscaled.to_be_bytes().to_vec();
            bytes.extend_from_slice(&value_scale.to_be_bytes());
            bytes
        }
        (LogicalType::String, ScalarValue::String(value)) => value.as_bytes().to_vec(),
        (LogicalType::Binary, ScalarValue::Binary(value)) => value.clone(),
        (LogicalType::Date, ScalarValue::Date(value)) => value.to_be_bytes().to_vec(),
        (LogicalType::TimestampWithTimezone, ScalarValue::TimestampWithTimezone(value)) => {
            value.to_be_bytes().to_vec()
        }
        (LogicalType::TimestampWithoutTimezone, ScalarValue::TimestampWithoutTimezone(value)) => {
            value.to_be_bytes().to_vec()
        }
        _ => return Err(EncodingError::TypeMismatch),
    };
    Ok(bytes)
}

/// Canonical bytes of one optional value: type tag, null flag, then a length
/// prefix and the normalized bytes when present (ADR-015 decision four).
pub fn encode_value(
    column: &LogicalType,
    value: Option<&ScalarValue>,
) -> Result<Vec<u8>, EncodingError> {
    let mut out = vec![column.tag()];
    match value {
        None => out.push(0),
        Some(value) => {
            out.push(1);
            let bytes = value_bytes(column, value)?;
            put_bytes(&mut out, &bytes);
        }
    }
    Ok(out)
}

/// Canonical bytes of one row, without the row frame.
pub fn encode_row(
    columns: &[LogicalType],
    values: &[Option<&ScalarValue>],
) -> Result<Vec<u8>, EncodingError> {
    if columns.len() != values.len() {
        return Err(EncodingError::RowWidth);
    }
    let mut out = Vec::new();
    for (column, value) in columns.iter().zip(values) {
        out.extend_from_slice(&encode_value(column, *value)?);
    }
    Ok(out)
}

/// Row frame: big-endian row length followed by the encoded values.
pub fn frame_row(row: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(row.len() + 4);
    out.extend_from_slice(&(row.len() as u32).to_be_bytes());
    out.extend_from_slice(row);
    out
}

/// One diff row frame: `_change_type` byte first, then the union schema
/// values in column order (ADR-013 decision five).
pub fn frame_diff_row(
    change: ChangeKind,
    columns: &[LogicalType],
    values: &[Option<&ScalarValue>],
) -> Result<Vec<u8>, EncodingError> {
    let mut row = vec![change.code()];
    row.extend_from_slice(&encode_row(columns, values)?);
    Ok(frame_row(&row))
}

/// IEEE 754 bits with NaN collapsed to one pattern and negative zero
/// normalized to positive zero (ADR-015 decision four).
pub fn normalized_double_bits(value: f64) -> u64 {
    if value.is_nan() {
        0x7ff8_0000_0000_0000
    } else if value == 0.0 {
        0.0f64.to_bits()
    } else {
        value.to_bits()
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, logical_type: LogicalType, nullable: bool) -> ColumnSchema {
        ColumnSchema {
            name: name.to_string(),
            logical_type,
            nullable,
        }
    }

    #[test]
    fn schema_hash_ignores_order_and_nullability() {
        let left = vec![
            column("id", LogicalType::Int64, false),
            column("name", LogicalType::String, true),
        ];
        let right = vec![
            column("name", LogicalType::String, false),
            column("id", LogicalType::Int64, true),
        ];
        assert_eq!(
            schema_hash(&left).expect("hash"),
            schema_hash(&right).expect("hash")
        );
    }

    #[test]
    fn schema_hash_covers_decimal_precision_and_scale() {
        let base = vec![column(
            "amount",
            LogicalType::Decimal {
                precision: 18,
                scale: 2,
            },
            false,
        )];
        let other = vec![column(
            "amount",
            LogicalType::Decimal {
                precision: 18,
                scale: 4,
            },
            false,
        )];
        assert_ne!(
            schema_hash(&base).expect("hash"),
            schema_hash(&other).expect("hash")
        );
    }

    #[test]
    fn schema_hash_rejects_duplicate_columns() {
        let columns = vec![
            column("id", LogicalType::Int64, false),
            column("id", LogicalType::Int64, false),
        ];
        assert_eq!(
            schema_hash(&columns),
            Err(EncodingError::DuplicateColumn(String::from("id")))
        );
    }

    #[test]
    fn key_columns_are_sorted_and_unique() {
        let keys = vec![String::from("b"), String::from("a")];
        assert_eq!(
            normalize_key_columns(&keys).expect("normalized"),
            vec![String::from("a"), String::from("b")]
        );
        assert_eq!(
            normalize_key_columns(&[String::from("a"), String::from("a")]),
            Err(EncodingError::DuplicateKeyColumn(String::from("a")))
        );
    }

    #[test]
    fn union_schema_sorts_and_marks_one_sided_columns_nullable() {
        let left = vec![
            column("id", LogicalType::Int64, false),
            column("left_only", LogicalType::String, false),
        ];
        let right = vec![
            column("id", LogicalType::Int64, false),
            column("right_only", LogicalType::Boolean, false),
        ];
        let union = union_schema(&left, &right).expect("union");
        let names: Vec<&str> = union.iter().map(|column| column.name.as_str()).collect();
        assert_eq!(names, vec!["id", "left_only", "right_only"]);
        assert!(!union[0].nullable);
        assert!(union[1].nullable);
        assert!(union[2].nullable);
    }

    #[test]
    fn union_schema_rejects_shared_type_conflicts() {
        let left = vec![column("id", LogicalType::Int64, false)];
        let right = vec![column("id", LogicalType::String, false)];
        assert_eq!(
            union_schema(&left, &right),
            Err(EncodingError::TypeMismatch)
        );
    }

    #[test]
    fn schema_delta_reports_one_sided_columns_in_name_order() {
        let left = vec![
            column("z", LogicalType::String, true),
            column("shared", LogicalType::Int64, false),
            column("b", LogicalType::Double, true),
        ];
        let right = vec![
            column("shared", LogicalType::Int64, false),
            column("c", LogicalType::Boolean, false),
        ];
        let delta = schema_delta(&left, &right).expect("delta");
        let left_names: Vec<&str> = delta
            .left_only
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        let right_names: Vec<&str> = delta
            .right_only
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(left_names, vec!["b", "z"]);
        assert_eq!(right_names, vec!["c"]);
    }

    #[test]
    fn double_values_normalize_nan_and_negative_zero() {
        let column = LogicalType::Double;
        let positive_zero = ScalarValue::Double(0.0);
        let negative_zero = ScalarValue::Double(-0.0);
        assert_eq!(
            encode_value(&column, Some(&positive_zero)).expect("value"),
            encode_value(&column, Some(&negative_zero)).expect("value")
        );

        let nan = ScalarValue::Double(f64::NAN);
        let other_nan = ScalarValue::Double(-f64::NAN);
        assert_eq!(
            encode_value(&column, Some(&nan)).expect("value"),
            encode_value(&column, Some(&other_nan)).expect("value")
        );
        assert!(nan.value_eq(&other_nan));
    }

    #[test]
    fn value_encoding_includes_tag_null_flag_and_length() {
        let column = LogicalType::String;
        let null = encode_value(&column, None).expect("null");
        assert_eq!(null, vec![5, 0]);

        let present =
            encode_value(&column, Some(&ScalarValue::String(String::from("ab")))).expect("present");
        assert_eq!(present, vec![5, 1, 0, 0, 0, 2, b'a', b'b']);
    }

    #[test]
    fn row_frame_prefixes_the_row_length() {
        let columns = [LogicalType::Int64];
        let value = ScalarValue::Int64(7);
        let row = encode_row(&columns, &[Some(&value)]).expect("row");
        let framed = frame_row(&row);
        assert_eq!(&framed[..4], &(row.len() as u32).to_be_bytes());
        assert_eq!(&framed[4..], row.as_slice());
    }

    #[test]
    fn value_must_match_the_column_type() {
        let column = LogicalType::Int64;
        assert_eq!(
            encode_value(&column, Some(&ScalarValue::String(String::from("x")))),
            Err(EncodingError::TypeMismatch)
        );
    }
}
