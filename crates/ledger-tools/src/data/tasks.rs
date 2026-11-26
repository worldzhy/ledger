//! Repeatable tasks frozen from successful runs.

use std::path::{Path, PathBuf};

use ledger_core::RepeatableTask;
use serde::{Deserialize, Serialize};

use crate::error::ToolError;
use crate::store;

pub const TASKS_FILE: &str = "tasks.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TasksFile {
    pub version: u32,
    pub tasks: Vec<RepeatableTask>,
}

impl Default for TasksFile {
    fn default() -> Self {
        Self {
            version: 1,
            tasks: Vec::new(),
        }
    }
}

pub fn path(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join(TASKS_FILE)
}

pub fn load(workspace: &Path) -> Result<TasksFile, ToolError> {
    store::read_json(&path(workspace))
}

pub fn save(workspace: &Path, file: &TasksFile) -> Result<(), ToolError> {
    store::write_json(&path(workspace), file)
}

/// Adds a task, rejecting exact duplicate commands with the same network policy.
pub fn add(workspace: &Path, task: RepeatableTask) -> Result<Vec<RepeatableTask>, ToolError> {
    let mut file = load(workspace)?;
    let duplicate = file
        .tasks
        .iter()
        .any(|existing| existing.command == task.command && existing.network == task.network);
    if duplicate {
        return Err(ToolError::InvalidRequest(String::from(
            "the same command and network policy are already saved",
        )));
    }
    file.tasks.push(task);
    save(workspace, &file)?;
    Ok(file.tasks)
}

pub fn remove(workspace: &Path, id: &str) -> Result<Vec<RepeatableTask>, ToolError> {
    let mut file = load(workspace)?;
    let before = file.tasks.len();
    file.tasks.retain(|task| task.id != id);
    if file.tasks.len() == before {
        return Err(ToolError::InvalidRequest(format!("task `{id}` not found")));
    }
    save(workspace, &file)?;
    Ok(file.tasks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_core::NetworkPolicy;

    fn task(command: &str) -> RepeatableTask {
        RepeatableTask {
            id: store::new_id(),
            name: String::from("monthly"),
            command: String::from(command),
            network: NetworkPolicy::Disabled,
            origin_run_id: String::from("run-1"),
            created_at: store::now(),
            analysis: None,
        }
    }

    #[test]
    fn tasks_round_trip_and_reject_duplicates() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();

        assert!(load(root).expect("empty").tasks.is_empty());
        add(root, task("python3 report.py")).expect("add");
        assert_eq!(load(root).expect("load").tasks.len(), 1);
        assert!(add(root, task("python3 report.py")).is_err());

        let id = load(root).expect("load").tasks[0].id.clone();
        assert_eq!(remove(root, &id).expect("remove").len(), 0);
        assert!(remove(root, &id).is_err());
    }
}
