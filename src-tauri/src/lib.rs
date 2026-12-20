//! Tauri shell: starts the [`LocalManager`] and exposes it to the webview as
//! commands (see `commands.rs`).

mod commands;

use std::sync::Arc;

use app_core::{LocalManager, Manager, ManagerConfig};
use tauri::Manager as _;

/// Shared with every command.
pub struct AppState(pub Arc<dyn Manager>);

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .try_init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            tracing::info!("data directory: {}", data_dir.display());
            let config = ManagerConfig::new(data_dir);
            // Opens the database; the models download and load in the background.
            let manager = tauri::async_runtime::block_on(LocalManager::start(config))?;
            app.manage(AppState(Arc::new(manager)));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::note_create,
            commands::note_get,
            commands::note_update,
            commands::note_delete,
            commands::note_restore,
            commands::note_set_done,
            commands::note_purge,
            commands::note_purge_deleted,
            commands::note_list,
            commands::note_search,
            commands::note_suggest,
            commands::note_suggest_clean,
            commands::reminder_add,
            commands::reminder_list,
            commands::reminder_update,
            commands::reminder_delete,
            commands::settings_get,
            commands::settings_update,
            commands::settings_reset,
            commands::llm_models,
            commands::llm_status,
            commands::llm_prompt,
            commands::llm_prompt_stream,
            commands::transcription_status,
            commands::transcribe,
            commands::transcribe_pcm16,
            commands::transcribe_wav,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
