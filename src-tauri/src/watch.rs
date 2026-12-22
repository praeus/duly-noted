//! Notes from the watch app.
//!
//! The watch writes each new note as a Wearable Data Layer item under
//! `/outbox/<uuid>`. On the phone, `WatchListenerService` (Kotlin, in
//! `gen/android`) receives it, even when the app is closed, and hands its
//! JSON to [`apply`] through the JNI function in [`android`]; once that
//! succeeds the service deletes the item, which clears it from the watch too.

use app_core::DBManager;
use serde::Deserialize;

/// One request from the watch, as the JSON of its outbox item.
#[derive(Debug, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
enum WatchRequest {
    /// A new note; `created_at` is Unix milliseconds on the watch.
    Create { text: String, created_at: i64 },
}

/// What became of a request.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Stored.
    Applied,
    /// Already stored (delivered twice), or not a request this app can use
    /// (malformed, blank or from a newer watch app): nothing to do, and
    /// retrying would not change that.
    Skipped(String),
}

/// Apply one outbox item. `key` is the item's id, so an item delivered twice
/// is stored once. `Err` means the database failed: keep the item and retry.
pub async fn apply(db: &dyn DBManager, key: &str, json: &str) -> Result<Outcome, app_core::Error> {
    let request = match serde_json::from_str::<WatchRequest>(json) {
        Ok(request) => request,
        Err(e) => return Ok(Outcome::Skipped(format!("unreadable request: {e}"))),
    };
    match request {
        WatchRequest::Create { text, created_at } => {
            match db.import_note(key, &text, created_at).await {
                Ok(Some(_)) => Ok(Outcome::Applied),
                Ok(None) => Ok(Outcome::Skipped("already imported".into())),
                Err(app_core::Error::InvalidArgument(e)) => Ok(Outcome::Skipped(e)),
                Err(e) => Err(e),
            }
        }
    }
}

#[cfg(target_os = "android")]
pub use android::attach;

#[cfg(target_os = "android")]
mod android {
    use std::path::PathBuf;
    use std::sync::{Arc, OnceLock, RwLock};

    use app_core::{DBManager, LocalDBManager, ManagerConfig};
    use jni::objects::{JClass, JString};
    use jni::sys::jint;
    use jni::JNIEnv;
    use tauri::{AppHandle, Emitter, Manager};

    use super::{apply, Outcome};
    use crate::{notify::Notifier, AppState};

    /// The event the UI reloads its note list on (`ui/src/lib/api.ts`).
    const NOTES_CHANGED: &str = "notes-changed";

    /// The Tauri app, while this process runs one. The listener service may
    /// have started the process without it.
    static APP: RwLock<Option<AppHandle>> = RwLock::new(None);

    /// Let imports use the running app's database and tell it about new
    /// notes. Call from setup, once [`AppState`] is managed.
    pub fn attach(app: &AppHandle) {
        *APP.write().unwrap_or_else(|e| e.into_inner()) = Some(app.clone());
    }

    fn running_app() -> Option<AppHandle> {
        APP.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Runs the database calls; the listener service may run without the
    /// Tauri app, so this does not rely on Tauri's runtime.
    fn runtime() -> &'static tokio::runtime::Runtime {
        static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
        RUNTIME.get_or_init(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime for the watch bridge")
        })
    }

    /// The database when the Tauri app is not running, opened once per
    /// process. Should the app start later, its own connection next to this
    /// one is safe: the database is in WAL mode and writes run in immediate
    /// transactions.
    static DB: tokio::sync::OnceCell<LocalDBManager> = tokio::sync::OnceCell::const_new();

    async fn import(data_dir: PathBuf, key: String, json: String) -> Result<Outcome, String> {
        if let Some(app) = running_app() {
            let db: Arc<dyn DBManager> = app.state::<AppState>().0.db();
            return import_into(&*db, &key, &json).await;
        }
        let db = DB
            .get_or_try_init(|| LocalDBManager::open(ManagerConfig::new(&data_dir).db_path))
            .await
            .map_err(|e| e.to_string())?;
        import_into(db, &key, &json).await
    }

    async fn import_into(db: &dyn DBManager, key: &str, json: &str) -> Result<Outcome, String> {
        let outcome = apply(db, key, json).await.map_err(|e| e.to_string())?;
        if outcome == Outcome::Applied {
            // Looked up again: the app may have started during the import.
            if let Some(app) = running_app() {
                notes_changed(&app);
            }
        }
        Ok(outcome)
    }

    /// The note is stored by now, so a failure here is only logged.
    fn notes_changed(app: &AppHandle) {
        app.state::<Notifier>().changed();
        if let Err(e) = app.emit(NOTES_CHANGED, ()) {
            tracing::warn!("could not tell the UI about a watch note: {e}");
        }
    }

    /// `WatchBridge.importItem(dataDir, key, json)`: 1 stored, 0 nothing to do
    /// (delete the item either way), -1 failed (keep it and retry later).
    #[no_mangle]
    pub extern "system" fn Java_org_praeus_dulynoted_WatchBridge_importItem(
        mut env: JNIEnv,
        _class: JClass,
        data_dir: JString,
        key: JString,
        json: JString,
    ) -> jint {
        let mut string = |s: &JString| -> Option<String> { env.get_string(s).ok().map(Into::into) };
        let (Some(data_dir), Some(key), Some(json)) = (string(&data_dir), string(&key), string(&json))
        else {
            return -1;
        };
        let result = std::panic::catch_unwind(|| {
            runtime().block_on(import(PathBuf::from(data_dir), key, json))
        });
        match result {
            Ok(Ok(Outcome::Applied)) => 1,
            Ok(Ok(Outcome::Skipped(why))) => {
                tracing::info!("watch item skipped: {why}");
                0
            }
            Ok(Err(e)) => {
                tracing::warn!("watch item failed: {e}");
                -1
            }
            Err(_) => -1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::{LocalDBManager, NoteQuery};

    #[tokio::test]
    async fn creates_a_note_once() {
        let db = LocalDBManager::open_in_memory().await.unwrap();
        let json = r#"{"op":"create","text":"Call the dentist","created_at":1700000000000}"#;
        assert_eq!(apply(&db, "a", json).await.unwrap(), Outcome::Applied);
        assert!(matches!(apply(&db, "a", json).await.unwrap(), Outcome::Skipped(_)));

        let notes = db.list_notes(&NoteQuery::new()).await.unwrap().items;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].text, "Call the dentist");
        assert_eq!(notes[0].created_at, 1_700_000_000_000);
    }

    #[tokio::test]
    async fn skips_what_it_cannot_use() {
        let db = LocalDBManager::open_in_memory().await.unwrap();
        for json in [
            "not json",
            r#"{"op":"fly","text":"x","created_at":1}"#,
            r#"{"op":"create","text":"  ","created_at":1}"#,
        ] {
            assert!(matches!(apply(&db, json, json).await.unwrap(), Outcome::Skipped(_)), "{json}");
        }
        assert!(db.list_notes(&NoteQuery::new()).await.unwrap().items.is_empty());
    }
}
