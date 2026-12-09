//! Generates a starter project from a bundled example.
//!
//! Examples live in `examples/` at the repository root and are embedded into
//! the binary at compile time, so a packaged app can scaffold a project without
//! any external resource lookup.

use std::fs;
use std::path::{Path, PathBuf};

use ledger_types::{
    ConnectorSource, DatasetRef, GraphEdge, GraphNode, OutputPort, TaskGraph, TransformInput,
    TransformNodeConfig, TransformSpec,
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
    fs::create_dir_all(target_dir.join("data")).map_err(|error| error.to_string())?;
    fs::create_dir_all(target_dir.join("scripts")).map_err(|error| error.to_string())?;
    fs::create_dir_all(target_dir.join(".ledger")).map_err(|error| error.to_string())?;

    write(
        target_dir.join("data/billing_accounts.csv"),
        include_str!("../../examples/example01/data/billing_accounts.csv"),
    )?;
    write(
        target_dir.join("data/booking_accounts.csv"),
        include_str!("../../examples/example01/data/booking_accounts.csv"),
    )?;
    write_bytes(
        target_dir.join("data/email_aliases.xlsx"),
        include_bytes!("../../examples/example01/data/email_aliases.xlsx"),
    )?;
    write_bytes(
        target_dir.join("data/device_fingerprints.xlsx"),
        include_bytes!("../../examples/example01/data/device_fingerprints.xlsx"),
    )?;
    write(
        target_dir.join("scripts/resolve_accounts.py"),
        include_str!("../../examples/example01/scripts/resolve_accounts.py"),
    )?;
    write(target_dir.join(".gitignore"), "outputs/\n")?;
    seed_example01_task(target_dir)?;
    Ok(())
}

fn local_file_extract(id: &str, path: &str, bytes: &[u8]) -> (GraphNode, DatasetRef) {
    let dataset = DatasetRef::ProjectFile {
        path: path.to_string(),
        sha256: store::sha256_hex(bytes),
    };
    (
        GraphNode::Extract(ledger_types::ExtractNodeConfig {
            id: id.to_string(),
            connector: ConnectorSource::ProjectFile {
                path: path.to_string(),
                sha256: store::sha256_hex(bytes),
            },
            output: OutputPort {
                name: id.to_string(),
                dataset_ref: Some(dataset.clone()),
            },
        }),
        dataset,
    )
}

fn example01_graph() -> TaskGraph {
    let sources = [
        local_file_extract(
            "billing_accounts",
            "data/billing_accounts.csv",
            include_bytes!("../../examples/example01/data/billing_accounts.csv"),
        ),
        local_file_extract(
            "booking_accounts",
            "data/booking_accounts.csv",
            include_bytes!("../../examples/example01/data/booking_accounts.csv"),
        ),
        local_file_extract(
            "email_aliases",
            "data/email_aliases.xlsx",
            include_bytes!("../../examples/example01/data/email_aliases.xlsx"),
        ),
        local_file_extract(
            "device_fingerprints",
            "data/device_fingerprints.xlsx",
            include_bytes!("../../examples/example01/data/device_fingerprints.xlsx"),
        ),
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
        transform: TransformSpec::PythonScriptFile {
            path: String::from("scripts/resolve_accounts.py"),
            sha256: store::sha256_hex(include_bytes!(
                "../../examples/example01/scripts/resolve_accounts.py"
            )),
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
    let graph = serde_json::to_value(example01_graph()).map_err(|error| error.to_string())?;
    let task_id = store::new_id();
    let created_at = store::now();
    ledger_db::run_sync(target_dir, move |pool| {
        Box::pin(async move {
            ledger_db::insert_task(
                &pool,
                &ledger_db::TaskRow {
                    task_id,
                    name: String::from("Resolve duplicate accounts"),
                    command: String::from("python3 scripts/resolve_accounts.py"),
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
            .map_err(|error| ledger_db::DbError::Other(error.to_string()))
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

fn write_bytes(path: std::path::PathBuf, contents: &[u8]) -> CommandResult<()> {
    fs::write(&path, contents).map_err(|error| {
        AppError::invalid_input(format!("failed to write {}: {error}", path.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify_file(project_dir: &Path, path: &str, sha256: &str) {
        let resolved = store::resolve_within(project_dir, path).expect("resolve file");
        assert_eq!(store::hash_file(&resolved).expect("hash file"), sha256);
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
        let tasks = ledger_db::run_sync(directory.path(), |pool| {
            Box::pin(async move {
                ledger_db::list_tasks(&pool)
                    .await
                    .map_err(|error| ledger_db::DbError::Other(error.to_string()))
            })
        })
        .expect("list tasks");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].status, "deliverable");
        let graph = ledger_workspace::dag::load_runnable(directory.path(), &tasks[0].task_id)
            .expect("load finalized")
            .expect("preseeded DAG");
        assert_eq!(graph, example01_graph());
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
        let TransformSpec::PythonScriptFile { path, sha256 } = &transform.transform else {
            panic!("example must reference its disk script")
        };
        verify_file(directory.path(), path, sha256);
        for node in &graph.nodes {
            if let GraphNode::Extract(config) = node {
                let ConnectorSource::ProjectFile { path, sha256 } = &config.connector else {
                    panic!("all example sources are workspace files")
                };
                verify_file(directory.path(), path, sha256);
            }
        }
    }
}
