//! Record-level diff execution (ADR-013).

use std::collections::HashMap;
use std::path::Path;

use ledger_batch::{record_batch, BatchError, BatchSink, Row};
use ledger_codes::ErrorCode;
use ledger_core::{
    encode_value, normalize_key_columns, schema_delta, schema_hash, union_schema, ChangeType,
    ColumnSchema, DiffCounts, DiffHashHeader, DiffHasher, EncodingError, LogicalType, ScalarValue,
    CHANGE_TYPE_COLUMN,
};

use ledger_query_protocol::{WorkerDiffRequest, WorkerDiffResponse};

#[derive(Debug, Clone)]
pub struct DiffFailure {
    pub code: ErrorCode,
    pub message: String,
}

impl DiffFailure {
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn failure(error: BatchError) -> DiffFailure {
    match error {
        BatchError::Data { code, message } => DiffFailure::new(code, message),
        other => DiffFailure::new(ErrorCode::Internal, other.to_string()),
    }
}

fn encoding_failure(error: EncodingError) -> DiffFailure {
    match error {
        EncodingError::DuplicateKeyColumn(name) => DiffFailure::new(
            ErrorCode::DuplicateKey,
            format!("duplicate key column `{name}`"),
        ),
        EncodingError::DuplicateColumn(name) => DiffFailure::new(
            ErrorCode::ReservedColumn,
            format!("duplicate column `{name}`"),
        ),
        EncodingError::TypeMismatch | EncodingError::ScaleMismatch => {
            DiffFailure::new(ErrorCode::TypeMismatch, "column types do not match")
        }
        other => DiffFailure::new(ErrorCode::Internal, other.to_string()),
    }
}

struct SharedColumn {
    name: String,
    left: usize,
    right: usize,
    logical_type: LogicalType,
}

/// Executes one diff and writes the result Parquet file.
pub fn run(request: WorkerDiffRequest) -> Result<WorkerDiffResponse, DiffFailure> {
    let left_path = Path::new(&request.left_path);
    let right_path = Path::new(&request.right_path);

    let left = ledger_table::read_strict(left_path).map_err(failure)?;
    let right = ledger_table::read_strict(right_path).map_err(failure)?;
    let (left_columns, left_rows) = (left.columns, left.rows);
    let (right_columns, right_rows) = (right.columns, right.rows);

    for column in left_columns.iter().chain(right_columns.iter()) {
        if column.name == CHANGE_TYPE_COLUMN {
            return Err(DiffFailure::new(
                ErrorCode::ReservedColumn,
                "input already contains the reserved _change_type column",
            ));
        }
    }

    let keys = normalize_key_columns(&request.key_columns).map_err(encoding_failure)?;
    validate_key_columns(&keys, &left_columns, &right_columns)?;
    let keyed = !keys.is_empty();
    let union = union_schema(&left_columns, &right_columns).map_err(encoding_failure)?;
    let delta = schema_delta(&left_columns, &right_columns).map_err(encoding_failure)?;
    let shared = shared_columns(&left_columns, &right_columns, &keys);

    let mut output: Vec<(ChangeType, Row)> = Vec::new();
    let mut counts = DiffCounts::default();

    if keyed {
        let left_key_indices = key_indices(&keys, &left_columns);
        let right_key_indices = key_indices(&keys, &right_columns);
        let left_types = types_at(&left_columns, &left_key_indices);
        let right_types = types_at(&right_columns, &right_key_indices);

        validate_key_values(&left_rows, &left_key_indices)?;
        validate_key_values(&right_rows, &right_key_indices)?;

        let mut right_map: HashMap<Vec<u8>, usize> = HashMap::new();
        for (index, row) in right_rows.iter().enumerate() {
            let key = encode_key(row, &right_key_indices, &right_types)?;
            if right_map.insert(key, index).is_some() {
                return Err(DiffFailure::new(
                    ErrorCode::DuplicateKey,
                    "key is not unique on the right side",
                ));
            }
        }

        let mut matched_right = vec![false; right_rows.len()];
        let mut left_seen: HashMap<Vec<u8>, ()> = HashMap::new();
        for row in &left_rows {
            let key = encode_key(row, &left_key_indices, &left_types)?;
            if left_seen.insert(key.clone(), ()).is_some() {
                return Err(DiffFailure::new(
                    ErrorCode::DuplicateKey,
                    "key is not unique on the left side",
                ));
            }
            match right_map.get(&key) {
                None => {
                    counts.removed += 1;
                    output.push((ChangeType::Removed, map_row(&left_columns, row, &union)));
                }
                Some(right_index) => {
                    matched_right[*right_index] = true;
                    let right_row = &right_rows[*right_index];
                    let changed = shared.iter().any(|column| {
                        if keys.contains(&column.name) {
                            return false;
                        }
                        !values_equal(
                            &left_columns[column.left],
                            &row[column.left],
                            &right_columns[column.right],
                            &right_row[column.right],
                        )
                    });
                    if changed {
                        counts.changed += 1;
                        output.push((
                            ChangeType::ChangedBefore,
                            map_row(&left_columns, row, &union),
                        ));
                        output.push((
                            ChangeType::ChangedAfter,
                            map_row(&right_columns, right_row, &union),
                        ));
                    } else {
                        counts.unchanged += 1;
                    }
                }
            }
        }

        for (index, row) in right_rows.iter().enumerate() {
            if !matched_right[index] {
                counts.added += 1;
                output.push((ChangeType::Added, map_row(&right_columns, row, &union)));
            }
        }
    } else {
        let mut left_buckets: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
        for (index, row) in left_rows.iter().enumerate() {
            let key = encode_set_key(row, &shared, true)?;
            left_buckets.entry(key).or_default().push(index);
        }
        let mut remaining = vec![true; left_rows.len()];
        for row in &right_rows {
            let key = encode_set_key(row, &shared, false)?;
            let matched = left_buckets.get_mut(&key).and_then(|bucket| bucket.pop());
            match matched {
                Some(index) => remaining[index] = false,
                None => {
                    counts.added += 1;
                    output.push((ChangeType::Added, map_row(&right_columns, row, &union)));
                }
            }
        }
        for (index, row) in left_rows.iter().enumerate() {
            if remaining[index] {
                counts.removed += 1;
                output.push((ChangeType::Removed, map_row(&left_columns, row, &union)));
            }
        }
    }

    let order_indices = if keyed {
        keys.iter()
            .map(|key| {
                union
                    .iter()
                    .position(|column| &column.name == key)
                    .expect("validated key column")
            })
            .collect::<Vec<usize>>()
    } else {
        (0..union.len()).collect::<Vec<usize>>()
    };
    output.sort_by(|left, right| {
        compare_rows(&left.1, &right.1, &order_indices)
            .then_with(|| left.0.order().cmp(&right.0.order()))
    });

    let mut result_columns = Vec::with_capacity(union.len() + 1);
    result_columns.push(ColumnSchema {
        name: CHANGE_TYPE_COLUMN.to_string(),
        logical_type: LogicalType::String,
        nullable: false,
    });
    result_columns.extend(union.iter().cloned());

    let result_rows: Vec<Row> = output
        .iter()
        .map(|(change, row)| {
            let mut values = Vec::with_capacity(result_columns.len());
            values.push(Some(ScalarValue::String(change.label().to_string())));
            values.extend(row.iter().cloned());
            values
        })
        .collect();

    let batch = record_batch(&result_columns, &result_rows).map_err(failure)?;
    let result_path = Path::new(&request.result_path);
    let mut sink = BatchSink::create(result_path, &result_columns).map_err(failure)?;
    sink.write(&batch).map_err(failure)?;
    let summary = sink.finish().map_err(failure)?;

    let left_hash = schema_hash(&left_columns).map_err(encoding_failure)?;
    let right_hash = schema_hash(&right_columns).map_err(encoding_failure)?;
    let mut hasher = DiffHasher::new(&DiffHashHeader {
        key_columns: &keys,
        left_schema_hash: &left_hash,
        right_schema_hash: &right_hash,
        union_schema: &union,
        schema_delta: &delta,
        counts,
    })
    .map_err(encoding_failure)?;

    let union_types: Vec<LogicalType> = union
        .iter()
        .map(|column| column.logical_type.clone())
        .collect();
    for (change, row) in &output {
        let values: Vec<Option<&ScalarValue>> = row.iter().map(|value| value.as_ref()).collect();
        hasher
            .push_row(*change, &union_types, &values)
            .map_err(encoding_failure)?;
    }

    Ok(WorkerDiffResponse {
        key_columns: keys,
        schema_delta: delta,
        counts,
        logical_hash: hasher.finish(),
        result_hash: summary.sha256,
    })
}

fn validate_key_columns(
    keys: &[String],
    left: &[ColumnSchema],
    right: &[ColumnSchema],
) -> Result<(), DiffFailure> {
    for key in keys {
        let left_column = left
            .iter()
            .find(|column| &column.name == key)
            .ok_or_else(|| {
                DiffFailure::new(
                    ErrorCode::MissingKeyColumn,
                    format!("key column `{key}` is missing on the left"),
                )
            })?;
        let right_column = right
            .iter()
            .find(|column| &column.name == key)
            .ok_or_else(|| {
                DiffFailure::new(
                    ErrorCode::MissingKeyColumn,
                    format!("key column `{key}` is missing on the right"),
                )
            })?;
        if left_column.logical_type != right_column.logical_type {
            return Err(DiffFailure::new(
                ErrorCode::TypeMismatch,
                format!("key column `{key}` has different types"),
            ));
        }
    }
    Ok(())
}

fn shared_columns(
    left: &[ColumnSchema],
    right: &[ColumnSchema],
    keys: &[String],
) -> Vec<SharedColumn> {
    let mut shared = Vec::new();
    for left_column in left {
        if let Some((right_index, right_column)) = right
            .iter()
            .enumerate()
            .find(|(_, column)| column.name == left_column.name)
        {
            if keys.contains(&left_column.name) {
                continue;
            }
            shared.push(SharedColumn {
                name: left_column.name.clone(),
                left: left
                    .iter()
                    .position(|column| column.name == left_column.name)
                    .expect("left column"),
                right: right_index,
                logical_type: right_column.logical_type.clone(),
            });
        }
    }
    shared
}

fn key_indices(keys: &[String], columns: &[ColumnSchema]) -> Vec<usize> {
    keys.iter()
        .map(|key| {
            columns
                .iter()
                .position(|column| &column.name == key)
                .expect("validated key column")
        })
        .collect()
}

fn types_at(columns: &[ColumnSchema], indices: &[usize]) -> Vec<LogicalType> {
    indices
        .iter()
        .map(|index| columns[*index].logical_type.clone())
        .collect()
}

fn validate_key_values(rows: &[Row], indices: &[usize]) -> Result<(), DiffFailure> {
    for row in rows {
        if indices.iter().any(|index| row[*index].is_none()) {
            return Err(DiffFailure::new(
                ErrorCode::NullKey,
                "key column contains NULL",
            ));
        }
    }
    Ok(())
}

fn encode_key(row: &Row, indices: &[usize], types: &[LogicalType]) -> Result<Vec<u8>, DiffFailure> {
    let mut bytes = Vec::new();
    for (index, logical_type) in indices.iter().zip(types) {
        bytes.extend_from_slice(
            &encode_value(logical_type, row[*index].as_ref()).map_err(encoding_failure)?,
        );
    }
    Ok(bytes)
}

fn encode_set_key(
    row: &Row,
    shared: &[SharedColumn],
    left_side: bool,
) -> Result<Vec<u8>, DiffFailure> {
    let mut bytes = Vec::new();
    for column in shared {
        let index = if left_side { column.left } else { column.right };
        bytes.extend_from_slice(
            &encode_value(&column.logical_type, row[index].as_ref()).map_err(encoding_failure)?,
        );
    }
    Ok(bytes)
}

fn values_equal(
    left_column: &ColumnSchema,
    left: &Option<ScalarValue>,
    right_column: &ColumnSchema,
    right: &Option<ScalarValue>,
) -> bool {
    if left_column.logical_type != right_column.logical_type {
        return false;
    }
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => left.value_eq(right),
        _ => false,
    }
}

fn map_row(source: &[ColumnSchema], row: &Row, union: &[ColumnSchema]) -> Row {
    union
        .iter()
        .map(|target| {
            source
                .iter()
                .position(|column| column.name == target.name)
                .and_then(|index| row[index].clone())
        })
        .collect()
}

fn compare_rows(left: &Row, right: &Row, indices: &[usize]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    for index in indices {
        let ordering = match (&left[*index], &right[*index]) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(left), Some(right)) => left.canonical_cmp(right),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    use ledger_batch::{read_table, BatchSink};
    use tempfile::TempDir;

    fn columns() -> Vec<ColumnSchema> {
        vec![
            ColumnSchema {
                name: String::from("id"),
                logical_type: LogicalType::Int64,
                nullable: false,
            },
            ColumnSchema {
                name: String::from("name"),
                logical_type: LogicalType::String,
                nullable: true,
            },
        ]
    }

    fn write(path: &Path, columns: &[ColumnSchema], rows: Vec<Row>) {
        let batch = record_batch(columns, &rows).expect("batch");
        let mut sink = BatchSink::create(path, columns).expect("sink");
        sink.write(&batch).expect("write");
        sink.finish().expect("finish");
    }

    fn request(directory: &TempDir, keys: &[&str]) -> WorkerDiffRequest {
        WorkerDiffRequest {
            left_path: directory.path().join("left.parquet").display().to_string(),
            right_path: directory.path().join("right.parquet").display().to_string(),
            key_columns: keys.iter().map(|key| key.to_string()).collect(),
            result_path: directory
                .path()
                .join("result.parquet")
                .display()
                .to_string(),
        }
    }

    #[test]
    fn diffs_delimited_text_files() {
        let directory = tempfile::tempdir().expect("temp");
        let left = directory.path().join("left.csv");
        let right = directory.path().join("right.csv");
        std::fs::write(&left, "region,total\nEast,1650\nNorth,1200\n").expect("left");
        std::fs::write(&right, "region,total\nEast,1700\nWest,900\n").expect("right");

        let response = run(WorkerDiffRequest {
            left_path: left.display().to_string(),
            right_path: right.display().to_string(),
            key_columns: vec![String::from("region")],
            result_path: directory
                .path()
                .join("result.parquet")
                .display()
                .to_string(),
        })
        .expect("diff");

        assert_eq!(response.counts.added, 1);
        assert_eq!(response.counts.removed, 1);
        assert_eq!(response.counts.changed, 1);
    }

    fn result_rows(path: &Path) -> Vec<(String, i64, Option<String>)> {
        let (_, rows) = read_table(path).expect("read");
        rows.iter()
            .map(|row| {
                let change = match &row[0] {
                    Some(ScalarValue::String(value)) => value.clone(),
                    _ => panic!("change type"),
                };
                let id = match &row[1] {
                    Some(ScalarValue::Int64(value)) => *value,
                    _ => panic!("id"),
                };
                let name = match &row[2] {
                    Some(ScalarValue::String(value)) => Some(value.clone()),
                    _ => None,
                };
                (change, id, name)
            })
            .collect()
    }

    #[test]
    fn keyed_diff_classifies_rows_and_orders_them() {
        let directory = tempfile::tempdir().expect("temp");
        let columns = columns();
        write(
            &directory.path().join("left.parquet"),
            &columns,
            vec![
                vec![
                    Some(ScalarValue::Int64(1)),
                    Some(ScalarValue::String(String::from("a"))),
                ],
                vec![
                    Some(ScalarValue::Int64(2)),
                    Some(ScalarValue::String(String::from("b"))),
                ],
                vec![
                    Some(ScalarValue::Int64(3)),
                    Some(ScalarValue::String(String::from("c"))),
                ],
            ],
        );
        write(
            &directory.path().join("right.parquet"),
            &columns,
            vec![
                vec![
                    Some(ScalarValue::Int64(2)),
                    Some(ScalarValue::String(String::from("b"))),
                ],
                vec![
                    Some(ScalarValue::Int64(3)),
                    Some(ScalarValue::String(String::from("z"))),
                ],
                vec![
                    Some(ScalarValue::Int64(4)),
                    Some(ScalarValue::String(String::from("d"))),
                ],
            ],
        );

        let response = run(request(&directory, &["id"])).expect("diff");
        assert_eq!(
            response.counts,
            DiffCounts {
                added: 1,
                removed: 1,
                changed: 1,
                unchanged: 1,
            }
        );
        assert_eq!(response.key_columns, vec![String::from("id")]);

        let rows = result_rows(&directory.path().join("result.parquet"));
        assert_eq!(
            rows,
            vec![
                (String::from("removed"), 1, Some(String::from("a"))),
                (String::from("changed_before"), 3, Some(String::from("c"))),
                (String::from("changed_after"), 3, Some(String::from("z"))),
                (String::from("added"), 4, Some(String::from("d"))),
            ]
        );
    }

    #[test]
    fn logical_hash_is_stable_across_input_layouts() {
        let first = tempfile::tempdir().expect("temp");
        let second = tempfile::tempdir().expect("temp");
        let columns = columns();
        let left_rows = vec![
            vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String(String::from("a"))),
            ],
            vec![
                Some(ScalarValue::Int64(2)),
                Some(ScalarValue::String(String::from("b"))),
            ],
        ];
        write(
            &first.path().join("left.parquet"),
            &columns,
            left_rows.clone(),
        );
        write(
            &second.path().join("left.parquet"),
            &columns,
            left_rows.into_iter().rev().collect(),
        );
        let right_rows = vec![vec![
            Some(ScalarValue::Int64(2)),
            Some(ScalarValue::String(String::from("b"))),
        ]];

        let first_right = first.path().join("right.parquet");
        write(&first_right, &columns, right_rows.clone());
        let second_right = second.path().join("right.parquet");
        write(&second_right, &columns, right_rows);

        let first_response = run(request(&first, &["id"])).expect("diff");
        let second_response = run(request(&second, &["id"])).expect("diff");
        assert_eq!(first_response.logical_hash, second_response.logical_hash);
    }

    #[test]
    fn set_comparison_reports_added_and_removed_only() {
        let directory = tempfile::tempdir().expect("temp");
        let columns = columns();
        write(
            &directory.path().join("left.parquet"),
            &columns,
            vec![
                vec![
                    Some(ScalarValue::Int64(1)),
                    Some(ScalarValue::String(String::from("a"))),
                ],
                vec![
                    Some(ScalarValue::Int64(2)),
                    Some(ScalarValue::String(String::from("b"))),
                ],
            ],
        );
        write(
            &directory.path().join("right.parquet"),
            &columns,
            vec![
                vec![
                    Some(ScalarValue::Int64(2)),
                    Some(ScalarValue::String(String::from("b"))),
                ],
                vec![
                    Some(ScalarValue::Int64(3)),
                    Some(ScalarValue::String(String::from("c"))),
                ],
            ],
        );

        let response = run(request(&directory, &[])).expect("diff");
        assert_eq!(
            response.counts,
            DiffCounts {
                added: 1,
                removed: 1,
                changed: 0,
                unchanged: 0,
            }
        );
    }

    #[test]
    fn schema_drift_is_reported_and_does_not_change_classification() {
        let directory = tempfile::tempdir().expect("temp");
        let left = columns();
        let mut right = columns();
        right.push(ColumnSchema {
            name: String::from("extra"),
            logical_type: LogicalType::Boolean,
            nullable: true,
        });
        write(
            &directory.path().join("left.parquet"),
            &left,
            vec![vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String(String::from("a"))),
            ]],
        );
        write(
            &directory.path().join("right.parquet"),
            &right,
            vec![vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String(String::from("a"))),
                Some(ScalarValue::Boolean(true)),
            ]],
        );

        let response = run(request(&directory, &["id"])).expect("diff");
        assert_eq!(
            response.counts,
            DiffCounts {
                added: 0,
                removed: 0,
                changed: 0,
                unchanged: 1,
            }
        );
        assert!(response.schema_delta.left_only.is_empty());
        assert_eq!(response.schema_delta.right_only.len(), 1);
        assert_eq!(response.schema_delta.right_only[0].name, "extra");
    }

    #[test]
    fn invalid_keys_are_rejected_with_contract_codes() {
        let directory = tempfile::tempdir().expect("temp");
        let columns = columns();
        write(
            &directory.path().join("left.parquet"),
            &columns,
            vec![
                vec![Some(ScalarValue::Int64(1)), None],
                vec![Some(ScalarValue::Int64(1)), None],
            ],
        );
        write(
            &directory.path().join("right.parquet"),
            &columns,
            vec![vec![Some(ScalarValue::Int64(1)), None]],
        );
        let error = run(request(&directory, &["id"])).expect_err("duplicate");
        assert_eq!(error.code, ErrorCode::DuplicateKey);

        let null = tempfile::tempdir().expect("temp");
        write(
            &null.path().join("left.parquet"),
            &columns,
            vec![vec![Some(ScalarValue::Int64(1)), None]],
        );
        write(
            &null.path().join("right.parquet"),
            &columns,
            vec![vec![Some(ScalarValue::Int64(1)), None]],
        );
        let error = run(request(&null, &["name"])).expect_err("null key");
        assert_eq!(error.code, ErrorCode::NullKey);
    }

    #[test]
    fn reserved_column_is_rejected() {
        let directory = tempfile::tempdir().expect("temp");
        let mut columns = columns();
        columns[1].name = CHANGE_TYPE_COLUMN.to_string();
        write(
            &directory.path().join("left.parquet"),
            &columns,
            vec![vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String(String::from("added"))),
            ]],
        );
        write(
            &directory.path().join("right.parquet"),
            &columns,
            vec![vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String(String::from("added"))),
            ]],
        );
        let error = run(request(&directory, &["id"])).expect_err("reserved");
        assert_eq!(error.code, ErrorCode::ReservedColumn);
    }
}
