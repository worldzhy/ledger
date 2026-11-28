//! Snowflake type-mapping and decimal-parsing tests.

use serde_json::json;

use ledger_types::{LogicalType, ScalarValue};

use super::encode::{column_type, decimal_from_text, hex, split_resource, text};

#[test]
fn information_schema_types_follow_the_lenient_mapping() {
    assert_eq!(
        column_type("NUMBER", Some(18), Some(0)),
        Some(LogicalType::Int64)
    );
    assert_eq!(
        column_type("NUMBER", Some(38), Some(0)),
        Some(LogicalType::Decimal {
            precision: 38,
            scale: 0
        })
    );
    assert_eq!(
        column_type("NUMBER", Some(10), Some(2)),
        Some(LogicalType::Decimal {
            precision: 10,
            scale: 2
        })
    );
    assert_eq!(column_type("REAL", None, None), Some(LogicalType::Double));
    assert_eq!(
        column_type("TIMESTAMP_NTZ", None, Some(9)),
        Some(LogicalType::TimestampWithoutTimezone)
    );
    assert_eq!(
        column_type("TIMESTAMP_TZ", None, Some(9)),
        Some(LogicalType::TimestampWithTimezone)
    );
    assert_eq!(column_type("TIME", None, None), Some(LogicalType::String));
    assert_eq!(
        column_type("VARIANT", None, None),
        Some(LogicalType::String)
    );
    assert_eq!(column_type("BINARY", None, None), Some(LogicalType::Binary));
    assert_eq!(column_type("GEOGRAPHY", None, None), None);
    assert_eq!(column_type("VECTOR", None, None), None);
    assert_eq!(column_type("NUMBER", None, None), None);
}

#[test]
fn decimals_are_scaled_and_checked_against_the_declaration() {
    assert!(matches!(
        decimal_from_text("12.34", 10, 2).expect("decimal"),
        ScalarValue::Decimal {
            unscaled: 1234,
            scale: 2
        }
    ));
    assert!(matches!(
        decimal_from_text("-0.5", 10, 2).expect("decimal"),
        ScalarValue::Decimal {
            unscaled: -50,
            scale: 2
        }
    ));
    assert!(matches!(
        decimal_from_text("7", 10, 0).expect("decimal"),
        ScalarValue::Decimal {
            unscaled: 7,
            scale: 0
        }
    ));
    assert!(decimal_from_text("1.234", 10, 2).is_err());
    assert!(decimal_from_text("12345678901", 10, 0).is_err());
    assert!(decimal_from_text("abc", 10, 2).is_err());
}

#[test]
fn hex_and_scalar_text_are_parsed() {
    assert_eq!(hex("00ff"), Some(vec![0, 255]));
    assert_eq!(hex("0f0"), None);
    assert_eq!(hex("zz"), None);
    assert_eq!(text(&json!(true)), Some(String::from("true")));
    assert_eq!(text(&json!(null)), None);
    assert_eq!(text(&json!(12)), Some(String::from("12")));
}

#[test]
fn resources_need_three_parts() {
    assert_eq!(
        split_resource("DB.SCHEMA.TABLE").expect("parts"),
        ("DB", "SCHEMA", "TABLE")
    );
    assert!(split_resource("SCHEMA.TABLE").is_err());
    assert!(split_resource("DB..TABLE").is_err());
}
