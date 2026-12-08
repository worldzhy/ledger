//! Removes containers this application started but could not clean up.
//!
//! `--rm` only fires when the container exits, so a process killed mid-run
//! leaves a container running that nothing will ever reap: the next process
//! does not know its name. Every container we start therefore carries
//! [`OWNER_LABEL_KEY`], and startup force-removes whatever still carries it
//! before a new run can start.
//!
//! The sweep is per application, not per process: a second instance running a
//! run of its own is indistinguishable from an orphan. One instance at a time
//! is already the assumption everywhere else (one workspace, one app config).

use ledger_types::EngineKind;

use crate::command;
use crate::error::{format_command, AgentRuntimeError};

/// Label key applied to every container this application starts.
pub const OWNER_LABEL_KEY: &str = "com.worldzhy.ledger.owner";

/// Value is the bundle id so the filter stays scoped to this application
/// instead of every tool that labels its containers.
pub const OWNER_LABEL_VALUE: &str = "com.worldzhy.ledger";

/// The `key=value` argument every container argument builder appends.
pub fn owner_label() -> String {
    format!("{OWNER_LABEL_KEY}={OWNER_LABEL_VALUE}")
}

/// Force-removes every container carrying [`OWNER_LABEL_KEY`] and returns the
/// removed ids (empty when there was nothing to reclaim).
pub fn reclaim_orphans(engine: EngineKind) -> Result<Vec<String>, AgentRuntimeError> {
    let listing_args: Vec<String> = vec![
        String::from("ps"),
        String::from("--all"),
        String::from("--quiet"),
        String::from("--filter"),
        format!("label={}", owner_label()),
    ];
    let listing = command::engine_command(engine)
        .args(&listing_args)
        .output()
        .map_err(|error| AgentRuntimeError::CommandFailed {
            command: format_command(command::resolve_engine_program(engine), &listing_args),
            detail: error.to_string(),
        })?;
    if !listing.status.success() {
        return Err(AgentRuntimeError::CommandFailed {
            command: format_command(command::resolve_engine_program(engine), &listing_args),
            detail: String::from_utf8_lossy(&listing.stderr).trim().to_string(),
        });
    }

    let ids: Vec<String> = String::from_utf8_lossy(&listing.stdout)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    if ids.is_empty() {
        return Ok(ids);
    }

    let mut remove_args = vec![String::from("rm"), String::from("--force")];
    remove_args.extend(ids.iter().cloned());
    let removal = command::engine_command(engine)
        .args(&remove_args)
        .output()
        .map_err(|error| AgentRuntimeError::CommandFailed {
            command: format_command(command::resolve_engine_program(engine), &remove_args),
            detail: error.to_string(),
        })?;
    if !removal.status.success() {
        return Err(AgentRuntimeError::CommandFailed {
            command: format_command(command::resolve_engine_program(engine), &remove_args),
            detail: String::from_utf8_lossy(&removal.stderr).trim().to_string(),
        });
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_label_is_the_bundle_id_pair() {
        assert_eq!(
            owner_label(),
            "com.worldzhy.ledger.owner=com.worldzhy.ledger"
        );
    }
}
