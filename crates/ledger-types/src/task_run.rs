//! Task-run lifecycle vocabulary and transitions shared by persistence and IPC.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Whether a run is still exploring a DAG or executing its finalized deliverable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskRunPhase {
    Exploring,
    Deliverable,
}

impl TaskRunPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exploring => "exploring",
            Self::Deliverable => "deliverable",
        }
    }

    pub fn from_stored(value: &str) -> Result<Self, String> {
        match value {
            "exploring" => Ok(Self::Exploring),
            "deliverable" => Ok(Self::Deliverable),
            _ => Err(format!("unknown task-run phase `{value}`")),
        }
    }
}

impl fmt::Display for TaskRunPhase {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Closed lifecycle vocabulary persisted in `task_run.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskRunStatus {
    DryRunning,
    Ready,
    Running,
    AwaitingConfirmation,
    Completed,
    Failed,
    Cancelled,
}

impl TaskRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DryRunning => "dry_running",
            Self::Ready => "ready",
            Self::Running => "running",
            Self::AwaitingConfirmation => "awaiting_confirmation",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_stored(value: &str) -> Result<Self, String> {
        match value {
            "dry_running" => Ok(Self::DryRunning),
            "ready" => Ok(Self::Ready),
            "running" => Ok(Self::Running),
            "awaiting_confirmation" => Ok(Self::AwaitingConfirmation),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(format!("unknown task-run status `{value}`")),
        }
    }

    pub fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

impl fmt::Display for TaskRunStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Lifecycle state of one independently measured and written DAG sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliverableStatus {
    AwaitingConfirmation,
    Approved,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl DeliverableStatus {
    pub fn from_stored(value: &str) -> Result<Self, String> {
        match value {
            "awaiting_confirmation" => Ok(Self::AwaitingConfirmation),
            "approved" => Ok(Self::Approved),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(format!("unknown deliverable status `{value}`")),
        }
    }
}

/// The sink fields that participate in the run-level transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliverableState {
    pub status: DeliverableStatus,
    pub written_rows: Option<i64>,
}

/// Result of folding all sink states into the run's next state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskRunSettlement {
    pub status: TaskRunStatus,
    pub written_rows: Option<i64>,
}

/// Settles a deliverable run from an executor failure and its independent sinks.
///
/// An executor failure wins because no sink could be measured. Otherwise any
/// failed sink fails the run, all completed sinks complete it, one running sink
/// keeps it running, and an entirely cancelled run is cancelled. Approved and
/// awaiting sinks keep the run at its confirmation gate.
pub fn settle_task_run(failure: bool, sinks: &[DeliverableState]) -> TaskRunSettlement {
    let status = if failure
        || sinks
            .iter()
            .any(|sink| sink.status == DeliverableStatus::Failed)
    {
        TaskRunStatus::Failed
    } else if sinks
        .iter()
        .all(|sink| sink.status == DeliverableStatus::Completed)
    {
        TaskRunStatus::Completed
    } else if sinks
        .iter()
        .any(|sink| sink.status == DeliverableStatus::Running)
    {
        TaskRunStatus::Running
    } else if sinks
        .iter()
        .all(|sink| sink.status == DeliverableStatus::Cancelled)
    {
        TaskRunStatus::Cancelled
    } else {
        TaskRunStatus::AwaitingConfirmation
    };
    let written_rows = (status == TaskRunStatus::Completed)
        .then(|| sinks.iter().filter_map(|sink| sink.written_rows).sum());
    TaskRunSettlement {
        status,
        written_rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(status: DeliverableStatus, written_rows: Option<i64>) -> DeliverableState {
        DeliverableState {
            status,
            written_rows,
        }
    }

    #[test]
    fn unknown_persisted_values_are_rejected() {
        assert!(TaskRunPhase::from_stored("future-phase").is_err());
        assert!(TaskRunStatus::from_stored("future-status").is_err());
        assert!(DeliverableStatus::from_stored("future-status").is_err());
    }

    #[test]
    fn run_settlement_preserves_failure_precedence_and_written_rows() {
        let sinks = [
            sink(DeliverableStatus::Completed, Some(7)),
            sink(DeliverableStatus::Failed, None),
        ];
        assert_eq!(settle_task_run(false, &sinks).status, TaskRunStatus::Failed);
        assert_eq!(
            settle_task_run(true, &[sink(DeliverableStatus::Completed, Some(7))]).status,
            TaskRunStatus::Failed
        );

        let completed = settle_task_run(
            false,
            &[
                sink(DeliverableStatus::Completed, Some(7)),
                sink(DeliverableStatus::Completed, Some(35)),
            ],
        );
        assert_eq!(completed.status, TaskRunStatus::Completed);
        assert_eq!(completed.written_rows, Some(42));
        assert!(completed.status.is_finished());
    }

    #[test]
    fn incomplete_sinks_keep_their_distinct_run_states() {
        assert_eq!(
            settle_task_run(
                false,
                &[
                    sink(DeliverableStatus::Completed, Some(7)),
                    sink(DeliverableStatus::Running, None),
                ],
            )
            .status,
            TaskRunStatus::Running
        );
        assert_eq!(
            settle_task_run(false, &[sink(DeliverableStatus::Cancelled, None)]).status,
            TaskRunStatus::Cancelled
        );
        assert_eq!(
            settle_task_run(false, &[sink(DeliverableStatus::Approved, None)]).status,
            TaskRunStatus::AwaitingConfirmation
        );
    }
}
