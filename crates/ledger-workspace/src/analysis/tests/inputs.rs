use super::*;

#[test]
fn registers_and_validates_workspace_file_input() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    // A deterministic normalization flow: a raw contacts parquet is the
    // input; the run writes a normalized result plus an inputs manifest.
    write_parquet(&project_dir.join("inputs/contacts.parquet"));
    write_parquet(&project_dir.join("outputs/result.parquet"));
    let input_hash = store::hash_file(&project_dir.join("inputs/contacts.parquet")).expect("hash");
    let input = AnalysisInput::Table {
        table: DataSetRef::ProjectFile {
            path: String::from("inputs/contacts.parquet"),
            sha256: input_hash,
        },
    };
    write_inputs_manifest(
        &project_dir.join("outputs/inputs.json"),
        std::slice::from_ref(&input),
    );

    let record = register_from_run(
        project_dir,
        &spec_with_inputs("outputs/inputs.json"),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register")
    .record;

    assert_eq!(record.status, AnalysisStatus::Succeeded);
    assert_eq!(record.inputs, vec![input]);
    assert!(record.semantic_hash.is_some());
    // Same flow/params without declared inputs yields a different logical hash.
    let without = register_from_run(
        project_dir,
        &analysis_spec(false),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register without inputs")
    .record;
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
        AnalysisInput::Table {
            table: DataSetRef::ProjectFile {
                path: file.to_string(),
                sha256,
            },
        }
    };
    let input_a = make_input("inputs/a.bin", b"alpha");
    let input_b = make_input("inputs/b.bin", b"beta");
    write_inputs_manifest(&project_dir.join("outputs/inputs-a.json"), &[input_a]);
    write_inputs_manifest(&project_dir.join("outputs/inputs-b.json"), &[input_b]);

    let a = register_from_run(
        project_dir,
        &spec_with_inputs("outputs/inputs-a.json"),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("a")
    .record;
    let b = register_from_run(
        project_dir,
        &spec_with_inputs("outputs/inputs-b.json"),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("b")
    .record;
    assert_ne!(a.semantic_hash, b.semantic_hash);
}

#[test]
fn tampered_input_hash_marks_record_failed() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("inputs/contacts.parquet"));
    write_parquet(&project_dir.join("outputs/result.parquet"));
    let input = AnalysisInput::Table {
        table: DataSetRef::ProjectFile {
            path: String::from("inputs/contacts.parquet"),
            sha256: "0".repeat(64),
        },
    };
    write_inputs_manifest(&project_dir.join("outputs/inputs.json"), &[input]);

    let record = register_from_run(
        project_dir,
        &spec_with_inputs("outputs/inputs.json"),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register")
    .record;

    assert_eq!(record.status, AnalysisStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::InputChanged));
    assert!(record.inputs.is_empty());
    assert!(record.semantic_hash.is_none());
    assert!(record.review_counts.is_none());
}

#[test]
fn missing_input_manifest_marks_record_failed() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));

    let record = register_from_run(
        project_dir,
        &spec_with_inputs("outputs/inputs.json"),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register")
    .record;

    assert_eq!(record.status, AnalysisStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::Internal));
    assert!(record.inputs.is_empty());
}

#[test]
fn missing_referenced_workspace_file_marks_failed() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));
    let input = AnalysisInput::Table {
        table: DataSetRef::ProjectFile {
            path: String::from("inputs/missing.parquet"),
            sha256: "0".repeat(64),
        },
    };
    write_inputs_manifest(&project_dir.join("outputs/inputs.json"), &[input]);

    let record = register_from_run(
        project_dir,
        &spec_with_inputs("outputs/inputs.json"),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("register")
    .record;

    assert_eq!(record.status, AnalysisStatus::Failed);
    assert_eq!(record.error_code, Some(ErrorCode::ResourceNotFound));
}

#[test]
fn validates_analysis_result_input() {
    let root = tempfile::tempdir().expect("temp dir");
    let project_dir = root.path();
    write_parquet(&project_dir.join("outputs/result.parquet"));

    // The first analysis becomes an input of a second one.
    let first = register_from_run(
        project_dir,
        &analysis_spec(false),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("first")
    .record;
    let valid = AnalysisInput::AnalysisResult {
        analysis_id: first.analysis_id.clone(),
        semantic_hash: first.semantic_hash.clone().expect("logical hash"),
    };
    write_inputs_manifest(
        &project_dir.join("outputs/inputs.json"),
        std::slice::from_ref(&valid),
    );
    let second = register_from_run(
        project_dir,
        &spec_with_inputs("outputs/inputs.json"),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("second")
    .record;
    assert_eq!(second.status, AnalysisStatus::Succeeded);
    assert_eq!(second.inputs, vec![valid]);

    // Referencing a nonexistent analysis fails validation.
    let bogus = AnalysisInput::AnalysisResult {
        analysis_id: String::from("does-not-exist"),
        semantic_hash: "0".repeat(64),
    };
    write_inputs_manifest(&project_dir.join("outputs/inputs-bogus.json"), &[bogus]);
    let third = register_from_run(
        project_dir,
        &spec_with_inputs("outputs/inputs-bogus.json"),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("third")
    .record;
    assert_eq!(third.status, AnalysisStatus::Failed);
    assert_eq!(third.error_code, Some(ErrorCode::ResourceNotFound));

    // A prior result whose semantic hash no longer matches is a changed input.
    let stale = AnalysisInput::AnalysisResult {
        analysis_id: first.analysis_id.clone(),
        semantic_hash: "0".repeat(64),
    };
    write_inputs_manifest(&project_dir.join("outputs/inputs-stale.json"), &[stale]);
    let fourth = register_from_run(
        project_dir,
        &spec_with_inputs("outputs/inputs-stale.json"),
        PHONE_DEDUPE_COMMAND,
        run_context(Some(0)),
        &BTreeMap::new(),
    )
    .expect("fourth")
    .record;
    assert_eq!(fourth.status, AnalysisStatus::Failed);
    assert_eq!(fourth.error_code, Some(ErrorCode::InputChanged));
}
