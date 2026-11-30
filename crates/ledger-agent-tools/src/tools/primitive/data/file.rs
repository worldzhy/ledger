//! Project directory inspection and editing tools. Paths are always relative
//! to the project directory root and may never escape it.

use std::fs;
use std::path::Path;

use async_trait::async_trait;
use ledger_types::{ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;
use ledger_workspace::paths::{resolve_existing, validate_relative};
use ledger_workspace::store;

const MAX_READ_BYTES: u64 = 256 * 1024;
const MAX_WRITE_BYTES: usize = 1024 * 1024;

pub struct ProjectReadTool;
pub struct ProjectWriteTool;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadInput {
    pub path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteInput {
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub overwrite: bool,
}

#[async_trait]
impl Tool for ProjectReadTool {
    fn name(&self) -> &'static str {
        "project.read"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "project.read",
                "description": "Read a UTF-8 text file from the project directory. At most 256 KiB; larger files must be processed by code inside the container.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Project-relative file path."
                        }
                    },
                    "required": ["path"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: ReadInput = parse_args(args)?;
        let (path, relative) = resolve_existing(&ctx.project_dir, &input.path)?;
        let size = fs::metadata(&path)?.len();
        if size > MAX_READ_BYTES {
            return Err(ToolError::TooLarge(format!(
                "{relative} 有 {size} 字节，超过 {MAX_READ_BYTES} 字节上限；请用容器代码处理"
            )));
        }
        Ok(PreparedCall {
            tool: String::from("project.read"),
            target: relative.clone(),
            category: ToolCategory::LocalRead,
            summary: format!("读取项目目录文件 {relative}"),
            impact: format!("{size} 字节内容进入会话上下文；不会修改文件"),
            reversible: true,
            fields: vec![
                format!("文件：{relative}"),
                format!("大小：{size} 字节"),
                String::from("范围：仅限项目目录，不可读 .ledger 与 .git"),
            ],
            permanent_allowed: true,
            request_hash: String::new(),
            policy: None,
            deliver_plan: None,
            deliver_source: None,
            deliver_task_run_id: None,
        })
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: ReadInput = parse_args(args)?;
        let (path, relative) = resolve_existing(&ctx.project_dir, &input.path)?;
        let bytes = fs::read(&path)?;
        if bytes.len() as u64 > MAX_READ_BYTES {
            return Err(ToolError::TooLarge(format!(
                "{relative} 超过 {MAX_READ_BYTES} 字节上限"
            )));
        }
        let text = String::from_utf8(bytes.clone()).map_err(|_| {
            ToolError::InvalidRequest(format!("{relative} 不是 UTF-8 文本，无法直接读取"))
        })?;
        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: None,
            bytes_in: bytes.len() as u64,
            bytes_out: 0,
            content_hash: Some(store::sha256_hex(&bytes)),
            row_count: None,
            columns: Vec::new(),
            truncated: false,
            status_code: None,
            text: Some(text),
            run: None,
            duration_ms: 0,
        })
    }
}

#[async_trait]
impl Tool for ProjectWriteTool {
    fn name(&self) -> &'static str {
        "project.write"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "project.write",
                "description": "Write a text file inside the project directory. Parent directories are created. Limited to 1 MiB; .ledger and .git are off limits.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Project-relative destination path."
                        },
                        "content": {
                            "type": "string",
                            "description": "Complete UTF-8 file content."
                        },
                        "overwrite": {
                            "type": "boolean",
                            "description": "Must be true to replace an existing file."
                        }
                    },
                    "required": ["path", "content"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: WriteInput = parse_args(args)?;
        let relative = validate_relative(&input.path)?;
        if input.content.len() > MAX_WRITE_BYTES {
            return Err(ToolError::TooLarge(format!(
                "内容 {} 字节，超过 {MAX_WRITE_BYTES} 字节上限",
                input.content.len()
            )));
        }
        let exists = ctx.project_dir.join(&relative).exists();
        if exists && !input.overwrite {
            return Err(ToolError::InvalidRequest(format!(
                "{} 已存在；如需覆盖请设置 overwrite=true",
                relative.display()
            )));
        }
        Ok(PreparedCall {
            tool: String::from("project.write"),
            target: relative.to_string_lossy().to_string(),
            category: ToolCategory::LocalWrite,
            summary: format!("写入项目目录文件 {}", relative.display()),
            impact: if exists {
                format!(
                    "覆盖现有文件，写入 {} 字节；原内容不会自动备份",
                    input.content.len()
                )
            } else {
                format!("新建文件，写入 {} 字节", input.content.len())
            },
            reversible: !exists,
            fields: vec![
                format!("文件：{}", relative.display()),
                format!("大小：{} 字节", input.content.len()),
                String::from(if exists {
                    "动作：覆盖"
                } else {
                    "动作：新建"
                }),
                String::from("范围：仅限项目目录，不可写 .ledger 与 .git"),
            ],
            permanent_allowed: true,
            request_hash: String::new(),
            policy: None,
            deliver_plan: None,
            deliver_source: None,
            deliver_task_run_id: None,
        })
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: WriteInput = parse_args(args)?;
        let relative = validate_relative(&input.path)?;
        if input.content.len() > MAX_WRITE_BYTES {
            return Err(ToolError::TooLarge(format!(
                "内容超过 {MAX_WRITE_BYTES} 字节上限"
            )));
        }

        write_within(
            &ctx.project_dir,
            &relative,
            input.content.as_bytes(),
            input.overwrite,
        )?;

        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: Some(relative.to_string_lossy().to_string()),
            bytes_in: input.content.len() as u64,
            bytes_out: input.content.len() as u64,
            content_hash: Some(store::sha256_hex(input.content.as_bytes())),
            row_count: None,
            columns: Vec::new(),
            truncated: false,
            status_code: None,
            text: None,
            run: None,
            duration_ms: 0,
        })
    }
}

/// Writes a file inside the project directory without following symlinks. The parent
/// directory is canonicalized and must stay inside the root, the final
/// component must not be a link, and on Unix the payload is written through a
/// sibling temporary file so a concurrent swap cannot redirect the write.
fn write_within(
    root: &Path,
    relative: &Path,
    content: &[u8],
    overwrite: bool,
) -> Result<(), ToolError> {
    let root = root.canonicalize()?;
    let target = root.join(relative);
    let parent = target
        .parent()
        .ok_or_else(|| ToolError::InvalidRequest(String::from("path has no parent")))?;
    fs::create_dir_all(parent)?;
    let parent = parent.canonicalize()?;
    if !parent.starts_with(&root) {
        return Err(ToolError::Denied(format!(
            "{} 越出项目目录",
            relative.display()
        )));
    }

    let name = relative
        .file_name()
        .ok_or_else(|| ToolError::InvalidRequest(String::from("path must point to a file")))?;
    let target = parent.join(name);
    match fs::symlink_metadata(&target) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(ToolError::Denied(format!(
                    "{} 是符号链接，工具拒绝写入",
                    relative.display()
                )));
            }
            if !metadata.is_file() {
                return Err(ToolError::InvalidRequest(format!(
                    "{} 不是普通文件",
                    relative.display()
                )));
            }
            if !overwrite {
                return Err(ToolError::InvalidRequest(format!(
                    "{} 已存在；如需覆盖请设置 overwrite=true",
                    relative.display()
                )));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    #[cfg(unix)]
    {
        let temp = parent.join(format!(".ledger-write-{}.tmp", store::new_id()));
        fs::write(&temp, content)?;
        if let Err(error) = fs::rename(&temp, &target) {
            let _ = fs::remove_file(&temp);
            return Err(error.into());
        }
    }

    #[cfg(not(unix))]
    fs::write(&target, content)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_create_replace_and_leave_no_temporary_files() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let relative = validate_relative("out/report.csv").expect("relative");
        write_within(root, &relative, b"first", false).expect("create");
        assert_eq!(
            fs::read_to_string(root.join("out/report.csv")).expect("read"),
            "first"
        );

        assert!(write_within(root, &relative, b"second", false).is_err());
        write_within(root, &relative, b"second", true).expect("replace");
        assert_eq!(
            fs::read_to_string(root.join("out/report.csv")).expect("read"),
            "second"
        );

        let leftovers: Vec<String> = fs::read_dir(root.join("out"))
            .expect("list")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".ledger-write-"))
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_files_and_symlinked_directories() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("project");
        fs::create_dir(&root).expect("project");

        let outside_file = directory.path().join("outside.txt");
        fs::write(&outside_file, "keep").expect("outside file");
        symlink(&outside_file, root.join("linked.csv")).expect("file link");
        let relative = validate_relative("linked.csv").expect("relative");
        assert!(write_within(&root, &relative, b"overwritten", true).is_err());
        assert_eq!(
            fs::read_to_string(&outside_file).expect("read"),
            "keep",
            "the link target must stay untouched"
        );

        let missing = directory.path().join("missing.txt");
        symlink(&missing, root.join("dangling.csv")).expect("dangling link");
        let relative = validate_relative("dangling.csv").expect("relative");
        assert!(write_within(&root, &relative, b"created", false).is_err());
        assert!(!missing.exists(), "a dangling link must not be followed");

        let outside_dir = directory.path().join("outside-dir");
        fs::create_dir(&outside_dir).expect("outside dir");
        symlink(&outside_dir, root.join("escape")).expect("dir link");
        let relative = validate_relative("escape/leak.csv").expect("relative");
        assert!(write_within(&root, &relative, b"leak", false).is_err());
        assert!(!outside_dir.join("leak.csv").exists());
    }
}
