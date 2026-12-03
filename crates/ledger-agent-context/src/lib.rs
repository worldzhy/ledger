//! Layered context bundle: project_dir scanning, profiling, redaction and
//! rendering (ADR-024 decision eleven).

mod document;
mod profile;
mod redact;
mod render;
mod scan;
mod sensitive_format;
#[cfg(test)]
mod tests;

pub use profile::{profile, ProfileOptions, TableProfile};
pub use sensitive_format::{is_cn_mobile, is_date, is_email};

use std::collections::HashSet;
#[cfg(test)]
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use ledger_types::{ContextFileDetail, SamplePolicy};
use walkdir::WalkDir;

/// Errors raised by the agent-context plane. Mirrors the previous ContextError
/// variants the context module used to raise; consumer crates map it into
/// their own error type.
#[derive(Debug, thiserror::Error)]
pub enum ContextError {
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("too large: {0}")]
    TooLarge(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Joins a project_dir-relative path, rejecting absolute paths and parent
/// traversal.
fn resolve_within(root: &Path, relative: &str) -> Result<PathBuf, ContextError> {
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(ContextError::InvalidRequest(String::from(
            "absolute paths are not allowed",
        )));
    }
    let mut resolved = root.to_path_buf();
    for component in path.components() {
        use std::path::Component;
        match component {
            Component::Normal(part) => resolved.push(part),
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => {
                return Err(ContextError::InvalidRequest(format!(
                    "path `{relative}` escapes the project_dir"
                )));
            }
        }
    }
    Ok(resolved)
}

fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
use document::MAX_DOCUMENT_PROFILE_BYTES;
use redact::{is_sensitive, normalized};
use render::{
    render_columns_line, render_compact, render_file, render_sample, sample_decision,
    selected_columns, shared_columns, summarize_unlisted, PreparedFile, SampleBlock,
    MAX_SAMPLE_ROWS,
};
#[cfg(test)]
use scan::MAX_JSON_PROFILE_BYTES;
use scan::{inspect, is_excluded, MAX_COLUMNS, MAX_FILES};

/// Version of the sampling and masking rules; recorded with every model call.
pub const RULES_VERSION: &str = "context-v1";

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

pub fn build(
    project_dir: &Path,
    samples: &SamplePolicy,
    endpoint_allowed: bool,
    token_budget: u32,
) -> Result<ContextBundle, ContextError> {
    let instructions = "\
你是 ledger 的本机数据助手。规则：
1. 工作区文件只能通过工具访问；需要外部数据时用 connection.preview 探针或 connection.extract 抽取，或用 http.fetch，不要向用户索要密码或密钥。
2. 不要编造数据、行数或列名；不确定时先查询元数据。
3. 工具结果保存在工作区 .ledger 下，回答时引用工作区相对路径。
4. 执行期默认没有网络；不要声称自己已经联网或已经运行容器命令。
5. 用中文回答，简洁说明依据与尚未确认的部分。
6. 样本只来自项目策略的白名单列；没有白名单就没有数据行。";

    let mut files = Vec::new();
    let mut file_count = 0usize;

    for item in WalkDir::new(project_dir)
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
        files.push(inspect(project_dir, &entry));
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
        if full_limit.is_none_or(|limit| used + line_cost <= limit) {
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
            && columns_limit.is_none_or(|limit| used + compact_cost <= limit)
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
        if budget.is_none_or(|cap| used + compact_cost <= cap) {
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
        let chosen = if budget.is_none_or(|cap| used + estimate_tokens(&summary.full) <= cap) {
            Some(summary.full)
        } else if budget.is_none_or(|cap| used + estimate_tokens(&summary.short) <= cap) {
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
        if budget.is_none_or(|cap| used + cost <= cap) {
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
            if budget.is_none_or(|cap| used + header_cost + cost <= cap) {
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
    let hash = sha256_hex(text.as_bytes());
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
            tokens += ascii.div_ceil(4);
            ascii = 0;
            tokens += 1;
        }
    }
    tokens + ascii.div_ceil(4)
}

/// Reads a project_dir file for explicit `model.infer` calls, capped in size.
pub fn read_explicit_file(
    project_dir: &Path,
    relative: &str,
    max_bytes: u64,
) -> Result<(String, u64), ContextError> {
    let path = resolve_within(project_dir, relative)?;
    let metadata = std::fs::metadata(&path)?;
    if !metadata.is_file() {
        return Err(ContextError::InvalidRequest(String::from(
            "input is not a file",
        )));
    }
    if metadata.len() > max_bytes {
        return Err(ContextError::TooLarge(format!(
            "input file exceeds {max_bytes} bytes"
        )));
    }
    let mut file = std::fs::File::open(&path)?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok((text, metadata.len()))
}
