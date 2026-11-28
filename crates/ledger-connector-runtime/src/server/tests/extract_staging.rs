use super::*;

#[tokio::test]
async fn extract_writes_only_inside_the_given_staging_directory() {
    let root = tempfile::tempdir().expect("temp");
    let staging = root.path().join("staging");
    let response = handle(
        &line(Request::Extract(extract_request(&staging))),
        &registry(),
    )
    .await;
    let body = extract_body(&response);
    assert_eq!(body.row_count, 2);
    assert_eq!(body.files.len(), 1);
    assert_eq!(body.files[0].path, "part-0001.parquet");
    assert_eq!(body.files[0].row_count, 2);
    assert_eq!(body.schema_hash.len(), 64);
    assert_eq!(body.watermark_after, Some(json!({ "offset": 2 })));
    assert!(staging.join("part-0001.parquet").is_file());

    let mut entries = std::fs::read_dir(root.path()).expect("entries");
    let only = entries.next().expect("one entry").expect("entry");
    assert_eq!(only.file_name(), "staging");
    assert!(
        entries.next().is_none(),
        "nothing outside the staging directory"
    );
}

#[tokio::test]
async fn escaping_prefixes_and_relative_directories_are_rejected_before_writing() {
    let root = tempfile::tempdir().expect("temp");
    let staging = root.path().join("staging");

    let mut request = extract_request(&staging);
    request.file_prefix = String::from("../escape");
    let response = handle(&line(Request::Extract(request)), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::InvalidRequest);
    assert!(!root.path().join("escape-0001.parquet").exists());
    assert!(!staging.exists());

    let mut request = extract_request(&staging);
    request.staging_dir = String::from("relative/staging");
    let response = handle(&line(Request::Extract(request)), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn extract_above_the_row_cap_fails_without_keeping_the_file() {
    let root = tempfile::tempdir().expect("temp");
    let staging = root.path().join("staging");
    let mut request = extract_request(&staging);
    request.max_rows = 1;
    let response = handle(&line(Request::Extract(request)), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::TooLarge);
    assert!(!staging.join("part-0001.parquet").exists());
    let mut entries = std::fs::read_dir(&staging).expect("staging");
    assert!(entries.next().is_none(), "no partial part may remain");
}

#[test]
fn the_cleanup_guard_removes_the_file_until_disarmed() {
    let root = tempfile::tempdir().expect("temp");

    let kept = root.path().join("kept-0001.parquet");
    std::fs::write(&kept, b"x").expect("file");
    {
        let mut cleanup = FileCleanup::new(kept.clone());
        cleanup.disarm();
        drop(cleanup);
    }
    assert!(kept.is_file());

    let removed = root.path().join("removed-0001.parquet");
    std::fs::write(&removed, b"x").expect("file");
    drop(FileCleanup::new(removed.clone()));
    assert!(!removed.exists());
}
