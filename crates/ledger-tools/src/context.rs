use std::io::Read;
use std::path::Path;

use walkdir::{DirEntry, WalkDir};

use crate::error::ToolError;
use crate::store;

const MAX_FILES: usize = 200;
const MAX_PROFILE_ROWS: u64 = 10_000;
const MAX_COLUMNS: usize = 40;

/// L0 + L1 + L2 context sent to the model. Samples (L3) and raw data (L4) are
/// intentionally absent (ADR-008).
pub struct ContextBundle {
    pub text: String,
    pub file_count: usize,
    pub bytes: u64,
    pub hash: String,
    pub layers: String,
}

pub fn build(workspace: &Path) -> Result<ContextBundle, ToolError> {
    let instructions = "\
你是 ledger 的本机数据助手。规则：
1. 工作区文件只能通过工具访问；需要外部数据时调用 db.query 或 data.fetch，不要向用户索要密码或密钥。
2. 不要编造数据、行数或列名；不确定时先查询元数据。
3. 工具结果保存在工作区 .ledger 下，回答时引用工作区相对路径。
4. 执行期默认没有网络；不要声称自己已经联网或已经运行容器命令。
5. 用中文回答，简洁说明依据与尚未确认的部分。";

    let mut entries = Vec::new();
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
        if entries.len() >= MAX_FILES {
            continue;
        }
        entries.push(describe_file(workspace, &entry));
    }

    entries.sort();

    let mut text = String::from(instructions);
    text.push_str("\n\n## 工作区元数据\n");
    text.push_str(&format!(
        "文件总数：{file_count}（以下仅列出前 {} 个）\n",
        entries.len()
    ));
    for entry in &entries {
        text.push_str("- ");
        text.push_str(entry);
        text.push('\n');
    }

    let bytes = text.len() as u64;
    let hash = store::sha256_hex(text.as_bytes());
    Ok(ContextBundle {
        text,
        file_count,
        bytes,
        hash,
        layers: String::from("L0+L1+L2"),
    })
}

fn describe_file(workspace: &Path, entry: &DirEntry) -> String {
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
    let mut line = format!("{relative} | {kind} | {size} B");
    if extension == "csv" {
        line.push_str(&profile_csv(path));
    }
    line
}

fn profile_csv(path: &Path) -> String {
    let mut reader = match csv::ReaderBuilder::new()
        .flexible(true)
        .has_headers(true)
        .from_path(path)
    {
        Ok(reader) => reader,
        Err(_) => return String::from(" | CSV 无法读取"),
    };
    let headers = match reader.headers() {
        Ok(headers) => headers.clone(),
        Err(_) => return String::from(" | CSV 无表头"),
    };

    let mut rows = 0u64;
    let mut nulls = vec![0u64; headers.len()];
    let mut samples: Vec<Vec<String>> = vec![Vec::new(); headers.len()];

    for record in reader.records() {
        let record = match record {
            Ok(record) => record,
            Err(_) => break,
        };
        rows += 1;
        for index in 0..headers.len() {
            let value = record.get(index).unwrap_or("").trim();
            if value.is_empty() {
                nulls[index] += 1;
            } else if samples[index].len() < 5 {
                samples[index].push(value.to_string());
            }
        }
        if rows >= MAX_PROFILE_ROWS {
            break;
        }
    }

    let row_text = if rows >= MAX_PROFILE_ROWS {
        format!("≥{MAX_PROFILE_ROWS}")
    } else {
        rows.to_string()
    };
    let mut line = format!(" | 行数 {row_text} | 列：");
    for (index, header) in headers.iter().take(MAX_COLUMNS).enumerate() {
        if index > 0 {
            line.push('，');
        }
        let null_rate = if rows == 0 {
            0.0
        } else {
            nulls[index] as f64 / rows as f64 * 100.0
        };
        line.push_str(&format!(
            "{header} ({}, 空 {null_rate:.1}%)",
            infer_kind(&samples[index])
        ));
    }
    if headers.len() > MAX_COLUMNS {
        line.push_str("，…");
    }
    line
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

    #[test]
    fn context_lists_workspace_metadata_and_profiles_csv() {
        let directory = tempfile::tempdir().expect("temp dir");
        let workspace = directory.path();
        fs::write(workspace.join("sales.csv"), "id,amount\n1,10\n2,\n3,30\n").expect("write csv");
        fs::create_dir_all(workspace.join(".ledger")).expect("ledger dir");
        fs::write(workspace.join(".ledger").join("secret.txt"), "hidden").expect("write");

        let bundle = build(workspace).expect("context");
        assert!(bundle.text.contains("sales.csv"));
        assert!(bundle.text.contains("行数 3"));
        assert!(bundle.text.contains("amount"));
        assert!(!bundle.text.contains("secret.txt"));
        assert_eq!(bundle.layers, "L0+L1+L2");
        assert_eq!(bundle.bytes, bundle.text.len() as u64);
        assert_eq!(bundle.hash.len(), 64);
    }

    #[test]
    fn explicit_file_reads_reject_traversal() {
        let directory = tempfile::tempdir().expect("temp dir");
        assert!(read_explicit_file(directory.path(), "../escape", 1024).is_err());
    }
}
