//! Validates the input list of an ad-hoc transform before it runs.
//!
//! Alias rules mirror `ledger_workspace::query::validate_alias` so the
//! tool-level check fails fast (before a PreparedCall is issued) with the
//! exact same error the control plane would surface.

use ledger_types::TransformInput;

use crate::error::ToolError;

pub fn validate_inputs(inputs: &[TransformInput]) -> Result<(), ToolError> {
    if inputs.is_empty() {
        return Err(ToolError::InvalidRequest(String::from(
            "`inputs` must contain at least one entry",
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for input in inputs {
        let TransformInput::Table {
            alias: Some(alias), ..
        } = input
        else {
            return Err(ToolError::InvalidRequest(String::from(
                "each input must be a table with an alias",
            )));
        };
        let alias = alias.trim();
        if alias.is_empty() {
            return Err(ToolError::InvalidRequest(String::from(
                "input alias must not be empty",
            )));
        }
        let mut chars = alias.chars();
        let first = chars
            .next()
            .ok_or_else(|| ToolError::InvalidRequest(String::from("input alias empty")))?;
        if !(first.is_ascii_alphabetic() || first == '_') {
            return Err(ToolError::InvalidRequest(format!(
                "input alias `{alias}` must start with a letter or underscore"
            )));
        }
        if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(ToolError::InvalidRequest(format!(
                "input alias `{alias}` may only contain letters, digits or underscores"
            )));
        }
        if !seen.insert(alias.to_ascii_lowercase()) {
            return Err(ToolError::InvalidRequest(format!(
                "duplicate input alias `{alias}`"
            )));
        }
    }
    Ok(())
}
