use std::collections::{hash_map::DefaultHasher, BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use ledger_core::{ContextFileDetail, DocumentSummary, SamplePolicy};
use walkdir::{DirEntry, WalkDir};

use crate::data::scalar::cell as scalar_cell;
use crate::error::ToolError;
use crate::store;

const MAX_FILES: usize = 200;
const MAX_PROFILE_ROWS: u64 = 10_000;
const MAX_COLUMNS: usize = 40;
/// Excel workbooks are parsed in-process, so only profile modest files.
const MAX_EXCEL_PROFILE_BYTES: u64 = 64 * 1024 * 1024;
/// JSON documents are parsed into memory as well.
const MAX_JSON_PROFILE_BYTES: u64 = 16 * 1024 * 1024;
/// PDF and Word files are parsed in-process, so only profile modest files.
const MAX_DOCUMENT_PROFILE_BYTES: u64 = 32 * 1024 * 1024;
/// Guards DOCX parsing against a zip bomb hiding a huge document body.
const MAX_DOCX_XML_BYTES: u64 = 64 * 1024 * 1024;
/// Nested JSON values become one table cell; keep that cell small.
const MAX_CELL_CHARS: usize = 200;
/// ADR-008 caps L3 at five rows per file.
const MAX_SAMPLE_ROWS: u32 = 5;
/// Distinct values tracked per column for the L2 cardinality statistic.
const MAX_DISTINCT_TRACK: usize = 2_000;
/// Directories expanded in the summary of files that no longer fit.
const MAX_SUMMARY_DIRS: usize = 5;
/// Shared column names listed once instead of per file.
const MAX_SHARED_COLUMNS: usize = 8;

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
    "birth",
    "dob",
    "生日",
    "出生",
];

/// L0 + L1 + L2 context, plus L3 samples only when the project policy allows
/// them (ADR-008). The assembled text is capped by `token_budget`.
pub struct ContextBundle {
    pub text: String,
    pub file_count: usize,
    pub bytes: u64,
    pub hash: String,
    pub layers: String,
    /// Why enabled samples were withheld or trimmed, if they were.
    pub sample_note: Option<String>,
    pub sampled_rows: u64,
    pub details: Vec<ContextFileDetail>,
    /// Estimated tokens of `text`.
    pub estimated_tokens: u64,
    /// Budget applied to this bundle; `None` when unlimited.
    pub token_budget: Option<u64>,
    /// Files discovered but not listed because the budget ran out.
    pub trimmed_files: u64,
    /// Files kept, but with fewer details than their full L2 entry.
    pub compressed_files: u64,
}

/// One file's candidate metadata line and optional sample block, decided
/// before the budget is applied.
struct PreparedFile {
    kind: String,
    size: u64,
    headers: Vec<String>,
    line: String,
    columns: String,
    compact: String,
    detail: ContextFileDetail,
    sample: Option<SampleBlock>,
}

struct SampleBlock {
    text: String,
    rows: u64,
    columns: Vec<String>,
}

struct FileInfo {
    relative: String,
    kind: String,
    size: u64,
    profile: Option<TableProfile>,
    document: Option<DocumentSummary>,
    note: Option<&'static str>,
}

/// Columnar view shared by CSV, Excel, JSON and JSON Lines files.
struct TableProfile {
    headers: Vec<String>,
    rows: u64,
    capped: bool,
    nulls: Vec<u64>,
    /// Up to five non-empty values per column, used only to infer a kind.
    column_samples: Vec<Vec<String>>,
    /// The first rows of the file, used only for L3 when allowed.
    row_samples: Vec<Vec<String>>,
    /// Columns whose sampled values matched a sensitive pattern.
    sensitive: Vec<bool>,
    /// Approximate distinct non-empty values per column.
    distinct: Vec<u64>,
    /// Whether the distinct count stopped tracking (reported as `≥`).
    distinct_capped: Vec<bool>,
    /// Value family inferred from samples, used for the validity rate.
    hint: Vec<ColumnHint>,
    /// Values matching the inferred family.
    valid: Vec<u64>,
}

/// Value family used to report a format-validity rate in L2.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ColumnHint {
    Other,
    Email,
    Phone,
    Date,
}

impl ColumnHint {
    fn label(self) -> &'static str {
        match self {
            ColumnHint::Other => "other",
            ColumnHint::Email => "email",
            ColumnHint::Phone => "phone",
            ColumnHint::Date => "date",
        }
    }
}

pub fn build(
    workspace: &Path,
    samples: &SamplePolicy,
    endpoint_allowed: bool,
    token_budget: u32,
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

    let (send_samples, mut sample_note) = sample_decision(samples, endpoint_allowed);
    let limit = samples.rows.clamp(1, MAX_SAMPLE_ROWS) as usize;
    let allowed_names: HashSet<String> = samples
        .columns
        .iter()
        .map(|column| normalized(column))
        .filter(|name| !name.is_empty())
        .collect();

    let mut prepared = Vec::with_capacity(files.len());
    for file in &files {
        let mut detail = ContextFileDetail {
            path: file.relative.clone(),
            layers: String::from("L1"),
            columns: 0,
            rows: 0,
            sampled_rows: 0,
            sampled_columns: Vec::new(),
            sensitive_columns: Vec::new(),
            estimated_tokens: 0,
            document: None,
        };
        let mut sample = None;
        if let Some(profile) = &file.profile {
            detail.layers = String::from("L1+L2");
            detail.columns = profile.headers.len() as u64;
            detail.rows = profile.rows;
            if send_samples {
                detail.sensitive_columns = profile
                    .headers
                    .iter()
                    .enumerate()
                    .take(MAX_COLUMNS)
                    .filter(|(index, header)| {
                        allowed_names.contains(&normalized(header))
                            && !is_sensitive(header)
                            && profile.sensitive[*index]
                    })
                    .map(|(_, header)| header.clone())
                    .collect();
                let selected = selected_columns(profile, &allowed_names);
                let rows = limit.min(profile.row_samples.len());
                if !selected.is_empty() && rows > 0 {
                    if let Some(text) = render_sample(&file.relative, profile, &selected, rows) {
                        sample = Some(SampleBlock {
                            text,
                            rows: rows as u64,
                            columns: selected
                                .iter()
                                .map(|index| profile.headers[*index].clone())
                                .collect(),
                        });
                    }
                }
            }
        }
        if let Some(document) = &file.document {
            detail.layers = String::from("L1+L2");
            // Documents stay out of L3: there is no column whitelist to mask.
            detail.document = Some(*document);
        }
        prepared.push(PreparedFile {
            kind: file.kind.clone(),
            size: file.size,
            headers: file
                .profile
                .as_ref()
                .map(|profile| profile.headers.clone())
                .unwrap_or_default(),
            line: format!("- {}\n", render_file(file)),
            columns: render_columns_line(file),
            compact: format!("- {}\n", render_compact(file)),
            detail,
            sample,
        });
    }

    let withheld_columns: usize = prepared
        .iter()
        .map(|file| file.detail.sensitive_columns.len())
        .sum();
    if withheld_columns > 0 {
        let note = format!("{withheld_columns} 个白名单列因内容命中敏感模式未发送");
        sample_note = Some(match sample_note {
            Some(previous) => format!("{previous}；{note}"),
            None => note,
        });
    }

    let budget = (token_budget > 0).then_some(token_budget as u64);
    let budget_text = match budget {
        Some(cap) => format!("预算约 {cap} tokens"),
        None => String::from("预算不限"),
    };
    let mut text = String::from(instructions);
    text.push_str("\n\n## 工作区元数据\n");
    text.push_str(&format!(
        "文件总数：{file_count}，已列出 __LISTED__ 个（{budget_text}）\n"
    ));
    let mut used = estimate_tokens(&text);
    let mut details = Vec::with_capacity(prepared.len());
    let mut samples_ready = Vec::new();
    let mut listed = 0usize;
    let mut compressed = 0usize;
    let all_headers: Vec<Vec<String>> = prepared.iter().map(|file| file.headers.clone()).collect();

    // Each level gets its own water line so later files are never starved by
    // the full entries of earlier ones.
    let full_limit = budget.map(|cap| cap * 50 / 100);
    let columns_limit = budget.map(|cap| cap * 75 / 100);

    // Round 1: full L2 entries.
    let mut pending = Vec::new();
    for prepared in prepared {
        let line_cost = estimate_tokens(&prepared.line);
        if full_limit.map_or(true, |limit| used + line_cost <= limit) {
            used += line_cost;
            text.push_str(&prepared.line);
            let mut detail = prepared.detail;
            detail.estimated_tokens = line_cost;
            if let Some(sample) = prepared.sample {
                samples_ready.push((details.len(), sample));
            }
            details.push(detail);
            listed += 1;
        } else {
            pending.push(prepared);
        }
    }

    // Round 2: keep only column names, so every file retains its schema.
    let mut pending_paths = Vec::new();
    for prepared in pending {
        let compact_cost = estimate_tokens(&prepared.columns);
        if !prepared.columns.is_empty()
            && columns_limit.map_or(true, |limit| used + compact_cost <= limit)
        {
            used += compact_cost;
            text.push_str(&prepared.columns);
            let mut detail = prepared.detail;
            detail.layers = String::from("L1+L2");
            detail.estimated_tokens = compact_cost;
            details.push(detail);
            listed += 1;
            compressed += 1;
        } else {
            pending_paths.push(prepared);
        }
    }

    // Round 3: keep only the L1 path line.
    let mut unlisted = Vec::new();
    for prepared in pending_paths {
        let compact_cost = estimate_tokens(&prepared.compact);
        if budget.map_or(true, |cap| used + compact_cost <= cap) {
            used += compact_cost;
            text.push_str(&prepared.compact);
            let mut detail = prepared.detail;
            detail.layers = String::from("L1");
            detail.estimated_tokens = compact_cost;
            details.push(detail);
            listed += 1;
            compressed += 1;
        } else {
            unlisted.push(prepared);
        }
    }

    // Round 4: aggregate the rest by directory instead of dropping them.
    let mut aggregated = 0usize;
    if !unlisted.is_empty() {
        let summary = summarize_unlisted(&unlisted);
        let chosen = if budget.map_or(true, |cap| used + estimate_tokens(&summary.full) <= cap) {
            Some(summary.full)
        } else if budget.map_or(true, |cap| used + estimate_tokens(&summary.short) <= cap) {
            Some(summary.short)
        } else {
            None
        };
        if let Some(line) = chosen {
            used += estimate_tokens(&line);
            text.push_str(&line);
            aggregated = unlisted.len();
            compressed += unlisted.len();
        }
    }

    if let Some(shared) = shared_columns(&all_headers) {
        let cost = estimate_tokens(&shared);
        if budget.map_or(true, |cap| used + cost <= cap) {
            used += cost;
            text.push_str(&shared);
        }
    }

    let trimmed_files = file_count.saturating_sub(listed + aggregated) as u64;
    if trimmed_files > 0 {
        text.push_str(&format!("\n（其余 {trimmed_files} 个文件未列出）\n"));
    }
    text = text.replace("__LISTED__", &(listed + aggregated).to_string());

    let sample_header = "\n## 样本（L3）\n只包含项目策略显式允许的列；命中敏感列名的列已剔除。\n\n";
    let mut sampled_rows = 0u64;
    if !samples_ready.is_empty() {
        let header_cost = estimate_tokens(sample_header);
        let mut body = String::new();
        let mut skipped = 0usize;
        for (index, sample) in samples_ready {
            let cost = estimate_tokens(&sample.text);
            if budget.map_or(true, |cap| used + header_cost + cost <= cap) {
                used += cost;
                body.push_str(&sample.text);
                let detail = &mut details[index];
                detail.layers = String::from("L1+L2+L3");
                detail.sampled_rows = sample.rows;
                detail.sampled_columns = sample.columns;
                detail.estimated_tokens += cost;
                sampled_rows += sample.rows;
            } else {
                skipped += 1;
            }
        }
        if !body.is_empty() {
            text.push_str(sample_header);
            text.push_str(&body);
        }
        if skipped > 0 {
            sample_note = Some(format!("上下文预算不足，{skipped} 个文件的样本未发送"));
        }
    }

    let layers = if sampled_rows > 0 {
        String::from("L0+L1+L2+L3")
    } else {
        String::from("L0+L1+L2")
    };
    let bytes = text.len() as u64;
    let hash = store::sha256_hex(text.as_bytes());
    let estimated_tokens = estimate_tokens(&text);
    Ok(ContextBundle {
        text,
        file_count,
        bytes,
        hash,
        layers,
        sample_note,
        sampled_rows,
        details,
        estimated_tokens,
        token_budget: budget,
        trimmed_files,
        compressed_files: compressed as u64,
    })
}

/// Conservative, tokenizer-independent estimate: one token per non-ASCII
/// character (CJK and other scripts) and one per four ASCII characters.
pub fn estimate_tokens(text: &str) -> u64 {
    let mut tokens = 0u64;
    let mut ascii = 0u64;
    for character in text.chars() {
        if character.is_ascii() {
            ascii += 1;
        } else {
            tokens += (ascii + 3) / 4;
            ascii = 0;
            tokens += 1;
        }
    }
    tokens + (ascii + 3) / 4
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
        document: None,
        note: None,
    };
    let excel = extension == "xlsx" || extension == "xls";
    if extension == "csv" || excel {
        if excel && size > MAX_EXCEL_PROFILE_BYTES {
            info.note = Some("Excel 文件较大，未解析列信息");
        } else {
            match profile_table(path) {
                Ok(profile) => info.profile = Some(profile),
                Err(note) => info.note = Some(note),
            }
        }
    } else if extension == "json" || extension == "jsonl" || extension == "ndjson" {
        if extension == "json" && size > MAX_JSON_PROFILE_BYTES {
            info.note = Some("JSON 文件较大，未解析结构");
        } else {
            let profile = if extension == "json" {
                profile_json(path)
            } else {
                profile_json_lines(path)
            };
            match profile {
                Ok(profile) => info.profile = Some(profile),
                Err(note) => info.note = Some(note),
            }
        }
    } else if extension == "pdf" || extension == "docx" {
        if size > MAX_DOCUMENT_PROFILE_BYTES {
            info.note = Some("文档较大，未解析结构");
        } else {
            let profile = if extension == "pdf" {
                profile_pdf(path)
            } else {
                profile_docx(path)
            };
            match profile {
                Ok(document) => info.document = Some(document),
                Err(note) => info.note = Some(note),
            }
        }
    }
    info
}

/// Counts PDF pages and, when extraction succeeds, text volume.
///
/// Encrypted or unusually encoded documents keep the page count alone, so a
/// partial profile still reaches L2 instead of dropping back to L1.
fn profile_pdf(path: &Path) -> Result<DocumentSummary, &'static str> {
    let document = lopdf::Document::load(path).map_err(|_| "PDF 无法解析")?;
    let pages: Vec<u32> = document.get_pages().keys().copied().collect();
    let mut summary = DocumentSummary {
        pages: Some(pages.len() as u64),
        paragraphs: None,
        characters: None,
        headings: None,
        tables: None,
        images: None,
    };
    if let Ok(text) = document.extract_text(&pages) {
        summary.characters = Some(
            text.chars()
                .filter(|character| !character.is_whitespace())
                .count() as u64,
        );
        summary.paragraphs = Some(
            text.split("\n\n")
                .filter(|paragraph| !paragraph.trim().is_empty())
                .count() as u64,
        );
    }
    Ok(summary)
}

/// Counts Word paragraphs, headings, tables, images and characters.
///
/// Only `word/document.xml` is read and its size is capped, so a crafted
/// archive cannot expand into an unbounded parse.
fn profile_docx(path: &Path) -> Result<DocumentSummary, &'static str> {
    let file = File::open(path).map_err(|_| "DOCX 无法读取")?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| "DOCX 无法解析")?;
    let mut body = archive
        .by_name("word/document.xml")
        .map_err(|_| "DOCX 缺少正文")?;
    let mut bytes = Vec::new();
    (&mut body)
        .take(MAX_DOCX_XML_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "DOCX 无法读取")?;
    if bytes.len() as u64 > MAX_DOCX_XML_BYTES {
        return Err("DOCX 正文过大");
    }

    let mut reader = quick_xml::Reader::from_reader(bytes.as_slice());
    reader.config_mut().trim_text(false);
    let mut paragraphs = 0u64;
    let mut headings = 0u64;
    let mut tables = 0u64;
    let mut images = 0u64;
    let mut characters = 0u64;
    let mut in_text = false;
    let mut heading_paragraph = false;

    loop {
        let event = reader.read_event().map_err(|_| "DOCX 正文无法解析")?;
        match event {
            quick_xml::events::Event::Start(ref element)
            | quick_xml::events::Event::Empty(ref element) => match element.local_name().as_ref() {
                "p" => {
                    paragraphs += 1;
                    heading_paragraph = false;
                }
                "tbl" => tables += 1,
                "drawing" | "pict" => images += 1,
                "t" => in_text = true,
                "pStyle" => heading_paragraph |= is_heading(element),
                _ => {}
            },
            quick_xml::events::Event::Text(ref text) => {
                if in_text {
                    characters += text.chars().count() as u64;
                }
            }
            quick_xml::events::Event::End(ref element) => match element.local_name().as_ref() {
                "p" => {
                    if heading_paragraph {
                        headings += 1;
                        heading_paragraph = false;
                    }
                }
                "t" => in_text = false,
                _ => {}
            },
            quick_xml::events::Event::Eof => break,
            _ => {}
        }
    }

    Ok(DocumentSummary {
        pages: None,
        paragraphs: Some(paragraphs),
        characters: Some(characters),
        headings: Some(headings),
        tables: Some(tables),
        images: Some(images),
    })
}

fn is_heading(element: &quick_xml::events::BytesStart<'_>) -> bool {
    element.attributes().flatten().any(|attribute| {
        attribute.key.local_name().as_ref() == "val"
            && attribute.value.as_ref().starts_with("Heading")
    })
}

fn render_file(file: &FileInfo) -> String {
    let mut line = render_compact(file);
    if let Some(profile) = &file.profile {
        let row_text = if profile.capped {
            format!("≥{MAX_PROFILE_ROWS}")
        } else {
            profile.rows.to_string()
        };
        line.push_str(&format!(" | 行数 {row_text}"));
        if !profile.headers.is_empty() {
            line.push_str(" | 列：");
            for (index, header) in profile.headers.iter().take(MAX_COLUMNS).enumerate() {
                if index > 0 {
                    line.push('，');
                }
                let null_rate = if profile.rows == 0 {
                    0.0
                } else {
                    profile.nulls[index] as f64 / profile.rows as f64 * 100.0
                };
                let distinct = if profile.distinct_capped[index] {
                    format!("≥{}", profile.distinct[index])
                } else {
                    profile.distinct[index].to_string()
                };
                let mut cell = format!(
                    "{header} ({}, 空 {null_rate:.1}%, 唯一 {distinct}",
                    infer_kind(&profile.column_samples[index])
                );
                let non_null = profile.rows.saturating_sub(profile.nulls[index]);
                if profile.hint[index] != ColumnHint::Other && non_null > 0 {
                    let rate = profile.valid[index] as f64 / non_null as f64 * 100.0;
                    cell.push_str(&format!(
                        ", {} 格式 {rate:.1}%",
                        profile.hint[index].label()
                    ));
                }
                cell.push(')');
                line.push_str(&cell);
            }
            if profile.headers.len() > MAX_COLUMNS {
                line.push_str("，…");
            }
        }
    } else if let Some(document) = &file.document {
        line.push_str(" | ");
        line.push_str(&render_document(document));
    } else if let Some(note) = file.note {
        line.push_str(" | ");
        line.push_str(note);
    }
    line
}

/// Renders a schema-only line used when full statistics do not fit.
fn render_columns_line(file: &FileInfo) -> String {
    if let Some(profile) = &file.profile {
        if profile.headers.is_empty() {
            return String::new();
        }
        let mut line = format!(
            "- {} | {} | {} B | 列：",
            file.relative, file.kind, file.size
        );
        for (index, header) in profile.headers.iter().take(MAX_COLUMNS).enumerate() {
            if index > 0 {
                line.push('，');
            }
            line.push_str(header);
        }
        if profile.headers.len() > MAX_COLUMNS {
            line.push_str("，…");
        }
        line.push('\n');
        return line;
    }
    if let Some(document) = &file.document {
        return format!(
            "- {} | {} | {} B | {}\n",
            file.relative,
            file.kind,
            file.size,
            render_document(document)
        );
    }
    String::new()
}

/// One-line fallback used when a profiled line no longer fits the budget.
fn render_compact(file: &FileInfo) -> String {
    format!("{} | {} | {} B", file.relative, file.kind, file.size)
}

/// Renders document statistics without any text content.
fn render_document(document: &DocumentSummary) -> String {
    let mut parts = Vec::new();
    if let Some(pages) = document.pages {
        parts.push(format!("{pages} 页"));
    }
    if let Some(paragraphs) = document.paragraphs {
        parts.push(format!("{paragraphs} 段"));
    }
    if let Some(characters) = document.characters {
        parts.push(format!("{characters} 字符"));
    }
    if let Some(headings) = document.headings.filter(|count| *count > 0) {
        parts.push(format!("{headings} 标题"));
    }
    if let Some(tables) = document.tables.filter(|count| *count > 0) {
        parts.push(format!("{tables} 表格"));
    }
    if let Some(images) = document.images.filter(|count| *count > 0) {
        parts.push(format!("{images} 图片"));
    }
    if parts.is_empty() {
        String::from("未解析结构")
    } else {
        parts.join(" | ")
    }
}

struct UnlistedSummary {
    full: String,
    short: String,
}

#[derive(Default)]
struct DirectoryStats {
    files: usize,
    bytes: u64,
    extensions: BTreeMap<String, usize>,
}

/// Groups files that no longer fit the budget by directory, so the model keeps
/// an overview instead of a bare count of omitted files.
fn summarize_unlisted(files: &[PreparedFile]) -> UnlistedSummary {
    let mut groups: BTreeMap<String, DirectoryStats> = BTreeMap::new();
    for file in files {
        let path = file.detail.path.as_str();
        let directory = path
            .rsplit_once('/')
            .map(|(directory, _)| directory)
            .filter(|directory| !directory.is_empty())
            .unwrap_or("根目录");
        let stats = groups.entry(directory.to_string()).or_default();
        stats.files += 1;
        stats.bytes += file.size;
        *stats.extensions.entry(file.kind.clone()).or_default() += 1;
    }
    let mut entries: Vec<(String, DirectoryStats)> = groups.into_iter().collect();
    entries.sort_by(|left, right| {
        right
            .1
            .files
            .cmp(&left.1.files)
            .then_with(|| left.0.cmp(&right.0))
    });
    let total = files.len();
    let expanded: Vec<String> = entries
        .iter()
        .take(MAX_SUMMARY_DIRS)
        .map(|(directory, stats)| {
            let mut kinds: Vec<(&String, &usize)> = stats.extensions.iter().collect();
            kinds.sort_by(|left, right| right.1.cmp(left.1).then_with(|| left.0.cmp(right.0)));
            let kinds = kinds
                .iter()
                .take(4)
                .map(|(kind, count)| format!("{kind} {count}"))
                .collect::<Vec<_>>()
                .join("，");
            format!(
                "{directory} {} 个（{kinds}，{}）",
                stats.files,
                format_size(stats.bytes)
            )
        })
        .collect();
    let remaining_dirs = entries.len().saturating_sub(MAX_SUMMARY_DIRS);
    let full = if remaining_dirs > 0 {
        format!(
            "\n（未展开：{}；等 {remaining_dirs} 个目录）\n",
            expanded.join("；")
        )
    } else {
        format!("\n（未展开：{}）\n", expanded.join("；"))
    };
    let short: Vec<String> = entries
        .iter()
        .take(MAX_SUMMARY_DIRS)
        .map(|(directory, stats)| format!("{directory} {}", stats.files))
        .collect();
    let short_line = if remaining_dirs > 0 {
        format!(
            "\n（未展开 {total} 个文件：{}；等 {remaining_dirs} 个目录）\n",
            short.join("，")
        )
    } else {
        format!("\n（未展开 {total} 个文件：{}）\n", short.join("，"))
    };
    UnlistedSummary {
        full,
        short: short_line,
    }
}

/// Columns that appear in more than one table, shown once instead of per file.
fn shared_columns(files: &[Vec<String>]) -> Option<String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for headers in files {
        let unique: BTreeSet<&String> = headers.iter().collect();
        for header in unique {
            if !header.trim().is_empty() {
                *counts.entry(header.clone()).or_default() += 1;
            }
        }
    }
    let mut shared: Vec<(String, usize)> = counts
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .collect();
    if shared.is_empty() {
        return None;
    }
    shared.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    let text = shared
        .iter()
        .take(MAX_SHARED_COLUMNS)
        .map(|(name, count)| format!("{name}（{count} 个文件）"))
        .collect::<Vec<_>>()
        .join("，");
    Some(format!("\n共享字段：{text}\n"))
}

fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Profiles a CSV or Excel worksheet through the shared table reader.
///
/// Only headers, a row count, per-column nulls and a few sample values are
/// kept, so a large file never materializes in the context bundle.
fn profile_table(path: &Path) -> Result<TableProfile, &'static str> {
    let excel = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("xlsx") || extension.eq_ignore_ascii_case("xls")
        });
    let unreadable = if excel {
        "Excel 无法读取"
    } else {
        "CSV 无法读取"
    };
    let (columns, rows, capped) =
        ledger_batch::read_table_preview(path, cap_rows()).map_err(|_| unreadable)?;

    let headers: Vec<String> = columns.into_iter().map(|column| column.name).collect();
    let width = headers.len().min(MAX_COLUMNS);
    let values = rows.iter().map(|row| {
        (0..width)
            .map(|index| {
                row.get(index)
                    .map(scalar_cell)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            })
            .collect::<Vec<_>>()
    });
    Ok(accumulate_rows(headers, values, excel, capped))
}

/// Profiles a JSON document. An array of records becomes a table; a single
/// document or an array of scalars becomes a one-column view.
fn profile_json(path: &Path) -> Result<TableProfile, &'static str> {
    let bytes = fs::read(path).map_err(|_| "JSON 无法读取")?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "JSON 无法读取")?;
    let capped = value
        .as_array()
        .is_some_and(|items| items.len() > cap_rows());
    let values = match value {
        serde_json::Value::Array(items) => items,
        other => vec![other],
    };
    Ok(profile_values(values, capped))
}

/// Profiles one JSON document per line without loading the whole file.
fn profile_json_lines(path: &Path) -> Result<TableProfile, &'static str> {
    let file = fs::File::open(path).map_err(|_| "JSON 无法读取")?;
    let cap = cap_rows();
    let mut values = Vec::new();
    let mut capped = false;
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|_| "JSON 无法读取")?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if values.len() >= cap {
            capped = true;
            break;
        }
        values.push(serde_json::from_str::<serde_json::Value>(line).map_err(|_| "JSON 无法读取")?);
    }
    Ok(profile_values(values, capped))
}

fn cap_rows() -> usize {
    usize::try_from(MAX_PROFILE_ROWS).unwrap_or(usize::MAX)
}

fn profile_values(values: Vec<serde_json::Value>, capped: bool) -> TableProfile {
    let cap = cap_rows();
    let records = values.iter().all(serde_json::Value::is_object);
    let headers: Vec<String> = if records {
        let mut keys: Vec<String> = Vec::new();
        for value in values.iter().take(cap) {
            if let Some(map) = value.as_object() {
                for key in map.keys() {
                    if !keys.iter().any(|existing| existing == key) {
                        keys.push(key.clone());
                    }
                }
            }
        }
        keys
    } else {
        vec![String::from("value")]
    };
    let width = headers.len().min(MAX_COLUMNS);
    let rows: Vec<Vec<String>> = values
        .into_iter()
        .take(cap)
        .map(|value| {
            (0..width)
                .map(|index| {
                    if records {
                        value
                            .get(&headers[index])
                            .map(json_cell)
                            .unwrap_or_default()
                    } else {
                        json_cell(&value)
                    }
                })
                .collect()
        })
        .collect();
    accumulate_rows(headers, rows, false, capped)
}

/// Renders one JSON value as table text, keeping large nested values bounded.
fn json_cell(value: &serde_json::Value) -> String {
    let text = match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(flag) => flag.to_string(),
        serde_json::Value::Number(number) => number.to_string(),
        serde_json::Value::String(text) => text.clone(),
        nested => serde_json::to_string(nested).unwrap_or_default(),
    };
    if text.chars().count() <= MAX_CELL_CHARS {
        return text;
    }
    let mut short: String = text.chars().take(MAX_CELL_CHARS).collect();
    short.push('…');
    short
}

/// Counts rows, nulls, sample values and L2 statistics for any columnar source.
fn accumulate_rows(
    headers: Vec<String>,
    rows: impl IntoIterator<Item = Vec<String>>,
    skip_empty: bool,
    capped: bool,
) -> TableProfile {
    let width = headers.len().min(MAX_COLUMNS);
    let mut total = 0u64;
    let mut nulls = vec![0u64; width];
    let mut column_samples = vec![Vec::new(); width];
    let mut row_samples: Vec<Vec<String>> = Vec::new();
    let mut distinct_sets: Vec<HashSet<u64>> = vec![HashSet::new(); width];
    let mut distinct_capped = vec![false; width];
    let mut email_hits = vec![0u64; width];
    let mut phone_hits = vec![0u64; width];
    let mut date_hits = vec![0u64; width];

    for values in rows {
        // Blank worksheet rows are formatting, not data.
        if skip_empty && values.iter().all(|value| value.is_empty()) {
            continue;
        }
        total += 1;
        for (index, value) in values.iter().enumerate().take(width) {
            if value.is_empty() {
                nulls[index] += 1;
                continue;
            }
            if column_samples[index].len() < MAX_SAMPLE_ROWS as usize {
                column_samples[index].push(value.clone());
            }
            if is_email(value) {
                email_hits[index] += 1;
            }
            if is_cn_mobile(value) {
                phone_hits[index] += 1;
            }
            if is_date(value) {
                date_hits[index] += 1;
            }
            if distinct_sets[index].len() < MAX_DISTINCT_TRACK {
                let mut hasher = DefaultHasher::new();
                value.hash(&mut hasher);
                distinct_sets[index].insert(hasher.finish());
            } else {
                distinct_capped[index] = true;
            }
        }
        if row_samples.len() < MAX_SAMPLE_ROWS as usize {
            row_samples.push(values);
        }
    }

    let sensitive: Vec<bool> = column_samples
        .iter()
        .map(|samples| content_sensitive(samples))
        .collect();
    let hint: Vec<ColumnHint> = column_samples
        .iter()
        .map(|samples| infer_hint(samples))
        .collect();
    let valid: Vec<u64> = hint
        .iter()
        .enumerate()
        .map(|(index, hint)| match hint {
            ColumnHint::Email => email_hits[index],
            ColumnHint::Phone => phone_hits[index],
            ColumnHint::Date => date_hits[index],
            ColumnHint::Other => 0,
        })
        .collect();

    TableProfile {
        headers,
        rows: total,
        capped,
        nulls,
        column_samples,
        row_samples,
        sensitive,
        distinct: distinct_sets.iter().map(|set| set.len() as u64).collect(),
        distinct_capped,
        hint,
        valid,
    }
}

/// Decides whether this turn may carry L3 samples. Samples need both an
/// endpoint granted by the project and a non-empty column whitelist.
fn sample_decision(policy: &SamplePolicy, endpoint_allowed: bool) -> (bool, Option<String>) {
    if policy.allowed_endpoints.is_empty() {
        return (false, None);
    }
    if !endpoint_allowed {
        return (
            false,
            Some(String::from("当前模型端点未在样本授权列表中，未发送样本")),
        );
    }
    if policy.columns.iter().all(|column| column.trim().is_empty()) {
        return (
            false,
            Some(String::from("项目策略未列出样本白名单列，未发送任何样本")),
        );
    }
    (true, None)
}

fn selected_columns(profile: &TableProfile, allowed: &HashSet<String>) -> Vec<usize> {
    profile
        .headers
        .iter()
        .enumerate()
        .take(MAX_COLUMNS)
        .filter(|(index, header)| {
            allowed.contains(&normalized(header))
                && !is_sensitive(header)
                && !profile.sensitive[*index]
        })
        .map(|(index, _)| index)
        .collect()
}

fn render_sample(
    path: &str,
    profile: &TableProfile,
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
    if samples.iter().all(|value| value.starts_with('{')) {
        return "object";
    }
    if samples.iter().all(|value| value.starts_with('[')) {
        return "array";
    }
    "text"
}

/// Whether the sampled values look like data that must not leave the device,
/// whatever the column is called. Errs towards false positives: a wrongly
/// withheld column only loses a sample.
fn content_sensitive(samples: &[String]) -> bool {
    if samples.is_empty() {
        return false;
    }
    let hits = samples
        .iter()
        .filter(|value| {
            is_email(value)
                || is_cn_mobile(value)
                || is_id_card(value)
                || is_bank_card(value)
                || is_address(value)
                || is_secret(value)
        })
        .count();
    hits >= 3 || hits == samples.len()
}

/// Infers the dominant value family from up to five samples.
fn infer_hint(samples: &[String]) -> ColumnHint {
    if samples.is_empty() {
        return ColumnHint::Other;
    }
    let threshold = if samples.len() >= 3 { 3 } else { samples.len() };
    let email = samples.iter().filter(|value| is_email(value)).count();
    if email >= threshold {
        return ColumnHint::Email;
    }
    let phone = samples.iter().filter(|value| is_cn_mobile(value)).count();
    if phone >= threshold {
        return ColumnHint::Phone;
    }
    let date = samples.iter().filter(|value| is_date(value)).count();
    if date >= threshold {
        return ColumnHint::Date;
    }
    ColumnHint::Other
}

fn is_email(value: &str) -> bool {
    let value = value.trim();
    if value.len() > 254 || value.chars().any(char::is_whitespace) {
        return false;
    }
    match value.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
        }
        None => false,
    }
}

fn is_cn_mobile(value: &str) -> bool {
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    let local = digits.strip_prefix("86").unwrap_or(&digits);
    local.len() == 11 && local.starts_with('1') && matches!(local.as_bytes()[1], b'3'..=b'9')
}

fn is_id_card(value: &str) -> bool {
    let bytes = value.trim().as_bytes();
    bytes.len() == 18
        && bytes[..17].iter().all(u8::is_ascii_digit)
        && (bytes[17].is_ascii_digit() || bytes[17] == b'x' || bytes[17] == b'X')
}

fn is_bank_card(value: &str) -> bool {
    let value = value.trim();
    if value.chars().any(|character| !character.is_ascii_digit()) {
        return false;
    }
    if !(13..=19).contains(&value.len()) {
        return false;
    }
    let mut sum = 0u32;
    for (index, byte) in value.bytes().rev().enumerate() {
        let mut digit = u32::from(byte - b'0');
        if index % 2 == 1 {
            digit *= 2;
            if digit > 9 {
                digit -= 9;
            }
        }
        sum += digit;
    }
    sum % 10 == 0
}

fn is_address(value: &str) -> bool {
    let value = value.trim();
    if value.chars().count() < 6 {
        return false;
    }
    const MARKERS: &[&str] = &[
        "省", "市", "区", "县", "镇", "街道", "路", "街", "号", "栋", "村", "室", "弄", "巷",
    ];
    MARKERS
        .iter()
        .filter(|marker| value.contains(*marker))
        .count()
        >= 2
}

fn is_secret(value: &str) -> bool {
    let value = value.trim();
    value.len() >= 24
        && !value.chars().any(char::is_whitespace)
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_.+/=".contains(character))
        && value.chars().any(|character| character.is_ascii_digit())
        && value
            .chars()
            .any(|character| character.is_ascii_alphabetic())
}

fn is_date(value: &str) -> bool {
    let value = value.trim();
    let mut parts = value.split(['-', '/']);
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if year.len() != 4 || month.len() > 2 || day.len() > 2 {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        year.parse::<u32>(),
        month.parse::<u32>(),
        day.parse::<u32>(),
    ) else {
        return false;
    };
    (1900..=2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day)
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
        let workspace = directory.path();
        write_pdf(&workspace.join("report.pdf"));
        write_docx(&workspace.join("notes.docx"));
        let policy = SamplePolicy {
            rows: 5,
            columns: vec![String::from("content")],
            allowed_endpoints: vec![String::from("local")],
        };

        let bundle = build(workspace, &policy, true, 0).expect("context");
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
        let workspace = directory.path();
        fs::write(workspace.join("broken.pdf"), b"not a pdf").expect("bad pdf");
        fs::write(workspace.join("broken.docx"), b"not a zip").expect("bad docx");
        let large = File::create(workspace.join("large.pdf")).expect("large pdf");
        large
            .set_len(MAX_DOCUMENT_PROFILE_BYTES + 1)
            .expect("large size");

        let bundle = build(workspace, &SamplePolicy::default(), true, 0).expect("context");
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
        let workspace = directory.path();
        fs::write(workspace.join("sales.csv"), "id,amount\n1,10\n2,\n3,30\n").expect("write csv");
        fs::create_dir_all(workspace.join(".ledger")).expect("ledger dir");
        fs::write(workspace.join(".ledger").join("secret.txt"), "hidden").expect("write");

        let bundle = build(workspace, &SamplePolicy::default(), true, 0).expect("context");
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

        let bundle = build(workspace, &SamplePolicy::default(), true, 0).expect("context");
        assert!(bundle.text.contains("sales.xlsx"));
        assert!(bundle.text.contains("行数 2"));
        assert!(bundle.text.contains("amount"));
    }

    fn write_records_json(workspace: &Path) {
        fs::write(
            workspace.join("records.json"),
            r#"[{"id":1,"amount":10,"phone":"13800000000","meta":{"k":"v"}},
                {"id":2,"amount":null,"phone":"13800000001","meta":{"k":"w"}}]"#,
        )
        .expect("write json");
    }

    #[test]
    fn context_profiles_json_records() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        write_records_json(workspace);

        let bundle = build(workspace, &SamplePolicy::default(), true, 0).expect("context");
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
        let workspace = directory.path();
        write_records_json(workspace);
        let policy = SamplePolicy {
            rows: 2,
            columns: vec![
                String::from("id"),
                String::from("phone"),
                String::from("meta"),
            ],
            allowed_endpoints: vec![String::from("local")],
        };

        let bundle = build(workspace, &policy, true, 0).expect("context");
        assert_eq!(bundle.layers, "L0+L1+L2+L3");
        assert!(bundle.text.contains("列：id，meta"));
        assert!(!bundle.text.contains("13800000000"));
        assert_eq!(bundle.details[0].sampled_columns, vec!["id", "meta"]);
    }

    #[test]
    fn context_profiles_json_lines_and_a_single_object() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        fs::write(
            workspace.join("events.jsonl"),
            "{\"id\":1,\"kind\":\"a\"}\n\n{\"id\":2,\"kind\":\"b\",\"extra\":true}\n",
        )
        .expect("write jsonl");
        fs::write(
            workspace.join("summary.json"),
            "{\"region\":\"cn\",\"total\":3}",
        )
        .expect("write json");

        let bundle = build(workspace, &SamplePolicy::default(), true, 0).expect("context");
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
        let workspace = directory.path();
        fs::write(workspace.join("broken.json"), "{not json").expect("write json");
        let file = fs::File::create(workspace.join("big.json")).expect("create");
        file.set_len(MAX_JSON_PROFILE_BYTES + 1).expect("size");

        let bundle = build(workspace, &SamplePolicy::default(), true, 0).expect("context");
        assert!(bundle.text.contains("JSON 无法读取"));
        assert!(bundle.text.contains("JSON 文件较大"));
        assert_eq!(bundle.details.len(), 2);
        assert!(bundle.details.iter().all(|detail| detail.rows == 0));
    }

    #[test]
    fn samples_include_only_whitelisted_columns_and_drop_sensitive_names() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        write_sales(workspace);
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

        let bundle = build(workspace, &policy, true, 0).expect("context");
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
        let workspace = directory.path();
        write_sales(workspace);
        let policy = SamplePolicy {
            rows: 3,
            columns: vec![String::from("id"), String::from("note")],
            allowed_endpoints: vec![String::from("local")],
        };

        let bundle = build(workspace, &policy, false, 0).expect("context");
        assert_eq!(bundle.layers, "L0+L1+L2");
        assert_eq!(bundle.sampled_rows, 0);
        assert!(bundle
            .sample_note
            .as_deref()
            .unwrap_or("")
            .contains("未发送样本"));

        let mut allowed = policy;
        allowed.allowed_endpoints.push(String::from("public"));
        let bundle = build(workspace, &allowed, true, 0).expect("context");
        assert_eq!(bundle.layers, "L0+L1+L2+L3");
    }

    #[test]
    fn no_allowed_endpoints_sends_no_samples_without_a_note() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        write_sales(workspace);
        let policy = SamplePolicy {
            columns: vec![String::from("id"), String::from("note")],
            ..SamplePolicy::default()
        };

        let bundle = build(workspace, &policy, true, 0).expect("context");
        assert_eq!(bundle.layers, "L0+L1+L2");
        assert_eq!(bundle.sampled_rows, 0);
        assert!(bundle.sample_note.is_none());
    }

    #[test]
    fn an_empty_whitelist_sends_no_samples_even_when_allowed() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        write_sales(workspace);
        let policy = SamplePolicy {
            allowed_endpoints: vec![String::from("local")],
            ..SamplePolicy::default()
        };

        let bundle = build(workspace, &policy, true, 0).expect("context");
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
        let workspace = directory.path();
        fs::write(
            workspace.join("clients.csv"),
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

        let bundle = build(workspace, &policy, true, 0).expect("context");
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
    fn l2_reports_cardinality_and_format_rates() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        fs::write(
            workspace.join("clients.csv"),
            "email,birthday\na@example.com,1990-01-01\na@example.com,1991-02-02\nb@example.com,not-a-date\nc@example.com,1992-03-03\n",
        )
        .expect("write csv");

        let bundle = build(workspace, &SamplePolicy::default(), true, 0).expect("context");
        assert!(bundle.text.contains("唯一 3"));
        assert!(bundle.text.contains("email 格式 100.0%"));
        assert!(bundle.text.contains("date 格式 75.0%"));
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
            rows: 99,
            columns: vec![String::from("id")],
            allowed_endpoints: vec![String::from("local")],
        };

        let bundle = build(workspace, &policy, true, 0).expect("context");
        assert_eq!(bundle.sampled_rows, 5);
        assert_eq!(bundle.details[0].sampled_rows, 5);
    }

    #[test]
    fn explicit_file_reads_reject_traversal() {
        let directory = tempfile::tempdir().expect("temp dir");
        assert!(read_explicit_file(directory.path(), "../escape", 1024).is_err());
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
        let workspace = directory.path();
        let headers: Vec<String> = (0..60).map(|index| format!("column{index}")).collect();
        for index in 0..6 {
            fs::write(
                workspace.join(format!("table{index}.csv")),
                format!("{}\n1,2\n", headers.join(",")),
            )
            .expect("write csv");
        }

        let blank = tempfile::tempdir().expect("blank dir");
        let header_tokens = build(blank.path(), &SamplePolicy::default(), true, 0)
            .expect("context")
            .estimated_tokens;
        let unlimited = build(workspace, &SamplePolicy::default(), true, 0).expect("context");
        assert_eq!(unlimited.details.len(), 6);

        // Enough for roughly two full entries; the rest must degrade, not vanish.
        let per_file = (unlimited.estimated_tokens - header_tokens) / 6;
        let budget = (header_tokens + per_file * 2) as u32;
        let compressed = build(workspace, &SamplePolicy::default(), true, budget).expect("context");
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
        let workspace = directory.path();
        for index in 0..20 {
            fs::write(
                workspace.join(format!("data{index}.csv")),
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
        let bundle = build(workspace, &SamplePolicy::default(), true, budget).expect("context");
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
        let workspace = directory.path();
        for index in 0..6 {
            fs::write(
                workspace.join(format!("data{index}.csv")),
                "id,amount,region\n1,10,east\n2,20,west\n",
            )
            .expect("write csv");
        }

        let unlimited = build(workspace, &SamplePolicy::default(), true, 0).expect("context");
        assert_eq!(unlimited.trimmed_files, 0);
        assert_eq!(unlimited.details.len(), 6);

        let budget = (unlimited.estimated_tokens / 2).max(1) as u32;
        let trimmed = build(workspace, &SamplePolicy::default(), true, budget).expect("context");
        assert_eq!(trimmed.token_budget, Some(budget as u64));
        assert!(trimmed.details.len() < trimmed.file_count);
        assert!(trimmed.trimmed_files > 0);
        assert!(trimmed.text.contains("其余"));
    }

    #[test]
    fn token_budget_drops_samples_before_metadata() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        let headers: Vec<String> = (0..20).map(|index| format!("c{index}")).collect();
        let value = "x".repeat(100);
        let mut csv = headers.join(",");
        for _ in 0..6 {
            csv.push('\n');
            let row: Vec<&str> = headers.iter().map(|_| value.as_str()).collect();
            csv.push_str(&row.join(","));
        }
        fs::write(workspace.join("wide.csv"), csv).expect("write csv");
        let policy = SamplePolicy {
            rows: 5,
            columns: headers.clone(),
            allowed_endpoints: vec![String::from("local")],
        };

        let unlimited = build(workspace, &policy, true, 0).expect("context");
        assert_eq!(unlimited.sampled_rows, 5);

        // Twice the metadata cost lets every full entry fit, while the long
        // sample still cannot.
        let metadata_only = build(workspace, &SamplePolicy::default(), true, 0).expect("context");
        let budget = (metadata_only.estimated_tokens * 2 + 10) as u32;
        let trimmed = build(workspace, &policy, true, budget).expect("context");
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
}
