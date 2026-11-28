use super::*;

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

fn batch(ids: Vec<i64>, names: Vec<Option<&str>>) -> RecordBatch {
    let schema = Arc::new(arrow_schema(&columns()).expect("schema"));
    RecordBatch::try_new(
        schema,
        vec![
            Arc::new(Int64Array::from(ids)),
            Arc::new(StringArray::from(names)),
        ],
    )
    .expect("batch")
}

fn write_rows(path: &Path, rows: Vec<RecordBatch>) {
    let mut sink = BatchSink::create(path, &columns()).expect("sink");
    for batch in rows {
        sink.write(&batch).expect("write");
    }
    sink.finish().expect("finish");
}

#[test]
fn sink_round_trips_and_hashes_independently_of_physical_order() {
    let directory = tempfile::tempdir().expect("temp");
    let first = directory.path().join("first.parquet");
    let second = directory.path().join("second.parquet");
    write_rows(
        &first,
        vec![
            batch(vec![1, 2], vec![Some("a"), Some("b")]),
            batch(vec![3], vec![Some("c")]),
        ],
    );
    write_rows(
        &second,
        vec![
            batch(vec![3, 1], vec![Some("c"), Some("a")]),
            batch(vec![2], vec![Some("b")]),
        ],
    );

    let (read_columns, rows) = read_table(&first).expect("read");
    assert_eq!(read_columns.len(), 2);
    assert_eq!(rows.len(), 3);

    let hash_first = compute_content_hash(&first, &columns(), &[String::from("id")]).expect("hash");
    let hash_second =
        compute_content_hash(&second, &columns(), &[String::from("id")]).expect("hash");
    assert_eq!(hash_first, hash_second);
}

#[test]
fn limited_reads_report_truncation() {
    let directory = tempfile::tempdir().expect("temp");
    let path = directory.path().join("limited.parquet");
    write_rows(
        &path,
        vec![
            batch(vec![1, 2], vec![Some("a"), Some("b")]),
            batch(vec![3], vec![Some("c")]),
        ],
    );

    let (columns, rows, truncated) = read_table_limit(&path, 2).expect("truncated");
    assert_eq!(columns.len(), 2);
    assert_eq!(rows.len(), 2);
    assert!(truncated);

    let (_, rows, truncated) = read_table_limit(&path, 3).expect("exact");
    assert_eq!(rows.len(), 3);
    assert!(!truncated);

    let (_, rows, truncated) = read_table_limit(&path, 10).expect("all");
    assert_eq!(rows.len(), 3);
    assert!(!truncated);
}

#[test]
fn a_row_cap_rejects_the_batch_that_would_exceed_it() {
    let directory = tempfile::tempdir().expect("temp");
    let path = directory.path().join("capped.parquet");
    let mut sink = BatchSink::create_with_max_rows(&path, &columns(), Some(2)).expect("sink");
    sink.write(&batch(vec![1], vec![Some("a")]))
        .expect("within the cap");
    let error = sink
        .write(&batch(vec![2, 3], vec![Some("b"), Some("c")]))
        .expect_err("above the cap");
    assert_eq!(error.code(), ErrorCode::TooLarge);

    let summary = sink.finish().expect("finish");
    assert_eq!(summary.row_count, 1);
    let (_, rows) = read_table(&path).expect("read");
    assert_eq!(rows.len(), 1);
}

#[test]
fn non_canonical_arrow_types_are_rejected() {
    let schema = Schema::new(vec![Field::new("id", DataType::Int32, false)]);
    let error = columns_from_arrow(&schema).expect_err("rejected");
    assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
}

#[test]
fn nested_types_are_unsupported() {
    let schema = Schema::new(vec![Field::new(
        "items",
        DataType::List(Arc::new(Field::new("item", DataType::Int64, true))),
        true,
    )]);
    let error = columns_from_arrow(&schema).expect_err("rejected");
    assert_eq!(error.code(), ErrorCode::UnsupportedType);
}

#[test]
fn null_and_duplicate_keys_are_rejected() {
    let directory = tempfile::tempdir().expect("temp");
    let path = directory.path().join("keys.parquet");
    write_rows(&path, vec![batch(vec![1, 1], vec![Some("a"), Some("b")])]);
    let error =
        compute_content_hash(&path, &columns(), &[String::from("id")]).expect_err("duplicate");
    assert_eq!(error.code(), ErrorCode::DuplicateKey);

    let null_path = directory.path().join("null.parquet");
    write_rows(&null_path, vec![batch(vec![1, 2], vec![Some("a"), None])]);
    let error =
        compute_content_hash(&null_path, &columns(), &[String::from("name")]).expect_err("null");
    assert_eq!(error.code(), ErrorCode::NullKey);
}

#[test]
fn keyless_hash_sorts_every_column() {
    let directory = tempfile::tempdir().expect("temp");
    let path = directory.path().join("keyless.parquet");
    write_rows(&path, vec![batch(vec![2, 1], vec![Some("b"), Some("a")])]);
    let hash = compute_content_hash(&path, &columns(), &[]).expect("hash");
    assert_eq!(hash.len(), 64);
}

#[test]
fn hashing_rows_matches_hashing_the_same_file() {
    let directory = tempfile::tempdir().expect("temp");
    let path = directory.path().join("rows.parquet");
    write_rows(&path, vec![batch(vec![2, 1], vec![Some("b"), Some("a")])]);
    let (_, rows) = read_table(&path).expect("read");
    let from_rows = content_hash_rows(&columns(), &[String::from("id")], &rows).expect("rows hash");
    let from_file =
        compute_content_hash(&path, &columns(), &[String::from("id")]).expect("file hash");
    assert_eq!(from_rows, from_file);
}
