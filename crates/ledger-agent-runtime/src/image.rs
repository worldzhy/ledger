use std::fs::{self, File};
use std::path::Path;
use std::process::Stdio;
use std::thread::sleep;
use std::time::{Duration, Instant};

use ledger_types::EngineKind;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::command::{self, tail, text};
use crate::error::{format_command, AgentRuntimeError};

/// Name under which the bootstrap image is built locally.
pub const BASE_IMAGE: &str = "ledger-base:dev";

/// Label holding the hash of the embedded Dockerfile, so a rebuilt image can be
/// told apart from one built before the image contents changed.
const REVISION_LABEL: &str = "dev.ledger.revision";

/// The bootstrap toolchain image is embedded so a source checkout can build it
/// without extra files. Business dependencies are installed per project.
const DOCKERFILE: &str = include_str!("../../../images/base/Dockerfile");

/// Entry point the Dockerfile `COPY`s into the image. It has to reach the build
/// context as well, and it participates in the revision so editing the runner
/// rebuilds the image instead of serving a stale one.
const TRANSFORM_RUNNER: &str = include_str!("../../../images/base/transform_runner.py");

/// A build that stalls on a package source must not hang the interface. The
/// first build downloads a full toolchain, so slow mirrors still fit.
const BUILD_TIMEOUT: Duration = Duration::from_secs(40 * 60);

#[derive(Debug, Clone)]
pub struct ImageOutcome {
    pub built: bool,
    pub digest: String,
    pub log_tail: String,
}

pub fn image_exists(engine: EngineKind) -> bool {
    command::engine_command(engine)
        .args(["image", "inspect", BASE_IMAGE])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

pub fn image_digest(engine: EngineKind) -> Result<String, AgentRuntimeError> {
    let args = vec![
        String::from("image"),
        String::from("inspect"),
        String::from("--format"),
        String::from("{{.Id}}"),
        String::from(BASE_IMAGE),
    ];
    let out = command::engine_command(engine)
        .args(&args)
        .output()
        .map_err(|error| AgentRuntimeError::CommandFailed {
            command: format_command(command::resolve_engine_program(engine), &args),
            detail: error.to_string(),
        })?;
    if !out.status.success() {
        return Err(AgentRuntimeError::CommandFailed {
            command: format_command(command::resolve_engine_program(engine), &args),
            detail: text(&out.stderr),
        });
    }
    Ok(text(&out.stdout))
}

/// Ensures the bootstrap image exists and matches the embedded Dockerfile,
/// rebuilding when either condition fails. Building needs package sources; the
/// execution stage does not.
pub fn ensure_image(engine: EngineKind) -> Result<ImageOutcome, AgentRuntimeError> {
    let revision = source_revision();
    if image_exists(engine) && image_revision(engine).as_deref() == Some(revision.as_str()) {
        return Ok(ImageOutcome {
            built: false,
            digest: image_digest(engine)?,
            log_tail: String::new(),
        });
    }

    let context = std::env::temp_dir().join(format!("ledger-image-{}", Uuid::new_v4()));
    fs::create_dir_all(&context)?;
    let dockerfile_path = context.join("Dockerfile");
    fs::write(&dockerfile_path, DOCKERFILE)?;
    fs::write(context.join("transform_runner.py"), TRANSFORM_RUNNER)?;

    let args = vec![
        String::from("build"),
        String::from("--tag"),
        String::from(BASE_IMAGE),
        String::from("--label"),
        format!("{REVISION_LABEL}={revision}"),
        String::from("--file"),
        dockerfile_path.to_string_lossy().to_string(),
        context.to_string_lossy().to_string(),
    ];

    let result = run_build(engine, &args, &context);
    let _ = fs::remove_dir_all(&context);
    let (success, log) = result?;
    if !success {
        return Err(AgentRuntimeError::CommandFailed {
            command: format_command(command::resolve_engine_program(engine), &args),
            detail: tail(&log, 4000),
        });
    }

    Ok(ImageOutcome {
        built: true,
        digest: image_digest(engine)?,
        log_tail: tail(&log, 2000),
    })
}

/// Runs the image build under a hard timeout, keeping both streams on disk so a
/// long build cannot grow memory without bound.
fn run_build(
    engine: EngineKind,
    args: &[String],
    context: &Path,
) -> Result<(bool, String), AgentRuntimeError> {
    let stdout_path = context.join("build.stdout.log");
    let stderr_path = context.join("build.stderr.log");
    let mut child = command::engine_command(engine)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(File::create(&stdout_path)?))
        .stderr(Stdio::from(File::create(&stderr_path)?))
        .spawn()
        .map_err(|error| AgentRuntimeError::CommandFailed {
            command: format_command(command::resolve_engine_program(engine), args),
            detail: error.to_string(),
        })?;

    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= BUILD_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(AgentRuntimeError::CommandFailed {
                command: format_command(command::resolve_engine_program(engine), args),
                detail: String::from("image build timed out after 40 minutes"),
            });
        }
        sleep(Duration::from_millis(200));
    };

    let stdout = fs::read_to_string(&stdout_path).unwrap_or_default();
    let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
    Ok((status.success(), format!("{stdout}\n{stderr}")))
}

/// Content hash of the embedded Dockerfile and entry point.
fn source_revision() -> String {
    let mut hasher = Sha256::new();
    hasher.update(DOCKERFILE.as_bytes());
    hasher.update(b"\n");
    hasher.update(TRANSFORM_RUNNER.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Revision label of the locally built image, when present.
///
/// Docker nests labels under `Config`, Podman exposes them at the top level, so
/// both shapes are checked against the parsed inspect output.
fn image_revision(engine: EngineKind) -> Option<String> {
    let out = command::engine_command(engine)
        .args(["image", "inspect", BASE_IMAGE])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let image = value.get(0)?;
    for pointer in ["/Config/Labels", "/Labels"] {
        if let Some(label) = image
            .pointer(pointer)
            .and_then(|labels| labels.get(REVISION_LABEL))
        {
            return label.as_str().map(str::to_string);
        }
    }
    None
}
