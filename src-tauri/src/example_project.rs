//! Generates a starter project from a bundled example.
//!
//! Examples live in `examples/` at the repository root and are embedded into
//! the binary at compile time, so a packaged app can scaffold a project without
//! any external resource lookup.

use std::fs;
use std::path::Path;

use crate::error::{AppError, CommandResult};

/// The example ids the UI can request.
pub const EXAMPLE_IDS: &[&str] = &["example01"];

/// Writes every file of `example` into `target_dir`.
///
/// The target directory must already exist and be empty (or the caller must
/// accept overwriting individual files).
pub fn scaffold(example: &str, target_dir: &Path) -> CommandResult<()> {
    match example {
        "example01" => scaffold_example01(target_dir),
        other => Err(AppError::invalid_input(format!(
            "unknown example `{other}`; expected one of {EXAMPLE_IDS:?}"
        ))),
    }
}

fn scaffold_example01(target_dir: &Path) -> CommandResult<()> {
    fs::create_dir_all(target_dir.join("data")).map_err(|error| error.to_string())?;
    fs::create_dir_all(target_dir.join("scripts")).map_err(|error| error.to_string())?;
    let ledger_root = ledger_settings::ledger_dir(target_dir);
    fs::create_dir_all(&ledger_root).map_err(|error| error.to_string())?;

    write(
        target_dir.join("data/billing_accounts.csv"),
        include_str!("../../examples/example01/data/billing_accounts.csv"),
    )?;
    write(
        target_dir.join("data/booking_accounts.csv"),
        include_str!("../../examples/example01/data/booking_accounts.csv"),
    )?;
    write_bytes(
        target_dir.join("data/email_aliases.xlsx"),
        include_bytes!("../../examples/example01/data/email_aliases.xlsx"),
    )?;
    write_bytes(
        target_dir.join("data/device_fingerprints.xlsx"),
        include_bytes!("../../examples/example01/data/device_fingerprints.xlsx"),
    )?;
    write(
        target_dir.join("scripts/resolve_accounts.py"),
        include_str!("../../examples/example01/scripts/resolve_accounts.py"),
    )?;
    write(
        ledger_root.join("tasks.json"),
        include_str!("../../examples/example01/.ledger/tasks.json"),
    )?;
    write(
        target_dir.join(".gitignore"),
        "outputs/\n",
    )?;
    Ok(())
}

fn write(path: std::path::PathBuf, contents: &str) -> CommandResult<()> {
    fs::write(&path, contents).map_err(|error| {
        AppError::invalid_input(format!("failed to write {}: {error}", path.display()))
    })
}

fn write_bytes(path: std::path::PathBuf, contents: &[u8]) -> CommandResult<()> {
    fs::write(&path, contents).map_err(|error| {
        AppError::invalid_input(format!("failed to write {}: {error}", path.display()))
    })
}
