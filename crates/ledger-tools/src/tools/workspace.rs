//! Workspace inspection and editing tools. Paths are always relative to the
//! workspace root and may never escape it.

use std::fs;
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use ledger_core::{ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;
use crate::store;

const MAX_READ_BYTES: u64 = 256 * 1024;
const MAX_WRITE_BYTES: usize = 1024 * 1024;

pub struct WorkspaceReadTool;
pub struct WorkspaceWriteTool;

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
impl Tool for WorkspaceReadTool {
    fn name(&self) -> &'static str {
        "workspace.read"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "workspace.read",
                "description": "Read a UTF-8 text file from the workspace. At most 256 KiB; larger files must be processed by code inside the container.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Workspace-relative file path."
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
        let (path, relative) = resolve_existing(&ctx.workspace, &input.path)?;
        let size = fs::metadata(&path)?.len();
        if size > MAX_READ_BYTES {
            return Err(ToolError::TooLarge(format!(
                "{relative} 有 {size} 字节，超过 {MAX_READ_BYTES} 字节上限；请用容器代码处理"
            )));
        }
        Ok(PreparedCall {
            tool: String::from("workspace.read"),
            target: relative.clone(),
            category: ToolCategory::InboundRead,
            summary: format!("读取工作区文件 {relative}"),
            impact: format!("{size} 字节内容进入会话上下文；不会修改文件"),
            reversible: true,
            fields: vec![
                format!("文件：{relative}"),
                format!("大小：{size} 字节"),
                String::from("范围：仅限工作区，不可读 .ledger 与 .git"),
            ],
            permanent_allowed: true,
            request_hash: String::new(),
            policy: None,
        })
    }

    async fn execute(
        &self,
        args: &Value,
        ctx: &ToolContext,
        _call_id: &str,
    ) -> Result<ToolResult, ToolError> {
        let input: ReadInput = parse_args(args)?;
        let (path, relative) = resolve_existing(&ctx.workspace, &input.path)?;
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
            protocol: String::from(ledger_core::TOOL_PROTOCOL),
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
impl Tool for WorkspaceWriteTool {
    fn name(&self) -> &'static str {
        "workspace.write"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "workspace.write",
                "description": "Write a text file inside the workspace. Parent directories are created. Limited to 1 MiB; .ledger and .git are off limits.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Workspace-relative destination path."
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
        let exists = ctx.workspace.join(&relative).exists();
        if exists && !input.overwrite {
            return Err(ToolError::InvalidRequest(format!(
                "{} 已存在；如需覆盖请设置 overwrite=true",
                relative.display()
            )));
        }
        Ok(PreparedCall {
            tool: String::from("workspace.write"),
            target: relative.to_string_lossy().to_string(),
            category: ToolCategory::OutboundWrite,
            summary: format!("写入工作区文件 {}", relative.display()),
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
                String::from("范围：仅限工作区，不可写 .ledger 与 .git"),
            ],
            permanent_allowed: true,
            request_hash: String::new(),
            policy: None,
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
            &ctx.workspace,
            &relative,
            input.content.as_bytes(),
            input.overwrite,
        )?;

        Ok(ToolResult {
            protocol: String::from(ledger_core::TOOL_PROTOCOL),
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

/// Writes a file inside the workspace without following symlinks. The parent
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
            "{} 越出工作区",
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

fn validate_relative(raw: &str) -> Result<PathBuf, ToolError> {
    validate_relative_with(raw, false)
}

/// Validates a workspace-relative path.
///
/// `allow_ledger` exists for host-only previews of internal artifacts such as
/// diff results; tools never set it and `.git` stays blocked either way.
fn validate_relative_with(raw: &str, allow_ledger: bool) -> Result<PathBuf, ToolError> {
    if raw.trim().is_empty() {
        return Err(ToolError::InvalidRequest(String::from(
            "path must not be empty",
        )));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(ToolError::InvalidRequest(format!(
            "{raw} 必须是工作区相对路径"
        )));
    }
    let mut first: Option<String> = None;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                if first.is_none() {
                    first = Some(part.to_string_lossy().to_string());
                }
            }
            _ => {
                return Err(ToolError::InvalidRequest(format!(
                    "{raw} 不能包含 .、.. 或根前缀"
                )))
            }
        }
    }
    let blocked = match first.as_deref() {
        Some(".git") => true,
        Some(".ledger") => !allow_ledger,
        _ => false,
    };
    if blocked {
        return Err(ToolError::Denied(format!(
            "{raw} 位于受保护目录，工具不可访问"
        )));
    }
    Ok(path.to_path_buf())
}

pub(crate) fn resolve_existing(root: &Path, raw: &str) -> Result<(PathBuf, String), ToolError> {
    resolve_existing_with(root, raw, false)
}

/// Resolves a host-only preview target; `.ledger` artifacts are readable.
pub(crate) fn resolve_existing_internal(
    root: &Path,
    raw: &str,
) -> Result<(PathBuf, String), ToolError> {
    resolve_existing_with(root, raw, true)
}

fn resolve_existing_with(
    root: &Path,
    raw: &str,
    allow_ledger: bool,
) -> Result<(PathBuf, String), ToolError> {
    let relative = validate_relative_with(raw, allow_ledger)?;
    let root = root.canonicalize()?;
    let full = root.join(&relative);
    let canonical = full
        .canonicalize()
        .map_err(|_| ToolError::InvalidRequest(format!("{raw} 不存在")))?;
    if !canonical.starts_with(&root) {
        return Err(ToolError::Denied(format!("{raw} 越出工作区")));
    }
    if !canonical.is_file() {
        return Err(ToolError::InvalidRequest(format!("{raw} 不是文件")));
    }
    Ok((canonical, relative.to_string_lossy().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_that_escape_or_touch_internal_directories() {
        for raw in [
            "../secret",
            "/etc/passwd",
            ".ledger/runs",
            ".git/config",
            "./a",
        ] {
            assert!(validate_relative(raw).is_err(), "{raw} should be rejected");
        }
        assert!(validate_relative("data/out.csv").is_ok());
    }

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
        let root = directory.path().join("workspace");
        fs::create_dir(&root).expect("workspace");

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
