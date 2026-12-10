use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ledger_error_codes::ErrorCode;
use ledger_types::{
    DatasetRef, ResourceLimits, TaskGraph, TransformInput, TransformNodeConfig, TransformSpec,
    TransformStatus,
};
use serde_json::json;

use crate::error::{workspace_error, WorkspaceError};
use crate::transform::{register_transform, RegisterTransform};
use crate::transform_runner::{TransformKind, TransformRunRequest, TransformRunner};
use ledger_parquet_catalog as catalog;

use super::runtime::NodeRuntime;

fn load_python_script(project_dir: &Path, script_hash: &str) -> Result<String, WorkspaceError> {
    let project = project_dir.to_path_buf();
    let hash = script_hash.to_string();
    let path = ledger_db::run_sync(&project, {
        let project = project.clone();
        let hash = hash.clone();
        move |pool| {
            Box::pin(async move {
                let store = ledger_db::ContentStore::new(&project, pool).await?;
                store.script_path(&hash).await
            })
        }
    })
    .map_err(|error| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!("resolve python script `{script_hash}`: {error}"),
        )
    })?;
    let bytes = std::fs::read(&path).map_err(|error| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!("read python script `{script_hash}`: {error}"),
        )
    })?;
    let actual_hash = ledger_types::sha256_hex(&bytes);
    if actual_hash != script_hash {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!("python script `{script_hash}` hash mismatch: found `{actual_hash}`"),
        ));
    }
    String::from_utf8(bytes).map_err(|error| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!("python script `{script_hash}` is not UTF-8: {error}"),
        )
    })
}

fn resolve_transform_inputs(
    project_dir: &Path,
    graph: &TaskGraph,
    config: &TransformNodeConfig,
    registry: &HashMap<String, NodeRuntime>,
) -> Result<Vec<(TransformInput, PathBuf)>, WorkspaceError> {
    let incoming: Vec<&str> = graph
        .edges
        .iter()
        .filter(|edge| edge.to_node == config.id)
        .map(|edge| edge.from_node.as_str())
        .collect();
    let mut resolved = Vec::with_capacity(incoming.len().max(config.inputs.len()));
    for (index, from_node) in incoming.iter().enumerate() {
        let runtime = registry.get(*from_node).ok_or_else(|| {
            workspace_error(
                ErrorCode::Internal,
                format!("upstream node `{from_node}` not yet executed"),
            )
        })?;
        resolved.push((
            TransformInput {
                table: runtime.dataset.clone(),
                alias: config
                    .inputs
                    .get(index)
                    .and_then(|input| input.alias.clone()),
            },
            runtime.output_path.clone(),
        ));
    }
    for input in config.inputs.iter().skip(incoming.len()) {
        let path = catalog::resolve_dataset_ref(project_dir, &input.table).map_err(|error| {
            workspace_error(
                ErrorCode::Internal,
                format!("resolve dataset path: {error}"),
            )
        })?;
        resolved.push((input.clone(), path));
    }
    Ok(resolved)
}

/// Read a parquet file's column names off its footer.
///
/// Used by Transform's AST column-reference check — the upstream parquet is
/// always an Extract batch or another Transform's output, and both carry an
/// Arrow schema we can trust. Returns `None` on any read error rather than
/// bubbling up: a missing schema means we can't do the column-drift check,
/// but the AST whitelist and the container sandbox still protect us.
fn upstream_column_names(path: &Path) -> Option<Vec<String>> {
    ledger_parquet_io::read_schema(path)
        .ok()
        .map(|cols| cols.into_iter().map(|c| c.name).collect())
}

/// Transform node execution — agent-generated SQL or Python.
///
/// Per R16-02 / ADR-033, agent code never runs in the trusted host process.
/// The executor:
/// 1. resolves the declared input and allocates a per-node work dir,
/// 2. translates host absolute-path literals in the agent code into container
///    paths (`/work/inputs/0.parquet`, `/work/output.parquet`) and writes the
///    translated code + a manifest into the work dir,
/// 3. hands the run to an injected [`TransformRunner`] (the Tauri layer runs
///    it in a sandboxed container),
/// 4. independently verifies the container's output parquet on the host — we
///    never trust the container's self-report alone.
pub(super) async fn execute_transform(
    project_dir: &Path,
    runner: &dyn TransformRunner,
    graph: &TaskGraph,
    config: &TransformNodeConfig,
    registry: &HashMap<String, NodeRuntime>,
    task_run_id: &str,
) -> Result<NodeRuntime, WorkspaceError> {
    let resolved_inputs = resolve_transform_inputs(project_dir, graph, config, registry)?;
    let input_ids = resolved_inputs
        .iter()
        .map(|(input, _)| match &input.table {
            DatasetRef::ImportedFile {
                imported_file_id, ..
            } => Some(imported_file_id.clone()),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    let input_paths: Vec<PathBuf> = resolved_inputs
        .iter()
        .map(|(_, path)| path.clone())
        .collect();
    let container_inputs: Vec<String> = input_paths
        .iter()
        .enumerate()
        .map(|(index, path)| crate::transform_runner::container_input_path(index, path))
        .collect();
    let started_at = crate::store::now();

    // Per-node work dir: mounted read-write at /work inside the container,
    // where the runner writes output.parquet + status.json. Namespaced by run
    // then node so concurrent runs never clobber each other.
    let work_dir = catalog::tmp_root(project_dir)
        .join("dag")
        .join(task_run_id)
        .join(&config.id);
    std::fs::create_dir_all(&work_dir).map_err(|e| {
        workspace_error(
            ErrorCode::Internal,
            format!("create work dir for transform {}: {e}", config.id),
        )
    })?;
    for container in &container_inputs {
        let relative = container
            .strip_prefix("/work/")
            .expect("container inputs live under /work");
        if let Some(parent) = Path::new(relative).parent() {
            std::fs::create_dir_all(work_dir.join(parent)).map_err(|error| {
                workspace_error(
                    ErrorCode::Internal,
                    format!("prepare input mount for transform {}: {error}", config.id),
                )
            })?;
        }
    }
    let output_path = work_dir.join("output.parquet");

    // Container paths the translated agent code is rewritten to reference.
    let container_output = "/work/output.parquet";

    // The agent embeds real host absolute-path literals: the resolved input
    // path, and the output at the historical convention
    // `tmp/dag/<run>/<node>.parquet` (the same relative path `dag.rs` records
    // in `NodeOutput.path`). Translate both into container paths before handing
    // the code to the runner; any reference to an *undeclared* path is left
    // untouched and fails inside the container (fail-closed). The host reads
    // back from `output_path` inside the per-node work dir, not from the
    // agent-embedded location. Output is replaced before input so an input path
    // that is a prefix of the output path cannot partially collide.
    let agent_output_path = catalog::tmp_root(project_dir)
        .join("dag")
        .join(task_run_id)
        .join(format!("{}.parquet", config.id));
    let output_host = agent_output_path.to_string_lossy().into_owned();
    let input_hosts: Vec<String> = input_paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let translate = |code: &str| -> String {
        let mut out = code.to_string();
        out = out.replace(&output_host, container_output);
        for (host, container) in input_hosts.iter().zip(&container_inputs) {
            out = out.replace(host, container);
        }
        out
    };

    let python_script = match &config.transform {
        TransformSpec::PythonScript { script_hash } => {
            Some(load_python_script(project_dir, script_hash)?)
        }
        TransformSpec::Sql { .. } => None,
    };

    let kind = match &config.transform {
        TransformSpec::Sql { query } => {
            // R16-06 + user 2026-12-02 decision: run two cheap AST checks
            // **before** any container work. These reject DML/DDL/multi-stmt
            // and catch column-name drift — things the container will happily
            // run but produce wrong or no output for.
            crate::sql_safety::ast_whitelist_check(query).map_err(|e| {
                workspace_error(
                    ErrorCode::InvalidRequest,
                    format!("transform {} AST whitelist violation: {e}", config.id),
                )
            })?;
            let upstream_cols: Vec<String> = input_paths
                .iter()
                .flat_map(|path| upstream_column_names(path).unwrap_or_default())
                .collect();
            if let Err(unknown) =
                crate::sql_safety::validate_columns_against_upstream(query, &upstream_cols)
            {
                let available: Vec<_> = upstream_cols.to_vec();
                return Err(workspace_error(
                    ErrorCode::InvalidRequest,
                    format!(
                        "transform {} references unknown columns {:?}; upstream schema has {:?}",
                        config.id, unknown, available
                    ),
                ));
            }

            let translated = translate(query);
            write_work_file(&config.id, &work_dir, "query.sql", &translated)?;
            let manifest = json!({
                "kind": "sql",
                "query_file": "/work/query.sql",
                "inputs": container_inputs,
                "output": container_output,
            });
            write_work_file(
                &config.id,
                &work_dir,
                "manifest.json",
                &manifest.to_string(),
            )?;
            TransformKind::Sql {
                query: query.clone(),
            }
        }
        TransformSpec::PythonScript { .. } => {
            let script = python_script
                .as_deref()
                .expect("Python variants have a loaded script");
            let translated = translate(script);
            write_work_file(&config.id, &work_dir, "script.py", &translated)?;
            let manifest = json!({
                "kind": "python",
                "script_file": "/work/script.py",
                "inputs": container_inputs,
                "input_ids": input_ids,
                "output": container_output,
            });
            write_work_file(
                &config.id,
                &work_dir,
                "manifest.json",
                &manifest.to_string(),
            )?;
            TransformKind::Python {
                script: script.to_string(),
            }
        }
    };

    let outcome = runner
        .run(TransformRunRequest {
            input_paths: input_paths.clone(),
            work_dir: work_dir.clone(),
            output_path: output_path.clone(),
            kind,
            limits: transform_resource_limits(),
        })
        .await?;

    if outcome.timed_out || outcome.exit_code != Some(0) {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform node {} failed: exit={:?} timed_out={} {}",
                config.id, outcome.exit_code, outcome.timed_out, outcome.stderr_tail
            ),
        ));
    }

    // Host-side independent verification (ADR-033 decision 6): a readable,
    // non-empty parquet. The container's status.json is necessary but not
    // sufficient — a compromised container could lie.
    verify_transform_output(&config.id, &output_path)?;

    // ADR-038: the product becomes a first-class dataset. Registration copies
    // the result and evidence into the ledger-owned transform directory,
    // computes the semantic identity, and — when review is required — derives
    // row ids and marks every row pending. A reviewable transform without
    // evidence is registered as failed (fail-closed).
    let implementation = match &config.transform {
        TransformSpec::Sql { query } => query.clone(),
        TransformSpec::PythonScript { .. } => {
            python_script.expect("Python variants have a loaded script")
        }
    };
    let evidence_path = work_dir.join("evidence.parquet");
    let attempt = register_transform(
        project_dir,
        RegisterTransform {
            node_id: &config.id,
            task_run_id,
            result_path: &output_path,
            evidence_path: evidence_path.is_file().then_some(evidence_path.as_path()),
            implementation: &implementation,
            inputs: resolved_inputs
                .into_iter()
                .map(|(input, _)| input)
                .collect(),
            requires_review: config.requires_review,
            reviewable_columns: config.reviewable_columns.clone(),
            retry_of: None,
            started_at: &started_at,
            finished_at: &crate::store::now(),
        },
    )?;
    let record = attempt.record;
    if record.status != TransformStatus::Succeeded {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            attempt.message.unwrap_or_else(|| {
                format!(
                    "transform node {} could not be registered as a dataset",
                    config.id
                )
            }),
        ));
    }
    let semantic_hash = record.semantic_hash.clone().ok_or_else(|| {
        workspace_error(
            ErrorCode::Internal,
            format!("transform node {} has no semantic hash", config.id),
        )
    })?;
    let dataset = DatasetRef::TransformResult {
        transform_id: record.transform_id.clone(),
        semantic_hash,
    };
    let result_path = catalog::resolve_transform_result(project_dir, &record.transform_id)?;
    Ok(NodeRuntime {
        dataset,
        output_path: result_path,
    })
}

/// Write a file into the transform work dir with a consistent error shape.
fn write_work_file(
    node_id: &str,
    work_dir: &Path,
    name: &str,
    contents: &str,
) -> Result<(), WorkspaceError> {
    std::fs::write(work_dir.join(name), contents).map_err(|e| {
        workspace_error(
            ErrorCode::Internal,
            format!("write {name} for transform {node_id}: {e}"),
        )
    })
}

/// Resource ceiling applied to every transform container. A runaway query or
/// script must not exhaust the host; 300s mirrors the previous python timeout.
fn transform_resource_limits() -> ResourceLimits {
    ResourceLimits {
        memory_bytes: 512 * 1024 * 1024,
        cpu_count: 2,
        time_limit_seconds: 300,
    }
}

/// Independently verify a transform output on the host: the file must exist,
/// be a readable parquet, and contain at least one row. Reads the parquet
/// footer via `ledger-parquet-io` so a truncated or corrupted file fails here
/// instead of poisoning the downstream node.
fn verify_transform_output(node_id: &str, output_path: &Path) -> Result<(), WorkspaceError> {
    let metadata = std::fs::metadata(output_path).map_err(|e| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform node {node_id} produced no output at {}: {e}",
                output_path.display()
            ),
        )
    })?;
    if metadata.len() == 0 {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform node {node_id} wrote an empty output at {}",
                output_path.display()
            ),
        ));
    }
    let rows = ledger_parquet_io::num_rows(output_path).map_err(|e| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform node {node_id} output is not a readable parquet at {}: {e}",
                output_path.display()
            ),
        )
    })?;
    if rows == 0 {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform node {node_id} produced zero rows at {}",
                output_path.display()
            ),
        ));
    }
    // `num_rows` parses the parquet footer, so reaching here means the file is
    // a well-formed, non-empty parquet. Schema read-back / persistence to
    // NodeRuntime is a follow-up — `read_schema` enforces a column-name
    // normalization that DuckDB-written parquets do not yet satisfy, so it is
    // deliberately not part of the v1 gate.
    Ok(())
}
