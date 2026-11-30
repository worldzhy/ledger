//! Repeatable tasks frozen from successful runs (ADR-029: ledger.db).

use std::path::Path;

use ledger_types::{NetworkPolicy, RepeatableTask, RunRecord, TaskAnalysisSpec};

use crate::analysis;
use crate::error::{data_error, DataError, ErrorCode};
use crate::store;

/// Adds a task, rejecting exact duplicate commands with the same network policy.
pub fn add(project_dir: &Path, task: RepeatableTask) -> Result<Vec<RepeatableTask>, DataError> {
    let existing = list(project_dir)?;
    let duplicate = existing
        .iter()
        .any(|t| t.command == task.command && t.network == task.network);
    if duplicate {
        return Err(DataError::InvalidRequest(String::from(
            "the same command and network policy are already saved",
        )));
    }

    let row = repeatable_to_row(&task)?;
    ledger_db::run_sync(project_dir, move |pool| {
        let row = row.clone();
        Box::pin(async move {
            ledger_db::insert_task(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, e.to_string()))?;

    list(project_dir)
}

pub fn remove(project_dir: &Path, id: &str) -> Result<Vec<RepeatableTask>, DataError> {
    let id_owned = id.to_string();
    let deleted = ledger_db::run_sync(project_dir, move |pool| {
        let id = id_owned.clone();
        Box::pin(async move {
            ledger_db::delete_task(&pool, &id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, e.to_string()))?;

    if !deleted {
        return Err(DataError::InvalidRequest(format!("task `{id}` not found")));
    }
    list(project_dir)
}

/// Lists all repeatable tasks.
pub fn list(project_dir: &Path) -> Result<Vec<RepeatableTask>, DataError> {
    let rows = ledger_db::run_sync(project_dir, |pool| {
        Box::pin(async move {
            ledger_db::list_tasks(&pool)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, e.to_string()))?;

    rows.iter().map(row_to_repeatable).collect()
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

// --- row <-> domain conversion ---

fn repeatable_to_row(task: &RepeatableTask) -> Result<ledger_db::TaskRow, DataError> {
    let network = match task.network {
        NetworkPolicy::Enabled => "enabled".to_string(),
        NetworkPolicy::Disabled => "disabled".to_string(),
    };
    let analysis_spec = task
        .analysis
        .as_ref()
        .map(|spec| serde_json::to_value(spec))
        .transpose()
        .map_err(|e| data_error(ErrorCode::Internal, format!("serialize analysis spec: {e}")))?;
    Ok(ledger_db::TaskRow {
        task_id: task.id.clone(),
        name: task.name.clone(),
        command: task.command.clone(),
        network,
        origin_run_id: task.origin_run_id.clone(),
        analysis_spec,
        status: "exploring".to_string(),
        created_at: task.created_at.clone(),
    })
}

fn row_to_repeatable(row: &ledger_db::TaskRow) -> Result<RepeatableTask, DataError> {
    let network = match row.network.as_str() {
        "enabled" => NetworkPolicy::Enabled,
        "disabled" => NetworkPolicy::Disabled,
        other => {
            return Err(data_error(
                ErrorCode::Internal,
                format!("unknown network policy `{other}` in task row"),
            ))
        }
    };
    let analysis = row
        .analysis_spec
        .as_ref()
        .map(|v| {
            serde_json::from_value::<TaskAnalysisSpec>(v.clone())
                .map_err(|e| data_error(ErrorCode::Internal, format!("deserialize analysis spec: {e}")))
        })
        .transpose()?;
    Ok(RepeatableTask {
        id: row.task_id.clone(),
        name: row.name.clone(),
        command: row.command.clone(),
        network,
        origin_run_id: row.origin_run_id.clone(),
        created_at: row.created_at.clone(),
        analysis,
    })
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

        assert!(list(root).expect("empty").is_empty());
        add(root, task("python3 report.py")).expect("add");
        assert_eq!(list(root).expect("load").len(), 1);
        assert!(add(root, task("python3 report.py")).is_err());

        let id = list(root).expect("load")[0].id.clone();
        assert_eq!(remove(root, &id).expect("remove").len(), 0);
        assert!(remove(root, &id).is_err());
    }
}
