//! Creates Markdown-backed prompt skills in trusted global or project roots.

use std::path::PathBuf;

use async_trait::async_trait;
use ledger_types::{
    PromptCapabilityInput, PromptCapabilityKind, PromptCapabilitySource, ToolCategory, ToolResult,
    ToolStatus,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;
use crate::workspace::capabilities;
use ledger_workspace::store;

pub struct SkillCreateTool;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateSkillInput {
    source: PromptCapabilitySource,
    slug: String,
    name: String,
    #[serde(default)]
    description: String,
    content: String,
}

impl CreateSkillInput {
    fn capability(&self) -> PromptCapabilityInput {
        PromptCapabilityInput {
            kind: PromptCapabilityKind::Skill,
            source: self.source,
            slug: self.slug.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            content: self.content.clone(),
            previous_slug: None,
        }
    }
}

#[async_trait]
impl Tool for SkillCreateTool {
    fn name(&self) -> &'static str {
        "skill.create"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "skill.create",
                "description": "Create a new Markdown prompt skill after the user explicitly requests one. Use global for a skill shared by all projects, or project for the current project. Ask the user which scope to use when it is unclear. Existing skills are never overwritten. Pass only the Markdown body as content; frontmatter is generated automatically.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "source": {
                            "type": "string",
                            "enum": ["global", "project"],
                            "description": "global saves a user-level skill; project saves a skill in the current project_dir."
                        },
                        "slug": {
                            "type": "string",
                            "description": "Stable identifier containing only letters, numbers, '-' or '_', up to 64 characters."
                        },
                        "name": {
                            "type": "string",
                            "description": "Single-line display name."
                        },
                        "description": {
                            "type": "string",
                            "description": "Optional single-line summary shown in command and settings menus."
                        },
                        "content": {
                            "type": "string",
                            "description": "Complete Markdown body injected when the skill is explicitly selected."
                        }
                    },
                    "required": ["source", "slug", "name", "content"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: CreateSkillInput = parse_args(args)?;
        let path = capabilities::validate_new(&skill_root(ctx, input.source), &input.capability())?;
        let scope = source_label(input.source);
        Ok(PreparedCall {
            tool: String::from("skill.create"),
            target: path.to_string_lossy().into_owned(),
            category: ToolCategory::LocalWrite,
            summary: format!("创建{scope}技能「{}」", input.name),
            impact: format!(
                "新建技能文件，Markdown 正文 {} 字节；保存后可在{scope}设置中查看",
                input.content.len()
            ),
            reversible: true,
            fields: vec![
                format!("范围：{scope}"),
                format!("名称：{}", input.name),
                format!("标识：{}", input.slug),
                format!("文件：{}", path.display()),
                format!("正文大小：{} 字节", input.content.len()),
            ],
            permanent_allowed: false,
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
        let input: CreateSkillInput = parse_args(args)?;
        let root = skill_root(ctx, input.source);
        let capability = input.capability();
        let path = capabilities::validate_new(&root, &capability)?;
        capabilities::save(&root, &capability)?;
        let scope = source_label(input.source);
        let id = format!("{}:{}", source_id(input.source), input.slug);
        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: Some(path.to_string_lossy().into_owned()),
            bytes_in: input.content.len() as u64,
            bytes_out: input.content.len() as u64,
            content_hash: Some(store::sha256_hex(input.content.as_bytes())),
            row_count: None,
            columns: Vec::new(),
            truncated: false,
            status_code: None,
            text: Some(format!("已创建{scope}技能「{}」，ID：{id}", input.name)),
            run: None,
            duration_ms: 0,
        })
    }
}

fn skill_root(ctx: &ToolContext, source: PromptCapabilitySource) -> PathBuf {
    match source {
        PromptCapabilitySource::Global => ctx.global_root.clone(),
        PromptCapabilitySource::Project => ctx.project_dir.join(".ledger"),
    }
}

fn source_id(source: PromptCapabilitySource) -> &'static str {
    match source {
        PromptCapabilitySource::Global => "global",
        PromptCapabilitySource::Project => "project",
    }
}

fn source_label(source: PromptCapabilitySource) -> &'static str {
    match source {
        PromptCapabilitySource::Global => "全局",
        PromptCapabilitySource::Project => "项目",
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use ledger_workspace::credentials::MemoryStore;

    use super::*;

    fn context(project_dir: &Path, global: &Path) -> ToolContext {
        ToolContext::load(
            project_dir,
            global,
            &project_dir.join("models.json"),
            "skill-test",
            Arc::new(MemoryStore::default()),
            reqwest::Client::new(),
        )
        .expect("tool context")
    }

    fn arguments(source: PromptCapabilitySource, slug: &str, content: &str) -> String {
        json!({
            "source": source,
            "slug": slug,
            "name": "SQL 审查",
            "description": "检查查询风险",
            "content": content,
        })
        .to_string()
    }

    #[tokio::test]
    async fn creates_global_and_project_skills_with_one_time_approval() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path().join("project_dir");
        let global = directory.path().join("global");
        let ctx = context(&project_dir, &global);
        let registry = crate::tools::Registry::builtin();

        for (source, root, slug) in [
            (
                PromptCapabilitySource::Global,
                global.clone(),
                "global-review",
            ),
            (
                PromptCapabilitySource::Project,
                project_dir.join(".ledger"),
                "project-review",
            ),
        ] {
            let arguments = arguments(source, slug, "检查 Cartesian product 与缺失过滤条件。");
            let plan = registry
                .plan("skill.create", &arguments, &ctx)
                .expect("plan");
            assert!(!plan.prepared().permanent_allowed);
            assert!(plan
                .prepared()
                .fields
                .iter()
                .any(|field| field.contains(slug)));
            let path = root.join("skills").join(slug).join("SKILL.md");
            assert!(!path.exists(), "planning must not write the skill");

            let result = plan.execute(&ctx, "call-skill").await;
            assert_eq!(result.status, ToolStatus::Succeeded);
            let markdown = std::fs::read_to_string(path).expect("skill markdown");
            assert!(markdown.contains("name: SQL 审查"));
            assert!(markdown.contains("检查 Cartesian product"));

            let catalog = capabilities::load_scope(&root, source).expect("catalog");
            assert_eq!(catalog.skills.len(), 1);
            assert_eq!(
                catalog.skills[0].id,
                format!("{}:{slug}", source_id(source))
            );
        }
    }

    #[tokio::test]
    async fn rejects_invalid_or_duplicate_skills_without_overwriting() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path().join("project_dir");
        let global = directory.path().join("global");
        let ctx = context(&project_dir, &global);
        let registry = crate::tools::Registry::builtin();

        for arguments in [
            arguments(PromptCapabilitySource::Global, "../escape", "valid"),
            arguments(PromptCapabilitySource::Global, "blank", "  \n"),
            arguments(
                PromptCapabilitySource::Global,
                "too-large",
                &"x".repeat(64 * 1024 + 1),
            ),
        ] {
            assert!(registry.plan("skill.create", &arguments, &ctx).is_err());
        }
        assert!(!global.join("skills").exists());

        let created = arguments(PromptCapabilitySource::Global, "quality", "第一版");
        let plan = registry.plan("skill.create", &created, &ctx).expect("plan");
        assert_eq!(
            plan.execute(&ctx, "call-skill").await.status,
            ToolStatus::Succeeded
        );
        let path = global.join("skills/quality/SKILL.md");
        let original = std::fs::read_to_string(&path).expect("original");

        let duplicate = arguments(PromptCapabilitySource::Global, "quality", "第二版");
        assert!(registry.plan("skill.create", &duplicate, &ctx).is_err());
        assert_eq!(std::fs::read_to_string(path).expect("unchanged"), original);
    }
}
