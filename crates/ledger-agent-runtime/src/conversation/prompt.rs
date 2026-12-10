use ledger_types::{Connection, ImportedFile, Locale};

fn extraction_status_label(status: ledger_types::ExtractionStatus) -> &'static str {
    match status {
        ledger_types::ExtractionStatus::Committed => "committed",
        ledger_types::ExtractionStatus::Failed => "failed",
    }
}

fn transform_status_label(status: ledger_types::TransformStatus) -> &'static str {
    status.as_str()
}

fn diff_status_label(status: ledger_types::DiffStatus) -> &'static str {
    match status {
        ledger_types::DiffStatus::Succeeded => "succeeded",
        ledger_types::DiffStatus::Failed => "failed",
    }
}

pub(super) struct TaskPromptContext {
    pub description: String,
    pub description_revision: i64,
    pub dag_description_revision: Option<i64>,
    pub status: String,
}

fn push_task_prompt(text: &mut String, task: Option<&TaskPromptContext>, locale: Locale) {
    let Some(task) = task else {
        return;
    };
    let confirmed = task.dag_description_revision == Some(task.description_revision);
    match locale {
        Locale::Chinese => {
            text.push_str(&format!(
                "\n\n## 当前任务定义\n状态：{} | 描述修订：{} | DAG 确认修订：{}\n",
                task.status,
                task.description_revision,
                task.dag_description_revision
                    .map(|revision| revision.to_string())
                    .unwrap_or_else(|| String::from("无"))
            ));
            text.push_str("以下 Markdown 是任务意图的唯一真源：\n\n");
            text.push_str(&task.description);
            text.push_str(
                "\n\n当用户确认了目标、范围、约束、验收标准或未决问题的变化时，调用 task_update_description，传入合并后的完整 Markdown 和当前 expectedDescriptionRevision。保留仍然有效的内容；不要逐轮追加摘要，不记录临时讨论、执行过程或运行日志，相同文本不要重复保存。描述更新不会修改 DAG，但任何实际文本变化都会使既有 DAG 确认失效。工具结果会返回最新修订，后续调用必须使用它。",
            );
            if !confirmed {
                text.push_str(" 当前 DAG 尚未按这份描述确认，不能开始新的运行。\n");
            }
        }
        Locale::English => {
            text.push_str(&format!(
                "\n\n## Current task definition\nStatus: {} | description revision: {} | DAG confirmation revision: {}\n",
                task.status,
                task.description_revision,
                task.dag_description_revision
                    .map(|revision| revision.to_string())
                    .unwrap_or_else(|| String::from("none"))
            ));
            text.push_str("This Markdown is the single source of truth for task intent:\n\n");
            text.push_str(&task.description);
            text.push_str(
                "\n\nWhen the user confirms a change to goals, scope, constraints, acceptance criteria, or open questions, call task_update_description with the complete merged Markdown and the current expectedDescriptionRevision. Preserve facts that remain valid; do not append per-turn summaries, temporary discussion, execution process, or run logs, and do not save unchanged text. Updating the description never changes the DAG, but any actual text change invalidates its existing confirmation. Use the latest revision returned by the tool for subsequent calls.",
            );
            if !confirmed {
                text.push_str(" The current DAG is not confirmed for this description; new runs cannot start yet.\n");
            }
        }
    }
}

pub(super) fn system_prompt(
    context: &str,
    task: Option<&TaskPromptContext>,
    connections: &[Connection],
    imported_files: &[ImportedFile],
    extraction_batches: &[ledger_types::ExtractionBatchSummary],
    transforms: &[ledger_types::TransformRecord],
    diff_runs: &[ledger_types::DiffRecord],
    locale: Locale,
) -> String {
    let mut text = context.to_string();
    match locale {
        Locale::Chinese => {
            push_task_prompt(&mut text, task, locale);
            text.push_str("\n\n## 可用数据连接\n");
            if connections.is_empty() {
                text.push_str("（未配置；需要外部数据时可提示用户先在会话设置中添加只读连接）\n");
            } else {
                for connection in connections {
                    text.push_str(&format!(
                        "- {} | {} | {}\n",
                        connection.connection_id,
                        connection.label,
                        connection.kind.label()
                    ));
                }
            }
            text.push_str("\n## 本地已提交数据\n");
            let any = !imported_files.is_empty()
                || !extraction_batches.is_empty()
                || !transforms.is_empty()
                || !diff_runs.is_empty();
            if !any {
                text.push_str("（无；先用 connection_discover / connection_extract / http_fetch 建立数据集，然后用 dataset_transform 做变换）\n");
            } else {
                for file in imported_files {
                    text.push_str(&format!(
                        "- 导入文件 {} | importedFileId {} | sha256 {} | 格式 {}\n",
                        file.filename, file.imported_file_id, file.content_hash, file.format
                    ));
                }
                for batch in extraction_batches {
                    text.push_str(&format!(
                        "- 抽取批次 {} | 连接 {} | 资源 {} | {} 行 | {}\n",
                        batch.extraction_id,
                        batch.connection_id,
                        batch.resource,
                        batch.row_count,
                        extraction_status_label(batch.status)
                    ));
                }
                for transform in transforms {
                    let row_count = transform.row_count.unwrap_or(0);
                    text.push_str(&format!(
                        "- 变换 {}（{}）| {} 行 | {} | 语义 {}\n",
                        transform.transform_id,
                        transform.kind.as_str(),
                        row_count,
                        transform_status_label(transform.status),
                        transform.semantic_hash.as_deref().unwrap_or("-")
                    ));
                }
                for diff in diff_runs {
                    text.push_str(&format!(
                        "- 对比 {} | {} | 发起于 {}\n",
                        diff.diff_id,
                        diff_status_label(diff.status),
                        diff.started_at
                    ));
                }
            }
            text.push_str(
                "\n## 可用工具\n\
                 - project_read / project_write：按 Generated 逻辑相对路径读写 UTF-8 文本及当前版本；不读写项目根目录物理文件，不接受 objects 物理路径。\n\
                 - connection_preview：对外部连接执行只读 SQL 探针，产物 CSV 写入会话目录；不产生 TransformRecord，数据行不会进入对话。\n\
                 - connection_discover：读取连接的 catalog，事务化替换 .ledger/ledger.db 中的连接资源快照。\n\
                 - connection_call：在 MCP 连接上调用一个 action。\n\
                 - connection_extract：对已发现的 catalog 抽取批次，产生 ExtractionRecord + watermark + Parquet。\n\
                 - dataset_transform：对本地已提交数据（抽取批次 / 之前的变换结果 / 导入文件 ImportedFile）执行 DuckDB SQL，产生 TransformRecord（kind=adhoc）与内容寻址 parquet 结果；结果中的 dataset 是 TransformResult DatasetRef，可直接作为后续 dataset_transform 的 inputs[].table 或 DAG 输入。\n\
                 - dataset_diff：对比两个导入文件或数据集，结果写入 .ledger/parquet 并出现在界面的“对比结果”中；用户要求比较两个文件时优先用它。\n\
                 - http_fetch：HTTP/HTTPS 任意方法请求，响应写入项目目录。\n\
                 - compute_run：在项目目录容器内执行命令；项目目录可写、.ledger 只读，默认无网络。\n\
                 - skill_create：仅在用户明确要求创建技能时使用；global 表示全局技能，project 表示项目技能。\n\
                 - script_write：登记最大 1 MiB 的不可变 Python 源代码并返回 scriptHash；生成 Python DAG 时必须先调用它，再把 task_finalize 的 TransformSpec PythonScript.scriptHash 设为返回值，相同源码会复用同一哈希。\n\
                 - task_update_description：在用户确认任务意图发生变化后，无审批更新完整 Markdown 描述；不会修改 DAG。\n\
                 - task_finalize：仅在用户确认探索期 dry-run 预览后调用，把定稿的回写定义冻结为任务的 deliverable DAG。\n\
                 - model_infer 不在会话内可用，需要时提示用户从显式入口发起。\n\
                 \n按输入类型选择工具：project_read 仅接受 Generated 逻辑相对路径；只有 project_write 返回的 artifactPath 是该类路径。其他工具结果的 computePath 位于受保护的 .ledger 存储，只能作为 compute_run 的本地输入，禁止传给 project_read。dataset_transform 返回的 dataset 可直接续用，不需要读取 CSV。用户消息中的 importedFile:<importedFileId>@<sha256> 是 ImportedFile 引用，必须使用 dataset_transform，并在 DatasetRef 中原样传入 kind=importedFile、importedFileId 和 sha256；不得用 project_read 读取。对外部数据用 connection_preview 探针或 connection_discover / connection_extract 抽取。\n\
                 工具结果只返回路径、行数与列信息，数据行不会进入对话；不要为查看数据行而读取产物或重复等价查询。清洗、标准化或格式化列时，依据已有 schema、项目规则与用户给定规则直接执行一次确定性的最终 SQL；规则不明确时先询问用户。成功后根据行数与列信息汇报结果并结束，不要尝试读取 CSV 数据行。",
            );
        }
        Locale::English => {
            push_task_prompt(&mut text, task, locale);
            text.push_str("\n\n## Available data connections\n");
            if connections.is_empty() {
                text.push_str("(none configured; when external data is needed, ask the user to add a read-only connection in session settings)\n");
            } else {
                for connection in connections {
                    text.push_str(&format!(
                        "- {} | {} | {}\n",
                        connection.connection_id,
                        connection.label,
                        connection.kind.label()
                    ));
                }
            }
            text.push_str("\n## Available local data\n");
            let any = !imported_files.is_empty()
                || !extraction_batches.is_empty()
                || !transforms.is_empty()
                || !diff_runs.is_empty();
            if !any {
                text.push_str("(none yet; use connection_discover / connection_extract / http_fetch to create datasets, then dataset.transform to derive new ones)\n");
            } else {
                for file in imported_files {
                    text.push_str(&format!(
                        "- Imported file {} | importedFileId {} | sha256 {} | format {}\n",
                        file.filename, file.imported_file_id, file.content_hash, file.format
                    ));
                }
                for batch in extraction_batches {
                    text.push_str(&format!(
                        "- Extraction {} | connection {} | resource {} | {} rows | {}\n",
                        batch.extraction_id,
                        batch.connection_id,
                        batch.resource,
                        batch.row_count,
                        extraction_status_label(batch.status)
                    ));
                }
                for transform in transforms {
                    let row_count = transform.row_count.unwrap_or(0);
                    text.push_str(&format!(
                        "- Transform {} ({}) | {} rows | {} | semantic {}\n",
                        transform.transform_id,
                        transform.kind.as_str(),
                        row_count,
                        transform_status_label(transform.status),
                        transform.semantic_hash.as_deref().unwrap_or("-")
                    ));
                }
                for diff in diff_runs {
                    text.push_str(&format!(
                        "- Diff {} | {} | started {}\n",
                        diff.diff_id,
                        diff_status_label(diff.status),
                        diff.started_at
                    ));
                }
            }
            text.push_str(
                "\n## Available tools\n\
                 - project_read / project_write: read/write UTF-8 Generated current content by logical relative path; never read/write project-root physical files or accept objects/ physical paths.\n\
                 - connection_preview: read-only SQL probe against an external connection; result written as CSV artifact, no TransformRecord produced, no data rows returned.\n\
                 - connection_discover: read a connection's catalog and atomically replace its resource snapshot in .ledger/ledger.db.\n\
                 - connection_call: invoke an action on an MCP connection.\n\
                 - connection_extract: extract a batch from a discovered catalog; produces ExtractionRecord + watermark + Parquet.\n\
                 - dataset_transform: DuckDB SQL over locally-committed data (extraction batches / prior transform results / ImportedFile datasets); produces an ad-hoc TransformRecord plus its parquet result. Its dataset field is a TransformResult DatasetRef that can be passed directly as a later dataset_transform inputs[].table or DAG input.\n\
                 - dataset_diff: compare two imported files or datasets; results under .ledger/parquet, shown in the UI Diff results view.\n\
                 - http_fetch: arbitrary HTTP/HTTPS request, response written to project files.\n\
                 - compute_run: run commands inside the project container; project dir writable, .ledger read-only, no networking by default.\n\
                 - skill_create: use only when the user explicitly asks to create a skill.\n\
                 - script_write: register up to 1 MiB of immutable Python source and return its scriptHash; before finalizing a Python DAG, call script_write and set task_finalize TransformSpec PythonScript.scriptHash to the returned value. Identical source reuses the same hash.\n\
                 - task_update_description: update the complete Markdown description without an approval card after confirmed task-intent changes; never changes the DAG.\n\
                 - task_finalize: use only after the user confirms the exploring-phase dry-run preview; freeze the accepted write-back plan as the deliverable DAG.\n\
                 - model_infer is not available inside the conversation.\n\
                 \nSelect tools by input type: project_read accepts only Generated logical relative paths, and only project_write returns that kind of artifactPath. A computePath in any other tool result is protected .ledger storage usable only as local compute_run input; never pass it to project_read. The dataset returned by dataset_transform is directly reusable without reading CSV. An importedFile:<importedFileId>@<sha256> reference in the user message is an ImportedFile input: use dataset_transform with kind=importedFile and the exact importedFileId and sha256 in DatasetRef; never use project_read for it. Probe external data with connection_preview or extract with connection_discover / connection_extract.\n\
                 Tool results return only paths, row counts and column metadata—data rows never enter the conversation. Never read artifacts or repeat equivalent queries to inspect invisible rows. For cleaning, normalization or formatting, use the available schema, project rules and user-supplied rules to run one deterministic final SQL statement; ask the user first when the rule is ambiguous. After success, report the row and column metadata and finish without trying to read CSV data rows.",
            );
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompt_excludes_unregistered_task_create() {
        for locale in [Locale::Chinese, Locale::English] {
            let prompt = system_prompt("", None, &[], &[], &[], &[], &[], locale);
            assert!(!prompt.contains("task_create"));
            assert!(prompt.contains("task_update_description"));
            assert!(prompt.contains("task_finalize"));
            assert!(!prompt.contains("catalog.json"));
            assert!(prompt.contains("ledger.db"));
        }
    }

    #[test]
    fn system_prompt_teaches_content_addressed_python_script_flow() {
        for locale in [Locale::Chinese, Locale::English] {
            let prompt = system_prompt("", None, &[], &[], &[], &[], &[], locale);
            assert!(prompt.contains("script_write"));
            assert!(prompt.contains("PythonScript.scriptHash"));
            assert!(!prompt.contains("workspace files"));
            assert!(!prompt.contains("项目文件"));
        }
    }

    #[test]
    fn system_prompt_scopes_project_file_tools_to_generated_content() {
        for locale in [Locale::Chinese, Locale::English] {
            let prompt = system_prompt("", None, &[], &[], &[], &[], &[], locale);
            assert!(prompt.contains("Generated"));
            assert!(prompt.contains("objects"));
            assert!(!prompt.contains("读写项目目录内 UTF-8 文本"));
            assert!(!prompt.contains("read/write UTF-8 text inside the project directory"));
        }
    }

    #[test]
    fn system_prompt_routes_imported_file_references_to_dataset_transform() {
        let imported = ImportedFile {
            imported_file_id: String::from("billing-accounts"),
            filename: String::from("billing_accounts.csv"),
            content_hash: String::from("abc123"),
            size_bytes: 512,
            format: String::from("csv"),
            imported_at: String::from("2026-12-10T00:00:00Z"),
        };
        for locale in [Locale::Chinese, Locale::English] {
            let prompt = system_prompt(
                "",
                None,
                &[],
                std::slice::from_ref(&imported),
                &[],
                &[],
                &[],
                locale,
            );
            assert!(prompt.contains("billing_accounts.csv"));
            assert!(prompt.contains("billing-accounts"));
            assert!(prompt.contains("abc123"));
            assert!(prompt.contains("importedFile:<importedFileId>@<sha256>"));
            assert!(prompt.contains("kind=importedFile"));
            assert!(!prompt.contains("先用 project_read"));
            assert!(!prompt.contains("Start with project_read"));
        }
    }

    #[test]
    fn system_prompt_prevents_artifact_reads_and_invisible_result_loops() {
        for locale in [Locale::Chinese, Locale::English] {
            let prompt = system_prompt("", None, &[], &[], &[], &[], &[], locale);
            assert!(prompt.contains("computePath"));
            assert!(prompt.contains("project_read"));
            assert!(prompt.contains("dataset"));
            match locale {
                Locale::Chinese => {
                    assert!(prompt.contains("禁止传给 project_read"));
                    assert!(prompt.contains("不要为查看数据行而读取产物或重复等价查询"));
                    assert!(prompt.contains("格式化列时"));
                    assert!(prompt.contains("确定性的最终 SQL"));
                }
                Locale::English => {
                    assert!(prompt.contains("never pass it to project_read"));
                    assert!(prompt.contains("Never read artifacts or repeat equivalent queries"));
                    assert!(prompt.contains("For cleaning, normalization or formatting"));
                    assert!(prompt.contains("deterministic final SQL"));
                }
            }
        }
    }
}
