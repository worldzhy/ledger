use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use ledger_types::{
    Artifact, ArtifactChange, EngineKind, GeneratedFile, MountSpec, NetworkPolicy, ResourceLimits,
    RunRecord, RunRequest, SnapshotInfo, VerificationResult,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use walkdir::WalkDir;

use ledger_db::{ContentStore, SnapshotFileKind, SnapshotFileRow};

use crate::checks;
use crate::command::tail;
use crate::container::{read_stream, run as run_container};
use crate::deps;
use crate::error::AgentRuntimeError;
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

/// Builds the `docker`/`podman run` argument vector shared by [`execute`] and
/// [`execute_minimal`]. The caller controls mounts, workdir, command, env, and
/// whether the root filesystem is read-only; capability drops are always
/// applied and network is disabled when `network` is `Disabled`.
#[allow(clippy::too_many_arguments)]
fn build_run_args(
    container_name: &str,
    image: &str,
    mounts: &[MountSpec],
    workdir: &str,
    command: &str,
    limits: ResourceLimits,
    network: NetworkPolicy,
    env: &[(String, String)],
    read_only_root: bool,
) -> Vec<String> {
    let mut args = vec![
        String::from("run"),
        String::from("--rm"),
        String::from("--name"),
        container_name.to_string(),
        String::from("--label"),
        crate::reclaim::owner_label(),
        String::from("--cap-drop"),
        String::from("ALL"),
    ];
    if read_only_root {
        args.push(String::from("--read-only"));
        // A read-only rootfs makes /tmp unwritable; DuckDB spill files and
        // Python temp files need a writable temp dir. Mount an in-memory /tmp
        // so the rootfs stays read-only on disk while transforms can still
        // spill (the transform entry point also points DuckDB at /work).
        args.push(String::from("--tmpfs"));
        args.push(String::from("/tmp:rw,nosuid"));
    }
    args.push(String::from("--memory"));
    args.push(format!("{}m", limits.memory_bytes / (1024 * 1024)));
    args.push(String::from("--cpus"));
    args.push(limits.cpu_count.to_string());
    for (key, value) in env {
        args.push(String::from("--env"));
        args.push(format!("{key}={value}"));
    }
    for mount in mounts {
        args.push(String::from("--volume"));
        args.push(format!(
            "{}:{}:{}",
            mount.host_path,
            mount.container_path,
            if mount.read_only { "ro" } else { "rw" }
        ));
    }
    args.push(String::from("--workdir"));
    args.push(workdir.to_string());
    if network == NetworkPolicy::Disabled {
        args.push(String::from("--network"));
        args.push(String::from("none"));
    }
    args.push(image.to_string());
    args.push(String::from("/bin/sh"));
    args.push(String::from("-lc"));
    args.push(command.to_string());
    args
}

const GENERATED_CONTAINER_ROOT: &str = "/workspace/.ledger/generated/tmp";

struct PreparedGenerated {
    before: Vec<GeneratedFile>,
    directory: PathBuf,
    container_directory: String,
}

#[derive(Debug)]
struct StagedGenerated {
    content_hash: String,
}

struct StagedRunGenerated {
    artifacts: Vec<Artifact>,
    files: Vec<GeneratedFile>,
    deletions: Vec<String>,
}

fn generated_staging_directory(root: &Path, run_id: &str) -> PathBuf {
    root.join(".ledger")
        .join("generated")
        .join("tmp")
        .join(run_id)
}

fn generated_container_directory(run_id: &str) -> String {
    format!("{GENERATED_CONTAINER_ROOT}/{run_id}")
}

/// Loads and verifies the exact current Generated projection, then materializes
/// it into the only host directory the container can modify.
fn prepare_generated(root: &Path, run_id: &str) -> Result<PreparedGenerated, AgentRuntimeError> {
    let content_root = root.to_path_buf();
    let versions = ledger_db::run_sync(root, move |pool| {
        Box::pin(async move {
            let store = ContentStore::new(&content_root, pool).await?;
            let mut versions = Vec::new();
            for current in store.list_generated().await? {
                let source = store
                    .generated_path(&current.logical_path, &current.current_hash)
                    .await?;
                versions.push((current, source));
            }
            Ok(versions)
        })
    })?;

    let directory = generated_staging_directory(root, run_id);
    fs::create_dir_all(&directory)?;
    for (current, source) in &versions {
        let destination = directory.join(&current.logical_path);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, destination)?;
    }

    Ok(PreparedGenerated {
        before: versions.into_iter().map(|(current, _)| current).collect(),
        directory,
        container_directory: generated_container_directory(run_id),
    })
}

fn cleanup_generated(generated: &PreparedGenerated) -> Result<(), AgentRuntimeError> {
    fs::remove_dir_all(&generated.directory)?;
    Ok(())
}

fn generated_snapshot_files(before: &[GeneratedFile]) -> Vec<SnapshotFileRow> {
    before
        .iter()
        .map(|file| SnapshotFileRow {
            kind: SnapshotFileKind::Generated,
            logical_path: file.logical_path.clone(),
            content_hash: file.current_hash.clone(),
        })
        .collect()
}

/// The project and its internal state are read-only. A later nested mount
/// reopens only this run's Generated staging directory for writing.
fn workspace_mounts(root: &Path, run_id: &str) -> Vec<MountSpec> {
    vec![
        MountSpec {
            host_path: root.to_string_lossy().to_string(),
            container_path: String::from("/workspace"),
            read_only: true,
        },
        MountSpec {
            host_path: root.join(".ledger").to_string_lossy().to_string(),
            container_path: String::from("/workspace/.ledger"),
            read_only: true,
        },
        MountSpec {
            host_path: generated_staging_directory(root, run_id)
                .to_string_lossy()
                .to_string(),
            container_path: generated_container_directory(run_id),
            read_only: false,
        },
    ]
}

fn scan_generated(staging: &Path) -> Result<BTreeMap<String, StagedGenerated>, AgentRuntimeError> {
    let mut files = BTreeMap::new();
    for item in WalkDir::new(staging).min_depth(1) {
        let item = item.map_err(|error| {
            AgentRuntimeError::Io(
                error
                    .into_io_error()
                    .unwrap_or_else(|| std::io::Error::other("failed to walk Generated staging")),
            )
        })?;
        if item.file_type().is_dir() {
            continue;
        }
        if !item.file_type().is_file() {
            return Err(AgentRuntimeError::InvalidRequest(format!(
                "Generated staging contains a non-regular file: `{}`",
                item.path().display()
            )));
        }
        let logical_path = item
            .path()
            .strip_prefix(staging)
            .map_err(|error| AgentRuntimeError::InvalidRequest(error.to_string()))?
            .to_str()
            .ok_or_else(|| {
                AgentRuntimeError::InvalidRequest(String::from(
                    "Generated logical paths must be valid UTF-8",
                ))
            })?
            .replace('\\', "/");
        files.insert(
            logical_path,
            StagedGenerated {
                content_hash: project_dir_summary::hash_file(item.path())?,
            },
        );
    }
    Ok(files)
}

/// Stages actual logical-version changes as immutable objects. Current pointers
/// move only when the complete Run aggregate commits.
fn stage_generated_outputs(
    root: &Path,
    run_id: &str,
    staging: &Path,
    before: &[GeneratedFile],
) -> Result<StagedRunGenerated, AgentRuntimeError> {
    let after = scan_generated(staging)?;
    let before: BTreeMap<String, GeneratedFile> = before
        .iter()
        .map(|file| (file.logical_path.clone(), file.clone()))
        .collect();
    let deletions: Vec<(String, String)> = before
        .values()
        .filter(|file| !after.contains_key(&file.logical_path))
        .map(|file| (file.logical_path.clone(), file.current_hash.clone()))
        .collect();
    let content_root = root.to_path_buf();
    let staging = staging.to_path_buf();
    let run_id = run_id.to_string();

    Ok(ledger_db::run_sync(root, move |pool| {
        Box::pin(async move {
            let store = ContentStore::new(&content_root, pool).await?;
            let mut artifacts = Vec::new();
            let mut files = Vec::new();
            for (logical_path, staged) in after {
                let previous = before.get(&logical_path);
                if previous.map(|file| file.current_hash.as_str())
                    == Some(staged.content_hash.as_str())
                {
                    continue;
                }
                let bytes = std::fs::read(staging.join(&logical_path)).map_err(|error| {
                    ledger_db::DbError::Io(format!(
                        "cannot read Generated output `{logical_path}`: {error}"
                    ))
                })?;
                let current = store
                    .stage_run_generated(&logical_path, &bytes, &run_id)
                    .await?;
                artifacts.push(Artifact {
                    path: logical_path,
                    size_bytes: current.size_bytes,
                    content_hash: current.current_hash.clone(),
                    change: if previous.is_some() {
                        ArtifactChange::Modified
                    } else {
                        ArtifactChange::Created
                    },
                });
                files.push(current);
            }
            let mut deleted_paths = Vec::new();
            for (logical_path, before_hash) in deletions {
                deleted_paths.push(logical_path.clone());
                artifacts.push(Artifact {
                    path: logical_path,
                    size_bytes: 0,
                    content_hash: before_hash,
                    change: ArtifactChange::Deleted,
                });
            }
            artifacts.sort_by(|left, right| left.path.cmp(&right.path));
            Ok(StagedRunGenerated {
                artifacts,
                files,
                deletions: deleted_paths,
            })
        })
    })?)
}

/// Runs one command inside the container and records everything needed to
/// reproduce and audit the result (ADR-001, ADR-006).
pub fn execute(
    engine: EngineKind,
    engine_version: &str,
    image: &str,
    image_digest: &str,
    deps_root: &Path,
    request: &RunRequest,
) -> Result<RunRecord, AgentRuntimeError> {
    let root = PathBuf::from(&request.project_dir);
    if !root.is_dir() {
        return Err(AgentRuntimeError::InvalidWorkspace(
            request.project_dir.clone(),
        ));
    }

    let run_id = request.run_id.clone().unwrap_or_else(build_run_id);

    // A run only starts once the workspace state is recoverable (ADR-004).
    let captured_snapshot = snapshot::capture(&root, &run_id)?;

    let run_directory = root.join(".ledger").join("runs").join(&run_id);
    fs::create_dir_all(&run_directory)?;

    // Capture structured inputs before anything runs so a mid-run rewrite
    // cannot change this run's verdict or Generated before-image.
    let checks = checks::prepare(&root)?;
    let generated = prepare_generated(&root, &run_id)?;
    let mut snapshot_files = captured_snapshot.files.clone();
    snapshot_files.extend(generated_snapshot_files(&generated.before));

    // Dependencies are assembled from the restored workspace before the
    // project mounts become read-only.
    let dependencies = deps::ensure(
        engine,
        image,
        image_digest,
        &root,
        deps_root,
        &run_directory,
        request.limits,
    )?;

    let dependency_lock_hash = match &dependencies {
        Some(info) => Some(info.lock_hash.clone()),
        None => dependency_lock_hash(&root)?,
    };

    let container_name = format!("ledger-run-{}", run_id);
    let mut mounts = workspace_mounts(&root, &run_id);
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

    let args = build_run_args(
        &container_name,
        image,
        &mounts,
        &generated.container_directory,
        &command,
        request.limits,
        request.network,
        &[],
        false,
    );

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

    let staged_generated =
        stage_generated_outputs(&root, &run_id, &generated.directory, &generated.before)?;
    let artifacts = staged_generated.artifacts.clone();

    // Checks reconcile declared outputs. A run that changed no Generated file
    // has nothing to reconcile, so the verdict is "not applicable" instead of
    // a failure (ADR-009).
    let verification = if artifacts.is_empty() {
        Some(VerificationResult {
            rules_hash: checks
                .as_ref()
                .map(|prepared| prepared.rules_hash.clone())
                .unwrap_or_default(),
            rules_snapshot: checks
                .as_ref()
                .map(|prepared| prepared.rules_snapshot.clone())
                .unwrap_or_else(|| String::from("null")),
            applicable: false,
            passed: false,
            evaluated_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            duration_ms: 0,
            rules: Vec::new(),
        })
    } else {
        checks
            .as_ref()
            .map(|prepared| checks::evaluate(&generated.directory, prepared))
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
        working_directory: generated.container_directory.clone(),
        exit_code,
        timed_out,
        stdout: read_stream(&stdout_path)?,
        stderr: read_stream(&stderr_path)?,
        artifacts: artifacts.clone(),
        content_hash: combined_hash(&artifacts),
        dependency_lock_hash,
        snapshot: Some(captured_snapshot.info.clone()),
        dependencies,
        verification,
        deliver: None,
    };

    let stored_record = record.clone();
    let content_root = root.clone();
    let persisted = ledger_db::run_sync(&root, move |pool| {
        let content_root = content_root.clone();
        Box::pin(async move {
            ledger_db::insert_run_with_generated(
                &pool,
                &stored_record,
                &snapshot_files,
                &staged_generated.files,
                &staged_generated.deletions,
            )
            .await?;
            // Current pointers and all Run references commit together. Sweep
            // only after that transaction has completed.
            let content = ContentStore::new(&content_root, pool).await?;
            let _ = content.reclaim_unreferenced_generated().await;
            Ok(())
        })
    });
    let cleaned = cleanup_generated(&generated);
    persisted?;
    cleaned?;
    Ok(record)
}

/// Request for [`execute_minimal`]: a single container invocation with exactly
/// the mounts the caller provides and no workspace snapshot / dependency
/// assembly / artifact scan.
pub struct MinimalRunRequest<'a> {
    pub engine: EngineKind,
    pub engine_version: &'a str,
    pub image: &'a str,
    pub image_digest: &'a str,
    pub mounts: &'a [MountSpec],
    pub workdir: &'a str,
    pub command: &'a str,
    pub env: &'a [(String, String)],
    pub limits: ResourceLimits,
    pub container_name: &'a str,
    pub stdout_path: &'a Path,
    pub stderr_path: &'a Path,
}

/// Outcome of [`execute_minimal`]. Callers read stdout/stderr from the given
/// paths themselves (see [`crate::container::read_stream`]).
pub struct MinimalOutcome {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
}

/// Minimal container execution for DAG transform nodes (ADR-033).
///
/// Unlike [`execute`], this does NOT snapshot the workspace, assemble
/// project-specific dependencies, or scan for artifacts. It runs one command
/// with exactly the mounts provided (input files read-only + one work
/// directory read-write) and always enforces `--network none`, `--cap-drop
/// ALL`, and a read-only root filesystem. The caller validates whatever the
/// container writes to the work directory.
///
/// `engine_version` and `image_digest` are accepted for audit parity with
/// [`execute`]; execution gating (engine ready + self-check covers) happens in
/// the caller before this is invoked.
pub fn execute_minimal(
    request: MinimalRunRequest<'_>,
) -> Result<MinimalOutcome, AgentRuntimeError> {
    let args = build_run_args(
        request.container_name,
        request.image,
        request.mounts,
        request.workdir,
        request.command,
        request.limits,
        NetworkPolicy::Disabled,
        request.env,
        true,
    );
    let outcome = run_container(
        request.engine,
        &args,
        request.container_name,
        Duration::from_secs(request.limits.time_limit_seconds.max(1)),
        request.stdout_path,
        request.stderr_path,
    )?;
    Ok(MinimalOutcome {
        exit_code: outcome.exit_code,
        timed_out: outcome.timed_out,
        duration_ms: outcome.duration_ms,
    })
}

/// Loads recorded runs for a workspace, newest first. Log content is read
/// from disk with the same inline bound used immediately after execution.
pub fn list_runs(root: &Path, limit: usize) -> Result<Vec<RunRecord>, AgentRuntimeError> {
    let mut records = ledger_db::run_sync(root, move |pool| {
        Box::pin(async move { ledger_db::list_runs(&pool, limit).await })
    })?;
    for record in &mut records {
        hydrate_record(root, record)?;
    }
    Ok(records)
}

/// Loads one recorded run by id from SQLite. No JSON record fallback exists.
pub fn find_run(root: &Path, run_id: &str) -> Result<RunRecord, AgentRuntimeError> {
    let mut record = load_record(root, run_id)?;
    hydrate_record(root, &mut record)?;
    Ok(record)
}

/// Loads only snapshot metadata, so restore does not depend on log previews.
pub fn find_snapshot(root: &Path, run_id: &str) -> Result<SnapshotInfo, AgentRuntimeError> {
    let record = load_record(root, run_id)?;
    let mut snapshot = record.snapshot.ok_or_else(|| {
        AgentRuntimeError::InvalidSnapshot(format!("run `{run_id}` has no snapshot"))
    })?;
    snapshot.path = root
        .join(".ledger")
        .join("snapshots")
        .join(&record.id)
        .to_string_lossy()
        .to_string();
    Ok(snapshot)
}

fn load_record(root: &Path, run_id: &str) -> Result<RunRecord, AgentRuntimeError> {
    if !is_valid_run_id(run_id) {
        return Err(AgentRuntimeError::RunNotFound(run_id.to_string()));
    }
    let stored_id = run_id.to_string();
    ledger_db::run_sync(root, move |pool| {
        Box::pin(async move { ledger_db::get_run(&pool, &stored_id).await })
    })?
    .ok_or_else(|| AgentRuntimeError::RunNotFound(run_id.to_string()))
}

fn hydrate_record(root: &Path, record: &mut RunRecord) -> Result<(), AgentRuntimeError> {
    let run_directory = root.join(".ledger").join("runs").join(&record.id);
    record.stdout = read_stream(&run_directory.join("stdout.log"))?;
    record.stderr = read_stream(&run_directory.join("stderr.log"))?;
    if let Some(snapshot) = &mut record.snapshot {
        snapshot.path = root
            .join(".ledger")
            .join("snapshots")
            .join(&record.id)
            .to_string_lossy()
            .to_string();
    }
    Ok(())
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

fn dependency_lock_hash(root: &Path) -> Result<Option<String>, AgentRuntimeError> {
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
    use ledger_types::{ArtifactChange, MountSpec, NetworkPolicy, ResourceLimits};

    fn generated_run_record(id: &str, artifacts: Vec<Artifact>) -> RunRecord {
        RunRecord {
            id: id.to_string(),
            started_at: String::from("2026-12-09T00:00:00Z"),
            finished_at: String::from("2026-12-09T00:00:01Z"),
            duration_ms: 1,
            engine: EngineKind::Docker,
            engine_version: String::from("test"),
            image: String::from("test"),
            image_digest: String::from("test"),
            mounts: Vec::new(),
            network: NetworkPolicy::Disabled,
            limits: ResourceLimits::default(),
            command: String::from("test"),
            task_id: None,
            working_directory: String::from("/workspace"),
            exit_code: Some(0),
            timed_out: false,
            stdout: ledger_types::OutputStream {
                path: String::from("stdout"),
                inline: None,
                bytes: 0,
            },
            stderr: ledger_types::OutputStream {
                path: String::from("stderr"),
                inline: None,
                bytes: 0,
            },
            content_hash: combined_hash(&artifacts),
            artifacts,
            dependency_lock_hash: None,
            snapshot: Some(SnapshotInfo {
                id: id.to_string(),
                granularity: ledger_types::SnapshotGranularity::Full,
                path: format!("/project/.ledger/snapshots/{id}"),
                file_count: 0,
                total_bytes: 0,
            }),
            dependencies: None,
            verification: None,
            deliver: None,
        }
    }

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
            Err(AgentRuntimeError::RunNotFound(_))
        ));
        assert!(matches!(
            find_run(root, "../escape"),
            Err(AgentRuntimeError::RunNotFound(_))
        ));
    }

    #[test]
    fn database_runs_survive_project_moves_and_bound_log_previews() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().join("project");
        let moved = directory.path().join("moved");
        let run_directory = root.join(".ledger/runs/run-1");
        fs::create_dir_all(&run_directory).expect("run directory");
        fs::write(run_directory.join("stdout.log"), "hello").expect("stdout");
        fs::write(
            run_directory.join("stderr.log"),
            vec![b'e'; (crate::container::INLINE_OUTPUT_LIMIT + 1) as usize],
        )
        .expect("stderr");

        let record = RunRecord {
            id: String::from("run-1"),
            started_at: String::from("2026-12-09T00:00:00Z"),
            finished_at: String::from("2026-12-09T00:00:01Z"),
            duration_ms: 1,
            engine: EngineKind::Docker,
            engine_version: String::from("28.5.1"),
            image: String::from("ledger:latest"),
            image_digest: String::from("sha256:test"),
            mounts: Vec::new(),
            network: NetworkPolicy::Disabled,
            limits: ResourceLimits::default(),
            command: String::from("true"),
            task_id: None,
            working_directory: String::from("/workspace"),
            exit_code: Some(0),
            timed_out: false,
            stdout: ledger_types::OutputStream {
                path: run_directory
                    .join("stdout.log")
                    .to_string_lossy()
                    .to_string(),
                inline: None,
                bytes: 0,
            },
            stderr: ledger_types::OutputStream {
                path: run_directory
                    .join("stderr.log")
                    .to_string_lossy()
                    .to_string(),
                inline: None,
                bytes: 0,
            },
            artifacts: Vec::new(),
            content_hash: "a".repeat(64),
            dependency_lock_hash: None,
            snapshot: Some(SnapshotInfo {
                id: String::from("run-1"),
                granularity: ledger_types::SnapshotGranularity::Full,
                path: root
                    .join(".ledger/snapshots/run-1")
                    .to_string_lossy()
                    .to_string(),
                file_count: 0,
                total_bytes: 0,
            }),
            dependencies: None,
            verification: Some(VerificationResult {
                rules_hash: "b".repeat(64),
                rules_snapshot: String::from("{\"rules\":[]}"),
                applicable: false,
                passed: false,
                evaluated_at: String::from("2026-12-09T00:00:01Z"),
                duration_ms: 0,
                rules: Vec::new(),
            }),
            deliver: None,
        };
        let stored = record.clone();
        ledger_db::run_sync(&root, move |pool| {
            Box::pin(async move { ledger_db::insert_run(&pool, &stored, &[]).await })
        })
        .expect("insert run");
        fs::rename(&root, &moved).expect("move project");

        let loaded = find_run(&moved, "run-1").expect("load moved run");
        assert_eq!(loaded.stdout.inline.as_deref(), Some("hello"));
        assert_eq!(loaded.stdout.bytes, 5);
        assert_eq!(loaded.stderr.inline, None);
        assert_eq!(
            loaded.stderr.bytes,
            crate::container::INLINE_OUTPUT_LIMIT + 1
        );
        assert!(loaded
            .stdout
            .path
            .starts_with(moved.to_string_lossy().as_ref()));
        assert!(loaded
            .snapshot
            .as_ref()
            .expect("snapshot")
            .path
            .starts_with(moved.to_string_lossy().as_ref()));
        assert_eq!(
            loaded.verification.expect("verification").rules_snapshot,
            "{\"rules\":[]}"
        );
        assert!(!moved.join(".ledger/runs/run-1/run.json").exists());
        assert_eq!(list_runs(&moved, 1).expect("list").len(), 1);
        fs::remove_file(moved.join(".ledger/runs/run-1/stdout.log")).expect("remove stdout");
        fs::remove_file(moved.join(".ledger/runs/run-1/stderr.log")).expect("remove stderr");
        assert!(find_snapshot(&moved, "run-1")
            .expect("snapshot metadata")
            .path
            .starts_with(moved.to_string_lossy().as_ref()));
    }

    #[test]
    fn generated_commit_preserves_versions_hashes_and_before_snapshot() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let content_root = root.to_path_buf();
        let before = ledger_db::run_sync(root, move |pool| {
            Box::pin(async move {
                let store = ContentStore::new(&content_root, pool).await?;
                let mut files = Vec::new();
                for (path, contents) in [
                    ("modified.txt", "old"),
                    ("deleted.txt", "before-delete"),
                    ("same.txt", "same"),
                ] {
                    files.push(
                        store
                            .put_generated(path, contents.as_bytes(), "test", None, None)
                            .await?,
                    );
                }
                Ok(files)
            })
        })
        .expect("seed Generated");
        let old_modified_hash = before
            .iter()
            .find(|file| file.logical_path == "modified.txt")
            .expect("modified before")
            .current_hash
            .clone();
        let before_delete_hash = before
            .iter()
            .find(|file| file.logical_path == "deleted.txt")
            .expect("deleted before")
            .current_hash
            .clone();

        let generated = prepare_generated(root, "run-1").expect("materialize");
        assert_eq!(
            fs::read_to_string(generated.directory.join("modified.txt")).expect("materialized"),
            "old"
        );
        let snapshot_files = generated_snapshot_files(&generated.before);
        fs::write(generated.directory.join("modified.txt"), "new").expect("modify");
        fs::remove_file(generated.directory.join("deleted.txt")).expect("delete");
        fs::create_dir_all(generated.directory.join("nested")).expect("nested");
        fs::write(generated.directory.join("nested/created.txt"), "created").expect("create");

        let staged_generated =
            stage_generated_outputs(root, "run-1", &generated.directory, &generated.before)
                .expect("stage Generated");
        let artifacts = staged_generated.artifacts.clone();
        let stored_record = generated_run_record("run-1", artifacts.clone());
        let stored_snapshot_files = snapshot_files.clone();
        ledger_db::run_sync(root, move |pool| {
            Box::pin(async move {
                ledger_db::insert_run_with_generated(
                    &pool,
                    &stored_record,
                    &stored_snapshot_files,
                    &staged_generated.files,
                    &staged_generated.deletions,
                )
                .await
            })
        })
        .expect("commit Run and Generated");
        assert_eq!(artifacts.len(), 3, "same hash must not produce a change");
        let created = artifacts
            .iter()
            .find(|artifact| artifact.path == "nested/created.txt")
            .expect("created artifact");
        assert_eq!(created.change, ArtifactChange::Created);
        assert_eq!(created.content_hash, ledger_types::sha256_hex(b"created"));
        let modified = artifacts
            .iter()
            .find(|artifact| artifact.path == "modified.txt")
            .expect("modified artifact");
        assert_eq!(modified.change, ArtifactChange::Modified);
        assert_eq!(modified.content_hash, ledger_types::sha256_hex(b"new"));
        let deleted = artifacts
            .iter()
            .find(|artifact| artifact.path == "deleted.txt")
            .expect("deleted artifact");
        assert_eq!(deleted.change, ArtifactChange::Deleted);
        assert_eq!(deleted.content_hash, before_delete_hash);

        let content_root = root.to_path_buf();
        let historical_hash = old_modified_hash.clone();
        let modified_hash = modified.content_hash.clone();
        let (historical_path, deleted_current, same_version, modified_version) =
            ledger_db::run_sync(root, move |pool| {
                Box::pin(async move {
                    let store = ContentStore::new(&content_root, pool).await?;
                    let historical_path = store
                        .generated_path("modified.txt", &historical_hash)
                        .await?;
                    let deleted_current = store.get_generated("deleted.txt").await?;
                    let same_hash = ledger_types::sha256_hex(b"same");
                    let same_version = store.generated_version("same.txt", &same_hash).await?;
                    let modified_version = store
                        .generated_version("modified.txt", &modified_hash)
                        .await?;
                    Ok((
                        historical_path,
                        deleted_current,
                        same_version,
                        modified_version,
                    ))
                })
            })
            .expect("verify Generated store");
        assert_eq!(fs::read_to_string(historical_path).expect("history"), "old");
        assert!(deleted_current.is_none());
        assert_eq!(
            same_version.expect("same version").run_id,
            None,
            "unchanged content must not be re-registered"
        );
        assert_eq!(
            modified_version.expect("new version").run_id.as_deref(),
            Some("run-1")
        );
        assert_eq!(
            snapshot_files
                .iter()
                .find(|file| file.logical_path == "modified.txt")
                .expect("before snapshot")
                .content_hash,
            old_modified_hash
        );

        cleanup_generated(&generated).expect("cleanup staging");
        assert!(!generated.directory.exists());
    }

    #[test]
    fn generated_run_mounts_leave_only_run_staging_writable() {
        let root = Path::new("/project");
        let mounts = workspace_mounts(root, "run-1");
        assert_eq!(mounts.len(), 3);
        assert!(mounts[0].read_only);
        assert_eq!(mounts[0].container_path, "/workspace");
        assert!(mounts[1].read_only);
        assert_eq!(mounts[1].container_path, "/workspace/.ledger");
        assert!(!mounts[2].read_only);
        assert_eq!(
            mounts[2].container_path,
            "/workspace/.ledger/generated/tmp/run-1"
        );

        let args = build_run_args(
            "ledger-run-run-1",
            "img:tag",
            &mounts,
            &generated_container_directory("run-1"),
            "printf output > result.txt",
            ResourceLimits::default(),
            NetworkPolicy::Disabled,
            &[],
            false,
        );
        let joined = args.join(" ");
        assert!(joined.contains("--volume /project:/workspace:ro"));
        assert!(joined.contains("--volume /project/.ledger:/workspace/.ledger:ro"));
        assert!(joined.contains(
            "--volume /project/.ledger/generated/tmp/run-1:/workspace/.ledger/generated/tmp/run-1:rw"
        ));
        assert!(joined.contains("--workdir /workspace/.ledger/generated/tmp/run-1"));
    }

    #[test]
    fn build_run_args_enforces_minimal_transform_sandbox() {
        let mounts = vec![
            MountSpec {
                host_path: String::from("/host/in.parquet"),
                container_path: String::from("/work/inputs/0.parquet"),
                read_only: true,
            },
            MountSpec {
                host_path: String::from("/host/work"),
                container_path: String::from("/work"),
                read_only: false,
            },
        ];
        let args = build_run_args(
            "ledger-transform-x",
            "img:tag",
            &mounts,
            "/work",
            "python3 /usr/local/bin/ledger-transform-runner.py",
            ResourceLimits {
                memory_bytes: 512 * 1024 * 1024,
                cpu_count: 2,
                time_limit_seconds: 60,
            },
            NetworkPolicy::Disabled,
            &[],
            true,
        );
        let joined = args.join(" ");
        assert!(joined.contains("--cap-drop ALL"));
        assert!(joined.contains("--label com.worldzhy.ledger.owner=com.worldzhy.ledger"));
        assert!(joined.contains("--read-only"));
        assert!(joined.contains("--tmpfs /tmp:rw,nosuid"));
        assert!(joined.contains("--network none"));
        assert!(joined.contains("--volume /host/in.parquet:/work/inputs/0.parquet:ro"));
        assert!(joined.contains("--volume /host/work:/work:rw"));
        // The transform path must never mount the whole workspace.
        assert!(!joined.contains("/workspace"));
    }
}
