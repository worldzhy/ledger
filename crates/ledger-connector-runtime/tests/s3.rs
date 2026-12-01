//! S3 contract test against an in-process mock endpoint.
//!
//! Covers pagination, footer-only schema discovery, ranged reads, full object
//! extraction and throttling mapping without needing AWS or MinIO.

use std::sync::Arc;

use ledger_connector_protocol::ErrorCode;
use ledger_connector_runtime::connector::{Connector, ExtractionRequest, ResolvedAuth};
use ledger_connector_runtime::connectors::s3::S3;
use ledger_parquet_io::{read_table, record_batch, BatchSink};
use ledger_types::{ColumnSchema, Connection, ConnectionKind, LogicalType, ScalarValue};
use wiremock::matchers::{header_regex, method, path, path_regex};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn connection(endpoint: String) -> Connection {
    Connection {
        connection_id: String::from("contract"),
        kind: ConnectionKind::S3,
        label: String::from("contract"),
        endpoint,
        credential_ref: String::from("contract"),
        transport: Default::default(),
    }
}

fn auth(server: &MockServer) -> ResolvedAuth {
    ResolvedAuth {
        material: format!(
            r#"{{"accessKeyId":"key","secretAccessKey":"secret","region":"us-east-1","endpoint":"{}"}}"#,
            server.uri()
        ),
    }
}

fn fixture() -> (Vec<u8>, Vec<ColumnSchema>) {
    let directory = tempfile::tempdir().expect("fixture dir");
    let file = directory.path().join("fixture.parquet");
    let schema = vec![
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
    ];
    let rows = vec![
        vec![
            Some(ScalarValue::Int64(1)),
            Some(ScalarValue::String(String::from("alpha"))),
        ],
        vec![Some(ScalarValue::Int64(2)), None],
    ];
    let mut sink = BatchSink::create(&file, &schema).expect("sink");
    sink.write(&record_batch(&schema, &rows).expect("batch"))
        .expect("write");
    sink.finish().expect("finish");
    (std::fs::read(&file).expect("fixture bytes"), schema)
}

/// Serves the requested byte range, mimicking S3's ranged GET.
struct RangeResponder {
    data: Arc<Vec<u8>>,
}

impl Respond for RangeResponder {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let header = request
            .headers
            .get("range")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let spec = header.strip_prefix("bytes=").unwrap_or(header);
        let (start, end) = spec.split_once('-').unwrap_or(("", ""));
        let start: usize = start.parse().unwrap_or(0);
        let end: usize = end
            .parse()
            .unwrap_or(self.data.len().saturating_sub(1))
            .min(self.data.len().saturating_sub(1));
        if start > end {
            return ResponseTemplate::new(416);
        }
        ResponseTemplate::new(206)
            .insert_header(
                "content-range",
                format!("bytes {start}-{end}/{}", self.data.len()),
            )
            .set_body_bytes(self.data[start..=end].to_vec())
    }
}

fn list_page(keys: &[&str], size: usize, truncated: bool, token: Option<&str>) -> String {
    let contents = keys
        .iter()
        .map(|key| {
            format!(
                "<Contents><Key>{key}</Key><LastModified>2026-01-01T00:00:00.000Z</LastModified>\
                 <ETag>\"etag\"</ETag><Size>{size}</Size><StorageClass>STANDARD</StorageClass>\
                 </Contents>"
            )
        })
        .collect::<String>();
    let token = token
        .map(|token| format!("<NextContinuationToken>{token}</NextContinuationToken>"))
        .unwrap_or_default();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
         <Name>ledger</Name><Prefix>exports/</Prefix><KeyCount>{}</KeyCount>\
         <MaxKeys>1000</MaxKeys><IsTruncated>{truncated}</IsTruncated>{token}{contents}\
         </ListBucketResult>",
        keys.len()
    )
}

#[tokio::test]
async fn s3_contract_paginates_discovers_and_extracts() {
    let (bytes, schema) = fixture();
    let size = bytes.len();
    let server = MockServer::start().await;
    let bytes = Arc::new(bytes);

    let first = list_page(
        &["exports/a.parquet", "exports/notes.txt"],
        size,
        true,
        Some("t1"),
    );
    let second = list_page(&["exports/b.parquet"], size, false, None);
    Mock::given(method("GET"))
        .and(path_regex("^/ledger/?$"))
        .respond_with(move |request: &Request| {
            let token = request
                .url
                .query_pairs()
                .find(|(key, _)| key == "continuation-token")
                .map(|(_, value)| value.into_owned());
            let body = if token.as_deref() == Some("t1") {
                second.clone()
            } else {
                first.clone()
            };
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/xml")
                .set_body_string(body)
        })
        .mount(&server)
        .await;

    for key in ["a", "b"] {
        let object_path = format!("/ledger/exports/{key}.parquet");
        // Ranged reads used for footer-only discovery; mounted first so the
        // more specific matcher wins over the full download below.
        Mock::given(method("GET"))
            .and(path(object_path.clone()))
            .and(header_regex("range", "^bytes="))
            .respond_with(RangeResponder {
                data: Arc::clone(&bytes),
            })
            .mount(&server)
            .await;
        // Full download used by extraction; only matches requests without a
        // range header.
        Mock::given(method("GET"))
            .and(path(object_path))
            .and(|request: &Request| !request.headers.contains_key("range"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.as_ref().clone()))
            .mount(&server)
            .await;
    }

    let s3 = S3;
    let connection = connection(String::from("s3://ledger/exports/"));
    let catalog = s3
        .discover(&connection, &auth(&server))
        .await
        .expect("discover");
    let names = catalog
        .resources
        .iter()
        .map(|resource| resource.resource.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        vec![
            "s3://ledger/exports/a.parquet",
            "s3://ledger/exports/b.parquet"
        ]
    );
    assert_eq!(
        catalog.resources[0].schema.as_deref(),
        Some(schema.as_slice())
    );

    let staging = tempfile::tempdir().expect("staging");
    let output = staging.path().join("object.parquet");
    let mut sink = BatchSink::create(&output, &schema).expect("sink");
    let extraction = ExtractionRequest {
        connection: &connection,
        resource: "s3://ledger/exports/a.parquet",
        schema: &schema,
        arguments: None,
        watermark: None,
    };
    s3.extract(&extraction, &auth(&server), &mut sink)
        .await
        .expect("read");

    // The connector refuses resources outside the configured prefix.
    let outside = ExtractionRequest {
        connection: &connection,
        resource: "s3://ledger/private/a.parquet",
        schema: &schema,
        arguments: None,
        watermark: None,
    };
    assert!(s3
        .extract(&outside, &auth(&server), &mut sink)
        .await
        .is_err());

    sink.finish().expect("finish");
    let (columns, rows) = read_table(&output).expect("read back");
    assert_eq!(columns, schema);
    assert_eq!(rows.len(), 2);
    assert!(matches!(rows[0][0], Some(ScalarValue::Int64(1))));
    assert!(rows[1][1].is_none());
}

#[tokio::test]
async fn s3_empty_prefix_yields_an_empty_catalog() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_regex("^/ledger/?$"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/xml")
                .set_body_string(list_page(&[], 0, false, None)),
        )
        .mount(&server)
        .await;

    let catalog = S3
        .discover(
            &connection(String::from("s3://ledger/exports/")),
            &auth(&server),
        )
        .await
        .expect("discover");
    assert!(catalog.resources.is_empty());
    assert_eq!(catalog.fingerprint.len(), 64);
}

#[tokio::test]
async fn s3_denied_access_maps_to_unauthorized() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_regex("^/ledger/?$"))
        .respond_with(
            ResponseTemplate::new(403)
                .insert_header("content-type", "application/xml")
                .set_body_string(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                     <Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>",
                ),
        )
        .mount(&server)
        .await;

    let error = S3
        .discover(
            &connection(String::from("s3://ledger/exports/")),
            &auth(&server),
        )
        .await
        .expect_err("denied");
    assert_eq!(error.code, ErrorCode::Unauthorized);
}

#[tokio::test]
async fn s3_throttling_surfaces_as_retryable_failure() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_regex("^/ledger/?$"))
        .respond_with(
            ResponseTemplate::new(503)
                .insert_header("content-type", "application/xml")
                .set_body_string(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                     <Error><Code>SlowDown</Code><Message>Please reduce your request rate.</Message>\
                     <RequestId>request</RequestId><HostId>host</HostId></Error>",
                ),
        )
        .mount(&server)
        .await;

    let s3 = S3;
    let connection = connection(String::from("s3://ledger/exports/"));
    let error = s3
        .discover(&connection, &auth(&server))
        .await
        .expect_err("throttled discovery");
    assert_eq!(error.code, ErrorCode::Unreachable);
    assert!(error.message.contains("SlowDown"), "{}", error.message);
}
