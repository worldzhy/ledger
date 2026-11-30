//! Freezes a trusted run into a repeatable task from the conversation.

use async_trait::async_trait;
use ledger_types::{TaskAnalysisSpec, ToolCategory, ToolResult, ToolStatus};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{parse_args, PreparedCall, Tool, ToolContext};
use crate::error::ToolError;
use ledger_workspace::store;
use ledger_workspace::workbench::tasks;

pub struct TaskCreateTool;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateTaskInput {
    run_id: String,
    name: String,
    #[serde(default)]
    analysis: Option<TaskAnalysisSpec>,
}

#[async_trait]
impl Tool for TaskCreateTool {
    fn name(&self) -> &'static str {
        "task.create"
    }

    fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": "task.create",
                "description": "Freeze a successful, verified run into a repeatable task after the user asks for it. Pass the runId returned by container_run; failed or timed-out runs and runs that failed their checks are rejected. Ask the user for the task name when it is unclear.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "runId": {
                            "type": "string",
                            "description": "Identifier of the completed run, as returned by container_run."
                        },
                        "name": {
                            "type": "string",
                            "description": "Short task name shown in the task list."
                        },
                        "analysis": {
                            "type": "object",
                            "description": "Optional reviewable analysis flow. Only set it when the user wants runs of this task to produce a result that goes through review.",
                            "properties": {
                                "name": {
                                    "type": "string",
                                    "description": "Analysis flow name."
                                },
                                "requiresReview": {
                                    "type": "boolean",
                                    "description": "Whether the produced result must be reviewed."
                                },
                                "resultPath": {
                                    "type": "string",
                                    "description": "Workspace-relative Parquet path the run writes its result to."
                                },
                                "evidencePath": {
                                    "type": "string",
                                    "description": "Optional project_dir-relative path for per-row evidence."
                                },
                                "inputsPath": {
                                    "type": "string",
                                    "description": "Optional project_dir-relative path to a JSON manifest of consumed inputs."
                                },
                                "implementationPaths": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "Workspace-relative scripts that implement the flow."
                                },
                                "params": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "name": { "type": "string" },
                                            "description": { "type": "string" },
                                            "default": { "type": "string" }
                                        },
                                        "required": ["name"]
                                    },
                                    "description": "Declared input parameters and their defaults."
                                }
                            },
                            "required": ["name", "requiresReview", "resultPath"]
                        }
                    },
                    "required": ["runId", "name"]
                }
            }
        })
    }

    fn chat_exposed(&self) -> bool {
        true
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<PreparedCall, ToolError> {
        let input: CreateTaskInput = parse_args(args)?;
        if input.name.trim().is_empty() {
            return Err(ToolError::InvalidRequest(String::from(
                "task name must not be empty",
            )));
        }
        if let Some(spec) = &input.analysis {
            ledger_workspace::analysis::validate_spec(&ctx.project_dir, spec)
                .map_err(ToolError::InvalidRequest)?;
        }
        let record = tasks::trusted_run(&ctx.project_dir, &input.run_id)?;
        let duplicate = tasks::list(&ctx.project_dir)?.iter().any(|existing| {
            existing.command == record.command && existing.network == record.network
        });
        if duplicate {
            return Err(ToolError::InvalidRequest(String::from(
                "the same command and network policy are already saved",
            )));
        }
        Ok(PreparedCall {
            tool: String::from("task.create"),
            target: String::from(".ledger/tasks.json"),
            category: ToolCategory::LocalWrite,
            summary: format!("创建可重复任务「{}」", input.name.trim()),
            impact: format!(
                "从运行 {} 固化命令并写入任务列表；不会执行代码，之后可由用户手动重跑",
                record.id
            ),
            reversible: true,
            fields: vec![
                format!("名称：{}", input.name.trim()),
                format!("命令：{}", record.command),
                format!("来源运行：{}", record.id),
                format!(
                    "网络：{}",
                    match record.network {
                        ledger_types::NetworkPolicy::Enabled => "开启",
                        ledger_types::NetworkPolicy::Disabled => "关闭",
                    }
                ),
                format!(
                    "复核声明：{}",
                    if input.analysis.is_some() {
                        "包含"
                    } else {
                        "无"
                    }
                ),
                String::from("文件：.ledger/tasks.json"),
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
        let input: CreateTaskInput = parse_args(args)?;
        let (task, _) =
            tasks::create_from_run(&ctx.project_dir, &input.run_id, &input.name, input.analysis)?;
        Ok(ToolResult {
            protocol: String::from(ledger_types::TOOL_PROTOCOL),
            status: ToolStatus::Succeeded,
            error_code: None,
            error_message: None,
            artifact_path: Some(String::from(".ledger/tasks.json")),
            bytes_in: 0,
            bytes_out: 0,
            content_hash: Some(store::sha256_hex(task.command.as_bytes())),
            row_count: None,
            columns: Vec::new(),
            truncated: false,
            status_code: None,
            text: Some(format!(
                "已创建任务「{}」，ID：{}；重跑入口在任务列表中。",
                task.name, task.id
            )),
            run: None,
            duration_ms: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use std::sync::Arc;

    use ledger_types::{
        Artifact, EngineKind, NetworkPolicy, OutputStream, ResourceLimits, RunRecord, SnapshotInfo,
    };

    use super::*;
    use ledger_workspace::credentials::MemoryStore;

    fn context(project_dir: &Path) -> ToolContext {
        ToolContext::load(
            project_dir,
            &project_dir.join("global"),
            &project_dir.join("models.json"),
            "task-test",
            Arc::new(MemoryStore::default()),
            reqwest::Client::new(),
        )
        .expect("tool context")
    }

    fn stream() -> OutputStream {
        OutputStream {
            path: String::from("/tmp/stream.log"),
            inline: Some(String::new()),
            bytes: 0,
        }
    }

    fn record(
        project_dir: &Path,
        id: &str,
        exit_code: Option<i32>,
        passed: Option<bool>,
    ) -> RunRecord {
        let record = RunRecord {
            id: id.to_string(),
            started_at: String::from("2026-11-26T00:00:00Z"),
            finished_at: String::from("2026-11-26T00:00:02Z"),
            duration_ms: 2000,
            engine: EngineKind::Docker,
            engine_version: String::from("28.5.1"),
            image: String::from("ledger-base"),
            image_digest: String::from("sha256:aaa"),
            mounts: Vec::new(),
            network: NetworkPolicy::Disabled,
            limits: ResourceLimits::default(),
            command: String::from("python3 build.py"),
            task_id: None,
            working_directory: String::from("/project_dir"),
            exit_code,
            timed_out: false,
            stdout: stream(),
            stderr: stream(),
            artifacts: Vec::<Artifact>::new(),
            content_hash: String::from("abc"),
            dependency_lock_hash: None,
            run_directory: String::from("/tmp/run"),
            snapshot: None::<SnapshotInfo>,
            dependencies: None,
            verification: None,
            deliver: None,
        };
        let directory = project_dir.join(".ledger/runs").join(id);
        std::fs::create_dir_all(&directory).expect("run directory");
        let mut record = record;
        if let Some(passed) = passed {
            record.verification = Some(ledger_types::VerificationResult {
                rules_hash: String::from("rules"),
                rules_path: String::from(".ledger/checks/rules.json"),
                applicable: true,
                passed,
                evaluated_at: String::from("2026-11-26T00:00:02Z"),
                duration_ms: 1,
                rules: Vec::new(),
            });
        }
        std::fs::write(
            directory.join("run.json"),
            serde_json::to_string(&record).expect("serialize"),
        )
        .expect("write record");
        record
    }

    fn arguments(run_id: &str, name: &str) -> String {
        json!({ "runId": run_id, "name": name }).to_string()
    }

    #[tokio::test]
    async fn freezes_a_successful_run_with_one_time_approval() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        record(project_dir, "run-1", Some(0), Some(true));
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();

        let plan = registry
            .plan("task.create", &arguments("run-1", "月度报表"), &ctx)
            .expect("plan");
        assert!(!plan.prepared().permanent_allowed);
        assert!(plan
            .prepared()
            .fields
            .iter()
            .any(|field| field.contains("python3 build.py")));
        assert!(
            tasks::list(project_dir).expect("tasks").is_empty(),
            "planning must not write"
        );

        let result = plan.execute(&ctx, "call-task").await;
        assert_eq!(result.status, ToolStatus::Succeeded);
        let stored = tasks::list(project_dir).expect("tasks");
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].name, "月度报表");
        assert_eq!(stored[0].origin_run_id, "run-1");
        assert_eq!(stored[0].command, "python3 build.py");
    }

    #[tokio::test]
    async fn rejects_untrusted_runs_and_duplicates() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        record(project_dir, "run-failed", Some(1), None);
        record(project_dir, "run-unchecked", Some(0), Some(false));
        let ctx = context(project_dir);
        let registry = crate::tools::Registry::builtin();

        for run_id in ["run-failed", "run-unchecked", "run-missing", "../escape"] {
            assert!(
                registry
                    .plan("task.create", &arguments(run_id, "任务"), &ctx)
                    .is_err(),
                "{run_id} should be rejected"
            );
        }
        assert!(tasks::list(project_dir).expect("tasks").is_empty());

        record(project_dir, "run-1", Some(0), Some(true));
        let ok = arguments("run-1", "任务");
        let plan = registry.plan("task.create", &ok, &ctx).expect("plan");
        plan.execute(&ctx, "call-task").await;
        assert!(registry.plan("task.create", &ok, &ctx).is_err());
        assert_eq!(tasks::list(project_dir).expect("tasks").len(), 1);
    }
}
