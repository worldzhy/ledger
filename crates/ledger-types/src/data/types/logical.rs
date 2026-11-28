//! ADR-015 logical type system: column types, scalar values, and the
//! canonical equality/order used by the row-diff and write-back paths.

use std::cmp::Ordering;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Logical type of one column (ADR-015 decision one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum LogicalType {
    Boolean,
    Int64,
    Double,
    Decimal { precision: u32, scale: i32 },
    String,
    Binary,
    Date,
    TimestampWithTimezone,
    TimestampWithoutTimezone,
}

impl LogicalType {
    /// Stable tag used by the canonical encoding (ADR-015 decision four).
    pub fn tag(&self) -> u8 {
        match self {
            LogicalType::Boolean => 1,
            LogicalType::Int64 => 2,
            LogicalType::Double => 3,
            LogicalType::Decimal { .. } => 4,
            LogicalType::String => 5,
            LogicalType::Binary => 6,
            LogicalType::Date => 7,
            LogicalType::TimestampWithTimezone => 8,
            LogicalType::TimestampWithoutTimezone => 9,
        }
    }

    /// Human label used by manifests and approval cards.
    pub fn label(&self) -> String {
        match self {
            LogicalType::Boolean => String::from("boolean"),
            LogicalType::Int64 => String::from("int64"),
            LogicalType::Double => String::from("double"),
            LogicalType::Decimal { precision, scale } => {
                format!("decimal({precision},{scale})")
            }
            LogicalType::String => String::from("string"),
            LogicalType::Binary => String::from("binary"),
            LogicalType::Date => String::from("date"),
            LogicalType::TimestampWithTimezone => String::from("timestampWithTimezone"),
            LogicalType::TimestampWithoutTimezone => String::from("timestampWithoutTimezone"),
        }
    }
}

/// One column of a normalized schema.
///
/// Nullability is recorded for display but never participates in type equality
/// or in the schema hash (ADR-015 decision four).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ColumnSchema {
    pub name: String,
    pub logical_type: LogicalType,
    pub nullable: bool,
}

/// One normalized scalar value in a batch or diff row.
///
/// The variant must match the column's [`LogicalType`]; the canonical encoder
/// enforces that.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ScalarValue {
    Boolean(bool),
    Int64(i64),
    Double(f64),
    Decimal { unscaled: i128, scale: i32 },
    String(String),
    Binary(Vec<u8>),
    Date(i32),
    TimestampWithTimezone(i64),
    TimestampWithoutTimezone(i64),
}

impl ScalarValue {
    /// Equality used for row classification (ADR-015 decision three):
    /// NaN equals NaN, negative zero equals positive zero.
    pub fn value_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ScalarValue::Boolean(a), ScalarValue::Boolean(b)) => a == b,
            (ScalarValue::Int64(a), ScalarValue::Int64(b)) => a == b,
            (ScalarValue::Double(a), ScalarValue::Double(b)) => double_bits(*a) == double_bits(*b),
            (
                ScalarValue::Decimal {
                    unscaled: a,
                    scale: sa,
                },
                ScalarValue::Decimal {
                    unscaled: b,
                    scale: sb,
                },
            ) => a == b && sa == sb,
            (ScalarValue::String(a), ScalarValue::String(b)) => a == b,
            (ScalarValue::Binary(a), ScalarValue::Binary(b)) => a == b,
            (ScalarValue::Date(a), ScalarValue::Date(b)) => a == b,
            (ScalarValue::TimestampWithTimezone(a), ScalarValue::TimestampWithTimezone(b)) => {
                a == b
            }
            (
                ScalarValue::TimestampWithoutTimezone(a),
                ScalarValue::TimestampWithoutTimezone(b),
            ) => a == b,
            _ => false,
        }
    }

    /// Total order within one logical type, used for the deterministic row
    /// order. NaN sorts after every other double; negative zero equals zero.
    pub fn canonical_cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (ScalarValue::Boolean(a), ScalarValue::Boolean(b)) => a.cmp(b),
            (ScalarValue::Int64(a), ScalarValue::Int64(b)) => a.cmp(b),
            (ScalarValue::Double(a), ScalarValue::Double(b)) => compare_double(*a, *b),
            (
                ScalarValue::Decimal {
                    unscaled: a,
                    scale: sa,
                },
                ScalarValue::Decimal {
                    unscaled: b,
                    scale: sb,
                },
            ) => compare_decimal(*a, *sa, *b, *sb),
            (ScalarValue::String(a), ScalarValue::String(b)) => a.as_bytes().cmp(b.as_bytes()),
            (ScalarValue::Binary(a), ScalarValue::Binary(b)) => a.cmp(b),
            (ScalarValue::Date(a), ScalarValue::Date(b)) => a.cmp(b),
            (ScalarValue::TimestampWithTimezone(a), ScalarValue::TimestampWithTimezone(b)) => {
                a.cmp(b)
            }
            (
                ScalarValue::TimestampWithoutTimezone(a),
                ScalarValue::TimestampWithoutTimezone(b),
            ) => a.cmp(b),
            _ => Ordering::Equal,
        }
    }
}

fn double_bits(value: f64) -> u64 {
    if value.is_nan() {
        0x7ff8_0000_0000_0000
    } else if value == 0.0 {
        0.0f64.to_bits()
    } else {
        value.to_bits()
    }
}

fn compare_double(left: f64, right: f64) -> Ordering {
    match (left.is_nan(), right.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => left
            .partial_cmp(&right)
            .unwrap_or(Ordering::Equal)
            .then_with(|| double_bits(left).cmp(&double_bits(right))),
    }
}

fn compare_decimal(left: i128, left_scale: i32, right: i128, right_scale: i32) -> Ordering {
    let scale = left_scale.max(right_scale);
    match (
        scale_up(left, left_scale, scale),
        scale_up(right, right_scale, scale),
    ) {
        (Some(a), Some(b)) => a.cmp(&b),
        // Values beyond i128 at the common scale fall back to the declared
        // scale and unscaled integer; this keeps the order total.
        _ => left_scale.cmp(&right_scale).then_with(|| left.cmp(&right)),
    }
}

fn scale_up(value: i128, from: i32, to: i32) -> Option<i128> {
    let factor = 10i128.checked_pow(u32::try_from(to - from).ok()?)?;
    value.checked_mul(factor)
}

/// Whether a resource receives whole snapshots or incremental rows (ADR-011).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum WriteMode {
    Replace,
    Append,
}
