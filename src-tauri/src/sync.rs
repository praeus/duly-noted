//! Runs [`SyncService`] and exposes it as commands: the desktop shows a QR
//! code, the phone scans it, and from then on they stay in sync.

use std::path::Path;
use std::sync::Arc;

use app_core::{DBManager, Error};
use app_sync::{SyncEvent, SyncService, SyncStatus};
use qrcode::render::svg;
use qrcode::QrCode;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::notify::Notifier;

type Result<T> = std::result::Result<T, Error>;

/// Open it, for [`Notifier`] to tell about changes. [`run`] starts it.
pub fn open(app: &AppHandle, db: Arc<dyn DBManager>, data_dir: &Path) -> Result<SyncService> {
    let handle = app.clone();
    SyncService::open(db, data_dir.join("sync.json"), move |event| {
        // The events the UI reloads on (`ui/src/lib/api.ts`).
        let name = match event {
            SyncEvent::Notes => "notes-changed",
            SyncEvent::Settings => "settings-changed",
            SyncEvent::Status => "sync-changed",
        };
        if event != SyncEvent::Status {
            if let Some(notifier) = handle.try_state::<Notifier>() {
                notifier.reschedule();
            }
        }
        if let Err(e) = handle.emit(name, ()) {
            tracing::warn!("could not tell the UI about a sync: {e}");
        }
    })
}

/// Keep syncing in the background. Call once, from setup.
pub fn run(app: &AppHandle, sync: SyncService) {
    app.manage(sync.clone());
    tauri::async_runtime::spawn(async move { sync.run().await });
}

#[derive(Serialize)]
pub struct Status {
    #[serde(flatten)]
    status: SyncStatus,
    /// Whether this device scans the code, rather than showing it.
    scans: bool,
}

#[tauri::command]
pub fn sync_status(sync: State<'_, SyncService>) -> Status {
    Status {
        status: sync.status(),
        scans: cfg!(mobile),
    }
}

/// A QR code for the other device to scan, as an SVG image.
#[tauri::command]
pub async fn sync_pairing_code(sync: State<'_, SyncService>) -> Result<String> {
    let text = sync.pairing_text().await?;
    sync.online().await?;
    let code = QrCode::new(text).map_err(|e| Error::Sync(e.to_string()))?;
    Ok(code.render::<svg::Color>().min_dimensions(256, 256).build())
}

/// Pair with the device showing the code that reads `text`.
#[tauri::command]
pub async fn sync_pair(sync: State<'_, SyncService>, text: String) -> Result<()> {
    sync.pair(&text).await
}

/// Sync now, rather than after the next change.
#[tauri::command]
pub async fn sync_now(sync: State<'_, SyncService>) -> Result<()> {
    sync.sync().await
}

#[tauri::command]
pub async fn sync_unpair(sync: State<'_, SyncService>) -> Result<()> {
    sync.unpair().await
}
