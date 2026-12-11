use super::*;
use crate::transform_runner::{
    TransformRunError, TransformRunOutcome, TransformRunRequest, TransformRunner,
};
use ledger_connector_client::UnavailableConnectorClient;
use ledger_types::{
    DatasetRef, ExecutionMode, GraphEdge, GraphNode, OutputPort, TaskGraph, TransformInput,
    TransformNodeConfig, TransformSpec,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Captures the work dir the executor handed to the runner so contract
/// tests can inspect the translated `query.sql`/`script.py` the executor
/// wrote; otherwise delegates to the same in-process execution as the mock.
struct CapturingRunner {
    last: Arc<Mutex<Option<PathBuf>>>,
}

#[::async_trait::async_trait]
impl TransformRunner for CapturingRunner {
    async fn run(
        &self,
        request: TransformRunRequest,
    ) -> Result<TransformRunOutcome, TransformRunError> {
        if let Ok(mut guard) = self.last.lock() {
            *guard = Some(request.work_dir.clone());
        }
        run_in_process_transform(&request)
    }
}

/// A runner used at the command/executor lock boundary: the caller must already
/// own the workspace lock, and the runner must be able to finish without
/// acquiring that lock again.
struct WorkspaceLockedRunner {
    workspace_lock: Arc<tokio::sync::Mutex<()>>,
}

#[::async_trait::async_trait]
impl TransformRunner for WorkspaceLockedRunner {
    async fn run(
        &self,
        request: TransformRunRequest,
    ) -> Result<TransformRunOutcome, TransformRunError> {
        assert!(
            self.workspace_lock.try_lock().is_err(),
            "the DAG command must own the workspace lock"
        );
        run_in_process_transform(&request)
    }
}

/// `python3` is an external runtime, so a machine without it would turn
/// these checks into environment failures rather than code failures.
fn python_available() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Imported CSV keeps its filename at the SQL boundary in both execution modes.
#[tokio::test]
async fn one_node_format_phone_us_produces_reusable_dataset_in_full_and_stepwise_modes() {
    for mode in [ExecutionMode::Full, ExecutionMode::Stepwise] {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        let run_id = match mode {
            ExecutionMode::Full => "run-csv-full",
            ExecutionMode::Stepwise => "run-csv-stepwise",
        };
        seed_task_run(project_dir, run_id).await;
        // DuckDB auto-detects the semicolon dialect; a local comma-only header
        // parser would reject these valid column references before execution.
        let contents = b"account_id;phone\nA1;(415) 555-2671\nA2;415.555.2672\n";
        std::fs::write(project_dir.join("input.csv"), contents).expect("seed CSV");
        let input_hash = sha256_hex(contents);
        let extract = imported_file_extract(project_dir, "extract-csv", "input.csv", &input_hash);
        let dataset = output_dataset(&extract);
        let graph = TaskGraph {
            nodes: vec![GraphNode::Transform(TransformNodeConfig {
                id: String::from("normalize-phone"),
                inputs: vec![TransformInput {
                    table: dataset,
                    alias: Some(String::from("accounts")),
                }],
                transform: sql_spec_named(
                    project_dir,
                    "format-phone-us",
                    String::from(
                        "COPY (SELECT account_id, regexp_replace(phone, '[^0-9]', '', 'g') AS phone FROM read_csv('/work/inputs/0/input.csv')) TO '/work/output.parquet' (FORMAT PARQUET)",
                    ),
                ),
                requires_review: false,
                reviewable_columns: Vec::new(),
                output: OutputPort {
                    name: String::from("normalized"),
                    dataset_ref: None,
                },
            })],
            edges: Vec::new(),
        };

        let mut resume = None;
        let state = loop {
            let state = execute_graph(
                &UnavailableConnectorClient::new(),
                project_dir,
                &MockTransformRunner,
                &graph,
                mode,
                run_id,
                resume,
            )
            .await
            .expect("CSV Extract -> SQL Transform executes");
            if state.paused_reason.is_none() {
                break state;
            }
            assert_eq!(mode, ExecutionMode::Stepwise);
            assert!(state.completed_nodes.len() <= 1);
            resume = Some(state);
        };
        assert_eq!(state.completed_nodes, vec![String::from("normalize-phone")]);
        let output = state
            .node_outputs
            .iter()
            .find(|output| output.node_id == "normalize-phone")
            .expect("transform output");
        let output_path = ledger_parquet_catalog::resolve_dataset_ref(project_dir, &output.dataset)
            .expect("resolve transform output");
        let (_, rows) = ledger_parquet_io::read_table(&output_path).expect("read transform output");
        assert_eq!(rows.len(), 2);
        let phones = rows
            .iter()
            .map(|row| match row.get(1) {
                Some(Some(ledger_types::ScalarValue::String(phone))) => phone.clone(),
                other => panic!("unexpected phone value: {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(phones, vec!["4155552671", "4155552672"]);
        let record = crate::transform::list(project_dir)
            .expect("list transforms")
            .into_iter()
            .find(|record| record.parent_run_id == run_id)
            .expect("declared transform record");
        assert_eq!(record.node_id, "normalize-phone");
        assert!(!record.task_id.is_empty());
        assert_eq!(record.inputs.len(), 1);
    }
}

/// A python transform node runs its script with the injected input/output
/// paths and its output becomes the node's dataset.
#[tokio::test]
async fn python_transform_completes_while_command_owns_workspace_lock() {
    if !python_available() {
        eprintln!("skipping: python3 is not on PATH");
        return;
    }
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-py-1").await;

    let input_path = project_dir.join("input.parquet");
    ledger_tabular_engine::sql::run_executor_sql(
        &format!(
            "COPY (SELECT 1 AS id) TO '{}' (FORMAT PARQUET)",
            input_path.display()
        ),
        &[input_path.as_path()],
        &input_path,
    )
    .expect("write input parquet");
    let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));

    // Copying the parquet through python needs no third-party library, so
    // the check exercises the subprocess contract without pip.
    let script = String::from(
        "import os, shutil\n\
         shutil.copyfile(os.environ[\"LEDGER_INPUT_PATH\"], os.environ[\"LEDGER_OUTPUT_PATH\"])\n",
    );
    let script_hash = register_script(project_dir, &script);
    let extract = imported_file_extract(project_dir, "extract-1", "input.parquet", &sha256);
    let dataset = output_dataset(&extract);
    let graph = TaskGraph {
        nodes: vec![
            extract,
            GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform-py"),
                inputs: vec![TransformInput {
                    table: dataset,
                    alias: None,
                }],
                transform: TransformSpec::Script {
                    script_id: script_hash,
                },
                requires_review: false,
                reviewable_columns: Vec::new(),
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            }),
        ],
        edges: vec![GraphEdge {
            from_node: String::from("extract-1"),
            to_node: String::from("transform-py"),
        }],
    };

    let client = UnavailableConnectorClient::new();
    let workspace_lock = Arc::new(tokio::sync::Mutex::new(()));
    let _workspace_guard = workspace_lock.lock().await;
    let runner = WorkspaceLockedRunner {
        workspace_lock: workspace_lock.clone(),
    };
    let state = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        execute_graph(
            &client,
            project_dir,
            &runner,
            &graph,
            ExecutionMode::Full,
            "run-py-1",
            None,
        ),
    )
    .await
    .expect("transform must not wait for the command's workspace lock")
    .expect("python transform runs");
    assert_eq!(
        state.completed_nodes,
        vec![String::from("extract-1"), String::from("transform-py")]
    );

    let output_path = ledger_parquet_catalog::tmp_root(project_dir)
        .join("dag")
        .join("run-py-1")
        .join("transform-py")
        .join("output.parquet");
    assert_eq!(
        std::fs::read(&output_path).expect("read python transform output"),
        std::fs::read(&input_path).expect("read input parquet"),
    );
}

/// A failing script must not report success — the node fails with the
/// script's stderr so the run is debuggable.
#[tokio::test]
async fn python_transform_failure_surfaces_stderr() {
    if !python_available() {
        eprintln!("skipping: python3 is not on PATH");
        return;
    }
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-py-2").await;

    let input_path = project_dir.join("input.parquet");
    ledger_tabular_engine::sql::run_executor_sql(
        &format!(
            "COPY (SELECT 1 AS id) TO '{}' (FORMAT PARQUET)",
            input_path.display()
        ),
        &[input_path.as_path()],
        &input_path,
    )
    .expect("write input parquet");
    let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));
    let script_hash = register_script(project_dir, "import sys; sys.exit(\"boom\")\n");
    let extract = imported_file_extract(project_dir, "extract-1", "input.parquet", &sha256);
    let dataset = output_dataset(&extract);

    let graph = TaskGraph {
        nodes: vec![
            extract,
            GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform-py"),
                inputs: vec![TransformInput {
                    table: dataset,
                    alias: None,
                }],
                transform: TransformSpec::Script {
                    script_id: script_hash,
                },
                requires_review: false,
                reviewable_columns: Vec::new(),
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            }),
        ],
        edges: vec![GraphEdge {
            from_node: String::from("extract-1"),
            to_node: String::from("transform-py"),
        }],
    };

    let client = UnavailableConnectorClient::new();
    let err = execute_graph(
        &client,
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-py-2",
        None,
    )
    .await
    .expect_err("a failing script fails the node");
    let message = err.to_string();
    assert!(
        message.contains("boom"),
        "stderr should ride the error message: {message}"
    );
}

/// Contract (ADR-033): the executor translates the agent-embedded host
/// absolute paths — the declared input and the historical output location —
/// into container paths before handing the code to the runner, and scopes
/// the manifest to exactly the declared input. Anything undeclared is left
/// untouched (covered by the next test) and would fail inside the container.
#[tokio::test]
async fn transform_translates_declared_paths_and_scopes_manifest() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-xlate-1").await;

    let input_path = project_dir.join("input.parquet");
    ledger_tabular_engine::sql::run_executor_sql(
        &format!(
            "COPY (SELECT 1 AS id) TO '{}' (FORMAT PARQUET)",
            input_path.display()
        ),
        &[input_path.as_path()],
        &input_path,
    )
    .expect("write input parquet");
    let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));

    // The historical output location the agent embeds in its COPY target.
    let agent_output = ledger_parquet_catalog::tmp_root(project_dir)
        .join("dag")
        .join("run-xlate-1")
        .join("transform-1.parquet");
    let output_host = agent_output.to_string_lossy().into_owned();

    let capture = Arc::new(Mutex::new(None));
    let runner = CapturingRunner {
        last: capture.clone(),
    };
    let extract = imported_file_extract(project_dir, "extract-1", "input.parquet", &sha256);
    let dataset = output_dataset(&extract);
    let declared_input = ledger_parquet_catalog::resolve_dataset_ref(project_dir, &dataset)
        .expect("resolve declared input");
    let input_host = declared_input.to_string_lossy().into_owned();
    let graph = TaskGraph {
        nodes: vec![
            extract,
            GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform-1"),
                inputs: vec![TransformInput {
                    table: dataset,
                    alias: None,
                }],
                transform: sql_spec(
                    project_dir,
                    format!(
                        "COPY (SELECT * FROM read_parquet('{}')) TO '{}' (FORMAT PARQUET)",
                        declared_input.display(),
                        agent_output.display()
                    ),
                ),
                requires_review: false,
                reviewable_columns: Vec::new(),
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            }),
        ],
        edges: vec![GraphEdge {
            from_node: String::from("extract-1"),
            to_node: String::from("transform-1"),
        }],
    };

    execute_graph(
        &UnavailableConnectorClient::new(),
        project_dir,
        &runner,
        &graph,
        ExecutionMode::Full,
        "run-xlate-1",
        None,
    )
    .await
    .expect("transform runs");

    let work_dir = capture
        .lock()
        .expect("capture")
        .clone()
        .expect("runner recorded a work dir");
    let query_sql = std::fs::read_to_string(work_dir.join("query.sql")).expect("query.sql written");
    assert!(
        query_sql.contains("/work/inputs/0.parquet"),
        "declared input must be translated to a container path: {query_sql}"
    );
    assert!(
        query_sql.contains("/work/output.parquet"),
        "declared output must be translated to a container path: {query_sql}"
    );
    assert!(
        !query_sql.contains(input_host.as_str()),
        "host input path must not survive translation: {query_sql}"
    );
    assert!(
        !query_sql.contains(output_host.as_str()),
        "agent output path must not survive translation: {query_sql}"
    );

    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(work_dir.join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(
        manifest["inputs"],
        serde_json::json!(["/work/inputs/0.parquet"]),
        "manifest must whitelist only the declared input"
    );
    assert_eq!(manifest["output"], "/work/output.parquet");
    assert_eq!(manifest["query_file"], "/work/query.sql");
}

#[tokio::test]
async fn multi_input_transform_binds_edges_and_completes_without_load() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-multi-input").await;
    let mut extracts = Vec::new();
    for (name, value) in [("first", 1), ("second", 2)] {
        let path = project_dir.join(format!("{name}.parquet"));
        ledger_tabular_engine::sql::run_executor_sql(
            &format!(
                "COPY (SELECT {value} AS id) TO '{}' (FORMAT PARQUET)",
                path.display()
            ),
            &[path.as_path()],
            &path,
        )
        .expect("write input parquet");
        let sha256 = sha256_hex(&std::fs::read(&path).expect("read input"));
        extracts.push(imported_file_extract(
            project_dir,
            &format!("extract-{name}"),
            &format!("{name}.parquet"),
            &sha256,
        ));
    }
    let datasets: Vec<DatasetRef> = extracts.iter().map(output_dataset).collect();
    let paths: Vec<PathBuf> = datasets
        .iter()
        .map(|dataset| {
            ledger_parquet_catalog::resolve_dataset_ref(project_dir, dataset).expect("input path")
        })
        .collect();

    struct FirstInputRunner {
        seen: Arc<Mutex<Option<TransformRunRequest>>>,
    }
    #[::async_trait::async_trait]
    impl TransformRunner for FirstInputRunner {
        async fn run(
            &self,
            request: TransformRunRequest,
        ) -> Result<TransformRunOutcome, TransformRunError> {
            std::fs::copy(&request.input_paths[0], &request.output_path)
                .map_err(|error| TransformRunError::new(error.to_string()))?;
            *self.seen.lock().expect("capture") = Some(request);
            Ok(TransformRunOutcome {
                exit_code: Some(0),
                timed_out: false,
                stderr_tail: String::new(),
            })
        }
    }
    let seen = Arc::new(Mutex::new(None));
    let runner = FirstInputRunner { seen: seen.clone() };
    let script_hash = register_script(project_dir, "runner is mocked");
    let mut nodes = extracts;
    nodes.push(GraphNode::Transform(TransformNodeConfig {
        id: String::from("transform-1"),
        inputs: vec![
            TransformInput {
                table: datasets[0].clone(),
                alias: Some(String::from("left")),
            },
            TransformInput {
                table: datasets[1].clone(),
                alias: Some(String::from("right")),
            },
        ],
        transform: TransformSpec::Script {
            script_id: script_hash,
        },
        requires_review: false,
        reviewable_columns: Vec::new(),
        output: OutputPort {
            name: String::from("output"),
            dataset_ref: None,
        },
    }));
    let graph = TaskGraph {
        nodes,
        edges: vec![
            GraphEdge {
                from_node: String::from("extract-first"),
                to_node: String::from("transform-1"),
            },
            GraphEdge {
                from_node: String::from("extract-second"),
                to_node: String::from("transform-1"),
            },
        ],
    };

    let preview = preview_graph(
        &UnavailableConnectorClient::new(),
        project_dir,
        &runner,
        &graph,
        "run-multi-input",
        None,
    )
    .await
    .expect("no-load preview executes all producers");
    assert!(preview.sinks.is_empty());
    assert_eq!(preview.state.completed_nodes.len(), 3);
    assert_eq!(preview.state.paused_reason, None);
    let request = seen.lock().expect("capture").clone().expect("runner ran");
    assert_eq!(request.input_paths, paths);
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(request.work_dir.join("manifest.json")).expect("manifest"),
    )
    .expect("manifest json");
    assert_eq!(
        manifest["inputs"],
        serde_json::json!(["/work/inputs/0.parquet", "/work/inputs/1.parquet"])
    );
    let input_ids: Vec<&str> = datasets
        .iter()
        .map(|dataset| match dataset {
            DatasetRef::ImportedFile {
                imported_file_id, ..
            } => imported_file_id.as_str(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(manifest["input_ids"], serde_json::json!(input_ids));
    let output = preview
        .state
        .node_outputs
        .iter()
        .find(|output| output.node_id == "transform-1")
        .expect("transform output");
    let DatasetRef::TransformResult { transform_id, .. } = &output.dataset else {
        panic!("transform product must be a TransformResult")
    };
    let record = crate::transform::load_blocking(project_dir, transform_id).expect("record");
    assert_eq!(
        record.inputs,
        graph
            .nodes
            .iter()
            .find_map(|node| match node {
                GraphNode::Transform(config) => Some(config.inputs.clone()),
                _ => None,
            })
            .expect("declared inputs")
    );
}

#[tokio::test]
async fn python_script_drift_refuses_execution() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-script-drift").await;
    let input_path = project_dir.join("input.parquet");
    ledger_tabular_engine::sql::run_executor_sql(
        &format!(
            "COPY (SELECT 1 AS id) TO '{}' (FORMAT PARQUET)",
            input_path.display()
        ),
        &[input_path.as_path()],
        &input_path,
    )
    .expect("write input parquet");
    let input_hash = sha256_hex(&std::fs::read(&input_path).expect("read input"));
    let script_hash = register_script(project_dir, "original");
    let extract = imported_file_extract(project_dir, "extract-1", "input.parquet", &input_hash);
    let dataset = output_dataset(&extract);
    let graph = TaskGraph {
        nodes: vec![
            extract,
            GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform-1"),
                inputs: vec![TransformInput {
                    table: dataset,
                    alias: None,
                }],
                transform: TransformSpec::Script {
                    script_id: script_hash.clone(),
                },
                requires_review: false,
                reviewable_columns: Vec::new(),
                output: OutputPort {
                    name: String::from("output"),
                    dataset_ref: None,
                },
            }),
        ],
        edges: vec![GraphEdge {
            from_node: String::from("extract-1"),
            to_node: String::from("transform-1"),
        }],
    };
    std::fs::write(
        project_dir
            .join(".ledger/scripts")
            .join(format!("{script_hash}.py")),
        "changed",
    )
    .expect("modify script");
    let error = execute_graph(
        &UnavailableConnectorClient::new(),
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-script-drift",
        None,
    )
    .await
    .expect_err("modified script must not run");
    assert!(error.to_string().contains(&script_hash));
    assert!(error.to_string().contains("hash mismatch"));
}

#[tokio::test]
async fn missing_python_script_refuses_execution() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-script-missing").await;
    let script_hash = register_script(project_dir, "registered but deleted");
    std::fs::remove_file(
        project_dir
            .join(".ledger/scripts")
            .join(format!("{script_hash}.py")),
    )
    .expect("delete registered script content");
    let graph = TaskGraph {
        nodes: vec![GraphNode::Transform(TransformNodeConfig {
            id: String::from("transform-1"),
            inputs: Vec::new(),
            transform: TransformSpec::Script {
                script_id: script_hash.clone(),
            },
            requires_review: false,
            reviewable_columns: Vec::new(),
            output: OutputPort {
                name: String::from("output"),
                dataset_ref: None,
            },
        })],
        edges: Vec::new(),
    };

    let error = execute_graph(
        &UnavailableConnectorClient::new(),
        project_dir,
        &MockTransformRunner,
        &graph,
        ExecutionMode::Full,
        "run-script-missing",
        None,
    )
    .await
    .expect_err("missing script content must not run");
    assert!(error.to_string().contains(&script_hash));
    assert!(error.to_string().contains("cannot read"));
}

/// A reference to a path the agent did NOT declare must not be translated:
/// it stays in the translated code, is never mounted, and the run fails
/// closed. The declared input, by contrast, is translated away.
#[tokio::test]
async fn transform_leaves_undeclared_path_untouched_and_fails() {
    let dir = tempfile::tempdir().expect("temp dir");
    let project_dir = dir.path();
    seed_task_run(project_dir, "run-xlate-2").await;

    let input_path = project_dir.join("input.parquet");
    ledger_tabular_engine::sql::run_executor_sql(
        &format!(
            "COPY (SELECT 1 AS id) TO '{}' (FORMAT PARQUET)",
            input_path.display()
        ),
        &[input_path.as_path()],
        &input_path,
    )
    .expect("write input parquet");
    let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));

    let agent_output = ledger_parquet_catalog::tmp_root(project_dir)
        .join("dag")
        .join("run-xlate-2")
        .join("transform-1.parquet");
    // A path the agent references but never declared: never mounted, never
    // translated, and reading it fails.
    let undeclared = project_dir.join("undeclared.csv");
    let undeclared_host = undeclared.to_string_lossy().into_owned();

    let capture = Arc::new(Mutex::new(None));
    let runner = CapturingRunner {
        last: capture.clone(),
    };
    let extract = imported_file_extract(project_dir, "extract-1", "input.parquet", &sha256);
    let dataset = output_dataset(&extract);
    let declared_input = ledger_parquet_catalog::resolve_dataset_ref(project_dir, &dataset)
        .expect("resolve declared input");
    let input_host = declared_input.to_string_lossy().into_owned();
    let graph = TaskGraph {
        nodes: vec![
            extract,
            GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform-1"),
                inputs: vec![TransformInput {
                    table: dataset,
                    alias: None,
                }],
                transform: sql_spec(
                    project_dir,
                    format!(
                        "COPY (SELECT id FROM read_parquet('{}') \
                     UNION ALL SELECT id FROM read_csv('{}')) TO '{}' (FORMAT PARQUET)",
                        declared_input.display(),
                        undeclared.display(),
                        agent_output.display()
                    ),
                ),
                requires_review: false,
                reviewable_columns: Vec::new(),
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            }),
        ],
        edges: vec![GraphEdge {
            from_node: String::from("extract-1"),
            to_node: String::from("transform-1"),
        }],
    };

    let err = execute_graph(
        &UnavailableConnectorClient::new(),
        project_dir,
        &runner,
        &graph,
        ExecutionMode::Full,
        "run-xlate-2",
        None,
    )
    .await
    .expect_err("an undeclared path reference must fail the node");
    let message = err.to_string();
    assert!(
        message.contains(undeclared_host.as_str()),
        "the undeclared path must reach execution untranslated: {message}"
    );

    let work_dir = capture
        .lock()
        .expect("capture")
        .clone()
        .expect("runner recorded a work dir even on failure");
    let query_sql = std::fs::read_to_string(work_dir.join("query.sql")).expect("query.sql written");
    assert!(
        query_sql.contains(undeclared_host.as_str()),
        "undeclared path must NOT be translated away: {query_sql}"
    );
    assert!(
        !query_sql.contains(input_host.as_str()),
        "declared input must still be translated: {query_sql}"
    );
}
