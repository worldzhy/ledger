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
    pub dag_json: Option<String>,
    pub dag_hash: Option<String>,
    pub status: String,
}

fn push_task_prompt(text: &mut String, task: Option<&TaskPromptContext>, locale: Locale) {
    let Some(task) = task else {
        return;
    };
    let confirmed = task.dag_description_revision == Some(task.description_revision);
    let dag_json = task.dag_json.as_deref().unwrap_or("null");
    let dag_hash = task.dag_hash.as_deref().unwrap_or("null");
    match locale {
        Locale::Chinese => {
            text.push_str(&format!(
                "\n\n## 当前任务定义\n状态：{} | 描述修订：{} | DAG 确认修订：{} | 当前 DAG 哈希：{}\n",
                task.status,
                task.description_revision,
                task.dag_description_revision
                    .map(|revision| revision.to_string())
                    .unwrap_or_else(|| String::from("无")),
                dag_hash
            ));
            text.push_str("以下 Markdown 是任务意图的唯一真源：\n\n");
            text.push_str(&task.description);
            text.push_str("\n\n当前候选 DAG JSON（null 表示尚未创建）：\n");
            text.push_str(dag_json);
            text.push_str(
                "\n\n当用户确认了目标、范围、约束、验收标准或未决问题的变化时，调用 task_update_description，传入合并后的完整 Markdown 和当前 expectedDescriptionRevision。保留仍然有效的内容；不要逐轮追加摘要，不记录临时讨论、执行过程或运行日志，相同文本不要重复保存。描述更新不会修改 DAG，但任何实际文本变化都会使既有 DAG 确认失效。工具结果会返回最新修订，后续调用必须使用它。",
            );
            text.push_str(
                "\n\n### 任务内协作契约\n持续把上述同一份候选 DAG 作为目标产物。收到任务后先与用户共同设计达到目标的 Extract → Transform →（需要交付时）Load 链路，重点对齐 Transform 节点内的转换脚本；规则不明确时先询问用户。根据每轮用户反馈调用 task_update_dag 完整替换 nodes 和 edges，不要只描述补丁，也不要用模型直接完成数据转换。首次写图传 expectedDagHash=null；之后必须传提示或工具结果中的最新 DAG 哈希和描述修订，相同图不要重复写入。不需要逐次转换审批。\n只有用户明确确认当前候选图后，才调用 task_finalize，并传当前 expectedDescriptionRevision 与 expectedDagHash；finalize 只确认已保存的图，不接收新图。",
            );
            text.push_str(
                "\n任务会话禁止调用 compute_run；不得用容器命令绕过候选 DAG。importedFile 输入写成 Extract.connector：kind=importedFile，并原样填写 importedFileId、sha256；output.datasetRef 为 null 或同一 DatasetRef。Transform 优先按入边顺序消费上游，再消费直接声明的 inputs，不预绑尚未产生的上游输出。\nSQL 和 Python Transform 都必须先调用 script_write 登记不可变源码，再把 TransformSpec.Script.scriptId 设为返回的 scriptId。SQL 源码必须是单条 COPY (只读 SELECT) TO '/work/output.parquet' (FORMAT PARQUET)。Parquet 输入使用 read_parquet('/work/inputs/<index>.parquet')；CSV 输入保留原文件名，使用 read_csv('/work/inputs/<index>/<原文件名>')；不得把 CSV 当作 Parquet。其他格式若 SQL runner 无读取支持则使用 Python，不臆造路径。Python 脚本通过 LEDGER_INPUT_PATHS 和 LEDGER_OUTPUT_PATH 获取输入输出路径，不得假设项目依赖或网络可用。",
            );
            if !confirmed {
                text.push_str("\n当前 DAG 尚未按这份描述确认，不能开始新的运行。\n");
            }
        }
        Locale::English => {
            text.push_str(&format!(
                "\n\n## Current task definition\nStatus: {} | description revision: {} | DAG confirmation revision: {} | current DAG hash: {}\n",
                task.status,
                task.description_revision,
                task.dag_description_revision
                    .map(|revision| revision.to_string())
                    .unwrap_or_else(|| String::from("none")),
                dag_hash
            ));
            text.push_str("This Markdown is the single source of truth for task intent:\n\n");
            text.push_str(&task.description);
            text.push_str("\n\nCurrent candidate DAG JSON (null means none exists yet):\n");
            text.push_str(dag_json);
            text.push_str(
                "\n\nWhen the user confirms a change to goals, scope, constraints, acceptance criteria, or open questions, call task_update_description with the complete merged Markdown and the current expectedDescriptionRevision. Preserve facts that remain valid; do not append per-turn summaries, temporary discussion, execution process, or run logs, and do not save unchanged text. Updating the description never changes the DAG, but any actual text change invalidates its existing confirmation. Use the latest revision returned by the tool for subsequent calls.",
            );
            text.push_str(
                "\n\n### Task collaboration contract\nContinuously treat the single candidate DAG above as the target artifact. First design the Extract -> Transform -> Load path (Load only when delivery is needed) with the user, focusing on the transformation scripts inside Transform nodes; ask when rules are ambiguous. After each user feedback, call task_update_dag with the complete nodes and edges rather than describing a patch or performing the data conversion in the model. Use expectedDagHash=null for the first write, then use the latest DAG hash and description revision from this prompt or tool results; do not rewrite an unchanged graph. No per-transform approval is required.\nCall task_finalize only after the user explicitly confirms the current candidate graph, passing its current expectedDescriptionRevision and expectedDagHash. Finalize confirms the saved graph and does not accept a replacement graph.",
            );
            text.push_str(
                "\ncompute_run is forbidden in task sessions; never bypass the candidate DAG with container commands. Represent an importedFile input as Extract.connector with kind=importedFile and the exact importedFileId and sha256; output.datasetRef is null or that same DatasetRef. A Transform consumes incoming edges in order, then directly declared inputs; do not pre-bind outputs that upstream nodes have not produced.\nFor both SQL and Python Transforms, call script_write first and set TransformSpec.Script.scriptId to the returned scriptId. SQL source is exactly one COPY (read-only SELECT) TO '/work/output.parquet' (FORMAT PARQUET) statement. Read Parquet input with read_parquet('/work/inputs/<index>.parquet'). CSV keeps its original filename and uses read_csv('/work/inputs/<index>/<original filename>'); never read CSV as Parquet. If the SQL runner cannot read another format, use Python rather than inventing a path. Python scripts read LEDGER_INPUT_PATHS and LEDGER_OUTPUT_PATH and must not assume project dependencies or network access.",
            );
            if !confirmed {
                text.push_str("\nThe current DAG is not confirmed for this description; new runs cannot start yet.\n");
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
                if task.is_some() {
                    text.push_str(
                        "（无；在候选 DAG 中用 Extract 节点声明输入，不要执行临时转换）\n",
                    );
                } else {
                    text.push_str("（无；先用 connection_discover / connection_extract / http_fetch 建立数据集。转换请在任务会话中通过候选 DAG 完成）\n");
                }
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
                        "declared",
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
                 - dataset_schema：只读查看一个 ImportedFile、抽取批次或变换结果的列名和逻辑类型；不返回数据行、不生成文件或 TransformRecord，任务会话也可使用。结构未知时先调用它，禁止用 dataset_diff 或 project_read 猜结构。\n\
                 - dataset_diff：仅用于用户要求比较两个导入文件或数据集时，结果写入 .ledger/parquet 并出现在界面的“对比结果”中；不得用于查看单个数据集结构。\n\
                 - http_fetch：HTTP/HTTPS 任意方法请求，响应写入项目目录。\n\
                 - compute_run（仅非任务会话）：在项目目录容器内执行命令；项目目录可写、.ledger 只读，默认无网络。\n\
                 - skill_create：仅在用户明确要求创建技能时使用；global 表示全局技能，project 表示项目技能。\n\
                 - script_write：以有意义的 lowercase kebab-case name、language（sql/python）和 source 写入最大 1 MiB 的不可变脚本定义，返回 scriptId 与 scriptHash，不执行且无需审批。SQL 和 Python Transform 都把返回的 scriptId 写入 TransformSpec.Script.scriptId，再用 task_update_dag 保存候选图。\n\
                 - task_update_description：在用户确认任务意图发生变化后，无审批更新完整 Markdown 描述；不会修改 DAG。\n\
                 - task_update_dag：在任务会话中无审批保存完整候选 DAG；携带当前描述修订和 DAG 哈希，返回新哈希。\n\
                 - task_finalize：仅在用户明确确认当前候选 DAG 后调用，确认已保存的图并把任务从 exploring 迁移为 deliverable；不接收新图。\n\
                 - model_infer 不在会话内可用，需要时提示用户从显式入口发起。\n\
                 \n按输入类型选择工具：project_read 仅接受 Generated 逻辑相对路径；只有 project_write 返回的 artifactPath 是该类路径。其他工具结果的 computePath 是容器内 /workspace/.ledger/... 绝对路径，只能原样作为 compute_run 的本地输入，禁止传给 project_read。DAG 转换结果中的 dataset 是可复用的 DatasetRef，不需要读取 CSV。",
            );
            if task.is_some() {
                text.push_str("用户消息中的 importedFile:<importedFileId>@<sha256> 是 ImportedFile 引用，必须在候选 DAG 的 Extract.connector 中原样传入 kind=importedFile、importedFileId 和 sha256；列结构未知时先用 dataset_schema 查看，不得用 project_read 或 dataset_diff 猜结构。对外部数据用 connection_preview 探针或 connection_discover / connection_extract 抽取。\n");
                text.push_str("工具结果只返回路径、行数与列信息，数据行不会进入对话；不要为查看数据行而读取产物或重复等价查询。清洗、标准化或格式化列时，若尚无列结构先调用 dataset_schema，再用 script_write 保存确定性的 SQL 或 Python 脚本，把 scriptId 绑定到候选 Transform 节点并与用户对齐；规则不明确时先询问用户。不要绕过候选 DAG 直接执行转换。\n");
            } else {
                text.push_str("用户消息中的 importedFile:<importedFileId>@<sha256> 是 ImportedFile 引用，在 DatasetRef 中原样传入 kind=importedFile、importedFileId 和 sha256；列结构未知时先调用 dataset_schema，不得用 project_read 或 dataset_diff 查看结构。对外部数据用 connection_preview 探针或 connection_discover / connection_extract 抽取。\n");
                text.push_str("工具结果只返回路径、行数与列信息，数据行不会进入对话；不要为查看数据行而读取产物或重复等价查询。所有转换都必须在任务会话中完成。清洗、标准化或格式化列时，若尚无列结构先调用 dataset_schema，再根据列结构、项目规则与用户给定规则选择 SQL 或 Python，调用 script_write 写入一次确定性的最终脚本，name 必须表达转换含义（例如 format-phone-us），不得使用 adhoc。当前非任务会话不能执行转换；需要执行时请用户在任务会话中继续，用 task_update_dag 把返回的 scriptId 和确定 inputs 绑定到候选 DAG，展示完整源码与输入，经用户明确确认后冻结 DAG 并创建 TaskRun。成功后根据行数与列信息汇报结果并结束，不要尝试读取 CSV 数据行。");
            }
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
                if task.is_some() {
                    text.push_str("(none yet; declare inputs as Extract nodes in the candidate DAG instead of running ad-hoc transforms)\n");
                } else {
                    text.push_str("(none yet; use connection_discover / connection_extract / http_fetch to create datasets. Perform transforms through a candidate DAG in a task session)\n");
                }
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
                        "declared",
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
                 - dataset_schema: read-only column names and logical types for an ImportedFile, extraction batch or transform result. Returns no rows and creates no file or TransformRecord; available in task sessions too. Use it when structure is unknown, never dataset_diff or project_read.\n\
                 - dataset_diff: only compare two imported files or datasets when the user requests a comparison; results under .ledger/parquet, shown in the UI Diff results view. Never use it to inspect one dataset's structure.\n\
                 - http_fetch: arbitrary HTTP/HTTPS request, response written to project files.\n\
                 - compute_run (non-task sessions only): run commands inside the project container; project dir writable, .ledger read-only, no networking by default.\n\
                 - skill_create: use only when the user explicitly asks to create a skill.\n\
                 - script_write: write up to 1 MiB of immutable SQL or Python with a meaningful lowercase kebab-case name, language and source; return scriptId and scriptHash without execution or approval. For both SQL and Python Transforms, set TransformSpec.Script.scriptId to the returned scriptId and save the candidate with task_update_dag.\n\
                 - task_update_description: update the complete Markdown description without an approval card after confirmed task-intent changes; never changes the DAG.\n\
                 - task_update_dag: save the complete candidate DAG in a task session without an approval card, using the current description revision and DAG hash; returns the new hash.\n\
                 - task_finalize: only after the user explicitly confirms the current candidate DAG, confirm the saved graph and move the task from exploring to deliverable; accepts no replacement graph.\n\
                 - model_infer is not available inside the conversation.\n\
                 \nSelect tools by input type: project_read accepts only Generated logical relative paths, and only project_write returns that kind of artifactPath. A computePath in any other tool result is an absolute /workspace/.ledger/... container path; use it exactly as returned and only as local compute_run input; never pass it to project_read. A dataset returned by DAG transformation is a reusable DatasetRef; never read CSV rows to reuse it.",
            );
            if task.is_some() {
                text.push_str("An importedFile:<importedFileId>@<sha256> reference in the user message is an ImportedFile input: put kind=importedFile and the exact importedFileId and sha256 in the candidate DAG's Extract.connector; call dataset_schema first when its columns are unknown. Never use project_read or dataset_diff to inspect structure. Probe external data with connection_preview or extract with connection_discover / connection_extract.\n");
                text.push_str("Tool results return only paths, row counts and column metadata—data rows never enter the conversation. Never read artifacts or repeat equivalent queries to inspect invisible rows. For cleaning, normalization or formatting, call dataset_schema first if the columns are unknown, then save deterministic SQL or Python with script_write, bind its scriptId to the candidate Transform node and align it with the user; ask first when the rule is ambiguous. Never bypass the candidate DAG to execute a transform directly.\n");
            } else {
                text.push_str("An importedFile:<importedFileId>@<sha256> reference in the user message is an ImportedFile input: preserve kind=importedFile and the exact importedFileId and sha256 in DatasetRef, and call dataset_schema first when its columns are unknown. Never use project_read or dataset_diff to inspect structure. Probe external data with connection_preview or extract with connection_discover / connection_extract.\n");
                text.push_str("Tool results return only paths, row counts and column metadata—data rows never enter the conversation. Never read artifacts or repeat equivalent queries to inspect invisible rows. Every transform must run in a task session. For cleaning, normalization or formatting, call dataset_schema first if the columns are unknown, then choose SQL or Python from the schema, project rules and user-supplied rules and call script_write once with deterministic final source and a meaningful name such as format-phone-us; never use adhoc. This non-task session cannot execute the transform. Ask the user to continue in a task session, bind the returned scriptId and concrete inputs with task_update_dag, show the complete source and inputs, freeze the DAG only after explicit user confirmation, and create a TaskRun. After success, report row and column metadata and finish without reading CSV rows.");
            }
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
    fn system_prompt_teaches_immutable_script_dag_flow() {
        for locale in [Locale::Chinese, Locale::English] {
            let prompt = system_prompt("", None, &[], &[], &[], &[], &[], locale);
            assert!(prompt.contains("script_write"));
            assert!(prompt.contains("TransformSpec.Script.scriptId"));
            assert!(!prompt.contains("PythonScript.scriptHash"));
            assert!(!prompt.contains("dataset_transform"));
            assert!(!prompt.contains("dataset.transform"));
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
    fn system_prompt_routes_imported_file_references_to_schema_inspection() {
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
            assert!(prompt.contains("dataset_schema"));
            assert!(!prompt.contains("先用 project_read"));
            assert!(!prompt.contains("Start with project_read"));
        }
    }

    #[test]
    fn task_prompt_exposes_candidate_dag_and_replayable_script_contract() {
        let task = TaskPromptContext {
            description: String::from("Normalize phone numbers"),
            description_revision: 3,
            dag_description_revision: None,
            dag_json: Some(String::from("{\"nodes\":[],\"edges\":[]}")),
            dag_hash: Some(String::from("graph-hash-1")),
            status: String::from("exploring"),
        };
        for locale in [Locale::Chinese, Locale::English] {
            let prompt = system_prompt("", Some(&task), &[], &[], &[], &[], &[], locale);
            assert!(prompt.contains("graph-hash-1"));
            assert!(prompt.contains("{\"nodes\":[],\"edges\":[]}"));
            assert!(prompt.contains("task_update_dag"));
            assert!(prompt.contains("expectedDagHash=null"));
            assert!(prompt.contains("read_parquet('/work/inputs/<index>.parquet')"));
            assert!(prompt.contains("read_csv('/work/inputs/<index>"));
            assert!(prompt.contains("LEDGER_INPUT_PATHS"));
            assert!(prompt.contains("LEDGER_OUTPUT_PATH"));
            assert!(prompt.contains("TransformSpec.Script.scriptId"));
            assert!(!prompt.contains("PythonScript.scriptHash"));
            assert!(!prompt.contains("dry-run preview"));
            assert!(!prompt.contains("dry-run 预览"));
        }
    }

    #[test]
    fn task_prompt_routes_imported_files_only_through_the_candidate_dag() {
        let task = TaskPromptContext {
            description: String::from("Normalize phone numbers"),
            description_revision: 1,
            dag_description_revision: None,
            dag_json: None,
            dag_hash: None,
            status: String::from("exploring"),
        };
        for locale in [Locale::Chinese, Locale::English] {
            let prompt = system_prompt("", Some(&task), &[], &[], &[], &[], &[], locale);
            assert!(prompt.contains("Extract.connector"));
            assert!(prompt.contains("dataset_schema"));
            match locale {
                Locale::Chinese => {
                    assert!(prompt.contains("任务会话禁止调用 compute_run"));
                    assert!(prompt.contains("不要绕过候选 DAG 直接执行转换"));
                }
                Locale::English => {
                    assert!(prompt.contains("compute_run is forbidden"));
                    assert!(prompt.contains("Never bypass the candidate DAG"));
                }
            }
        }
    }

    #[test]
    fn system_prompt_prevents_artifact_reads_and_invisible_result_loops() {
        for locale in [Locale::Chinese, Locale::English] {
            let prompt = system_prompt("", None, &[], &[], &[], &[], &[], locale);
            assert!(prompt.contains("computePath"));
            assert!(prompt.contains("/workspace/.ledger/"));
            assert!(prompt.contains("project_read"));
            assert!(prompt.contains("dataset"));
            match locale {
                Locale::Chinese => {
                    assert!(prompt.contains("禁止传给 project_read"));
                    assert!(prompt.contains("不要为查看数据行而读取产物或重复等价查询"));
                    assert!(prompt.contains("格式化列时"));
                    assert!(prompt.contains("确定性的最终脚本"));
                    assert!(prompt.contains("所有转换都必须在任务会话中完成"));
                    assert!(prompt.contains("task_update_dag"));
                    assert!(prompt.contains("script_write"));
                }
                Locale::English => {
                    assert!(prompt.contains("never pass it to project_read"));
                    assert!(prompt.contains("Never read artifacts or repeat equivalent queries"));
                    assert!(prompt.contains("For cleaning, normalization or formatting"));
                    assert!(prompt.contains("deterministic final source"));
                    assert!(prompt.contains("Every transform must run in a task session"));
                    assert!(prompt.contains("task_update_dag"));
                    assert!(prompt.contains("script_write"));
                }
            }
        }
    }
}
