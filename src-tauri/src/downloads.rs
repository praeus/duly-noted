//! Model download progress for the Android download service.
//!
//! Android closes the connections of an app that is not on screen, unless it
//! runs a foreground service. `ModelDownloadService` (Kotlin, in
//! `gen/android`) is one: a thread of it waits in [`android`]'s JNI function
//! for the progress to change, and it runs, with a notification, while there
//! is a download.

use app_core::models::Download;

/// No download under way.
const NONE: i32 = -1;
/// Downloading, but how much is left is not known (yet).
const UNKNOWN: i32 = -2;

/// The progress of all downloads together: a percentage, [`NONE`] or
/// [`UNKNOWN`].
fn progress(downloads: &[Download]) -> i32 {
    if downloads.is_empty() {
        return NONE;
    }
    let downloaded: u64 = downloads.iter().map(|d| d.downloaded).sum();
    match downloads.iter().map(|d| d.total).sum::<Option<u64>>() {
        Some(total) if total > 0 => (100 * downloaded / total).min(100) as i32,
        _ => UNKNOWN,
    }
}

#[cfg(target_os = "android")]
mod android {
    use std::sync::Mutex;

    use app_core::models::{downloads, Download};
    use jni::objects::JClass;
    use jni::sys::jint;
    use jni::JNIEnv;
    use tokio::sync::watch;

    use super::{progress, NONE};

    /// The service's thread should stop asking.
    const STOPPED: jint = -3;

    /// What the last call returned, and the downloads it looked at.
    static LAST: Mutex<Option<(i32, watch::Receiver<Vec<Download>>)>> = Mutex::new(None);

    /// Wait until the progress differs from the last call's.
    fn next() -> jint {
        let Ok(mut last) = LAST.lock() else {
            return STOPPED;
        };
        let (last, rx) = last.get_or_insert_with(|| (NONE, downloads()));
        loop {
            let now = progress(&rx.borrow_and_update());
            if now != *last {
                *last = now;
                return now;
            }
            if futures::executor::block_on(rx.changed()).is_err() {
                return STOPPED;
            }
        }
    }

    /// `DownloadBridge.nextProgress()`: blocks until the progress changes.
    #[no_mangle]
    pub extern "system" fn Java_org_praeus_dulynoted_DownloadBridge_nextProgress(
        _env: JNIEnv,
        _class: JClass,
    ) -> jint {
        std::panic::catch_unwind(next).unwrap_or(STOPPED)
    }
}
