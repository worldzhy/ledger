//! Unit tests for the PostgreSQL type/quoting helpers.

use ledger_types::LogicalType;

use super::encode::{column_type, quote, split_resource};

#[test]
fn unconstrained_numeric_stays_outside_the_type_set() {
    assert_eq!(column_type("numeric", -1), None);
    assert_eq!(
        column_type("numeric", 4 + (10 << 16) + 2),
        Some(LogicalType::Decimal {
            precision: 10,
            scale: 2
        })
    );
}

#[test]
fn unsupported_physical_types_are_rejected() {
    for name in ["jsonb", "uuid", "int4[]", "interval", "point"] {
        assert_eq!(column_type(name, -1), None, "{name}");
    }
}

#[test]
fn wide_and_floating_integers_are_normalized() {
    assert_eq!(column_type("int2", -1), Some(LogicalType::Int64));
    assert_eq!(column_type("float4", -1), Some(LogicalType::Double));
    for name in ["timestamp", "timestamptz", "date", "bytea", "text"] {
        assert!(column_type(name, -1).is_some(), "{name}");
    }
}

#[test]
fn identifiers_are_quoted_and_dots_split_the_resource() {
    assert_eq!(quote("orders"), "\"orders\"");
    assert_eq!(quote("we\"ird"), "\"we\"\"ird\"");
    assert_eq!(
        split_resource("public.orders").expect("pair"),
        ("public", "orders")
    );
    assert!(split_resource("orders").is_err());
}
