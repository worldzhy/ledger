use std::fs;
use std::path::PathBuf;

use ledger_types::SelfCheckReport;
use tauri::{AppHandle, Manager};

use crate::AppConfig;

pub fn config_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let directory = app
        .path()
        .app_config_dir()
        .map_err(|error| error.to_string())?;
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    Ok(directory)
}

fn config_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join("config.json"))
}

fn self_check_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join("self-check.json"))
}

/// Model endpoints live with the application, shared by every project and
/// temporary session.
pub fn model_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join(ledger_agent_tools::config::MODEL_FILE))
}

pub fn load(app: &AppHandle) -> Result<AppConfig, String> {
    let path = config_path(app)?;
    if !path.is_file() {
        return Ok(AppConfig::default());
    }
    let text = fs::read_to_string(&path).map_err(|error| error.to_string())?;
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

pub fn save(app: &AppHandle, config: &AppConfig) -> Result<(), String> {
    let path = config_path(app)?;
    let text = serde_json::to_string_pretty(config).map_err(|error| error.to_string())?;
    fs::write(&path, format!("{text}\n")).map_err(|error| error.to_string())
}

pub fn load_self_check(app: &AppHandle) -> Option<SelfCheckReport> {
    let path = self_check_path(app).ok()?;
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_self_check(app: &AppHandle, report: &SelfCheckReport) -> Result<(), String> {
    let path = self_check_path(app)?;
    let text = serde_json::to_string_pretty(report).map_err(|error| error.to_string())?;
    fs::write(&path, format!("{text}\n")).map_err(|error| error.to_string())
}

pub fn clear_self_check(app: &AppHandle) -> Result<(), String> {
    let path = self_check_path(app)?;
    if path.is_file() {
        fs::remove_file(&path).map_err(|error| error.to_string())?;
    }
    Ok(())
}
