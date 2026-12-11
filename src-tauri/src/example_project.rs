//! Generates a starter project from a bundled example.
//!
//! Examples live in `examples/` at the repository root and are embedded into
//! the binary at compile time, so a packaged app can scaffold a project without
//! any external resource lookup.

use std::fs;
use std::path::{Path, PathBuf};

use ledger_types::{
    ConnectorSource, DatasetRef, GraphEdge, GraphNode, ImportedFile, OutputPort, TaskGraph,
    TransformInput, TransformNodeConfig, TransformSpec,
};
use ledger_workspace::store;

use crate::error::{AppError, CommandResult};

/// The example ids the UI can request.
pub const EXAMPLE_IDS: &[&str] = &["example01"];

/// Returns the requested example directory, or the next unused numeric suffix
/// when a previous click already created it.
pub fn next_available_target(requested: &Path) -> CommandResult<PathBuf> {
    if !requested.exists() {
        return Ok(requested.to_path_buf());
    }
    let name = requested
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| {
            AppError::invalid_input("example target must have a valid directory name")
        })?;
    let current = example_number(name).ok_or_else(|| {
        AppError::invalid_input(format!(
            "example target `{name}` must end with a numeric suffix"
        ))
    })?;
    let parent = requested
        .parent()
        .ok_or_else(|| AppError::invalid_input("example target must have a parent directory"))?;
    let mut index = current;
    loop {
        index = index
            .checked_add(1)
            .ok_or_else(|| AppError::invalid_input("example directory sequence is exhausted"))?;
        let candidate = parent.join(format!("example{index:02}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
}

/// Example projects are created explicitly and are not restored as the active
/// project on the next application launch.
pub fn is_example_project_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|value| value.to_str())
        .and_then(example_number)
        .is_some()
}

fn example_number(name: &str) -> Option<u32> {
    let suffix = name.strip_prefix("example")?;
    if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    suffix.parse().ok()
}

/// Writes every file of `example` into `target_dir`.
///
/// The target directory must already exist and be empty (or the caller must
/// accept overwriting individual files).
pub fn scaffold(example: &str, target_dir: &Path) -> CommandResult<()> {
    match example {
        "example01" => scaffold_example01(target_dir),
        other => Err(AppError::invalid_input(format!(
            "unknown example `{other}`; expected one of {EXAMPLE_IDS:?}"
        ))),
    }
}

fn scaffold_example01(target_dir: &Path) -> CommandResult<()> {
    fs::create_dir_all(target_dir).map_err(|error| error.to_string())?;
    write(target_dir.join(".gitignore"), ".ledger/\n")?;
    seed_example01_task(target_dir)?;
    Ok(())
}

fn imported_extract(id: &str, file: &ImportedFile) -> (GraphNode, DatasetRef) {
    let dataset = DatasetRef::ImportedFile {
        imported_file_id: file.imported_file_id.clone(),
        sha256: file.content_hash.clone(),
    };
    (
        GraphNode::Extract(ledger_types::ExtractNodeConfig {
            id: id.to_string(),
            connector: ConnectorSource::ImportedFile {
                imported_file_id: file.imported_file_id.clone(),
                sha256: file.content_hash.clone(),
            },
            output: OutputPort {
                name: id.to_string(),
                dataset_ref: Some(dataset.clone()),
            },
        }),
        dataset,
    )
}

fn example01_graph(files: &[ImportedFile], script_id: &str) -> TaskGraph {
    let file = |filename: &str| {
        files
            .iter()
            .find(|file| file.filename == filename)
            .unwrap_or_else(|| panic!("missing bundled import `{filename}`"))
    };
    let sources = [
        imported_extract("billing_accounts", file("billing_accounts.csv")),
        imported_extract("booking_accounts", file("booking_accounts.csv")),
        imported_extract("email_aliases", file("email_aliases.xlsx")),
        imported_extract("device_fingerprints", file("device_fingerprints.xlsx")),
    ];
    let inputs = sources
        .iter()
        .map(|(node, dataset)| TransformInput {
            table: dataset.clone(),
            alias: Some(node.node_id().to_string()),
        })
        .collect();
    let edges = sources
        .iter()
        .map(|(node, _)| GraphEdge {
            from_node: node.node_id().to_string(),
            to_node: String::from("resolve_accounts"),
        })
        .collect();
    let mut nodes: Vec<GraphNode> = sources.into_iter().map(|(node, _)| node).collect();
    nodes.push(GraphNode::Transform(TransformNodeConfig {
        id: String::from("resolve_accounts"),
        inputs,
        transform: TransformSpec::Script {
            script_id: script_id.to_string(),
        },
        requires_review: true,
        reviewable_columns: vec![String::from("classification")],
        output: OutputPort {
            name: String::from("resolved_accounts"),
            dataset_ref: None,
        },
    }));
    let graph = TaskGraph { nodes, edges };
    graph.validate().expect("embedded example DAG is valid");
    graph
}

fn seed_example01_task(target_dir: &Path) -> CommandResult<()> {
    let task_id = store::new_id();
    let created_at = store::now();
    let project_dir = target_dir.to_path_buf();
    ledger_db::run_sync(&project_dir.clone(), move |pool| {
        Box::pin(async move {
            let content = ledger_db::ContentStore::new(&project_dir, pool.clone()).await?;
            let files = vec![
                content.put_imported(
                    "example01-billing-accounts",
                    "billing_accounts.csv",
                    "csv",
                    include_bytes!("../../examples/example01/imports/billing_accounts.csv"),
                ).await?,
                content.put_imported(
                    "example01-booking-accounts",
                    "booking_accounts.csv",
                    "csv",
                    include_bytes!("../../examples/example01/imports/booking_accounts.csv"),
                ).await?,
                content.put_imported(
                    "example01-email-aliases",
                    "email_aliases.xlsx",
                    "xlsx",
                    include_bytes!("../../examples/example01/imports/email_aliases.xlsx"),
                ).await?,
                content.put_imported(
                    "example01-device-fingerprints",
                    "device_fingerprints.xlsx",
                    "xlsx",
                    include_bytes!("../../examples/example01/imports/device_fingerprints.xlsx"),
                ).await?,
            ];
            let script = content.put_transform_script(
                "example01-resolve-accounts",
                "Resolve accounts",
                ledger_types::ScriptLanguage::Python,
                include_str!("../../examples/example01/scripts/resolve_accounts.py"),
                "example01",
            ).await?;
            let graph = serde_json::to_value(example01_graph(&files, &script.script_id))?;
            ledger_db::insert_task(
                &pool,
                &ledger_db::TaskRow {
                    task_id,
                    name: String::from("Resolve duplicate accounts"),
                    command: String::from("python3 resolve_accounts.py"),
                    network: String::from("disabled"),
                    origin_run_id: String::new(),
                    provenance: Some(serde_json::json!({ "example": "example01" })),
                    description: String::from("# Objective\n\nResolve duplicate accounts from the example source files.\n\n# Acceptance criteria\n\n- Produce the reconciled account dataset and supporting evidence."),
                    description_revision: 0,
                    dag: Some(graph),
                    dag_description_revision: Some(0),
                    status: String::from("deliverable"),
                    pinned: false,
                    created_at,
                },
            )
            .await
        })
    })
    .map_err(|error| AppError::invalid_input(format!("seed example task: {error}")))?;
    Ok(())
}

fn write(path: std::path::PathBuf, contents: &str) -> CommandResult<()> {
    fs::write(&path, contents).map_err(|error| {
        AppError::invalid_input(format!("failed to write {}: {error}", path.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify_file(path: &Path, sha256: &str) {
        assert_eq!(store::hash_file(path).expect("hash file"), sha256);
    }

    #[test]
    fn example_targets_advance_without_reusing_existing_directories() {
        let directory = tempfile::tempdir().expect("temp dir");
        let first = directory.path().join("example01");
        assert_eq!(next_available_target(&first).expect("first target"), first);

        fs::create_dir(&first).expect("create first example");
        let second = directory.path().join("example02");
        assert_eq!(
            next_available_target(&first).expect("second target"),
            second
        );

        fs::create_dir(&second).expect("create second example");
        assert_eq!(
            next_available_target(&first).expect("third target"),
            directory.path().join("example03")
        );
    }

    #[test]
    fn only_numbered_example_directories_are_excluded_from_startup_restore() {
        assert!(is_example_project_path(Path::new("/Users/test/example01")));
        assert!(is_example_project_path(Path::new("/Users/test/example42")));
        assert!(!is_example_project_path(Path::new("/Users/test/example")));
        assert!(!is_example_project_path(Path::new(
            "/Users/test/example-notes"
        )));
        assert!(!is_example_project_path(Path::new("/Users/test/accounts")));
    }

    #[test]
    fn example01_scaffold_seeds_a_complete_loadable_task() {
        let directory = tempfile::tempdir().expect("temp dir");
        scaffold("example01", directory.path()).expect("scaffold");
        let project_dir = directory.path().to_path_buf();
        let (tasks, files) = ledger_db::run_sync(&project_dir.clone(), move |pool| {
            Box::pin(async move {
                let tasks = ledger_db::list_tasks(&pool).await?;
                let content = ledger_db::ContentStore::new(&project_dir, pool).await?;
                let files = content.list_imported().await?;
                Ok((tasks, files))
            })
        })
        .expect("load example records");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].status, "deliverable");
        let graph = ledger_workspace::dag::load_runnable(directory.path(), &tasks[0].task_id)
            .expect("load finalized")
            .expect("preseeded DAG");
        let expected_script_hash = store::sha256_hex(include_bytes!(
            "../../examples/example01/scripts/resolve_accounts.py"
        ));
        assert_eq!(graph, example01_graph(&files, "example01-resolve-accounts"));
        assert_eq!(graph.nodes.len(), 5);
        assert_eq!(graph.edges.len(), 4);
        let transform = graph.nodes.iter().find_map(|node| match node {
            GraphNode::Transform(config) => Some(config),
            _ => None,
        });
        let transform = transform.expect("transform node");
        assert_eq!(transform.inputs.len(), 4);
        assert!(transform.requires_review);
        assert_eq!(transform.reviewable_columns, ["classification"]);
        let TransformSpec::Script { script_id } = &transform.transform;
        assert_eq!(script_id, "example01-resolve-accounts");
        let script_hash = &expected_script_hash;
        verify_file(
            &directory
                .path()
                .join(".ledger/scripts")
                .join(format!("{script_hash}.py")),
            script_hash,
        );
        assert!(directory.path().join(".ledger/ledger.db").is_file());
        assert!(directory.path().join(".ledger/generated/objects").is_dir());
        assert!(directory.path().join(".ledger/generated/tmp").is_dir());
        for node in &graph.nodes {
            if let GraphNode::Extract(config) = node {
                let ConnectorSource::ImportedFile {
                    imported_file_id,
                    sha256,
                } = &config.connector
                else {
                    panic!("all example sources are imported files")
                };
                let file = files
                    .iter()
                    .find(|file| &file.imported_file_id == imported_file_id)
                    .expect("import metadata");
                verify_file(
                    &directory
                        .path()
                        .join(".ledger/imports")
                        .join(sha256)
                        .join(&file.filename),
                    sha256,
                );
            }
        }
        assert!(!directory.path().join("original").exists());
        assert!(!directory.path().join("scripts").exists());
    }
}
