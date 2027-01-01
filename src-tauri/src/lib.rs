//! Tauri shell: starts the [`LocalManager`] and exposes it to the webview as
//! commands (see `commands.rs`), sends notifications (see `notify.rs`) and syncs with
//! another device (see `sync.rs`).

mod commands;
// Only the Android build calls into it (from the download service).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod downloads;
mod notify;
mod sync;
#[cfg(desktop)]
mod tray;
// Only the Android build calls into it (from the watch listener service).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod watch;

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

    let builder = tauri::Builder::default();
    // Must come first: a second launch shows the window of the app already
    // running in the tray, rather than starting another.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
        tray::show_window(app)
    }));
    let builder = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init());
    // Scans the desktop's code to pair with it.
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    builder
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            #[cfg(desktop)]
            move_old_data_dir(&data_dir);
            tracing::info!("data directory: {}", data_dir.display());
            let config = ManagerConfig::new(&data_dir);
            // Opens the database; the models download and load in the background.
            let manager = tauri::async_runtime::block_on(LocalManager::start(config))?;
            let manager: Arc<dyn Manager> = Arc::new(manager);
            let sync = sync::open(app.handle(), manager.db(), &data_dir)?;
            notify::start(app.handle(), manager.db(), sync.clone());
            sync::run(app.handle(), sync);
            app.manage(AppState(manager));
            #[cfg(target_os = "android")]
            watch::attach(app.handle());
            #[cfg(desktop)]
            tray::create(app.handle())?;
            Ok(())
        })
        .on_window_event(|window, event| match event {
            // Keep running in the tray, to send notifications.
            #[cfg(desktop)]
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
            }
            // Back from the background: schedule again from the notes as
            // they are now.
            #[cfg(mobile)]
            tauri::WindowEvent::Resumed => {
                window.state::<notify::Notifier>().reschedule();
                let sync = window.state::<app_sync::SyncService>().inner().clone();
                tauri::async_runtime::spawn(async move { sync.resumed().await });
            }
            _ => {}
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
            sync::sync_status,
            sync::sync_pairing_code,
            sync::sync_pair,
            sync::sync_now,
            sync::sync_unpair,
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

/// The app id was `com.praeus.dulynoted` before it became
/// `org.praeus.dulynoted` (to match the watch app), and the desktop data
/// directory is named after it: move the old one over on first start.
#[cfg(desktop)]
fn move_old_data_dir(data_dir: &std::path::Path) {
    let Some(old) = data_dir.parent().map(|p| p.join("com.praeus.dulynoted")) else {
        return;
    };
    if old.is_dir() && !data_dir.exists() {
        match std::fs::rename(&old, data_dir) {
            Ok(()) => tracing::info!("moved {} to {}", old.display(), data_dir.display()),
            Err(e) => tracing::warn!("could not move {}: {e}", old.display()),
        }
    }
}
