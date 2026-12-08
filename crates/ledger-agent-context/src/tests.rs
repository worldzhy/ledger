use super::*;
use std::fs;

fn write_sales(project_dir: &Path) {
    fs::write(
        project_dir.join("sales.csv"),
        "id,amount,phone,note\n1,10,13800000000,alpha\n2,,13800000001,beta\n3,30,13800000002,gamma\n",
    )
    .expect("write csv");
}

fn write_pdf(path: &Path) {
    use lopdf::{dictionary, Document, Object, Stream};

    let mut document = Document::with_version("1.7");
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 24 Tf 72 720 Td (Hello ledger) Tj ET".to_vec(),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    document.save(path).expect("write pdf");
}

const DOCX_BODY: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>年度报告</w:t></w:r></w:p>
    <w:p><w:r><w:t>这是正文。</w:t></w:r></w:p>
    <w:tbl/>
  </w:body>
</w:document>"#;

fn write_docx(path: &Path) {
    use std::io::Write;

    let file = File::create(path).expect("docx file");
    let mut archive = zip::ZipWriter::new(file);
    archive
        .start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .expect("docx entry");
    archive.write_all(DOCX_BODY.as_bytes()).expect("docx body");
    archive.finish().expect("docx finish");
}

#[test]
fn context_profiles_pdf_and_docx_structure_only() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    write_pdf(&project_dir.join("report.pdf"));
    write_docx(&project_dir.join("notes.docx"));
    let policy = SamplePolicy {
        rows: 5,
        columns: vec![String::from("content")],
        allowed_endpoints: vec![String::from("local")],
    };

    let bundle = build(project_dir, &policy, true, 0).expect("context");
    assert_eq!(bundle.layers, "L0+L1+L2");
    assert!(bundle.text.contains("report.pdf"));
    assert!(bundle.text.contains("1 页"));
    assert!(bundle.text.contains("notes.docx"));
    assert!(bundle.text.contains("2 段"));
    assert!(!bundle.text.contains("年度报告"));
    assert!(!bundle.text.contains("这是正文"));

    let pdf = bundle
        .details
        .iter()
        .find(|detail| detail.path == "report.pdf")
        .expect("pdf detail");
    assert_eq!(pdf.layers, "L1+L2");
    assert_eq!(pdf.document.expect("pdf summary").pages, Some(1));
    assert_eq!(pdf.sampled_rows, 0);

    let docx = bundle
        .details
        .iter()
        .find(|detail| detail.path == "notes.docx")
        .expect("docx detail");
    assert_eq!(docx.sampled_rows, 0);
    let summary = docx.document.expect("docx summary");
    assert_eq!(summary.paragraphs, Some(2));
    assert_eq!(summary.headings, Some(1));
    assert_eq!(summary.tables, Some(1));
    assert_eq!(summary.characters, Some(9));
}

#[test]
fn broken_and_oversized_documents_fall_back_to_l1() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    fs::write(project_dir.join("broken.pdf"), b"not a pdf").expect("bad pdf");
    fs::write(project_dir.join("broken.docx"), b"not a zip").expect("bad docx");
    let large = File::create(project_dir.join("large.pdf")).expect("large pdf");
    large
        .set_len(MAX_DOCUMENT_PROFILE_BYTES + 1)
        .expect("large size");

    let bundle = build(project_dir, &SamplePolicy::default(), true, 0).expect("context");
    assert!(bundle.text.contains("PDF 无法解析"));
    assert!(bundle.text.contains("DOCX 无法解析"));
    assert!(bundle.text.contains("文档较大，未解析结构"));
    for detail in &bundle.details {
        assert_eq!(detail.layers, "L1");
        assert!(detail.document.is_none());
    }
}

#[test]
fn context_lists_workspace_metadata_and_profiles_csv() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    fs::write(project_dir.join("sales.csv"), "id,amount\n1,10\n2,\n3,30\n").expect("write csv");
    fs::create_dir_all(project_dir.join(".ledger")).expect("ledger dir");
    fs::write(project_dir.join(".ledger").join("secret.txt"), "hidden").expect("write");

    let bundle = build(project_dir, &SamplePolicy::default(), true, 0).expect("context");
    assert!(bundle.text.contains("sales.csv"));
    assert!(bundle.text.contains("行数 3"));
    assert!(bundle.text.contains("amount"));
    assert!(!bundle.text.contains("secret.txt"));
    assert_eq!(bundle.layers, "L0+L1+L2");
    assert!(bundle.sample_note.is_none());
    assert_eq!(bundle.sampled_rows, 0);
    assert_eq!(bundle.details.len(), 1);
    assert_eq!(bundle.details[0].layers, "L1+L2");
    assert_eq!(bundle.details[0].rows, 3);
    assert_eq!(bundle.bytes, bundle.text.len() as u64);
    assert_eq!(bundle.hash.len(), 64);
}

#[test]
fn context_profiles_excel_headers_and_rows() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    for (column, value) in ["id", "amount"].iter().enumerate() {
        sheet
            .write_string(0, column as u16, *value)
            .expect("header");
    }
    sheet.write_string(1, 0, "1").expect("cell");
    sheet.write_string(1, 1, "10").expect("cell");
    sheet.write_string(2, 0, "2").expect("cell");
    book.save(project_dir.join("sales.xlsx")).expect("xlsx");

    let bundle = build(project_dir, &SamplePolicy::default(), true, 0).expect("context");
    assert!(bundle.text.contains("sales.xlsx"));
    assert!(bundle.text.contains("行数 2"));
    assert!(bundle.text.contains("amount"));
}

fn write_records_json(project_dir: &Path) {
    fs::write(
        project_dir.join("records.json"),
        r#"[{"id":1,"amount":10,"phone":"13800000000","meta":{"k":"v"}},
            {"id":2,"amount":null,"phone":"13800000001","meta":{"k":"w"}}]"#,
    )
    .expect("write json");
}

#[test]
fn context_profiles_json_records() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    write_records_json(project_dir);

    let bundle = build(project_dir, &SamplePolicy::default(), true, 0).expect("context");
    assert!(bundle.text.contains("records.json"));
    assert!(bundle.text.contains("行数 2"));
    assert!(bundle.text.contains("id (number"));
    assert!(bundle.text.contains("meta (object"));
    assert!(bundle.text.contains("amount (number, 空 50.0%"));
    assert_eq!(bundle.details[0].columns, 4);
    assert_eq!(bundle.details[0].rows, 2);
    assert_eq!(bundle.details[0].layers, "L1+L2");
}

#[test]
fn json_samples_follow_the_whitelist_and_skip_sensitive_keys() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    write_records_json(project_dir);
    let policy = SamplePolicy {
        rows: 2,
        columns: vec![
            String::from("id"),
            String::from("phone"),
            String::from("meta"),
        ],
        allowed_endpoints: vec![String::from("local")],
    };

    let bundle = build(project_dir, &policy, true, 0).expect("context");
    assert_eq!(bundle.layers, "L0+L1+L2+L3");
    assert!(bundle.text.contains("列：id，meta"));
    assert!(!bundle.text.contains("13800000000"));
    assert_eq!(bundle.details[0].sampled_columns, vec!["id", "meta"]);
}

#[test]
fn context_profiles_json_lines_and_a_single_object() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    fs::write(
        project_dir.join("events.jsonl"),
        "{\"id\":1,\"kind\":\"a\"}\n\n{\"id\":2,\"kind\":\"b\",\"extra\":true}\n",
    )
    .expect("write jsonl");
    fs::write(
        project_dir.join("summary.json"),
        "{\"region\":\"cn\",\"total\":3}",
    )
    .expect("write json");

    let bundle = build(project_dir, &SamplePolicy::default(), true, 0).expect("context");
    assert!(bundle.text.contains("events.jsonl"));
    assert!(bundle.text.contains("行数 2"));
    assert!(bundle.text.contains("extra (bool"));
    assert!(bundle.text.contains("summary.json"));
    assert!(bundle.text.contains("行数 1"));
    assert!(bundle.text.contains("total (number"));
}

#[test]
fn malformed_and_oversized_json_are_not_profiled() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    fs::write(project_dir.join("broken.json"), "{not json").expect("write json");
    let file = fs::File::create(project_dir.join("big.json")).expect("create");
    file.set_len(MAX_JSON_PROFILE_BYTES + 1).expect("size");

    let bundle = build(project_dir, &SamplePolicy::default(), true, 0).expect("context");
    assert!(bundle.text.contains("JSON 无法读取"));
    assert!(bundle.text.contains("JSON 文件较大"));
    assert_eq!(bundle.details.len(), 2);
    assert!(bundle.details.iter().all(|detail| detail.rows == 0));
}

#[test]
fn samples_include_only_whitelisted_columns_and_drop_sensitive_names() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    write_sales(project_dir);
    let policy = SamplePolicy {
        rows: 2,
        columns: vec![
            String::from("id"),
            String::from("amount"),
            String::from("phone"),
            String::from("note"),
        ],
        allowed_endpoints: vec![String::from("local")],
    };

    let bundle = build(project_dir, &policy, true, 0).expect("context");
    assert_eq!(bundle.layers, "L0+L1+L2+L3");
    assert_eq!(bundle.sampled_rows, 2);
    assert!(bundle.text.contains("id,amount,note"));
    assert!(!bundle.text.contains("13800000000"));
    assert_eq!(
        bundle.details[0].sampled_columns,
        vec!["id", "amount", "note"]
    );
    assert_eq!(bundle.details[0].sampled_rows, 2);
}

#[test]
fn samples_are_withheld_for_endpoints_outside_the_allowlist() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    write_sales(project_dir);
    let policy = SamplePolicy {
        rows: 3,
        columns: vec![String::from("id"), String::from("note")],
        allowed_endpoints: vec![String::from("local")],
    };

    let bundle = build(project_dir, &policy, false, 0).expect("context");
    assert_eq!(bundle.layers, "L0+L1+L2");
    assert_eq!(bundle.sampled_rows, 0);
    assert!(bundle
        .sample_note
        .as_deref()
        .unwrap_or("")
        .contains("未发送样本"));

    let mut allowed = policy;
    allowed.allowed_endpoints.push(String::from("public"));
    let bundle = build(project_dir, &allowed, true, 0).expect("context");
    assert_eq!(bundle.layers, "L0+L1+L2+L3");
}

#[test]
fn no_allowed_endpoints_sends_no_samples_without_a_note() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    write_sales(project_dir);
    let policy = SamplePolicy {
        columns: vec![String::from("id"), String::from("note")],
        ..SamplePolicy::default()
    };

    let bundle = build(project_dir, &policy, true, 0).expect("context");
    assert_eq!(bundle.layers, "L0+L1+L2");
    assert_eq!(bundle.sampled_rows, 0);
    assert!(bundle.sample_note.is_none());
}

#[test]
fn an_empty_whitelist_sends_no_samples_even_when_allowed() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    write_sales(project_dir);
    let policy = SamplePolicy {
        allowed_endpoints: vec![String::from("local")],
        ..SamplePolicy::default()
    };

    let bundle = build(project_dir, &policy, true, 0).expect("context");
    assert_eq!(bundle.layers, "L0+L1+L2");
    assert!(bundle
        .sample_note
        .as_deref()
        .unwrap_or("")
        .contains("白名单"));
}

#[test]
fn content_sensitive_columns_are_withheld_from_samples() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    fs::write(
        project_dir.join("clients.csv"),
        "id,contact,birthday\n1,alice@example.com,1990-01-01\n2,bob@example.com,1991-02-02\n3,carol@example.com,1992-03-03\n",
    )
    .expect("write csv");
    let policy = SamplePolicy {
        rows: 3,
        columns: vec![
            String::from("id"),
            String::from("contact"),
            String::from("birthday"),
        ],
        allowed_endpoints: vec![String::from("local")],
    };

    let bundle = build(project_dir, &policy, true, 0).expect("context");
    assert_eq!(bundle.details[0].sensitive_columns, vec!["contact"]);
    assert_eq!(bundle.details[0].sampled_columns, vec!["id"]);
    assert!(bundle.text.contains("id\n1\n2\n3"));
    assert!(!bundle.text.contains("alice@example.com"));
    assert!(bundle
        .sample_note
        .as_deref()
        .unwrap_or_default()
        .contains("敏感"));
}

#[test]
fn a_sparse_secret_still_withholds_the_whole_column() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    // Only one row carries a secret; a majority vote would leak it.
    fs::write(
        project_dir.join("notes.csv"),
        "id,note\n1,hello\n2,world\n3,sk-live-abcdef123456\n",
    )
    .expect("write csv");
    let policy = SamplePolicy {
        rows: 3,
        columns: vec![String::from("id"), String::from("note")],
        allowed_endpoints: vec![String::from("local")],
    };

    let bundle = build(project_dir, &policy, true, 0).expect("context");
    assert_eq!(bundle.details[0].sensitive_columns, vec!["note"]);
    assert_eq!(bundle.details[0].sampled_columns, vec!["id"]);
    assert!(!bundle.text.contains("sk-live-abcdef123456"));
}

#[test]
fn l2_reports_cardinality_and_format_rates() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    fs::write(
        project_dir.join("clients.csv"),
        "email,birthday\na@example.com,1990-01-01\na@example.com,1991-02-02\nb@example.com,not-a-date\nc@example.com,1992-03-03\n",
    )
    .expect("write csv");

    let bundle = build(project_dir, &SamplePolicy::default(), true, 0).expect("context");
    assert!(bundle.text.contains("唯一 3"));
    assert!(bundle.text.contains("email 格式 100.0%"));
    assert!(bundle.text.contains("date 格式 75.0%"));
}

#[test]
fn sample_rows_are_clamped_to_five() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    let mut text = String::from("id\n");
    for row in 1..=10 {
        text.push_str(&format!("{row}\n"));
    }
    fs::write(project_dir.join("rows.csv"), text).expect("write csv");
    let policy = SamplePolicy {
        rows: 99,
        columns: vec![String::from("id")],
        allowed_endpoints: vec![String::from("local")],
    };

    let bundle = build(project_dir, &policy, true, 0).expect("context");
    assert_eq!(bundle.sampled_rows, 5);
    assert_eq!(bundle.details[0].sampled_rows, 5);
}

#[test]
fn explicit_file_reads_reject_traversal() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path().join("project");
    fs::create_dir(&project_dir).expect("project dir");
    fs::write(directory.path().join("outside.txt"), "outside-secret").expect("outside file");
    for relative in ["../outside.txt", "a/../../outside.txt"] {
        assert!(
            read_explicit_file(&project_dir, relative, 1024).is_err(),
            "{relative} must not read the outside file"
        );
    }
}

#[test]
fn token_estimate_counts_cjk_per_character_and_ascii_per_four() {
    assert_eq!(estimate_tokens(""), 0);
    assert_eq!(estimate_tokens("abcd"), 1);
    assert_eq!(estimate_tokens("abcde"), 2);
    assert_eq!(estimate_tokens("中文"), 2);
    assert_eq!(estimate_tokens("ab中文"), 3);
}

#[test]
fn budget_keeps_column_names_before_paths() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    let headers: Vec<String> = (0..60).map(|index| format!("column{index}")).collect();
    for index in 0..6 {
        fs::write(
            project_dir.join(format!("table{index}.csv")),
            format!("{}\n1,2\n", headers.join(",")),
        )
        .expect("write csv");
    }

    let blank = tempfile::tempdir().expect("blank dir");
    let header_tokens = build(blank.path(), &SamplePolicy::default(), true, 0)
        .expect("context")
        .estimated_tokens;
    let unlimited = build(project_dir, &SamplePolicy::default(), true, 0).expect("context");
    assert_eq!(unlimited.details.len(), 6);

    // Enough for roughly two full entries; the rest must degrade, not vanish.
    let per_file = (unlimited.estimated_tokens - header_tokens) / 6;
    let budget = (header_tokens + per_file * 2) as u32;
    let compressed = build(project_dir, &SamplePolicy::default(), true, budget).expect("context");
    assert_eq!(compressed.details.len(), 6);
    assert_eq!(compressed.trimmed_files, 0);
    assert!(compressed.compressed_files >= 1);
    assert!(compressed.text.contains("列："));
    assert!(compressed.text.contains("table5.csv"));
}

#[test]
fn unlisted_summary_groups_files_by_directory() {
    let files = vec![
        prepared_file("data/a.csv", "csv", 1024),
        prepared_file("data/b.csv", "csv", 2048),
        prepared_file("reports/c.pdf", "pdf", 5 * 1024 * 1024),
    ];
    let summary = summarize_unlisted(&files);
    assert!(summary.full.contains("data 2 个"));
    assert!(summary.full.contains("csv 2"));
    assert!(summary.full.contains("reports 1 个"));
    assert!(summary.full.contains("pdf 1"));
    assert!(summary.full.contains("5.0 MB"));
    assert!(summary.short.contains("未展开 3 个文件"));
}

#[test]
fn shared_columns_only_reports_reused_names() {
    let shared = shared_columns(&[
        vec![String::from("id"), String::from("amount")],
        vec![String::from("id"), String::from("region")],
    ])
    .expect("shared columns");
    assert!(shared.contains("id（2 个文件）"));
    assert!(!shared.contains("amount"));

    assert!(shared_columns(&[vec![String::from("id")]]).is_none());
}

#[test]
fn budget_aggregates_unlisted_directories_before_dropping() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    for index in 0..20 {
        fs::write(
            project_dir.join(format!("data{index}.csv")),
            "id,amount\n1,10\n",
        )
        .expect("write csv");
    }
    let blank = tempfile::tempdir().expect("blank dir");
    let header_tokens = build(blank.path(), &SamplePolicy::default(), true, 0)
        .expect("context")
        .estimated_tokens;

    // The water lines fit only a few full entries, so the rest must be
    // summarized instead of silently omitted.
    let budget = (header_tokens + 40) as u32;
    let bundle = build(project_dir, &SamplePolicy::default(), true, budget).expect("context");
    assert!(bundle.compressed_files > 0);
    assert!(
        bundle.text.contains("未展开") || bundle.trimmed_files > 0,
        "unlisted files must be summarized or reported"
    );
}

fn prepared_file(path: &str, kind: &str, size: u64) -> PreparedFile {
    PreparedFile {
        kind: kind.to_string(),
        size,
        headers: Vec::new(),
        line: String::new(),
        columns: String::new(),
        compact: String::new(),
        detail: ContextFileDetail {
            path: path.to_string(),
            layers: String::from("L1"),
            columns: 0,
            rows: 0,
            sampled_rows: 0,
            sampled_columns: Vec::new(),
            sensitive_columns: Vec::new(),
            estimated_tokens: 0,
            document: None,
        },
        sample: None,
    }
}

#[test]
fn token_budget_trims_files_and_reports_the_remainder() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    for index in 0..6 {
        fs::write(
            project_dir.join(format!("data{index}.csv")),
            "id,amount,region\n1,10,east\n2,20,west\n",
        )
        .expect("write csv");
    }

    let unlimited = build(project_dir, &SamplePolicy::default(), true, 0).expect("context");
    assert_eq!(unlimited.trimmed_files, 0);
    assert_eq!(unlimited.details.len(), 6);

    let budget = (unlimited.estimated_tokens / 2).max(1) as u32;
    let trimmed = build(project_dir, &SamplePolicy::default(), true, budget).expect("context");
    assert_eq!(trimmed.token_budget, Some(budget as u64));
    assert!(trimmed.details.len() < trimmed.file_count);
    assert!(trimmed.trimmed_files > 0);
    assert!(trimmed.text.contains("其余"));
}

#[test]
fn token_budget_drops_samples_before_metadata() {
    let directory = tempfile::tempdir().expect("temp dir");
    let project_dir = directory.path();
    let headers: Vec<String> = (0..20).map(|index| format!("c{index}")).collect();
    let value = "x".repeat(100);
    let mut csv = headers.join(",");
    for _ in 0..6 {
        csv.push('\n');
        let row: Vec<&str> = headers.iter().map(|_| value.as_str()).collect();
        csv.push_str(&row.join(","));
    }
    fs::write(project_dir.join("wide.csv"), csv).expect("write csv");
    let policy = SamplePolicy {
        rows: 5,
        columns: headers.clone(),
        allowed_endpoints: vec![String::from("local")],
    };

    let unlimited = build(project_dir, &policy, true, 0).expect("context");
    assert_eq!(unlimited.sampled_rows, 5);

    // Twice the metadata cost lets every full entry fit, while the long
    // sample still cannot.
    let metadata_only = build(project_dir, &SamplePolicy::default(), true, 0).expect("context");
    let budget = (metadata_only.estimated_tokens * 2 + 10) as u32;
    let trimmed = build(project_dir, &policy, true, budget).expect("context");
    assert_eq!(trimmed.sampled_rows, 0);
    assert!(trimmed
        .sample_note
        .as_deref()
        .unwrap_or_default()
        .contains("预算"));
    assert!(!trimmed.details.is_empty());
    assert!(trimmed
        .details
        .iter()
        .all(|detail| !detail.layers.contains("L3")));
}
