//! Real PostgreSQL contract test for the connector (ADR-011, ADR-015).
//!
//! Requires a Docker engine and the `postgres:16` image; it starts its own
//! container unless `LEDGER_TEST_POSTGRES_DSN` points at a running database.
//! It is ignored so the default suite stays offline:
//!
//! `cargo test -p ledger-connector-host --test postgres -- --ignored --nocapture`

use std::process::Command;
use std::time::Duration;

use ledger_batch::{read_table, BatchSink};
use ledger_connector_host::connector::{
    Connector, ExtractionRequest, QueryRequest, QuerySink, ResolvedAuth,
};
use ledger_connector_host::connectors::postgres::Postgres;
use ledger_connector_protocol::{ErrorCode, QueryMode};
use ledger_core::{Connection, ConnectionKind, LogicalType, ScalarValue};
use sqlx::Connection as SqlConnection;

const CONTAINER_PORT: &str = "55432";
const SCHEMA: &str = "ledger_contract";

struct TestDatabase {
    dsn: String,
    container: Option<String>,
}

impl TestDatabase {
    async fn open() -> Self {
        if let Ok(dsn) = std::env::var("LEDGER_TEST_POSTGRES_DSN") {
            return Self {
                dsn,
                container: None,
            };
        }
        let name = format!("ledger-postgres-test-{}", std::process::id());
        let status = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                &name,
                "-p",
                &format!("127.0.0.1:{CONTAINER_PORT}:5432"),
                "-e",
                "POSTGRES_USER=ledger",
                "-e",
                "POSTGRES_PASSWORD=ledger",
                "-e",
                "POSTGRES_DB=ledger",
                "postgres:16",
            ])
            .status()
            .expect("docker must be available");
        assert!(status.success(), "docker run failed");
        let dsn = format!("postgres://ledger:ledger@127.0.0.1:{CONTAINER_PORT}/ledger");
        for _ in 0..60 {
            if sqlx::PgConnection::connect(&dsn).await.is_ok() {
                return Self {
                    dsn,
                    container: Some(name),
                };
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        panic!("the test database did not become ready");
    }
}

impl Drop for TestDatabase {
    fn drop(&mut self) {
        if let Some(container) = &self.container {
            let _ = Command::new("docker")
                .args(["rm", "-f", container])
                .status();
        }
    }
}

fn connection(dsn: &str) -> Connection {
    Connection {
        connection_id: String::from("contract"),
        kind: ConnectionKind::Postgres,
        label: String::from("contract"),
        endpoint: dsn.to_string(),
        credential_ref: String::from("unused"),
        read_only: true,
        transport: Default::default(),
    }
}

/// Replaces the password in a DSN so authentication fails while the host and
/// database stay reachable.
fn wrong_password(dsn: &str) -> String {
    let Some((scheme, rest)) = dsn.split_once("://") else {
        return dsn.to_string();
    };
    let Some((userinfo, tail)) = rest.split_once('@') else {
        return dsn.to_string();
    };
    let user = userinfo.split(':').next().unwrap_or(userinfo);
    format!("{scheme}://{user}:wrong-password@{tail}")
}

fn assert_value(actual: &Option<ScalarValue>, expected: ScalarValue) {
    let actual = actual.as_ref().expect("a non-null value");
    assert!(actual.value_eq(&expected), "unexpected value: {actual:?}");
}

#[ignore = "needs Docker and the postgres:16 image"]
#[tokio::test]
async fn postgres_contract_discovers_reads_and_queries() {
    let database = TestDatabase::open().await;
    let make_connection: fn(&str) -> Connection = connection;
    let mut admin = sqlx::PgConnection::connect(&database.dsn)
        .await
        .expect("connect as admin");
    sqlx::query(&format!("CREATE SCHEMA {SCHEMA}"))
        .execute(&mut admin)
        .await
        .expect("create schema");
    sqlx::query(&format!(
        "CREATE TABLE {SCHEMA}.items (
            id bigint PRIMARY KEY,
            name text NOT NULL,
            price numeric(10, 2),
            active boolean,
            happened_at timestamptz,
            happened_on date,
            payload bytea
        )"
    ))
    .execute(&mut admin)
    .await
    .expect("create table");
    sqlx::query(&format!(
        "INSERT INTO {SCHEMA}.items VALUES
            (1, 'alpha', 12.34, true, '2024-01-02T03:04:05Z', '2024-01-02', '\\x0102'),
            (2, 'beta', NULL, false, NULL, NULL, NULL)"
    ))
    .execute(&mut admin)
    .await
    .expect("insert rows");
    sqlx::query(&format!(
        "CREATE TABLE {SCHEMA}.empty_items (id bigint PRIMARY KEY, name text NOT NULL)"
    ))
    .execute(&mut admin)
    .await
    .expect("create empty table");

    let postgres = Postgres;
    let connection = connection(&database.dsn);
    let auth = ResolvedAuth::none();

    // discovery
    let catalog = postgres
        .discover(&connection, &auth)
        .await
        .expect("discover");
    let resource = catalog
        .resources
        .iter()
        .find(|resource| resource.resource == format!("{SCHEMA}.items"))
        .expect("catalogued table");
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
            (
                "price",
                LogicalType::Decimal {
                    precision: 10,
                    scale: 2
                }
            ),
            ("active", LogicalType::Boolean),
            ("happened_at", LogicalType::TimestampWithTimezone),
            ("happened_on", LogicalType::Date),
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
    postgres
        .read(&extraction, &auth, &mut sink)
        .await
        .expect("read");
    sink.finish().expect("finish");
    let (read_columns, rows) = read_table(&part).expect("read back");
    assert_eq!(read_columns, schema);
    assert_eq!(rows.len(), 2);
    assert_value(&rows[0][0], ScalarValue::Int64(1));
    assert_value(
        &rows[0][2],
        ScalarValue::Decimal {
            unscaled: 1234,
            scale: 2,
        },
    );
    assert_value(&rows[1][0], ScalarValue::Int64(2));
    assert!(rows[1][2].is_none());

    // query
    let output = staging.path().join("query.parquet");
    let mut sink = QuerySink::new(output.clone(), 10);
    let request = QueryRequest {
        connection: &connection,
        sql: &format!("SELECT id, name, price FROM {SCHEMA}.items ORDER BY id"),
        max_rows: 10,
        mode: QueryMode::Preview,
        params: Vec::new(),
    };
    let outcome = postgres
        .query(&request, &auth, &mut sink)
        .await
        .expect("query");
    assert!(!outcome.truncated);
    sink.finish().expect("query finish");
    let (query_columns, query_rows) = read_table(&output).expect("query read back");
    // Query results infer their schema: declared nullability and numeric
    // precision are not part of the wire metadata, and the decimal scale comes
    // from the first row.
    assert_eq!(
        query_columns
            .iter()
            .map(|column| (column.name.as_str(), column.logical_type.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("id", LogicalType::Int64),
            ("name", LogicalType::String),
            (
                "price",
                LogicalType::Decimal {
                    precision: 38,
                    scale: 2
                }
            ),
        ]
    );
    assert_eq!(query_rows.len(), 2);
    assert_value(
        &query_rows[0][2],
        ScalarValue::Decimal {
            unscaled: 1234,
            scale: 2,
        },
    );

    // an empty table is catalogued with its schema and extracts zero rows
    let empty = catalog
        .resources
        .iter()
        .find(|resource| resource.resource == format!("{SCHEMA}.empty_items"))
        .expect("empty table catalogued");
    let empty_schema = empty.schema.clone().expect("schema");
    let empty_file = staging.path().join("empty.parquet");
    let mut sink = BatchSink::create(&empty_file, &empty_schema).expect("sink");
    let empty_request = ExtractionRequest {
        connection: &connection,
        resource: &empty.resource,
        schema: &empty_schema,
        cursor: None,
    };
    postgres
        .read(&empty_request, &auth, &mut sink)
        .await
        .expect("read empty table");
    sink.finish().expect("finish");
    let (_, empty_rows) = read_table(&empty_file).expect("read back");
    assert!(empty_rows.is_empty());

    // a wrong password is an authorization failure, not an internal error
    let denied = postgres
        .discover(
            &make_connection(&wrong_password(&database.dsn)),
            &ResolvedAuth::none(),
        )
        .await
        .expect_err("wrong password");
    assert_eq!(denied.code, ErrorCode::Unauthorized);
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

#[ignore = "needs Docker and the postgres:16 image"]
#[tokio::test]
async fn postgres_write_back_update_dry_run_does_not_mutate() {
    let database = TestDatabase::open().await;
    let mut admin = sqlx::PgConnection::connect(&database.dsn)
        .await
        .expect("connect as admin");
    sqlx::query(&format!("CREATE SCHEMA {SCHEMA}"))
        .execute(&mut admin)
        .await
        .expect("create schema");
    sqlx::query(&format!(
        "CREATE TABLE {SCHEMA}.customer (id bigint PRIMARY KEY, name text NOT NULL)"
    ))
    .execute(&mut admin)
    .await
    .expect("create table");
    sqlx::query(&format!(
        "INSERT INTO {SCHEMA}.customer VALUES (1, 'old-alpha'), (2, 'old-beta')"
    ))
    .execute(&mut admin)
    .await
    .expect("seed rows");
    admin.close().await.expect("close admin");

    let workspace = tempfile::tempdir().expect("workspace");
    let batch_dir = workspace.path().join("batch");
    write_processed_batch(
        &batch_dir,
        vec![vec![
            Some(ScalarValue::Int64(1)),
            Some(ScalarValue::String(String::from("new-alpha"))),
        ]],
    );

    let plan = ledger_core::WriteBackPlan {
        connection_id: String::from("contract"),
        target_table: format!("{SCHEMA}.customer"),
        operation: ledger_core::WriteBackOperation::Update,
        match_keys: vec![String::from("id")],
        column_map: vec![ledger_core::WriteBackColumnMap {
            source: String::from("corrected_name"),
            target: String::from("name"),
        }],
    };

    let postgres = Postgres;
    let mut conn = connection(&database.dsn);
    conn.read_only = false;
    let auth = ResolvedAuth::none();

    let outcome = postgres
        .write_back(
            &ledger_connector_host::connector::WriteBackRequest {
                connection: &conn,
                plan: &plan,
                mode: ledger_connector_protocol::WriteBackMode::DryRun,
                batch_dir: batch_dir.to_str().expect("utf8"),
                snapshot_dir: None,
            },
            &auth,
        )
        .await
        .expect("dry-run");

    assert_eq!(outcome.affected_rows, 1, "one row matches id=1");
    assert_eq!(outcome.written_rows, 0, "dry-run must not write");

    let mut verify = sqlx::PgConnection::connect(&database.dsn)
        .await
        .expect("verify connect");
    let name: String =
        sqlx::query_scalar(&format!("SELECT name FROM {SCHEMA}.customer WHERE id = 1"))
            .fetch_one(&mut verify)
            .await
            .expect("read name");
    assert_eq!(name, "old-alpha", "dry-run must not mutate the target");
    verify.close().await.expect("close verify");
}

#[ignore = "needs Docker and the postgres:16 image"]
#[tokio::test]
async fn postgres_write_back_update_execute_persists() {
    let database = TestDatabase::open().await;
    let mut admin = sqlx::PgConnection::connect(&database.dsn)
        .await
        .expect("connect as admin");
    sqlx::query(&format!("CREATE SCHEMA {SCHEMA}"))
        .execute(&mut admin)
        .await
        .expect("create schema");
    sqlx::query(&format!(
        "CREATE TABLE {SCHEMA}.customer (id bigint PRIMARY KEY, name text NOT NULL)"
    ))
    .execute(&mut admin)
    .await
    .expect("create table");
    sqlx::query(&format!(
        "INSERT INTO {SCHEMA}.customer VALUES (1, 'old-alpha'), (2, 'old-beta')"
    ))
    .execute(&mut admin)
    .await
    .expect("seed rows");
    admin.close().await.expect("close admin");

    let workspace = tempfile::tempdir().expect("workspace");
    let batch_dir = workspace.path().join("batch");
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
        target_table: format!("{SCHEMA}.customer"),
        operation: ledger_core::WriteBackOperation::Update,
        match_keys: vec![String::from("id")],
        column_map: vec![ledger_core::WriteBackColumnMap {
            source: String::from("corrected_name"),
            target: String::from("name"),
        }],
    };

    let postgres = Postgres;
    let mut conn = connection(&database.dsn);
    conn.read_only = false;
    let auth = ResolvedAuth::none();

    let outcome = postgres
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

    let mut verify = sqlx::PgConnection::connect(&database.dsn)
        .await
        .expect("verify connect");
    let mut names: Vec<String> =
        sqlx::query_scalar(&format!("SELECT name FROM {SCHEMA}.customer ORDER BY id"))
            .fetch_all(&mut verify)
            .await
            .expect("read names");
    names.sort();
    assert_eq!(names, vec!["new-alpha".to_string(), "new-beta".to_string()]);
    verify.close().await.expect("close verify");
}
