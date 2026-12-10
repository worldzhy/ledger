use super::*;
use ledger_parquet_io::{read_schema, read_table, Row};
use ledger_types::ScalarValue;
use tempfile::TempDir;

fn column(name: &str, logical_type: LogicalType) -> ColumnSchema {
    ColumnSchema {
        name: name.to_string(),
        logical_type,
        nullable: true,
    }
}

fn write_parquet(path: &Path, columns: &[ColumnSchema], rows: Vec<Row>) {
    let batch = record_batch(columns, &rows).expect("batch");
    let mut sink = BatchSink::create(path, columns).expect("sink");
    sink.write(&batch).expect("write");
    sink.finish().expect("finish");
}

fn input(alias: &str, path: &Path) -> WorkerQueryInput {
    WorkerQueryInput {
        alias: alias.to_string(),
        path: path.display().to_string(),
    }
}

fn request(
    directory: &Path,
    sql: &str,
    inputs: Vec<WorkerQueryInput>,
    max_rows: u64,
) -> WorkerQueryRequest {
    WorkerQueryRequest {
        sql: sql.to_string(),
        inputs,
        result_path: directory.join("result.parquet").display().to_string(),
        max_rows,
    }
}

fn assert_row(actual: &Row, expected: Row) {
    assert_eq!(actual.len(), expected.len());
    for (actual, expected) in actual.iter().zip(expected.iter()) {
        match (actual, expected) {
            (None, None) => {}
            (Some(actual), Some(expected)) => assert!(actual.value_eq(expected)),
            _ => panic!("row value mismatch: {actual:?} != {expected:?}"),
        }
    }
}

fn assert_no_staging(directory: &Path) {
    let leftovers = fs::read_dir(directory)
        .expect("read directory")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.starts_with(".ledger-query-") && name.ends_with(".staging"))
        .collect::<Vec<_>>();
    assert!(
        leftovers.is_empty(),
        "staging directories remain: {leftovers:?}"
    );
}

#[test]
fn with_join_aggregation_and_ordering_write_canonical_parquet() {
    let directory = TempDir::new().expect("temp");
    let sales = directory.path().join("sales.parquet");
    let targets = directory.path().join("targets.parquet");
    let ids = column("id", LogicalType::Int64);
    write_parquet(
        &sales,
        &[ids.clone(), column("name", LogicalType::String)],
        vec![
            vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String("one".into())),
            ],
            vec![
                Some(ScalarValue::Int64(2)),
                Some(ScalarValue::String("two".into())),
            ],
        ],
    );
    write_parquet(
        &targets,
        &[ids, column("amount", LogicalType::Int64)],
        vec![
            vec![Some(ScalarValue::Int64(2)), Some(ScalarValue::Int64(20))],
            vec![Some(ScalarValue::Int64(1)), Some(ScalarValue::Int64(10))],
        ],
    );

    let response = run(request(
        directory.path(),
        "WITH joined AS (\
           SELECT sales.id, sales.name, targets.amount \
           FROM sales JOIN targets ON sales.id = targets.id\
         ), totals AS (\
           SELECT id, max(name) AS name, cast(sum(amount) AS BIGINT) AS total \
           FROM joined GROUP BY id\
         ) SELECT id, name, total FROM totals ORDER BY id DESC",
        vec![input("sales", &sales), input("targets", &targets)],
        10,
    ))
    .expect("query");

    assert_eq!(response.row_count, 2);
    assert_eq!(
        response.bytes,
        fs::metadata(directory.path().join("result.parquet"))
            .expect("metadata")
            .len()
    );
    assert_eq!(response.result_hash.len(), 64);
    let (columns, rows) = read_table(&directory.path().join("result.parquet")).expect("result");
    assert_eq!(
        columns
            .iter()
            .map(|column| column.name.as_str())
            .collect::<Vec<_>>(),
        vec!["id", "name", "total"]
    );
    assert_row(
        &rows[0],
        vec![
            Some(ScalarValue::Int64(2)),
            Some(ScalarValue::String("two".into())),
            Some(ScalarValue::Int64(20)),
        ],
    );
    assert_row(&rows[1][..1].to_vec(), vec![Some(ScalarValue::Int64(1))]);
    assert_no_staging(directory.path());
}

#[test]
fn csv_inputs_are_normalized_and_paths_are_safely_quoted() {
    let directory = TempDir::new().expect("temp");
    let nested = directory.path().join("quoted'path");
    fs::create_dir(&nested).expect("nested");
    let csv = nested.join("sales.csv");
    fs::write(&csv, "id,amount\n1,10\n2,20\n").expect("csv");

    let response = run(request(
        directory.path(),
        "SELECT id, amount FROM sales ORDER BY id DESC",
        vec![input("sales", &csv)],
        10,
    ))
    .expect("query");
    assert_eq!(response.row_count, 2);
    let (_, rows) = read_table(&directory.path().join("result.parquet")).expect("result");
    assert_row(
        &rows[0],
        vec![
            Some(ScalarValue::String("2".into())),
            Some(ScalarValue::String("20".into())),
        ],
    );
    assert_no_staging(directory.path());
}

#[test]
fn empty_results_preserve_the_result_schema() {
    let directory = TempDir::new().expect("temp");
    let response = run(request(
        directory.path(),
        "SELECT 1 AS id, 'unused' AS name WHERE false",
        Vec::new(),
        10,
    ))
    .expect("query");
    assert_eq!(response.row_count, 0);
    assert_eq!(response.schema.len(), 2);
    let path = directory.path().join("result.parquet");
    assert_eq!(read_schema(&path).expect("schema"), response.schema);
    let (_, rows) = read_table(&path).expect("result");
    assert!(rows.is_empty());
}

#[test]
fn hugeint_sums_convert_to_canonical_decimals() {
    let directory = TempDir::new().expect("temp");
    let response = run(request(
        directory.path(),
        "SELECT sum(amount) AS total FROM (VALUES (10), (20)) AS sales(amount)",
        Vec::new(),
        10,
    ))
    .expect("query");

    assert_eq!(
        response.schema[0].logical_type,
        LogicalType::Decimal {
            precision: 38,
            scale: 0,
        }
    );
    let (_, rows) = read_table(&directory.path().join("result.parquet")).expect("result");
    assert_row(
        &rows[0],
        vec![Some(ScalarValue::Decimal {
            unscaled: 30,
            scale: 0,
        })],
    );
}

#[test]
fn scalar_results_convert_to_canonical_values() {
    let directory = TempDir::new().expect("temp");
    run(request(
        directory.path(),
        r#"SELECT
            true AS enabled,
            cast(42 AS BIGINT) AS id,
            cast(7 AS UINTEGER) AS unsigned_id,
            cast(0.5 AS FLOAT) AS ratio,
            cast(1.25 AS DOUBLE) AS amount,
            cast('12.34' AS DECIMAL(10, 2)) AS decimal_value,
            'hello' AS text,
            '\x00\x01'::BLOB AS binary_value,
            DATE '1970-01-02' AS date_value,
            TIMESTAMP '1970-01-01 00:00:01.000001' AS timestamp_value,
            TIMESTAMPTZ '1970-01-01 00:00:01.000001+00' AS timestamp_tz,
            NULL::VARCHAR AS missing"#,
        Vec::new(),
        10,
    ))
    .expect("query");
    let (columns, rows) = read_table(&directory.path().join("result.parquet")).expect("result");
    assert_eq!(
        columns[5].logical_type,
        LogicalType::Decimal {
            precision: 10,
            scale: 2
        }
    );
    assert_eq!(rows.len(), 1);
    assert_row(
        &rows[0],
        vec![
            Some(ScalarValue::Boolean(true)),
            Some(ScalarValue::Int64(42)),
            Some(ScalarValue::Int64(7)),
            Some(ScalarValue::Double(0.5)),
            Some(ScalarValue::Double(1.25)),
            Some(ScalarValue::Decimal {
                unscaled: 1234,
                scale: 2,
            }),
            Some(ScalarValue::String("hello".into())),
            Some(ScalarValue::Binary(vec![0, 1])),
            Some(ScalarValue::Date(1)),
            Some(ScalarValue::TimestampWithoutTimezone(1_000_001)),
            Some(ScalarValue::TimestampWithTimezone(1_000_001)),
            None,
        ],
    );
}

#[test]
fn invalid_and_case_insensitive_duplicate_aliases_are_rejected() {
    for alias in ["", "1sales", "sales-data", "销售"] {
        let directory = TempDir::new().expect("temp");
        let csv = directory.path().join("input.csv");
        fs::write(&csv, "id\n1\n").expect("csv");
        let error = run(request(
            directory.path(),
            "SELECT 1",
            vec![input(alias, &csv)],
            10,
        ))
        .expect_err("invalid alias");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(!directory.path().join("result.parquet").exists());
    }

    let directory = TempDir::new().expect("temp");
    let csv = directory.path().join("input.csv");
    fs::write(&csv, "id\n1\n").expect("csv");
    let error = run(request(
        directory.path(),
        "SELECT 1",
        vec![input("Sales", &csv), input("sales", &csv)],
        10,
    ))
    .expect_err("duplicate alias");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
}

#[test]
fn relative_paths_and_existing_results_are_rejected_without_overwrites() {
    let directory = TempDir::new().expect("temp");
    let error = run(WorkerQueryRequest {
        sql: "SELECT 1".into(),
        inputs: vec![WorkerQueryInput {
            alias: "input".into(),
            path: "input.csv".into(),
        }],
        result_path: directory
            .path()
            .join("result.parquet")
            .display()
            .to_string(),
        max_rows: 10,
    })
    .expect_err("relative input");
    assert_eq!(error.code, ErrorCode::InvalidRequest);

    let result = directory.path().join("result.parquet");
    fs::write(&result, b"keep").expect("existing");
    let error =
        run(request(directory.path(), "SELECT 1", Vec::new(), 10)).expect_err("existing result");
    assert_eq!(error.code, ErrorCode::WriteConflict);
    assert_eq!(fs::read(result).expect("existing contents"), b"keep");
}

#[test]
fn forbidden_statement_families_are_rejected_before_execution() {
    for sql in [
        "SELECT 1; SELECT 2",
        "CREATE TABLE output AS SELECT 1",
        "INSERT INTO missing VALUES (1)",
        "COPY (SELECT 1) TO '/tmp/ledger-query-forbidden.parquet'",
        "ATTACH ':memory:' AS other",
        "PRAGMA version",
        "-- leading comment\n PRAGMA version",
        "/* outer /* nested */ comment */ PRAGMA version",
        "INSTALL parquet",
        "LOAD parquet",
        "CALL pragma_version()",
        "EXPLAIN SELECT 1",
    ] {
        let directory = TempDir::new().expect("temp");
        let error = run(request(directory.path(), sql, Vec::new(), 10)).expect_err(sql);
        assert_eq!(
            error.code,
            ErrorCode::InvalidRequest,
            "SQL: {sql}; error: {error:?}"
        );
        assert!(
            !directory.path().join("result.parquet").exists(),
            "SQL: {sql}"
        );
        assert_no_staging(directory.path());
    }
}

#[test]
fn undeclared_parquet_paths_cannot_be_read() {
    let directory = TempDir::new().expect("temp");
    let secret = directory.path().join("undeclared.parquet");
    write_parquet(
        &secret,
        &[column("secret", LogicalType::String)],
        vec![vec![Some(ScalarValue::String("hidden".into()))]],
    );
    let sql = format!("SELECT * FROM read_parquet('{}')", secret.display());
    let error = run(request(directory.path(), &sql, Vec::new(), 10)).expect_err("undeclared input");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(!directory.path().join("result.parquet").exists());
}

#[test]
fn row_limits_detect_overflow_and_remove_partial_results() {
    let exact = TempDir::new().expect("temp");
    let response = run(request(
        exact.path(),
        "SELECT i FROM range(4) AS rows(i)",
        Vec::new(),
        4,
    ))
    .expect("exact limit");
    assert_eq!(response.row_count, 4);

    let overflow = TempDir::new().expect("temp");
    let error = run(request(
        overflow.path(),
        "SELECT i FROM range(5) AS rows(i)",
        Vec::new(),
        4,
    ))
    .expect_err("overflow");
    assert_eq!(error.code, ErrorCode::TooLarge);
    assert!(!overflow.path().join("result.parquet").exists());
    assert_no_staging(overflow.path());
}

#[test]
fn limits_are_clamped_to_the_hard_maximum() {
    let directory = TempDir::new().expect("temp");
    let error = run(request(
        directory.path(),
        "SELECT i FROM range(50001) AS rows(i)",
        Vec::new(),
        HARD_MAX_ROWS + 1,
    ))
    .expect_err("hard limit");
    assert_eq!(error.code, ErrorCode::TooLarge);
    assert!(!directory.path().join("result.parquet").exists());
}

#[test]
fn unsupported_result_types_leave_no_output() {
    let directory = TempDir::new().expect("temp");
    let error = run(request(
        directory.path(),
        "SELECT [1, 2] AS nested",
        Vec::new(),
        10,
    ))
    .expect_err("unsupported");
    assert_eq!(error.code, ErrorCode::UnsupportedType);
    assert!(!directory.path().join("result.parquet").exists());
    assert_no_staging(directory.path());
}

#[test]
fn executor_accepts_select_without_writing_an_output() {
    let directory = TempDir::new().expect("temp");
    let output = directory.path().join("select-output.parquet");

    run_executor_sql("SELECT 1 AS id", &[], &output).expect("executor SELECT");

    assert!(!output.exists());
}

#[test]
fn executor_copy_to_reads_allowed_input_and_writes_parquet() {
    let directory = TempDir::new().expect("temp");
    let input = directory.path().join("input.parquet");
    let output = directory.path().join("copy-output.parquet");
    write_parquet(
        &input,
        &[column("id", LogicalType::Int64)],
        vec![
            vec![Some(ScalarValue::Int64(1))],
            vec![Some(ScalarValue::Int64(2))],
        ],
    );
    let input_sql = input.display().to_string().replace('\'', "''");
    let output_sql = output.display().to_string().replace('\'', "''");
    let sql = format!(
        "COPY (SELECT id FROM read_parquet('{input_sql}') ORDER BY id DESC) \
         TO '{output_sql}' (FORMAT PARQUET)"
    );

    run_executor_sql(&sql, &[input.as_path()], &output).expect("executor COPY TO");

    let (columns, rows) = read_table(&output).expect("COPY result");
    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].name, "id");
    assert_eq!(rows.len(), 2);
    assert_row(&rows[0], vec![Some(ScalarValue::Int64(2))]);
    assert_row(&rows[1], vec![Some(ScalarValue::Int64(1))]);
}

#[test]
fn executor_rejects_forbidden_statements_before_writing_output() {
    for sql in [
        "INSERT INTO missing VALUES (1)",
        "UPDATE missing SET id = 1",
        "DELETE FROM missing",
        "CREATE TABLE output AS SELECT 1",
        "DROP TABLE missing",
        "SET GLOBAL enable_external_access = true",
        "PRAGMA version",
        "-- leading comment\nPRAGMA version",
        "SELECT ?",
        "COPY (SELECT 1 AS id) TO '{output}' (FORMAT PARQUET); SELECT 2",
        "SELECT 1; COPY (SELECT 1 AS id) TO '{output}' (FORMAT PARQUET)",
    ] {
        let directory = TempDir::new().expect("temp");
        let output = directory.path().join("forbidden-output.parquet");
        let output_sql = output.display().to_string().replace('\'', "''");
        let sql = sql.replace("{output}", &output_sql);

        let error = run_executor_sql(&sql, &[], &output).expect_err(&sql);

        assert_eq!(
            error.code,
            ErrorCode::InvalidRequest,
            "SQL: {sql}; error: {error:?}"
        );
        assert!(!output.exists(), "SQL: {sql}");
    }
}

#[test]
fn executor_rejects_agent_configuration_changes() {
    for sql in [
        "SET GLOBAL lock_configuration = false",
        "SET GLOBAL allowed_paths = []",
        "SET GLOBAL enable_external_access = true",
        "SET GLOBAL autoinstall_known_extensions = true",
        "SET GLOBAL autoload_known_extensions = true",
    ] {
        let directory = TempDir::new().expect("temp");
        let output = directory.path().join("configuration-output.parquet");

        let error = run_executor_sql(sql, &[], &output).expect_err(sql);

        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(!output.exists(), "SQL: {sql}");
    }
}
