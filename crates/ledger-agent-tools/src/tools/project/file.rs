//! Agent-generated content tools. Paths are Generated logical relative paths,
//! never project-root or content-object physical paths.

use std::fs;
use std::io::Read;

use async_trait::async_trait;
use ledger_types::{GeneratedFile, ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;
use ledger_workspace::paths::validate_relative;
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
                "description": "Read the current version of an agent-generated UTF-8 text file by its Generated logical relative path. At most 256 KiB. Project-root physical files and objects/ physical paths are not accepted.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Generated logical relative path, not a project-root or objects/ physical path."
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
        let logical_path = validate_generated_path(&input.path)?;
        let generated = current_generated(ctx, &logical_path)?.ok_or_else(|| {
            ToolError::InvalidRequest(format!("{logical_path} 不是当前 Generated 文件"))
        })?;
        if generated.size_bytes > MAX_READ_BYTES {
            return Err(ToolError::TooLarge(format!(
                "{logical_path} 有 {} 字节，超过 {MAX_READ_BYTES} 字节上限；请用容器代码处理",
                generated.size_bytes
            )));
        }
        Ok(PreparedCall {
            tool: String::from("project.read"),
            target: logical_path.clone(),
            category: ToolCategory::LocalRead,
            summary: format!("读取 Generated 文件 {logical_path}"),
            impact: format!(
                "{} 字节内容进入会话上下文；不会修改当前指针或内容版本",
                generated.size_bytes
            ),
            reversible: true,
            fields: vec![
                format!("Generated 逻辑路径：{logical_path}"),
                format!("大小：{} 字节", generated.size_bytes),
                format!("当前版本：{}", generated.current_hash),
                String::from("范围：仅 Generated 当前内容，不读取项目根目录或 objects 物理路径"),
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
        let logical_path = validate_generated_path(&input.path)?;
        let pool = ledger_db::open(&ctx.project_dir).await.map_err(db_error)?;
        let content = ledger_db::ContentStore::new(&ctx.project_dir, pool)
            .await
            .map_err(db_error)?;
        let generated = content
            .get_generated(&logical_path)
            .await
            .map_err(db_error)?
            .ok_or_else(|| {
                ToolError::InvalidRequest(format!("{logical_path} 不是当前 Generated 文件"))
            })?;
        if generated.size_bytes > MAX_READ_BYTES {
            return Err(ToolError::TooLarge(format!(
                "{logical_path} 超过 {MAX_READ_BYTES} 字节上限"
            )));
        }
        let path = content
            .generated_path(&logical_path, &generated.current_hash)
            .await
            .map_err(db_error)?;
        let mut bytes = Vec::with_capacity(generated.size_bytes as usize);
        fs::File::open(path)?
            .take(MAX_READ_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_READ_BYTES {
            return Err(ToolError::TooLarge(format!(
                "{logical_path} 超过 {MAX_READ_BYTES} 字节上限"
            )));
        }
        let content_hash = store::sha256_hex(&bytes);
        if bytes.len() as u64 != generated.size_bytes || content_hash != generated.current_hash {
            return Err(ToolError::Database(format!(
                "Generated 文件 {logical_path} 的内容与当前版本记录不一致"
            )));
        }
        let text = String::from_utf8(bytes.clone()).map_err(|_| {
            ToolError::InvalidRequest(format!("{logical_path} 不是 UTF-8 文本，无法直接读取"))
        })?;
        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: None,
            dataset: None,
            bytes_in: bytes.len() as u64,
            bytes_out: 0,
            content_hash: Some(content_hash),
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
                "description": "Write an immutable agent-generated UTF-8 content version and update its Generated current pointer. Limited to 1 MiB. The path is a Generated logical relative path; project-root physical files and objects/ physical paths are not accepted.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Generated logical destination path, not a project-root or objects/ physical path."
                        },
                        "content": {
                            "type": "string",
                            "description": "Complete UTF-8 file content."
                        },
                        "overwrite": {
                            "type": "boolean",
                            "description": "Must be true to replace the current Generated projection. Immutable historical versions are retained."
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
        let logical_path = validate_generated_path(&input.path)?;
        if input.content.len() > MAX_WRITE_BYTES {
            return Err(ToolError::TooLarge(format!(
                "内容 {} 字节，超过 {MAX_WRITE_BYTES} 字节上限",
                input.content.len()
            )));
        }
        let exists = current_generated(ctx, &logical_path)?.is_some();
        if exists && !input.overwrite {
            return Err(ToolError::InvalidRequest(format!(
                "{logical_path} 已存在；如需覆盖当前投影请设置 overwrite=true"
            )));
        }
        Ok(PreparedCall {
            tool: String::from("project.write"),
            target: logical_path.clone(),
            category: ToolCategory::LocalWrite,
            summary: format!("写入 Generated 文件 {logical_path}"),
            impact: if exists {
                format!(
                    "覆盖当前 Generated 投影，写入 {} 字节；原内容版本不可变保留",
                    input.content.len()
                )
            } else {
                format!(
                    "新建 Generated 内容版本与当前指针，写入 {} 字节",
                    input.content.len()
                )
            },
            reversible: true,
            fields: vec![
                format!("Generated 逻辑路径：{logical_path}"),
                format!("大小：{} 字节", input.content.len()),
                String::from(if exists {
                    "动作：覆盖当前投影，保留历史版本"
                } else {
                    "动作：新建版本与当前指针"
                }),
                String::from("范围：仅 Generated 内容，不写入项目根目录或 objects 物理路径"),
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
        let logical_path = validate_generated_path(&input.path)?;
        if input.content.len() > MAX_WRITE_BYTES {
            return Err(ToolError::TooLarge(format!(
                "内容超过 {MAX_WRITE_BYTES} 字节上限"
            )));
        }

        let pool = ledger_db::open(&ctx.project_dir).await.map_err(db_error)?;
        let content = ledger_db::ContentStore::new(&ctx.project_dir, pool)
            .await
            .map_err(db_error)?;
        let exists = content
            .get_generated(&logical_path)
            .await
            .map_err(db_error)?
            .is_some();
        if exists && !input.overwrite {
            return Err(ToolError::InvalidRequest(format!(
                "{logical_path} 已存在；如需覆盖当前投影请设置 overwrite=true"
            )));
        }
        let generated = content
            .put_generated(
                &logical_path,
                input.content.as_bytes(),
                "agent",
                Some(&ctx.session_id),
                None,
            )
            .await
            .map_err(db_error)?;

        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: Some(generated.logical_path),
            dataset: None,
            bytes_in: input.content.len() as u64,
            bytes_out: input.content.len() as u64,
            content_hash: Some(generated.current_hash),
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

fn validate_generated_path(raw: &str) -> Result<String, ToolError> {
    let relative = validate_relative(raw)?;
    if relative
        .components()
        .next()
        .and_then(|component| component.as_os_str().to_str())
        == Some("objects")
    {
        return Err(ToolError::InvalidRequest(format!(
            "{raw} 是 objects 物理路径；请使用 Generated 逻辑相对路径"
        )));
    }
    Ok(relative.to_string_lossy().into_owned())
}

fn current_generated(
    ctx: &ToolContext,
    logical_path: &str,
) -> Result<Option<GeneratedFile>, ToolError> {
    let project_dir = ctx.project_dir.clone();
    let logical_path = logical_path.to_string();
    ledger_db::run_sync(&ctx.project_dir, move |pool| {
        Box::pin(async move {
            let content = ledger_db::ContentStore::new(&project_dir, pool).await?;
            content.get_generated(&logical_path).await
        })
    })
    .map_err(db_error)
}

fn db_error(error: ledger_db::DbError) -> ToolError {
    ToolError::Database(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(project_dir: &std::path::Path) -> ToolContext {
        ToolContext::load(
            project_dir,
            &project_dir.join("global"),
            &project_dir.join("model.json"),
            "session-1",
            std::sync::Arc::new(ledger_settings::credentials::MemoryStore::default()),
            reqwest::Client::new(),
        )
        .expect("tool context")
    }

    #[tokio::test]
    async fn writes_and_reads_generated_versions_without_touching_project_root_files() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let ctx = context(root);
        let write = ProjectWriteTool;
        let read = ProjectReadTool;

        let first = write
            .execute(
                &json!({"path": "out/report.txt", "content": "first"}),
                &ctx,
                "call-1",
            )
            .await
            .expect("create generated file");
        assert_eq!(first.artifact_path.as_deref(), Some("out/report.txt"));
        assert!(!root.join("out/report.txt").exists());

        let opened = ledger_db::open(root).await.expect("open db");
        let content = ledger_db::ContentStore::new(root, opened)
            .await
            .expect("content store");
        let current = content
            .get_generated("out/report.txt")
            .await
            .expect("get current")
            .expect("current generated file");
        assert_eq!(current.source, "agent");
        assert_eq!(
            current.current_hash,
            first.content_hash.expect("first hash")
        );
        let version = content
            .generated_version("out/report.txt", &current.current_hash)
            .await
            .expect("get version")
            .expect("version");
        assert_eq!(version.session_id.as_deref(), Some("session-1"));
        assert_eq!(version.run_id, None);
        let first_path = content
            .generated_path("out/report.txt", &current.current_hash)
            .await
            .expect("first object");

        let result = read
            .execute(&json!({"path": "out/report.txt"}), &ctx, "call-2")
            .await
            .expect("read generated file");
        assert_eq!(result.text.as_deref(), Some("first"));
        assert_eq!(result.content_hash, Some(current.current_hash.clone()));

        assert!(write
            .execute(
                &json!({"path": "out/report.txt", "content": "second"}),
                &ctx,
                "call-3",
            )
            .await
            .is_err());
        let second = write
            .execute(
                &json!({"path": "out/report.txt", "content": "second", "overwrite": true}),
                &ctx,
                "call-4",
            )
            .await
            .expect("replace current projection");
        assert_ne!(second.content_hash, Some(current.current_hash));
        assert_eq!(
            fs::read(first_path).expect("immutable first version"),
            b"first"
        );
        assert!(!root.join("out/report.txt").exists());
    }

    #[tokio::test]
    async fn project_root_files_are_not_generated_current_files() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let ctx = context(root);
        fs::write(root.join("report.txt"), "root content").expect("root file");

        assert!(ProjectReadTool
            .execute(&json!({"path": "report.txt"}), &ctx, "call-1")
            .await
            .is_err());
        ProjectWriteTool
            .execute(
                &json!({"path": "report.txt", "content": "generated content"}),
                &ctx,
                "call-2",
            )
            .await
            .expect("write generated file independently");
        assert_eq!(
            fs::read_to_string(root.join("report.txt")).expect("root file"),
            "root content"
        );
        assert_eq!(
            ProjectReadTool
                .execute(&json!({"path": "report.txt"}), &ctx, "call-3")
                .await
                .expect("read generated file")
                .text
                .as_deref(),
            Some("generated content")
        );
    }

    #[tokio::test]
    async fn rejects_physical_object_paths_and_path_traversal() {
        let directory = tempfile::tempdir().expect("temp dir");
        let ctx = context(directory.path());
        let hash = "a".repeat(64);
        for path in [
            "../escape.txt",
            ".ledger/generated/objects/<hash>/report.txt",
            "objects/<hash>/report.txt",
        ] {
            let path = path.replace("<hash>", &hash);
            let read_args = json!({"path": &path});
            let write_args = json!({"path": &path, "content": "no", "overwrite": true});
            assert!(ProjectReadTool.prepare(&read_args, &ctx).is_err(), "{path}");
            assert!(ProjectReadTool
                .execute(&read_args, &ctx, "call-read")
                .await
                .is_err());
            assert!(
                ProjectWriteTool.prepare(&write_args, &ctx).is_err(),
                "{path}"
            );
            assert!(ProjectWriteTool
                .execute(&write_args, &ctx, "call-write")
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn reads_are_bounded_utf8_and_hash_validated() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let ctx = context(root);
        let pool = ledger_db::open(root).await.expect("open db");
        let content = ledger_db::ContentStore::new(root, pool)
            .await
            .expect("content store");

        content
            .put_generated(
                "large.txt",
                &vec![b'x'; MAX_READ_BYTES as usize + 1],
                "agent",
                Some("session-1"),
                None,
            )
            .await
            .expect("large generated file");
        assert!(matches!(
            ProjectReadTool.prepare(&json!({"path": "large.txt"}), &ctx),
            Err(ToolError::TooLarge(_))
        ));
        assert!(matches!(
            ProjectReadTool
                .execute(&json!({"path": "large.txt"}), &ctx, "call-1")
                .await,
            Err(ToolError::TooLarge(_))
        ));

        content
            .put_generated("binary.txt", &[0xff], "agent", Some("session-1"), None)
            .await
            .expect("binary generated file");
        assert!(matches!(
            ProjectReadTool
                .execute(&json!({"path": "binary.txt"}), &ctx, "call-2")
                .await,
            Err(ToolError::InvalidRequest(_))
        ));

        let current = content
            .put_generated(
                "tampered.txt",
                b"original",
                "agent",
                Some("session-1"),
                None,
            )
            .await
            .expect("generated file");
        let path = content
            .generated_path("tampered.txt", &current.current_hash)
            .await
            .expect("object path");
        fs::write(path, b"tampered").expect("tamper object");
        assert!(ProjectReadTool
            .execute(&json!({"path": "tampered.txt"}), &ctx, "call-3")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn writes_are_bounded_in_prepare_and_execute() {
        let directory = tempfile::tempdir().expect("temp dir");
        let ctx = context(directory.path());
        let args = json!({
            "path": "large.txt",
            "content": "x".repeat(MAX_WRITE_BYTES + 1),
            "overwrite": true
        });
        assert!(matches!(
            ProjectWriteTool.prepare(&args, &ctx),
            Err(ToolError::TooLarge(_))
        ));
        assert!(matches!(
            ProjectWriteTool.execute(&args, &ctx, "call-1").await,
            Err(ToolError::TooLarge(_))
        ));
    }
}
