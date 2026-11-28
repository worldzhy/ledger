use super::*;

#[tokio::test]
async fn query_preview_reports_truncation_and_writes_the_result_file() {
    let root = tempfile::tempdir().expect("temp");
    let result = root.path().join("result.parquet");
    let request = QueryRequest {
        output: QueryOutput::Preview {
            path: result.to_string_lossy().into_owned(),
            max_rows: 1,
        },
        ..preview_request(&result)
    };
    let response = handle(&line(Request::Query(request)), &registry()).await;
    match query_body(&response) {
        QueryResponse::Preview {
            columns,
            row_count,
            truncated,
            sha256,
            ..
        } => {
            assert_eq!(columns.len(), 2);
            assert_eq!(*row_count, 1);
            assert!(truncated);
            assert_eq!(sha256.len(), 64);
        }
        other => panic!("expected a preview result, got {other:?}"),
    }
    assert!(result.is_file());
}

#[tokio::test]
async fn query_materialized_within_the_cap_writes_every_row() {
    let root = tempfile::tempdir().expect("temp");
    let result = root.path().join("result.parquet");
    let request = materialized_request(&result);
    let response = handle(&line(Request::Query(request)), &registry()).await;
    match query_body(&response) {
        QueryResponse::Materialized {
            columns, row_count, ..
        } => {
            assert_eq!(columns.len(), 2);
            assert_eq!(*row_count, 2);
        }
        other => panic!("expected a materialized result, got {other:?}"),
    }
    assert!(result.is_file());
}

#[tokio::test]
async fn a_materialized_query_above_the_cap_reports_too_large_and_removes_the_file() {
    let root = tempfile::tempdir().expect("temp");
    let result = root.path().join("result.parquet");
    std::fs::write(&result, b"stale").expect("stale result");
    let registry = Registry::new(vec![Arc::new(OutOfCapConnector {
        calls: AtomicUsize::new(0),
    })])
    .expect("registry");
    let request = QueryRequest {
        output: QueryOutput::Materialized {
            path: result.to_string_lossy().into_owned(),
            max_rows: 1,
        },
        ..materialized_request(&result)
    };
    let response = handle(&line(Request::Query(request)), &registry).await;
    assert_eq!(error_code(&response), ErrorCode::TooLarge);
    assert!(!result.exists(), "a capped query leaves no result file");
}
