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
            crate::commands::app_snapshot,
            crate::commands::select_engine,
            crate::commands::prepare_environment,
            crate::commands::open_project,
            crate::commands::create_project,
            crate::commands::clear_project,
            crate::commands::remove_project,
            crate::commands::import_project_file,
            crate::commands::list_project_files,
            crate::commands::read_artifact,
            crate::commands::trace_graph,
            crate::commands::transform_list,
            crate::commands::transform_preview,
            crate::commands::transform_review_rows,
            crate::commands::transform_list_review_entries,
            crate::commands::restore_snapshot,
            crate::commands::snapshot_usage,
            crate::commands::set_language,
            crate::conversation::create_session,
            crate::conversation::load_session,
            crate::conversation::context_records,
            crate::conversation::prompt_capabilities,
            crate::conversation::save_prompt_capability,
            crate::conversation::delete_prompt_capability,
            crate::conversation::send_message,
            crate::conversation::resolve_approval,
            crate::conversation::pending_approvals,
            crate::conversation::run_model_infer,
            crate::model::model_settings,
            crate::model::model_endpoint_views,
            crate::model::save_model_settings,
            crate::model::save_model_credential,
            crate::model::model_key_hints,
            crate::model::test_model,
            crate::connections::connections,
            crate::connections::save_connection,
            crate::connections::delete_connection,
            crate::connections::test_connection,
            crate::policy::project_policy,
            crate::policy::save_context_policy,
            crate::policy::revoke_grant,
            crate::policy::revoke_connection_grant,
            crate::workbench::connection_get_catalog,
            crate::workbench::connection_discover,
            crate::workbench::connection_extract,
            crate::workbench::connection_list_batches,
            crate::workbench::dataset_transform,
            crate::workbench::dataset_diff,
            crate::workbench::dataset_list_diffs,
            crate::workbench::dataset_preview,
            crate::workbench::dataset_preview_diff,
            crate::workbench::connection_delete_batch,
            crate::workbench::dataset_delete_diff,
            crate::workbench::task_run_list_pending,
            crate::workbench::task_graph,
            crate::workbench::task_run_start,
            crate::workbench::task_run_next,
            crate::workbench::task_run_abort,
            crate::workbench::task_run_preview,
            crate::workbench::task_run_approve,
            crate::workbench::task_run_cancel,
            crate::workbench::list_task_runs_by_task,
            crate::workbench::restore_create_task,
            crate::workbench::backup_list,
            crate::commands::create_task,
            crate::commands::list_tasks,
            crate::commands::update_task_status,
            crate::commands::delete_task,
            crate::oauth::oauth_start_login,
            crate::oauth::oauth_handle_callback,
            crate::oauth::oauth_status,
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
