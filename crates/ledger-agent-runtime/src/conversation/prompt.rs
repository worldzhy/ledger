use ledger_types::{Connection, Locale};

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

pub(super) fn system_prompt(
    context: &str,
    connections: &[Connection],
    extraction_batches: &[ledger_types::ExtractionBatchSummary],
    transforms: &[ledger_types::TransformRecord],
    diff_runs: &[ledger_types::DiffRecord],
    locale: Locale,
) -> String {
    let mut text = context.to_string();
    match locale {
        Locale::Chinese => {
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
            let any =
                !extraction_batches.is_empty() || !transforms.is_empty() || !diff_runs.is_empty();
            if !any {
                text.push_str("（无；先用 connection_discover / connection_extract / http_fetch 建立数据集，然后用 dataset_transform 做变换）\n");
            } else {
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
                 - project_read / project_write：读写项目目录内 UTF-8 文本，路径必须相对项目目录；不可访问 .ledger 与 .git。\n\
                 - connection_preview：对外部连接执行只读 SQL 探针，产物 CSV 写入会话目录；不产生 TransformRecord，数据行不会进入对话。\n\
                 - connection_discover：读取连接的 catalog，写入 .ledger/connections/<id>/catalog.json。\n\
                 - connection_call：在 MCP 连接上调用一个 action。\n\
                 - connection_extract：对已发现的 catalog 抽取批次，产生 ExtractionRecord + watermark + Parquet。\n\
                 - dataset_transform：对本地已提交数据（抽取批次 / 之前的变换结果 / 项目文件）执行 DuckDB SQL，产生 TransformRecord（kind=adhoc）与内容寻址 parquet 结果；结果可以作为后续 DAG 的输入。\n\
                 - dataset_diff：对比两个文件或数据集，结果写入 .ledger/parquet 并出现在界面的“对比结果”中；用户要求比较两个文件时优先用它。\n\
                 - http_fetch：HTTP/HTTPS 任意方法请求，响应写入项目目录。\n\
                 - compute_run：在项目目录容器内执行命令；项目目录可写、.ledger 只读，默认无网络。\n\
                 - skill_create：仅在用户明确要求创建技能时使用；global 表示全局技能，project 表示项目技能。\n\
                 - task_finalize：仅在用户确认探索期 dry-run 预览后调用，把定稿的回写定义冻结为任务的 deliverable DAG。\n\
                 - model_infer 不在会话内可用，需要时提示用户从显式入口发起。\n\
                 \n先用 project_read 查看现状；对外部数据用 connection_preview 探针或 connection_discover / connection_extract 抽取；对本地已提交数据用 dataset.transform 做 SQL 变换。\n\
                 工具结果只返回路径、行数与列信息，数据行不会进入对话；需要统计时让 SQL 或容器代码直接产出目标文件。",
            );
        }
        Locale::English => {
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
            let any =
                !extraction_batches.is_empty() || !transforms.is_empty() || !diff_runs.is_empty();
            if !any {
                text.push_str("(none yet; use connection_discover / connection_extract / http_fetch to create datasets, then dataset.transform to derive new ones)\n");
            } else {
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
                 - project_read / project_write: read/write UTF-8 text inside the project directory; paths must be relative; .ledger and .git are off-limits.\n\
                 - connection_preview: read-only SQL probe against an external connection; result written as CSV artifact, no TransformRecord produced, no data rows returned.\n\
                 - connection_discover: read a connection's catalog and write it to .ledger/connections/<id>/catalog.json.\n\
                 - connection_call: invoke an action on an MCP connection.\n\
                 - connection_extract: extract a batch from a discovered catalog; produces ExtractionRecord + watermark + Parquet.\n\
                 - dataset_transform: DuckDB SQL over locally-committed data (extraction batches / prior transform results / workspace files); produces an ad-hoc TransformRecord plus its parquet result; the result can be piped into downstream DAG nodes.\n\
                 - dataset_diff: compare two files or datasets; results under .ledger/parquet, shown in the UI Diff results view.\n\
                 - http_fetch: arbitrary HTTP/HTTPS request, response written to project files.\n\
                 - compute_run: run commands inside the project container; project dir writable, .ledger read-only, no networking by default.\n\
                 - skill_create: use only when the user explicitly asks to create a skill.\n\
                 - task_finalize: use only after the user confirms the exploring-phase dry-run preview; freeze the accepted write-back plan as the deliverable DAG.\n\
                 - model_infer is not available inside the conversation.\n\
                 \nStart with project_read to inspect state; probe external data with connection_preview or extract with connection_discover / connection_extract; derive new local data with dataset.transform.\n\
                 Tool results return only paths, row counts and column metadata—data rows never enter the conversation.",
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
            let prompt = system_prompt("", &[], &[], &[], &[], locale);
            assert!(!prompt.contains("task_create"));
            assert!(prompt.contains("task_finalize"));
        }
    }
}
