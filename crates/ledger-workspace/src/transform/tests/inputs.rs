use super::*;

#[test]
fn registers_and_validates_workspace_file_input() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    // A deterministic normalization flow: a raw contacts parquet is the
    // input; the run writes a normalized result.
    write_parquet(&project_dir.join("inputs/contacts.parquet"));
    write_parquet(&project_dir.join("outputs/result.parquet"));
    let input_hash = store::hash_file(&project_dir.join("inputs/contacts.parquet")).expect("hash");
    let input = TransformInput::Table {
        table: DatasetRef::ProjectFile {
            path: String::from("inputs/contacts.parquet"),
            sha256: input_hash,
        },
        alias: None,
    };

    let record = register_output(project_dir, None, None, vec![input.clone()], false).record;

    assert_eq!(record.status, TransformStatus::Succeeded);
    assert_eq!(record.inputs, vec![input]);
    assert!(record.semantic_hash.is_some());
    // Same flow without declared inputs yields a different logical hash.
    let without = register_output(project_dir, None, None, Vec::new(), false).record;
    assert_ne!(record.semantic_hash, without.semantic_hash);
}

#[test]
fn different_inputs_change_semantic_hash() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));

    let make_input = |file: &str, content: &[u8]| {
        let path = project_dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        let sha256 = store::hash_file(&path).unwrap();
        TransformInput::Table {
            table: DatasetRef::ProjectFile {
                path: file.to_string(),
                sha256,
            },
            alias: None,
        }
    };
    let input_a = make_input("inputs/a.bin", b"alpha");
    let input_b = make_input("inputs/b.bin", b"beta");

    let a = register_output(project_dir, None, None, vec![input_a], false).record;
    let b = register_output(project_dir, None, None, vec![input_b], false).record;
    assert_ne!(a.semantic_hash, b.semantic_hash);
}

#[test]
fn tampered_input_hash_marks_record_failed() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("inputs/contacts.parquet"));
    write_parquet(&project_dir.join("outputs/result.parquet"));
    let input = TransformInput::Table {
        table: DatasetRef::ProjectFile {
            path: String::from("inputs/contacts.parquet"),
            sha256: "0".repeat(64),
        },
        alias: None,
    };

    let record = register_output(project_dir, None, None, vec![input], false).record;

    assert_eq!(record.status, TransformStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::InputChanged));
    assert!(record.inputs.is_empty());
    assert!(record.semantic_hash.is_none());
    assert!(record.review_counts.is_none());
}

#[test]
fn missing_referenced_workspace_file_marks_failed() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));
    let input = TransformInput::Table {
        table: DatasetRef::ProjectFile {
            path: String::from("inputs/missing.parquet"),
            sha256: "0".repeat(64),
        },
        alias: None,
    };

    let record = register_output(project_dir, None, None, vec![input], false).record;

    assert_eq!(record.status, TransformStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::ResourceNotFound));
}

#[test]
fn validates_transform_result_input() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));

    // The first transform result becomes an input of a second one.
    let first = register_output(project_dir, None, None, Vec::new(), false).record;
    let valid = TransformInput::TransformResult {
        transform_id: first.transform_id.clone(),
        semantic_hash: first.semantic_hash.clone().expect("logical hash"),
    };
    let second = register_output(project_dir, None, None, vec![valid.clone()], false).record;
    assert_eq!(second.status, TransformStatus::Succeeded);
    assert_eq!(second.inputs, vec![valid]);

    // Referencing a nonexistent transform fails validation.
    let bogus = TransformInput::TransformResult {
        transform_id: String::from("does-not-exist"),
        semantic_hash: "0".repeat(64),
    };
    let third = register_output(project_dir, None, None, vec![bogus], false).record;
    assert_eq!(third.status, TransformStatus::Failed);
    assert_eq!(third.error_code, Some(ErrorCode::ResourceNotFound));

    // A prior result whose semantic hash no longer matches is a changed input.
    let stale = TransformInput::TransformResult {
        transform_id: first.transform_id.clone(),
        semantic_hash: "0".repeat(64),
    };
    let fourth = register_output(project_dir, None, None, vec![stale], false).record;
    assert_eq!(fourth.status, TransformStatus::Failed);
    assert_eq!(fourth.error_code, Some(ErrorCode::InputChanged));
}

#[test]
fn validates_transform_result_table_input() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));

    let first = register_output(project_dir, None, None, Vec::new(), false).record;
    let valid = TransformInput::Table {
        table: DatasetRef::TransformResult {
            transform_id: first.transform_id.clone(),
            semantic_hash: first.semantic_hash.clone().expect("semantic hash"),
        },
        alias: None,
    };
    let second = register_output(project_dir, None, None, vec![valid], false).record;
    assert_eq!(second.status, TransformStatus::Succeeded);

    // A stale semantic hash voids the downstream result.
    let stale = TransformInput::Table {
        table: DatasetRef::TransformResult {
            transform_id: first.transform_id.clone(),
            semantic_hash: "0".repeat(64),
        },
        alias: None,
    };
    let third = register_output(project_dir, None, None, vec![stale], false).record;
    assert_eq!(third.status, TransformStatus::Failed);
    assert_eq!(third.error_code, Some(ErrorCode::InputChanged));
}
