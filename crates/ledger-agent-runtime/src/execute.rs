use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use ledger_types::{
    Artifact, EngineKind, MountSpec, NetworkPolicy, RunRecord, RunRequest, VerificationResult,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::checks;
use crate::command::tail;
use crate::container::{read_stream, run as run_container};
use crate::deps;
use crate::error::EngineError;
use crate::project_dir_summary;
use crate::snapshot;

const LOCK_FILE_NAMES: [&str; 9] = [
    "uv.lock",
    "poetry.lock",
    "Pipfile.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lockb",
    "Cargo.lock",
    "go.sum",
];

/// Runs one command inside the container and records everything needed to
/// reproduce and audit the result (ADR-001, ADR-006).
pub fn execute(
    engine: EngineKind,
    engine_version: &str,
    image: &str,
    image_digest: &str,
    deps_root: &Path,
    request: &RunRequest,
) -> Result<RunRecord, EngineError> {
    let root = PathBuf::from(&request.project_dir);
    if !root.is_dir() {
        return Err(EngineError::InvalidWorkspace(request.project_dir.clone()));
    }

    let run_id = request.run_id.clone().unwrap_or_else(build_run_id);

    // A run only starts once the workspace state is recoverable (ADR-004).
    let snapshot = snapshot::create(&root, &run_id)?;

    let run_directory = root.join(".ledger").join("runs").join(&run_id);
    fs::create_dir_all(&run_directory)?;

    // Capture the check list before anything runs so a mid-run rewrite cannot
    // change this run's verdict (ADR-009).
    let checks = checks::prepare(&root, &run_directory)?;

    // Dependencies are assembled from the restored workspace, before the
    // before-scan, so generated lock files are not reported as artifacts.
    let dependencies = deps::ensure(
        engine,
        image,
        image_digest,
        &root,
        deps_root,
        &run_directory,
        request.limits,
    )?;

    let before = project_dir_summary::scan(&root)?;
    let dependency_lock_hash = match &dependencies {
        Some(info) => Some(info.lock_hash.clone()),
        None => dependency_lock_hash(&root)?,
    };

    let container_name = format!("ledger-run-{}", run_id);
    let mut mounts = vec![
        MountSpec {
            host_path: root.to_string_lossy().to_string(),
            container_path: String::from("/workspace"),
            read_only: false,
        },
        // Overlay the ledger directory read-only so a run cannot erase its own
        // snapshot or the recorded runs.
        MountSpec {
            host_path: root.join(".ledger").to_string_lossy().to_string(),
            container_path: String::from("/workspace/.ledger"),
            read_only: true,
        },
    ];
    if let Some(info) = &dependencies {
        mounts.push(MountSpec {
            host_path: deps_root
                .join(&info.cache_key)
                .to_string_lossy()
                .to_string(),
            container_path: String::from(deps::DEPS_CONTAINER_ROOT),
            read_only: true,
        });
    }

    let command = match &dependencies {
        Some(_) => format!(
            "export PATH={root}/venv/bin:$PATH && export VIRTUAL_ENV={root}/venv && {command}",
            root = deps::DEPS_CONTAINER_ROOT,
            command = request.command
        ),
        None => request.command.clone(),
    };

    let mut args = vec![
        String::from("run"),
        String::from("--rm"),
        String::from("--name"),
        container_name.clone(),
        String::from("--cap-drop"),
        String::from("ALL"),
        String::from("--memory"),
        format!("{}m", request.limits.memory_bytes / (1024 * 1024)),
        String::from("--cpus"),
        format!("{}", request.limits.cpu_count),
    ];
    for mount in &mounts {
        args.push(String::from("--volume"));
        args.push(format!(
            "{}:{}:{}",
            mount.host_path,
            mount.container_path,
            if mount.read_only { "ro" } else { "rw" }
        ));
    }
    args.push(String::from("--workdir"));
    args.push(String::from("/workspace"));
    if request.network == NetworkPolicy::Disabled {
        args.push(String::from("--network"));
        args.push(String::from("none"));
    }
    args.push(image.to_string());
    args.push(String::from("/bin/sh"));
    args.push(String::from("-lc"));
    args.push(command);

    let stdout_path = run_directory.join("stdout.log");
    let stderr_path = run_directory.join("stderr.log");

    let started_at = Utc::now();
    let outcome = run_container(
        engine,
        &args,
        &container_name,
        Duration::from_secs(request.limits.time_limit_seconds.max(1)),
        &stdout_path,
        &stderr_path,
    )?;
    let duration_ms = outcome.duration_ms;
    let timed_out = outcome.timed_out;
    let exit_code = outcome.exit_code;
    let finished_at = Utc::now();

    let after = project_dir_summary::scan(&root)?;
    let mut artifacts = Vec::new();
    for (path, change) in project_dir_summary::changes(&before, &after) {
        let full_path = root.join(&path);
        let size_bytes = fs::metadata(&full_path).map(|meta| meta.len()).unwrap_or(0);
        let content_hash = project_dir_summary::hash_file(&full_path)?;
        artifacts.push(Artifact {
            path,
            size_bytes,
            content_hash,
            change,
        });
    }
    artifacts.sort_by(|left, right| left.path.cmp(&right.path));

    // Checks reconcile declared outputs. A run that changed no workspace file
    // has nothing to reconcile, so the verdict is "not applicable" instead of
    // a failure (ADR-009).
    let verification = if artifacts.is_empty() {
        Some(VerificationResult {
            rules_hash: String::new(),
            rules_path: String::new(),
            applicable: false,
            passed: false,
            evaluated_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            duration_ms: 0,
            rules: Vec::new(),
        })
    } else {
        checks
            .as_ref()
            .map(|prepared| checks::evaluate(&root, prepared))
    };

    let record = RunRecord {
        id: run_id.clone(),
        started_at: started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        finished_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        duration_ms,
        engine,
        engine_version: engine_version.to_string(),
        image: image.to_string(),
        image_digest: image_digest.to_string(),
        mounts,
        network: request.network,
        limits: request.limits,
        command: request.command.clone(),
        task_id: request.task_id.clone(),
        working_directory: String::from("/workspace"),
        exit_code,
        timed_out,
        stdout: read_stream(&stdout_path)?,
        stderr: read_stream(&stderr_path)?,
        artifacts: artifacts.clone(),
        content_hash: combined_hash(&artifacts),
        dependency_lock_hash,
        run_directory: run_directory.to_string_lossy().to_string(),
        snapshot: Some(snapshot),
        dependencies,
        verification,
        write_back: None,
    };

    let record_path = run_directory.join("run.json");
    fs::write(&record_path, serde_json::to_string_pretty(&record)?)?;

    Ok(record)
}

/// Loads recorded runs for a workspace, newest first.
pub fn list_runs(root: &Path, limit: usize) -> Result<Vec<RunRecord>, EngineError> {
    let runs_directory = root.join(".ledger").join("runs");
    if !runs_directory.is_dir() {
        return Ok(Vec::new());
    }

    let mut records = Vec::new();
    for entry in fs::read_dir(&runs_directory)? {
        let entry = entry?;
        let record_path = entry.path().join("run.json");
        if !record_path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&record_path)?;
        if let Ok(record) = serde_json::from_str::<RunRecord>(&text) {
            records.push(record);
        }
    }
    records.sort_by(|left, right| right.started_at.cmp(&left.started_at));
    records.truncate(limit);
    Ok(records)
}

/// Loads one recorded run by id.
pub fn find_run(root: &Path, run_id: &str) -> Result<RunRecord, EngineError> {
    if !is_valid_run_id(run_id) {
        return Err(EngineError::RunNotFound(run_id.to_string()));
    }

    let record_path = root
        .join(".ledger")
        .join("runs")
        .join(run_id)
        .join("run.json");
    let text = fs::read_to_string(&record_path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            EngineError::RunNotFound(run_id.to_string())
        } else {
            EngineError::Io(error)
        }
    })?;
    Ok(serde_json::from_str(&text)?)
}

fn is_valid_run_id(run_id: &str) -> bool {
    !run_id.is_empty()
        && run_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
}

fn combined_hash(artifacts: &[Artifact]) -> String {
    let mut hasher = Sha256::new();
    for artifact in artifacts {
        hasher.update(artifact.path.as_bytes());
        hasher.update([0u8]);
        hasher.update(artifact.content_hash.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

fn dependency_lock_hash(root: &Path) -> Result<Option<String>, EngineError> {
    for name in LOCK_FILE_NAMES {
        let candidate = root.join(name);
        if candidate.is_file() {
            return Ok(Some(project_dir_summary::hash_file(&candidate)?));
        }
    }
    Ok(None)
}

pub fn build_run_id() -> String {
    let timestamp = Utc::now().format("%Y%m%d-%H%M%S");
    let suffix = Uuid::new_v4().simple().to_string();
    format!("{timestamp}-{}", &suffix[..8])
}

/// Compact description of a record for log output.
pub fn describe(record: &RunRecord) -> String {
    format!(
        "run {} exit={:?} duration={}ms artifacts={} {}",
        record.id,
        record.exit_code,
        record.duration_ms,
        record.artifacts.len(),
        tail(&record.command, 80)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::ArtifactChange;

    #[test]
    fn combined_hash_is_order_independent_of_creation_but_sorted() {
        let artifacts = vec![
            Artifact {
                path: String::from("b.txt"),
                size_bytes: 1,
                content_hash: String::from("bbb"),
                change: ArtifactChange::Created,
            },
            Artifact {
                path: String::from("a.txt"),
                size_bytes: 1,
                content_hash: String::from("aaa"),
                change: ArtifactChange::Modified,
            },
        ];
        let first = combined_hash(&artifacts);
        let reversed: Vec<Artifact> = artifacts.iter().rev().cloned().collect();
        let second = combined_hash(&reversed);
        assert_ne!(first, second);
        assert_eq!(first.len(), 64);
    }

    #[test]
    fn dependency_lock_hash_detects_supported_lock_files() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        assert!(dependency_lock_hash(root).expect("no lock").is_none());

        fs::write(root.join("uv.lock"), "version = 1").expect("write lock");
        let hash = dependency_lock_hash(root).expect("lock hash");
        assert_eq!(hash.map(|value| value.len()), Some(64));
    }

    #[test]
    fn find_run_rejects_unknown_and_traversal_ids() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();

        assert!(matches!(
            find_run(root, "missing"),
            Err(EngineError::RunNotFound(_))
        ));
        assert!(matches!(
            find_run(root, "../escape"),
            Err(EngineError::RunNotFound(_))
        ));
    }
}
