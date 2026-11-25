use std::fs;
use std::process::{Command, Stdio};

use ledger_core::EngineKind;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::command::text;
use crate::error::{format_command, EngineError};

/// Name under which the bootstrap image is built locally.
pub const BASE_IMAGE: &str = "ledger-base:dev";

/// Label holding the hash of the embedded Dockerfile, so a rebuilt image can be
/// told apart from one built before the image contents changed.
const REVISION_LABEL: &str = "dev.ledger.revision";

/// The bootstrap toolchain image is embedded so a source checkout can build it
/// without extra files. Business dependencies are installed per project.
const DOCKERFILE: &str = include_str!("../../../images/base/Dockerfile");

#[derive(Debug, Clone)]
pub struct ImageOutcome {
    pub built: bool,
    pub digest: String,
    pub log_tail: String,
}

pub fn image_exists(engine: EngineKind) -> bool {
    Command::new(engine.binary())
        .args(["image", "inspect", BASE_IMAGE])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

pub fn image_digest(engine: EngineKind) -> Result<String, EngineError> {
    let args = vec![
        String::from("image"),
        String::from("inspect"),
        String::from("--format"),
        String::from("{{.Id}}"),
        String::from(BASE_IMAGE),
    ];
    let out = Command::new(engine.binary())
        .args(&args)
        .output()
        .map_err(|error| EngineError::CommandFailed {
            command: format_command(engine.binary(), &args),
            detail: error.to_string(),
        })?;
    if !out.status.success() {
        return Err(EngineError::CommandFailed {
            command: format_command(engine.binary(), &args),
            detail: text(&out.stderr),
        });
    }
    Ok(text(&out.stdout))
}

/// Ensures the bootstrap image exists and matches the embedded Dockerfile,
/// rebuilding when either condition fails. Building needs package sources; the
/// execution stage does not.
pub fn ensure_image(engine: EngineKind) -> Result<ImageOutcome, EngineError> {
    let revision = source_revision();
    if image_exists(engine) {
        if image_revision(engine).as_deref() == Some(revision.as_str()) {
            return Ok(ImageOutcome {
                built: false,
                digest: image_digest(engine)?,
                log_tail: String::new(),
            });
        }
        // The embedded Dockerfile changed; rebuild so its packages and fonts
        // replace whatever the local tag was built from.
    }

    let context = std::env::temp_dir().join(format!("ledger-image-{}", Uuid::new_v4()));
    fs::create_dir_all(&context)?;
    let dockerfile_path = context.join("Dockerfile");
    fs::write(&dockerfile_path, DOCKERFILE)?;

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

    let result = Command::new(engine.binary()).args(&args).output();
    let _ = fs::remove_dir_all(&context);

    let out = result.map_err(|error| EngineError::CommandFailed {
        command: format_command(engine.binary(), &args),
        detail: error.to_string(),
    })?;

    let log = format!("{}\n{}", text(&out.stdout), text(&out.stderr));
    if !out.status.success() {
        return Err(EngineError::CommandFailed {
            command: format_command(engine.binary(), &args),
            detail: crate::command::tail(&log, 4000),
        });
    }

    Ok(ImageOutcome {
        built: true,
        digest: image_digest(engine)?,
        log_tail: crate::command::tail(&log, 2000),
    })
}

/// Content hash of the embedded Dockerfile.
fn source_revision() -> String {
    let mut hasher = Sha256::new();
    hasher.update(DOCKERFILE.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Revision label of the locally built image, when present.
fn image_revision(engine: EngineKind) -> Option<String> {
    let format = format!("{{{{index .Config.Labels \"{REVISION_LABEL}\"}}}}");
    let args = vec![
        String::from("image"),
        String::from("inspect"),
        String::from("--format"),
        format,
        String::from(BASE_IMAGE),
    ];
    let out = Command::new(engine.binary()).args(&args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let value = text(&out.stdout);
    if value.is_empty() || value == "<no value>" {
        None
    } else {
        Some(value)
    }
}
