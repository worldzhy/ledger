//! SQLite type-affinity mapping tests (ADR-015).

use ledger_types::LogicalType;

use super::encode::column_type;

#[test]
fn maps_explicit_affinities() {
    assert_eq!(column_type("INTEGER"), Some(LogicalType::Int64));
    assert_eq!(column_type("BIGINT"), Some(LogicalType::Int64));
    assert_eq!(column_type("VARCHAR(20)"), Some(LogicalType::String));
    assert_eq!(column_type("TEXT"), Some(LogicalType::String));
    assert_eq!(column_type("BLOB"), Some(LogicalType::Binary));
    assert_eq!(column_type("REAL"), Some(LogicalType::Double));
    assert_eq!(column_type("DOUBLE PRECISION"), Some(LogicalType::Double));
    assert_eq!(column_type("BOOLEAN"), Some(LogicalType::Boolean));
}

#[test]
fn leaves_ambiguous_declarations_unsupported() {
    assert_eq!(column_type(""), None);
    assert_eq!(column_type("NUMERIC"), None);
    assert_eq!(column_type("DECIMAL(10, 2)"), None);
    assert_eq!(column_type("DATE"), None);
    assert_eq!(column_type("DATETIME"), None);
    assert_eq!(column_type("JSON"), None);
}
