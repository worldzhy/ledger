//! Profiling primitives over a read table (ADR-018 decision four, ADR-024
//! decision nine).
//!
//! Row count, per-column distinct values and email/phone/date validity are
//! computed here so every plane reports the same numbers. Sensitive-column
//! detection itself lives with the context assembler
//! (`context::sensitive_format`); this module only counts hits.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use ledger_parquet_io::Row;
use ledger_types::{cell_text, ColumnSchema};

use super::sensitive_format::{is_cn_mobile, is_date, is_email};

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

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{LogicalType, ScalarValue};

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
}
