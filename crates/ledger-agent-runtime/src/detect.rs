use std::process::Command;

use ledger_types::{EngineCandidate, EngineKind};

use crate::command::text;
use crate::error::AgentRuntimeError;

/// Probes both supported engines. Probing never panics: a missing binary is a
/// normal, reportable state.
pub fn detect_engines() -> Vec<EngineCandidate> {
    vec![probe(EngineKind::Docker), probe(EngineKind::Podman)]
}

pub fn probe(kind: EngineKind) -> EngineCandidate {
    let binary = kind.binary();
    let version_probe = Command::new(binary).arg("--version").output();

    match version_probe {
        Err(error) => EngineCandidate {
            kind,
            version: String::from("not installed"),
            available: false,
            detail: error.to_string(),
        },
        Ok(out) if !out.status.success() => EngineCandidate {
            kind,
            version: String::from("unknown"),
            available: false,
            detail: text(&out.stderr),
        },
        Ok(out) => {
            let client_version = text(&out.stdout);
            match server_version(kind) {
                Ok(version) => EngineCandidate {
                    kind,
                    version,
                    available: true,
                    detail: client_version,
                },
                Err(detail) => EngineCandidate {
                    kind,
                    version: client_version,
                    available: false,
                    detail,
                },
            }
        }
    }
}

/// Returns the server version of a running engine daemon.
pub fn engine_version(kind: EngineKind) -> Result<String, AgentRuntimeError> {
    server_version(kind).map_err(|detail| {
        AgentRuntimeError::EngineUnavailable(format!("{}: {detail}", kind.label()))
    })
}

fn server_version(kind: EngineKind) -> Result<String, String> {
    let template = match kind {
        EngineKind::Docker => "{{.ServerVersion}}",
        EngineKind::Podman => "{{.Version.Version}}",
    };
    let out = Command::new(kind.binary())
        .args(["info", "--format", template])
        .output()
        .map_err(|error| error.to_string())?;
    if !out.status.success() {
        return Err(text(&out.stderr));
    }
    let version = text(&out.stdout);
    if version.is_empty() {
        Err(String::from("engine daemon is not ready"))
    } else {
        Ok(version)
    }
}
