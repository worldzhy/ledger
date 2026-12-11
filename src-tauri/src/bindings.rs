//! Generated TypeScript bindings for the Tauri command surface.
//!
//! `npm run types:generate` runs the guarded test below in export mode; the
//! generated file is committed and `npm run types:check` fails when a command
//! argument or return type drifts from it.

use tauri_specta::{collect_commands, Builder};

/// The whole command surface, shared by the export test.
pub fn builder() -> Builder<tauri::Wry> {
    Builder::<tauri::Wry>::new()
        // These bindings mirror the `ts-rs` output, where counts and byte
        // totals are JavaScript numbers; no value here can exceed 2^53, and
        // the data types are the same on the way in and out of a command.
        .dangerously_cast_bigints_to_number()
        .disable_serde_phases()
        .commands(collect_commands![
            crate::commands::app_get_snapshot,
            crate::commands::app_select_engine,
            crate::commands::app_prepare_environment,
            crate::commands::app_open_project,
            crate::commands::project_create,
            crate::commands::app_set_projects_root,
            crate::commands::app_clear_project,
            crate::commands::app_remove_project,
            crate::commands::project_import_file,
            crate::commands::project_list_imported_files,
            crate::commands::project_list_generated_files,
            crate::commands::project_read_artifact,
            crate::commands::task_run_get_trace_graph,
            crate::commands::transform_script_list,
            crate::commands::transform_script_read,
            crate::commands::transform_list,
            crate::commands::transform_preview,
            crate::commands::transform_review_rows,
            crate::commands::transform_list_review_entries,
            crate::commands::snapshot_restore,
            crate::commands::snapshot_get_usage,
            crate::commands::app_set_language,
            crate::conversation::conversation_create,
            crate::conversation::conversation_load,
            crate::conversation::conversation_list_context_records,
            crate::conversation::policy_list_prompt_capabilities,
            crate::conversation::policy_save_prompt_capability,
            crate::conversation::policy_delete_prompt_capability,
            crate::conversation::conversation_send_message,
            crate::conversation::conversation_resolve_approval,
            crate::conversation::conversation_list_pending_approvals,
            crate::conversation::model_infer,
            crate::model::model_get_settings,
            crate::model::model_list_endpoint_views,
            crate::model::model_save_settings,
            crate::model::model_save_credential,
            crate::model::model_list_key_hints,
            crate::model::model_test,
            crate::connections::connection_list,
            crate::connections::connection_save,
            crate::connections::connection_delete,
            crate::connections::connection_test,
            crate::policy::policy_get,
            crate::policy::policy_save_context,
            crate::policy::policy_revoke_grant,
            crate::policy::policy_revoke_connection_grant,
            crate::workbench::connection_get_catalog,
            crate::workbench::connection_discover,
            crate::workbench::connection_extract,
            crate::workbench::connection_list_batches,
            crate::workbench::task_run_manual_transform,
            crate::workbench::dataset_diff,
            crate::workbench::dataset_list_diffs,
            crate::workbench::dataset_preview,
            crate::workbench::dataset_preview_diff,
            crate::workbench::connection_delete_batch,
            crate::workbench::dataset_delete_diff,
            crate::workbench::task_run_list_pending,
            crate::workbench::task_get_graph,
            crate::workbench::task_run_start,
            crate::workbench::task_run_next,
            crate::workbench::task_run_abort,
            crate::workbench::task_run_preview,
            crate::workbench::task_run_approve,
            crate::workbench::task_run_cancel,
            crate::workbench::task_run_list_by_task,
            crate::workbench::task_create_restore,
            crate::workbench::backup_list,
            crate::commands::task_create,
            crate::commands::task_list,
            crate::commands::task_update_description,
            crate::commands::task_confirm_dag,
            crate::commands::task_update_status,
            crate::commands::task_set_pinned,
            crate::commands::task_delete,
            crate::oauth::oauth_start_login,
            crate::oauth::oauth_handle_callback,
            crate::oauth::oauth_get_status,
            crate::oauth::oauth_logout,
        ])
}

#[cfg(test)]
mod tests {
    use specta_typescript::Typescript;

    #[test]
    fn export_typescript_bindings() {
        if std::env::var_os("LEDGER_EXPORT_BINDINGS").is_none() {
            return;
        }
        super::builder()
            .export(Typescript::default(), "../src/lib/bindings.ts")
            .expect("failed to export TypeScript bindings");
    }
}
