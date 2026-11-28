//! Repeatable tasks frozen from successful runs.

use std::path::{Path, PathBuf};

use ledger_types::{RepeatableTask, RunRecord, TaskAnalysisSpec};
use serde::{Deserialize, Serialize};

use crate::analysis;
use crate::error::DataError;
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

pub fn path(project_dir: &Path) -> PathBuf {
    store::ledger_dir(project_dir).join(TASKS_FILE)
}

pub fn load(project_dir: &Path) -> Result<TasksFile, DataError> {
    store::read_json(&path(project_dir))
}

pub fn save(project_dir: &Path, file: &TasksFile) -> Result<(), DataError> {
    store::write_json(&path(project_dir), file)
}

/// Adds a task, rejecting exact duplicate commands with the same network policy.
pub fn add(project_dir: &Path, task: RepeatableTask) -> Result<Vec<RepeatableTask>, DataError> {
    let mut file = load(project_dir)?;
    let duplicate = file
        .tasks
        .iter()
        .any(|existing| existing.command == task.command && existing.network == task.network);
    if duplicate {
        return Err(DataError::InvalidRequest(String::from(
            "the same command and network policy are already saved",
        )));
    }
    file.tasks.push(task);
    save(project_dir, &file)?;
    Ok(file.tasks)
}

pub fn remove(project_dir: &Path, id: &str) -> Result<Vec<RepeatableTask>, DataError> {
    let mut file = load(project_dir)?;
    let before = file.tasks.len();
    file.tasks.retain(|task| task.id != id);
    if file.tasks.len() == before {
        return Err(DataError::InvalidRequest(format!("task `{id}` not found")));
    }
    save(project_dir, &file)?;
    Ok(file.tasks)
}

/// Loads one recorded run and rejects runs that cannot be trusted as tasks.
///
/// Run ids are restricted to filename-safe characters so a model-provided id
/// can never escape the runs directory.
pub fn trusted_run(project_dir: &Path, run_id: &str) -> Result<RunRecord, DataError> {
    let valid = !run_id.is_empty()
        && run_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-');
    if !valid {
        return Err(DataError::InvalidRequest(format!(
            "invalid run id `{run_id}`"
        )));
    }
    let path = store::ledger_dir(project_dir)
        .join("runs")
        .join(run_id)
        .join("run.json");
    if !path.is_file() {
        return Err(DataError::InvalidRequest(format!(
            "run `{run_id}` not found"
        )));
    }
    let record: RunRecord = store::read_json_required(&path)?;
    if record.exit_code != Some(0) || record.timed_out {
        return Err(DataError::InvalidRequest(String::from(
            "only successful runs can be saved as a task",
        )));
    }
    if record
        .verification
        .as_ref()
        .is_some_and(|check| check.applicable && !check.passed)
    {
        return Err(DataError::InvalidRequest(String::from(
            "this run failed its checks and cannot be trusted",
        )));
    }
    Ok(record)
}

/// Freezes one trusted run into a repeatable task and registers its analysis
/// result when the task declares a reviewable flow.
///
/// Both the settings action and the agent tool go through here so the success
/// and verification rules stay in one place.
pub fn create_from_run(
    project_dir: &Path,
    run_id: &str,
    name: &str,
    analysis_spec: Option<TaskAnalysisSpec>,
) -> Result<(RepeatableTask, Vec<RepeatableTask>), DataError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(DataError::InvalidRequest(String::from(
            "task name must not be empty",
        )));
    }
    if let Some(spec) = &analysis_spec {
        analysis::validate_spec(project_dir, spec).map_err(DataError::InvalidRequest)?;
    }
    let record = trusted_run(project_dir, run_id)?;
    let task = RepeatableTask {
        id: store::new_id(),
        name: name.to_string(),
        command: record.command.clone(),
        network: record.network,
        origin_run_id: run_id.to_string(),
        created_at: store::now(),
        analysis: analysis_spec,
    };
    let tasks = add(project_dir, task.clone())?;
    if let Some(spec) = task.analysis.as_ref() {
        let params = analysis::params_from_spec(spec);
        let context = analysis::RunContext {
            id: &record.id,
            started_at: &record.started_at,
            finished_at: &record.finished_at,
            exit_code: record.exit_code,
            timed_out: record.timed_out,
            retry_of: None,
        };
        if let Err(error) = analysis::register_from_run(project_dir, &task, context, &params) {
            eprintln!(
                "analysis registration failed for run {}: {error}",
                record.id
            );
        }
    }
    Ok((task, tasks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::NetworkPolicy;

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
