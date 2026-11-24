use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

use calamine::{open_workbook_auto, Data, Reader};
use ledger_core::{ContextFileDetail, SamplePolicy};
use walkdir::{DirEntry, WalkDir};

use crate::error::ToolError;
use crate::store;

const MAX_FILES: usize = 200;
const MAX_PROFILE_ROWS: u64 = 10_000;
const MAX_COLUMNS: usize = 40;
/// Excel workbooks are parsed in-process, so only profile modest files.
const MAX_EXCEL_PROFILE_BYTES: u64 = 64 * 1024 * 1024;
/// ADR-008 caps L3 at five rows per file.
const MAX_SAMPLE_ROWS: u32 = 5;

/// Version of the sampling and masking rules; recorded with every model call.
pub const RULES_VERSION: &str = "context-v1";

/// Column-name markers that keep a column out of L3 even when a project lists
/// it in the whitelist. Matching ignores case, punctuation and separators, so
/// `phone_number`, `PhoneNumber` and `PHONE-NUMBER` all match.
const SENSITIVE_MARKERS: &[&str] = &[
    "phone",
    "mobile",
    "telephone",
    "手机",
    "电话",
    "identity",
    "idcard",
    "idnumber",
    "passport",
    "身份证",
    "证件",
    "护照",
    "email",
    "mail",
    "邮箱",
    "card",
    "iban",
    "account",
    "卡号",
    "账号",
    "账户",
    "address",
    "住址",
    "地址",
    "password",
    "passwd",
    "secret",
    "token",
    "apikey",
    "密码",
    "密钥",
];

/// L0 + L1 + L2 context, plus L3 samples only when the project policy allows
/// them (ADR-008).
pub struct ContextBundle {
    pub text: String,
    pub file_count: usize,
    pub bytes: u64,
    pub hash: String,
    pub layers: String,
    /// Why enabled samples were withheld, if they were.
    pub sample_note: Option<String>,
    pub sampled_rows: u64,
    pub details: Vec<ContextFileDetail>,
}

struct FileInfo {
    relative: String,
    kind: String,
    size: u64,
    profile: Option<CsvProfile>,
    note: Option<&'static str>,
}

struct CsvProfile {
    headers: Vec<String>,
    rows: u64,
    capped: bool,
    nulls: Vec<u64>,
    /// Up to five non-empty values per column, used only to infer a kind.
    column_samples: Vec<Vec<String>>,
    /// The first rows of the file, used only for L3 when allowed.
    row_samples: Vec<Vec<String>>,
}

pub fn build(
    workspace: &Path,
    samples: &SamplePolicy,
    private_endpoint: bool,
) -> Result<ContextBundle, ToolError> {
    let instructions = "\
你是 ledger 的本机数据助手。规则：
1. 工作区文件只能通过工具访问；需要外部数据时调用 db.query 或 data.fetch，不要向用户索要密码或密钥。
2. 不要编造数据、行数或列名；不确定时先查询元数据。
3. 工具结果保存在工作区 .ledger 下，回答时引用工作区相对路径。
4. 执行期默认没有网络；不要声称自己已经联网或已经运行容器命令。
5. 用中文回答，简洁说明依据与尚未确认的部分。
6. 样本只来自项目策略的白名单列；没有白名单就没有数据行。";

    let mut files = Vec::new();
    let mut file_count = 0usize;

    for item in WalkDir::new(workspace)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| !is_excluded(entry))
    {
        let entry = match item {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if !entry.file_type().is_file() {
            continue;
        }
        file_count += 1;
        if files.len() >= MAX_FILES {
            continue;
        }
        files.push(inspect(workspace, &entry));
    }

    files.sort_by(|left, right| left.relative.cmp(&right.relative));

    let (send_samples, sample_note) = sample_decision(samples, private_endpoint);
    let limit = samples.rows.clamp(1, MAX_SAMPLE_ROWS) as usize;
    let allowed_names: HashSet<String> = samples
        .columns
        .iter()
        .map(|column| normalized(column))
        .filter(|name| !name.is_empty())
        .collect();

    let mut text = String::from(instructions);
    text.push_str("\n\n## 工作区元数据\n");
    text.push_str(&format!(
        "文件总数：{file_count}（以下仅列出前 {} 个）\n",
        files.len()
    ));
    for file in &files {
        text.push_str("- ");
        text.push_str(&render_file(file));
        text.push('\n');
    }

    let mut details = Vec::with_capacity(files.len());
    let mut blocks = Vec::new();
    let mut sampled_rows = 0u64;

    for file in &files {
        let mut detail = ContextFileDetail {
            path: file.relative.clone(),
            layers: String::from("L1"),
            columns: 0,
            rows: 0,
            sampled_rows: 0,
            sampled_columns: Vec::new(),
        };
        if let Some(profile) = &file.profile {
            detail.layers = String::from("L1+L2");
            detail.columns = profile.headers.len() as u64;
            detail.rows = profile.rows;
            if send_samples {
                let selected = selected_columns(profile, &allowed_names);
                let rows = limit.min(profile.row_samples.len());
                if !selected.is_empty() && rows > 0 {
                    if let Some(block) = render_sample(&file.relative, profile, &selected, rows) {
                        detail.layers = String::from("L1+L2+L3");
                        detail.sampled_rows = rows as u64;
                        detail.sampled_columns = selected
                            .iter()
                            .map(|index| profile.headers[*index].clone())
                            .collect();
                        sampled_rows += rows as u64;
                        blocks.push(block);
                    }
                }
            }
        }
        details.push(detail);
    }

    if !blocks.is_empty() {
        text.push_str("\n## 样本（L3）\n");
        text.push_str("只包含项目策略显式允许的列；命中敏感列名的列已剔除。\n\n");
        for block in blocks {
            text.push_str(&block);
        }
    }

    let layers = if sampled_rows > 0 {
        String::from("L0+L1+L2+L3")
    } else {
        String::from("L0+L1+L2")
    };
    let bytes = text.len() as u64;
    let hash = store::sha256_hex(text.as_bytes());
    Ok(ContextBundle {
        text,
        file_count,
        bytes,
        hash,
        layers,
        sample_note,
        sampled_rows,
        details,
    })
}

fn inspect(workspace: &Path, entry: &DirEntry) -> FileInfo {
    let path = entry.path();
    let relative = store::relative_path(workspace, path);
    let extension = path
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let kind = if extension.is_empty() {
        String::from("file")
    } else {
        extension.clone()
    };
    let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
    let mut info = FileInfo {
        relative,
        kind,
        size,
        profile: None,
        note: None,
    };
    if extension == "csv" {
        match profile_csv(path) {
            Ok(profile) => info.profile = Some(profile),
            Err(note) => info.note = Some(note),
        }
    } else if extension == "xlsx" || extension == "xls" {
        if size > MAX_EXCEL_PROFILE_BYTES {
            info.note = Some("Excel 文件较大，未解析列信息");
        } else {
            match profile_excel(path) {
                Ok(profile) => info.profile = Some(profile),
                Err(note) => info.note = Some(note),
            }
        }
    }
    info
}

fn render_file(file: &FileInfo) -> String {
    let mut line = format!("{} | {} | {} B", file.relative, file.kind, file.size);
    if let Some(profile) = &file.profile {
        let row_text = if profile.capped {
            format!("≥{MAX_PROFILE_ROWS}")
        } else {
            profile.rows.to_string()
        };
        line.push_str(&format!(" | 行数 {row_text} | 列："));
        for (index, header) in profile.headers.iter().take(MAX_COLUMNS).enumerate() {
            if index > 0 {
                line.push('，');
            }
            let null_rate = if profile.rows == 0 {
                0.0
            } else {
                profile.nulls[index] as f64 / profile.rows as f64 * 100.0
            };
            line.push_str(&format!(
                "{header} ({}, 空 {null_rate:.1}%)",
                infer_kind(&profile.column_samples[index])
            ));
        }
        if profile.headers.len() > MAX_COLUMNS {
            line.push_str("，…");
        }
    } else if let Some(note) = file.note {
        line.push_str(" | ");
        line.push_str(note);
    }
    line
}

fn profile_csv(path: &Path) -> Result<CsvProfile, &'static str> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .has_headers(true)
        .from_path(path)
        .map_err(|_| "CSV 无法读取")?;
    let headers: Vec<String> = reader
        .headers()
        .map_err(|_| "CSV 无表头")?
        .iter()
        .map(str::to_string)
        .collect();
    let width = headers.len().min(MAX_COLUMNS);

    let mut rows = 0u64;
    let mut nulls = vec![0u64; width];
    let mut column_samples = vec![Vec::new(); width];
    let mut row_samples: Vec<Vec<String>> = Vec::new();

    for record in reader.records() {
        let record = match record {
            Ok(record) => record,
            Err(_) => break,
        };
        rows += 1;
        let mut row = Vec::with_capacity(width);
        for index in 0..width {
            let value = record.get(index).unwrap_or("").trim();
            if value.is_empty() {
                nulls[index] += 1;
            } else if column_samples[index].len() < MAX_SAMPLE_ROWS as usize {
                column_samples[index].push(value.to_string());
            }
            row.push(value.to_string());
        }
        if row_samples.len() < MAX_SAMPLE_ROWS as usize {
            row_samples.push(row);
        }
        if rows >= MAX_PROFILE_ROWS {
            break;
        }
    }

    Ok(CsvProfile {
        headers,
        rows,
        capped: rows >= MAX_PROFILE_ROWS,
        nulls,
        column_samples,
        row_samples,
    })
}

fn profile_excel(path: &Path) -> Result<CsvProfile, &'static str> {
    let mut workbook = open_workbook_auto(path).map_err(|_| "Excel 无法读取")?;
    let range = workbook
        .worksheet_range_at(0)
        .ok_or("Excel 没有工作表")?
        .map_err(|_| "Excel 工作表无法读取")?;

    let mut sheet_rows = range.rows();
    let mut headers: Vec<String> = match sheet_rows.next() {
        Some(row) => row.iter().map(excel_cell).collect(),
        None => Vec::new(),
    };
    while headers
        .last()
        .is_some_and(|header| header.trim().is_empty())
    {
        headers.pop();
    }
    let width = headers.len().min(MAX_COLUMNS);
    headers.truncate(width);

    let mut rows = 0u64;
    let mut nulls = vec![0u64; width];
    let mut column_samples = vec![Vec::new(); width];
    let mut row_samples: Vec<Vec<String>> = Vec::new();

    for row in sheet_rows {
        let mut values = Vec::with_capacity(width);
        for index in 0..width {
            values.push(
                row.get(index)
                    .map(excel_cell)
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            );
        }
        if values.iter().all(|value| value.is_empty()) {
            continue;
        }
        rows += 1;
        for (index, value) in values.iter().enumerate() {
            if value.is_empty() {
                nulls[index] += 1;
            } else if column_samples[index].len() < MAX_SAMPLE_ROWS as usize {
                column_samples[index].push(value.clone());
            }
        }
        if row_samples.len() < MAX_SAMPLE_ROWS as usize {
            row_samples.push(values);
        }
        if rows >= MAX_PROFILE_ROWS {
            break;
        }
    }

    Ok(CsvProfile {
        headers,
        rows,
        capped: rows >= MAX_PROFILE_ROWS,
        nulls,
        column_samples,
        row_samples,
    })
}

fn excel_cell(value: &Data) -> String {
    match value {
        Data::Empty => String::new(),
        Data::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn sample_decision(policy: &SamplePolicy, private_endpoint: bool) -> (bool, Option<String>) {
    if !policy.enabled {
        return (false, None);
    }
    if policy.columns.iter().all(|column| column.trim().is_empty()) {
        return (
            false,
            Some(String::from("项目策略未列出样本白名单列，未发送任何样本")),
        );
    }
    if !private_endpoint && !policy.allow_public_endpoint {
        return (
            false,
            Some(String::from(
                "模型端点不是本机或私网，且项目未允许公网样本，未发送样本",
            )),
        );
    }
    (true, None)
}

fn selected_columns(profile: &CsvProfile, allowed: &HashSet<String>) -> Vec<usize> {
    profile
        .headers
        .iter()
        .enumerate()
        .take(MAX_COLUMNS)
        .filter(|(_, header)| allowed.contains(&normalized(header)) && !is_sensitive(header))
        .map(|(index, _)| index)
        .collect()
}

fn render_sample(
    path: &str,
    profile: &CsvProfile,
    columns: &[usize],
    rows: usize,
) -> Option<String> {
    let names: Vec<&str> = columns
        .iter()
        .map(|index| profile.headers[*index].as_str())
        .collect();
    let mut writer = csv::WriterBuilder::new()
        .has_headers(false)
        .from_writer(Vec::new());
    writer.write_record(&names).ok()?;
    for row in profile.row_samples.iter().take(rows) {
        let values: Vec<&str> = columns
            .iter()
            .map(|index| row.get(*index).map(String::as_str).unwrap_or(""))
            .collect();
        writer.write_record(&values).ok()?;
    }
    let body = String::from_utf8_lossy(&writer.into_inner().unwrap_or_default()).into_owned();
    let mut block = format!(
        "### {path}（{rows} 行；列：{}）\n```csv\n",
        names.join("，")
    );
    block.push_str(&body);
    if !body.ends_with('\n') {
        block.push('\n');
    }
    block.push_str("```\n\n");
    Some(block)
}

/// Normalises a column name for whitelist and sensitivity matching: lower
/// case, letters and digits only (`order_id` and `Order ID` are equal).
fn normalized(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn is_sensitive(header: &str) -> bool {
    let name = normalized(header);
    SENSITIVE_MARKERS.iter().any(|marker| name.contains(marker))
}

fn infer_kind(samples: &[String]) -> &'static str {
    if samples.is_empty() {
        return "unknown";
    }
    if samples.iter().all(|value| value.parse::<f64>().is_ok()) {
        return "number";
    }
    if samples
        .iter()
        .all(|value| matches!(value.to_ascii_lowercase().as_str(), "true" | "false"))
    {
        return "bool";
    }
    "text"
}

fn is_excluded(entry: &DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    matches!(name.as_ref(), ".ledger" | ".git" | "node_modules" | ".venv")
}

/// Reads a workspace file for explicit `model.infer` calls, capped in size.
pub fn read_explicit_file(
    workspace: &Path,
    relative: &str,
    max_bytes: u64,
) -> Result<(String, u64), ToolError> {
    let path = store::resolve_within(workspace, relative)?;
    let metadata = std::fs::metadata(&path)?;
    if !metadata.is_file() {
        return Err(ToolError::InvalidRequest(String::from(
            "input is not a file",
        )));
    }
    if metadata.len() > max_bytes {
        return Err(ToolError::TooLarge(format!(
            "input file exceeds {max_bytes} bytes"
        )));
    }
    let mut file = std::fs::File::open(&path)?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok((text, metadata.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_sales(workspace: &Path) {
        fs::write(
            workspace.join("sales.csv"),
            "id,amount,phone,note\n1,10,13800000000,alpha\n2,,13800000001,beta\n3,30,13800000002,gamma\n",
        )
        .expect("write csv");
    }

    #[test]
    fn context_lists_workspace_metadata_and_profiles_csv() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        fs::write(workspace.join("sales.csv"), "id,amount\n1,10\n2,\n3,30\n").expect("write csv");
        fs::create_dir_all(workspace.join(".ledger")).expect("ledger dir");
        fs::write(workspace.join(".ledger").join("secret.txt"), "hidden").expect("write");

        let bundle = build(workspace, &SamplePolicy::default(), true).expect("context");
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
        let workspace = directory.path();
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
        book.save(workspace.join("sales.xlsx")).expect("xlsx");

        let bundle = build(workspace, &SamplePolicy::default(), true).expect("context");
        assert!(bundle.text.contains("sales.xlsx"));
        assert!(bundle.text.contains("行数 2"));
        assert!(bundle.text.contains("amount"));
    }

    #[test]
    fn samples_include_only_whitelisted_columns_and_drop_sensitive_names() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        write_sales(workspace);
        let policy = SamplePolicy {
            enabled: true,
            rows: 2,
            columns: vec![
                String::from("id"),
                String::from("amount"),
                String::from("phone"),
                String::from("note"),
            ],
            allow_public_endpoint: false,
        };

        let bundle = build(workspace, &policy, true).expect("context");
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
    fn samples_are_withheld_for_public_endpoints_without_an_opt_in() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        write_sales(workspace);
        let policy = SamplePolicy {
            enabled: true,
            rows: 3,
            columns: vec![String::from("id"), String::from("note")],
            allow_public_endpoint: false,
        };

        let bundle = build(workspace, &policy, false).expect("context");
        assert_eq!(bundle.layers, "L0+L1+L2");
        assert_eq!(bundle.sampled_rows, 0);
        assert!(bundle
            .sample_note
            .as_deref()
            .unwrap_or("")
            .contains("未发送样本"));

        let mut allowed = policy;
        allowed.allow_public_endpoint = true;
        let bundle = build(workspace, &allowed, false).expect("context");
        assert_eq!(bundle.layers, "L0+L1+L2+L3");
    }

    #[test]
    fn an_empty_whitelist_sends_no_samples_even_when_enabled() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        write_sales(workspace);
        let policy = SamplePolicy {
            enabled: true,
            ..SamplePolicy::default()
        };

        let bundle = build(workspace, &policy, true).expect("context");
        assert_eq!(bundle.layers, "L0+L1+L2");
        assert!(bundle
            .sample_note
            .as_deref()
            .unwrap_or("")
            .contains("白名单"));
    }

    #[test]
    fn sample_rows_are_clamped_to_five() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        let mut text = String::from("id\n");
        for row in 1..=10 {
            text.push_str(&format!("{row}\n"));
        }
        fs::write(workspace.join("rows.csv"), text).expect("write csv");
        let policy = SamplePolicy {
            enabled: true,
            rows: 99,
            columns: vec![String::from("id")],
            allow_public_endpoint: false,
        };

        let bundle = build(workspace, &policy, true).expect("context");
        assert_eq!(bundle.sampled_rows, 5);
        assert_eq!(bundle.details[0].sampled_rows, 5);
    }

    #[test]
    fn explicit_file_reads_reject_traversal() {
        let directory = tempfile::tempdir().expect("temp dir");
        assert!(read_explicit_file(directory.path(), "../escape", 1024).is_err());
    }
}
