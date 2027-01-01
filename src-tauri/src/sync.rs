//! Runs [`SyncService`] and exposes it as commands: the desktop shows a QR
//! code, the phone scans it, and from then on they stay in sync, with every
//! other device either is paired with.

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
    let path = data_dir.join("sync.json");
    SyncService::open(db, path, &device_name(), move |event| {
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

/// What the other devices call this one.
#[cfg(desktop)]
fn device_name() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

/// What the other devices call this one: its name in Android's settings.
#[cfg(mobile)]
fn device_name() -> String {
    android_device_name().unwrap_or_else(|e| {
        tracing::warn!("could not get the phone's name: {e}");
        "Phone".into()
    })
}

#[cfg(target_os = "android")]
fn android_device_name() -> std::result::Result<String, Box<dyn std::error::Error>> {
    use jni::objects::{JObject, JString};

    let android = ndk_context::android_context();
    // Both pointers are valid for as long as the app runs.
    let vm = unsafe { jni::JavaVM::from_raw(android.vm().cast()) }?;
    let context = unsafe { JObject::from_raw(android.context().cast()) };
    let mut env = vm.attach_current_thread()?;
    let result = env.with_local_frame(8, |env| -> jni::errors::Result<Option<String>> {
        let resolver = env
            .call_method(
                &context,
                "getContentResolver",
                "()Landroid/content/ContentResolver;",
                &[],
            )?
            .l()?;
        let key = env.new_string("device_name")?;
        let name = env
            .call_static_method(
                "android/provider/Settings$Global",
                "getString",
                "(Landroid/content/ContentResolver;Ljava/lang/String;)Ljava/lang/String;",
                &[(&resolver).into(), (&key).into()],
            )?
            .l()?;
        if name.is_null() {
            return Ok(None);
        }
        let name = JString::from(name);
        let name = env.get_string(&name)?;
        Ok(Some(name.into()))
    });
    if result.is_err() {
        // Left pending, it would stop the next call into Java.
        env.exception_clear()?;
    }
    result?.ok_or_else(|| "it has none".into())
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
pub async fn sync_unpair(sync: State<'_, SyncService>, id: String) -> Result<()> {
    sync.unpair(&id).await
}
