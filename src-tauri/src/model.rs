//! Model endpoint settings. Endpoints are application-level: every project and
//! session shares one `model.json` under the app config directory.

use ledger_agent_tools::tools;
use ledger_settings::config;
use ledger_types::{ModelEndpointView, ModelSettings, TestOutcome};
use ledger_workspace::credentials::{CredentialStore, KeychainStore};
use ledger_workspace::store;
use tauri::{AppHandle, State};

use crate::error::{AppError, CommandResult};
use crate::runtime::model_key;
use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn model_get_settings(app: AppHandle) -> CommandResult<ModelSettings> {
    let path = crate::storage::model_path(&app)?;
    config::load_model_file(&path).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn model_list_endpoint_views(app: AppHandle) -> CommandResult<Vec<ModelEndpointView>> {
    let path = crate::storage::model_path(&app)?;
    let settings = config::load_model_file(&path).map_err(AppError::from)?;
    Ok(settings
        .endpoints
        .into_iter()
        .map(|endpoint| ModelEndpointView {
            is_private: ledger_types::is_private_endpoint(&endpoint.base_url),
            id: endpoint.id,
            label: endpoint.label,
            base_url: endpoint.base_url,
            model: endpoint.model,
        })
        .collect())
}

#[tauri::command]
#[specta::specta]
pub async fn model_save_settings(
    app: AppHandle,
    settings: ModelSettings,
) -> CommandResult<ModelSettings> {
    let path = crate::storage::model_path(&app)?;
    let mut settings = settings;

    for endpoint in &mut settings.endpoints {
        endpoint.label = endpoint.label.trim().to_string();
        endpoint.base_url = endpoint.base_url.trim().trim_end_matches('/').to_string();
        endpoint.model = endpoint.model.trim().to_string();
        if endpoint.id.trim().is_empty() {
            endpoint.id = store::new_id();
        }
        if endpoint.credential_ref.trim().is_empty() {
            endpoint.credential_ref = store::new_id();
        }
        if endpoint.label.is_empty() {
            return Err(AppError::invalid_input("endpoint label must not be empty"));
        }
        if !(endpoint.base_url.starts_with("http://") || endpoint.base_url.starts_with("https://"))
        {
            return Err(AppError::invalid_input(
                "endpoint base URL must start with http:// or https://",
            ));
        }
        if endpoint.model.is_empty() {
            return Err(AppError::invalid_input("endpoint model must not be empty"));
        }
    }

    let mut ids = settings
        .endpoints
        .iter()
        .map(|endpoint| endpoint.id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    if ids.len() != settings.endpoints.len() {
        return Err(AppError::invalid_input("endpoint ids must be unique"));
    }

    if let Some(selected) = &settings.endpoint_id {
        if !settings
            .endpoints
            .iter()
            .any(|endpoint| &endpoint.id == selected)
        {
            settings.endpoint_id = settings
                .endpoints
                .first()
                .map(|endpoint| endpoint.id.clone());
        }
    } else {
        settings.endpoint_id = settings
            .endpoints
            .first()
            .map(|endpoint| endpoint.id.clone());
    }

    config::save_model_file(&path, &settings).map_err(AppError::from)?;
    Ok(settings)
}

#[tauri::command]
#[specta::specta]
pub async fn model_save_credential(
    app: AppHandle,
    endpoint_id: String,
    api_key: String,
) -> CommandResult<()> {
    let path = crate::storage::model_path(&app)?;
    let settings = config::load_model_file(&path).map_err(AppError::from)?;
    let endpoint = settings
        .endpoints
        .iter()
        .find(|endpoint| endpoint.id == endpoint_id)
        .ok_or_else(|| AppError::not_found(format!("model endpoint `{endpoint_id}` not found")))?;
    let store = KeychainStore::new();
    if api_key.trim().is_empty() {
        store
            .delete(&endpoint.credential_ref)
            .map_err(|error| AppError::from(error.to_string()))
    } else {
        store
            .set(&endpoint.credential_ref, api_key.trim())
            .map_err(|error| AppError::from(error.to_string()))
    }
}

/// Masked hints for stored keys, so the interface can show that a credential
/// already exists without revealing it.
#[tauri::command]
#[specta::specta]
pub async fn model_list_key_hints(
    app: AppHandle,
) -> CommandResult<std::collections::HashMap<String, String>> {
    let path = crate::storage::model_path(&app)?;
    let settings = config::load_model_file(&path).map_err(AppError::from)?;
    let store = KeychainStore::new();
    let mut hints = std::collections::HashMap::new();
    for endpoint in &settings.endpoints {
        if endpoint.credential_ref.is_empty() {
            continue;
        }
        if let Ok(key) = store.get(&endpoint.credential_ref) {
            if !key.is_empty() {
                hints.insert(endpoint.id.clone(), mask_key(&key));
            }
        }
    }
    Ok(hints)
}

fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let tail: String = chars.iter().skip(chars.len().saturating_sub(4)).collect();
    format!("••••{tail}")
}

#[tauri::command]
#[specta::specta]
pub async fn model_test(
    app: AppHandle,
    state: State<'_, AppState>,
    endpoint_id: String,
) -> CommandResult<TestOutcome> {
    let path = crate::storage::model_path(&app)?;
    let settings = config::load_model_file(&path).map_err(AppError::from)?;
    let endpoint = settings
        .endpoints
        .iter()
        .find(|endpoint| endpoint.id == endpoint_id)
        .ok_or_else(|| AppError::not_found(format!("model endpoint `{endpoint_id}` not found")))?;
    let api_key = match model_key(endpoint) {
        Ok(key) => key,
        Err(error) => {
            return Ok(TestOutcome {
                ok: false,
                detail: error,
            })
        }
    };
    Ok(tools::primitive::model::test(&state.http, endpoint, &api_key).await)
}
