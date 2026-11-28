//! Profiling primitives over a read table (ADR-018 decision four).
//!
//! Row count, per-column distinct values and email/phone/date validity are
//! computed here so every plane reports the same numbers. Sensitive-column
//! detection is a policy concern and stays with the context assembler.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use ledger_core::ColumnSchema;
use ledger_parquet_io::Row;

use crate::scalar::cell_text;

/// Limits that shape one profile.
#[derive(Debug, Clone, Copy)]
pub struct ProfileOptions {
    /// Distinct values tracked per column before the count is reported as `≥`.
    pub max_distinct: usize,
}

impl Default for ProfileOptions {
    fn default() -> Self {
        Self {
            max_distinct: 2_000,
        }
    }
}

/// Statistics of one column.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnProfile {
    /// Empty (or whitespace-only) cells.
    pub nulls: u64,
    /// Approximate distinct non-empty values.
    pub distinct: u64,
    /// The distinct count stopped tracking at `max_distinct`.
    pub distinct_capped: bool,
    pub email_hits: u64,
    pub phone_hits: u64,
    pub date_hits: u64,
}

/// Statistics of one table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableProfile {
    pub rows: u64,
    pub columns: Vec<ColumnProfile>,
}

/// Profiles every row of a read table.
pub fn profile(columns: &[ColumnSchema], rows: &[Row], options: ProfileOptions) -> TableProfile {
    let width = columns.len();
    let mut stats = vec![ColumnProfile::default(); width];
    let mut distinct: Vec<HashSet<u64>> = vec![HashSet::new(); width];
    let mut total = 0u64;

    for row in rows {
        total += 1;
        for index in 0..width {
            let text = row.get(index).map(cell_text).unwrap_or_default();
            let text = text.trim();
            if text.is_empty() {
                stats[index].nulls += 1;
                continue;
            }
            if is_email(text) {
                stats[index].email_hits += 1;
            }
            if is_cn_mobile(text) {
                stats[index].phone_hits += 1;
            }
            if is_date(text) {
                stats[index].date_hits += 1;
            }
            if distinct[index].len() < options.max_distinct {
                let mut hasher = DefaultHasher::new();
                text.hash(&mut hasher);
                distinct[index].insert(hasher.finish());
            } else {
                stats[index].distinct_capped = true;
            }
        }
    }

    for (index, seen) in distinct.iter().enumerate() {
        stats[index].distinct = seen.len() as u64;
    }
    TableProfile {
        rows: total,
        columns: stats,
    }
}

pub fn is_email(value: &str) -> bool {
    let value = value.trim();
    if value.len() > 254 || value.chars().any(char::is_whitespace) {
        return false;
    }
    match value.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
        }
        None => false,
    }
}

pub fn is_cn_mobile(value: &str) -> bool {
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    let local = digits.strip_prefix("86").unwrap_or(&digits);
    local.len() == 11 && local.starts_with('1') && matches!(local.as_bytes()[1], b'3'..=b'9')
}

pub fn is_date(value: &str) -> bool {
    let value = value.trim();
    let mut parts = value.split(['-', '/']);
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if year.len() != 4 || month.len() > 2 || day.len() > 2 {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        year.parse::<u32>(),
        month.parse::<u32>(),
        day.parse::<u32>(),
    ) else {
        return false;
    };
    (1900..=2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_core::{LogicalType, ScalarValue};

    fn text(value: &str) -> Option<ScalarValue> {
        Some(ScalarValue::String(value.to_string()))
    }

    #[test]
    fn profile_counts_nulls_distinct_and_formats() {
        let columns = vec![
            ColumnSchema {
                name: String::from("id"),
                logical_type: LogicalType::String,
                nullable: true,
            },
            ColumnSchema {
                name: String::from("email"),
                logical_type: LogicalType::String,
                nullable: true,
            },
        ];
        let rows = vec![
            vec![text("1"), text("a@example.com")],
            vec![text("1"), text("not-an-email")],
            vec![text("2"), None],
        ];
        let profile = profile(&columns, &rows, ProfileOptions::default());
        assert_eq!(profile.rows, 3);
        assert_eq!(profile.columns[0].distinct, 2);
        assert_eq!(profile.columns[1].nulls, 1);
        assert_eq!(profile.columns[1].email_hits, 1);
    }

    #[test]
    fn distinct_counts_stop_at_the_cap() {
        let columns = vec![ColumnSchema {
            name: String::from("id"),
            logical_type: LogicalType::String,
            nullable: true,
        }];
        let rows: Vec<Row> = (0..5).map(|index| vec![text(&index.to_string())]).collect();
        let profile = profile(&columns, &rows, ProfileOptions { max_distinct: 2 });
        assert_eq!(profile.columns[0].distinct, 2);
        assert!(profile.columns[0].distinct_capped);
    }

    #[test]
    fn validators_reject_near_misses() {
        assert!(is_email("a@example.com"));
        assert!(!is_email("a@localhost"));
        assert!(is_cn_mobile("13800000000"));
        assert!(is_cn_mobile("+86 138 0000 0000"));
        assert!(!is_cn_mobile("12800000000"));
        assert!(is_date("2024-01-31"));
        assert!(is_date("2024/1/5"));
        assert!(!is_date("2024-13-01"));
    }
}
