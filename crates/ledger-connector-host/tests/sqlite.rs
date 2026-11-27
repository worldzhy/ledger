//! SQLite contract test for the connector (ADR-011, ADR-015).
//!
//! Runs offline against a temporary database; no external service is needed.

use ledger_batch::{read_table, BatchSink};
use ledger_connector_host::connector::{
    Connector, ExtractionRequest, QueryRequest, QuerySink, ResolvedAuth,
};
use ledger_connector_host::connectors::sqlite::Sqlite;
use ledger_connector_protocol::QueryMode;
use ledger_core::{Connection, ConnectionKind, LogicalType, ScalarValue};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::Connection as SqlConnection;

fn connection(dsn: &str) -> Connection {
    Connection {
        connection_id: String::from("contract"),
        kind: ConnectionKind::Sqlite,
        label: String::from("contract"),
        endpoint: dsn.to_string(),
        credential_ref: String::from("unused"),
        read_only: true,
        transport: Default::default(),
    }
}

fn assert_value(actual: &Option<ScalarValue>, expected: ScalarValue) {
    let actual = actual.as_ref().expect("a non-null value");
    assert!(actual.value_eq(&expected), "unexpected value: {actual:?}");
}

#[tokio::test]
async fn sqlite_contract_discovers_reads_and_queries() {
    let directory = tempfile::tempdir().expect("workspace");
    let path = directory.path().join("contract.db");
    let dsn = path.to_string_lossy().into_owned();

    let mut admin = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true),
    )
    .await
    .expect("create database");
    for statement in [
        "CREATE TABLE items (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            score REAL,
            active BOOLEAN,
            payload BLOB
        )",
        "INSERT INTO items VALUES
            (1, 'alpha', 12.5, 1, x'0102'),
            (2, 'beta', NULL, 0, NULL)",
        // Numeric and date columns have no canonical mapping, so their tables
        // are left out of the catalog.
        "CREATE TABLE money (id INTEGER PRIMARY KEY, amount NUMERIC)",
        "CREATE TABLE events (id INTEGER PRIMARY KEY, happened_at DATE)",
        // No declared type at all is also unsupported.
        "CREATE TABLE untyped (id, note)",
    ] {
        sqlx::query(statement)
            .execute(&mut admin)
            .await
            .expect("seed database");
    }
    admin.close().await.expect("close admin");

    let sqlite = Sqlite;
    let connection = connection(&dsn);
    let auth = ResolvedAuth::none();

    // discovery
    let catalog = sqlite.discover(&connection, &auth).await.expect("discover");
    let names = catalog
        .resources
        .iter()
        .map(|resource| resource.resource.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["items"]);
    let resource = &catalog.resources[0];
    assert_eq!(resource.primary_key, vec![String::from("id")]);
    let schema = resource.schema.clone().expect("schema");
    assert_eq!(
        schema
            .iter()
            .map(|column| (column.name.as_str(), column.logical_type.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("id", LogicalType::Int64),
            ("name", LogicalType::String),
            ("score", LogicalType::Double),
            ("active", LogicalType::Boolean),
            ("payload", LogicalType::Binary),
        ]
    );

    // extraction
    let staging = tempfile::tempdir().expect("staging");
    let part = staging.path().join("part.parquet");
    let mut sink = BatchSink::create(&part, &schema).expect("sink");
    let extraction = ExtractionRequest {
        connection: &connection,
        resource: &resource.resource,
        schema: &schema,
        cursor: None,
    };
    sqlite
        .read(&extraction, &auth, &mut sink)
        .await
        .expect("read");
    sink.finish().expect("finish");
    let (read_columns, rows) = read_table(&part).expect("read back");
    assert_eq!(read_columns, schema);
    assert_eq!(rows.len(), 2);
    assert_value(&rows[0][0], ScalarValue::Int64(1));
    assert_value(&rows[0][2], ScalarValue::Double(12.5));
    assert_value(&rows[0][3], ScalarValue::Boolean(true));
    assert_value(&rows[0][4], ScalarValue::Binary(vec![1, 2]));
    assert!(rows[1][2].is_none());

    // query
    let output = staging.path().join("query.parquet");
    let mut sink = QuerySink::new(output.clone(), 10);
    let sql =
        String::from("SELECT id, name, score, active, payload FROM items WHERE id > ? ORDER BY id");
    let request = QueryRequest {
        connection: &connection,
        sql: &sql,
        max_rows: 10,
        mode: QueryMode::Preview,
        params: vec![serde_json::json!(0)],
    };
    let outcome = sqlite
        .query(&request, &auth, &mut sink)
        .await
        .expect("query");
    assert!(!outcome.truncated);
    sink.finish().expect("query finish");
    let (query_columns, query_rows) = read_table(&output).expect("query read back");
    assert_eq!(
        query_columns
            .iter()
            .map(|column| (column.name.as_str(), column.logical_type.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("id", LogicalType::Int64),
            ("name", LogicalType::String),
            ("score", LogicalType::Double),
            ("active", LogicalType::Boolean),
            ("payload", LogicalType::Binary),
        ]
    );
    assert_eq!(query_rows.len(), 2);
    assert_value(&query_rows[0][3], ScalarValue::Boolean(true));
}

#[tokio::test]
async fn sqlite_discovers_an_empty_table_and_extracts_zero_rows() {
    let directory = tempfile::tempdir().expect("workspace");
    let path = directory.path().join("empty.db");
    let dsn = path.to_string_lossy().into_owned();
    let mut admin = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true),
    )
    .await
    .expect("create database");
    sqlx::query("CREATE TABLE empty_items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)")
        .execute(&mut admin)
        .await
        .expect("seed database");
    admin.close().await.expect("close admin");

    let sqlite = Sqlite;
    let connection = connection(&dsn);
    let auth = ResolvedAuth::none();
    let catalog = sqlite.discover(&connection, &auth).await.expect("discover");
    assert_eq!(catalog.resources.len(), 1);
    let schema = catalog.resources[0].schema.clone().expect("schema");

    let staging = tempfile::tempdir().expect("staging");
    let part = staging.path().join("part.parquet");
    let mut sink = BatchSink::create(&part, &schema).expect("sink");
    let extraction = ExtractionRequest {
        connection: &connection,
        resource: "empty_items",
        schema: &schema,
        cursor: None,
    };
    let outcome = sqlite
        .read(&extraction, &auth, &mut sink)
        .await
        .expect("read");
    sink.finish().expect("finish");
    assert!(outcome.cursor_after.is_none());
    let (columns, rows) = read_table(&part).expect("read back");
    assert_eq!(columns, schema);
    assert!(rows.is_empty());
}

#[tokio::test]
async fn sqlite_discovery_reflects_an_added_column() {
    let directory = tempfile::tempdir().expect("workspace");
    let path = directory.path().join("evolving.db");
    let dsn = path.to_string_lossy().into_owned();
    let mut admin = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true),
    )
    .await
    .expect("create database");
    for statement in [
        "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
        "INSERT INTO items VALUES (1, 'alpha')",
    ] {
        sqlx::query(statement)
            .execute(&mut admin)
            .await
            .expect("seed database");
    }

    let sqlite = Sqlite;
    let connection = connection(&dsn);
    let auth = ResolvedAuth::none();
    let before = sqlite.discover(&connection, &auth).await.expect("discover");
    assert_eq!(
        before.resources[0].schema.as_ref().expect("schema").len(),
        2
    );

    for statement in [
        "ALTER TABLE items ADD COLUMN note TEXT",
        "UPDATE items SET note = 'kept' WHERE id = 1",
    ] {
        sqlx::query(statement)
            .execute(&mut admin)
            .await
            .expect("evolve database");
    }
    admin.close().await.expect("close admin");

    let after = sqlite.discover(&connection, &auth).await.expect("discover");
    let schema = after.resources[0].schema.clone().expect("schema");
    assert_eq!(
        schema
            .iter()
            .map(|column| column.name.as_str())
            .collect::<Vec<_>>(),
        vec!["id", "name", "note"]
    );

    let staging = tempfile::tempdir().expect("staging");
    let part = staging.path().join("part.parquet");
    let mut sink = BatchSink::create(&part, &schema).expect("sink");
    let extraction = ExtractionRequest {
        connection: &connection,
        resource: "items",
        schema: &schema,
        cursor: None,
    };
    sqlite
        .read(&extraction, &auth, &mut sink)
        .await
        .expect("read");
    sink.finish().expect("finish");
    let (_, rows) = read_table(&part).expect("read back");
    assert_eq!(rows.len(), 1);
    assert_value(&rows[0][2], ScalarValue::String(String::from("kept")));
}

/// Writes a processed Parquet batch the write-back plan reads from.
fn write_processed_batch(dir: &std::path::Path, rows: Vec<ledger_batch::Row>) {
    std::fs::create_dir_all(dir).expect("batch dir");
    let schema = vec![
        ledger_core::ColumnSchema {
            name: String::from("id"),
            logical_type: LogicalType::Int64,
            nullable: false,
        },
        ledger_core::ColumnSchema {
            name: String::from("corrected_name"),
            logical_type: LogicalType::String,
            nullable: false,
        },
    ];
    let path = dir.join("part-0001.parquet");
    let mut sink = BatchSink::create(&path, &schema).expect("sink");
    let batch = ledger_batch::record_batch(&schema, &rows).expect("batch");
    sink.write(&batch).expect("write");
    sink.finish().expect("finish");
}

#[tokio::test]
async fn write_back_update_dry_run_does_not_mutate_and_snapshots_before_image() {
    let directory = tempfile::tempdir().expect("workspace");
    let db_path = directory.path().join("prod.db");
    let dsn = db_path.to_string_lossy().into_owned();

    let mut admin = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true),
    )
    .await
    .expect("create database");
    sqlx::query("CREATE TABLE customer (id INTEGER PRIMARY KEY, name TEXT NOT NULL)")
        .execute(&mut admin)
        .await
        .expect("create table");
    sqlx::query("INSERT INTO customer VALUES (1, 'old-alpha'), (2, 'old-beta')")
        .execute(&mut admin)
        .await
        .expect("seed rows");
    admin.close().await.expect("close admin");

    // Processed batch: id=1 corrected to 'new-alpha'.
    let batch_dir = directory.path().join("batch");
    write_processed_batch(
        &batch_dir,
        vec![vec![
            Some(ScalarValue::Int64(1)),
            Some(ScalarValue::String(String::from("new-alpha"))),
        ]],
    );
    let snapshot_dir = directory.path().join("snapshots");

    let plan = ledger_core::WriteBackPlan {
        connection_id: String::from("contract"),
        target_table: String::from("customer"),
        operation: ledger_core::WriteBackOperation::Update,
        match_keys: vec![String::from("id")],
        column_map: vec![ledger_core::WriteBackColumnMap {
            source: String::from("corrected_name"),
            target: String::from("name"),
        }],
    };

    let sqlite = Sqlite;
    // Note: write-back uses a writable connection, so `read_only` is false.
    let mut conn = connection(&dsn);
    conn.read_only = false;
    let auth = ResolvedAuth::none();

    // Dry-run: must not mutate, must report affected rows, must snapshot.
    let outcome = sqlite
        .write_back(
            &ledger_connector_host::connector::WriteBackRequest {
                connection: &conn,
                plan: &plan,
                mode: ledger_connector_protocol::WriteBackMode::DryRun,
                batch_dir: batch_dir.to_str().expect("utf8"),
                snapshot_dir: Some(snapshot_dir.to_str().expect("utf8")),
            },
            &auth,
        )
        .await
        .expect("dry-run");

    assert_eq!(outcome.affected_rows, 1, "one row matches id=1");
    assert_eq!(outcome.written_rows, 0, "dry-run must not write");
    let snapshot = outcome.before_image_path.expect("before-image snapshot");
    assert!(
        std::path::Path::new(&snapshot).exists(),
        "snapshot file exists"
    );

    // Target must be unchanged after dry-run.
    let mut verify =
        sqlx::SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
            .await
            .expect("verify connect");
    let name: String = sqlx::query_scalar("SELECT name FROM customer WHERE id = 1")
        .fetch_one(&mut verify)
        .await
        .expect("read name");
    assert_eq!(name, "old-alpha", "dry-run must not mutate the target");
    verify.close().await.expect("close verify");
}

#[tokio::test]
async fn write_back_update_execute_persists_and_reports_written_rows() {
    let directory = tempfile::tempdir().expect("workspace");
    let db_path = directory.path().join("prod.db");
    let dsn = db_path.to_string_lossy().into_owned();

    let mut admin = sqlx::SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true),
    )
    .await
    .expect("create database");
    sqlx::query("CREATE TABLE customer (id INTEGER PRIMARY KEY, name TEXT NOT NULL)")
        .execute(&mut admin)
        .await
        .expect("create table");
    sqlx::query("INSERT INTO customer VALUES (1, 'old-alpha'), (2, 'old-beta')")
        .execute(&mut admin)
        .await
        .expect("seed rows");
    admin.close().await.expect("close admin");

    let batch_dir = directory.path().join("batch");
    write_processed_batch(
        &batch_dir,
        vec![
            vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String(String::from("new-alpha"))),
            ],
            vec![
                Some(ScalarValue::Int64(2)),
                Some(ScalarValue::String(String::from("new-beta"))),
            ],
        ],
    );

    let plan = ledger_core::WriteBackPlan {
        connection_id: String::from("contract"),
        target_table: String::from("customer"),
        operation: ledger_core::WriteBackOperation::Update,
        match_keys: vec![String::from("id")],
        column_map: vec![ledger_core::WriteBackColumnMap {
            source: String::from("corrected_name"),
            target: String::from("name"),
        }],
    };

    let sqlite = Sqlite;
    let mut conn = connection(&dsn);
    conn.read_only = false;
    let auth = ResolvedAuth::none();

    let outcome = sqlite
        .write_back(
            &ledger_connector_host::connector::WriteBackRequest {
                connection: &conn,
                plan: &plan,
                mode: ledger_connector_protocol::WriteBackMode::Execute,
                batch_dir: batch_dir.to_str().expect("utf8"),
                snapshot_dir: None,
            },
            &auth,
        )
        .await
        .expect("execute");

    assert_eq!(outcome.affected_rows, 2, "two rows match");
    assert_eq!(outcome.written_rows, 2, "both rows written");

    let mut verify =
        sqlx::SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
            .await
            .expect("verify connect");
    let mut names: Vec<String> = sqlx::query_scalar("SELECT name FROM customer ORDER BY id")
        .fetch_all(&mut verify)
        .await
        .expect("read names");
    names.sort();
    assert_eq!(names, vec!["new-alpha".to_string(), "new-beta".to_string()]);
    verify.close().await.expect("close verify");
}
