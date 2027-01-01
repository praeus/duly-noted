//! Sends the reminder and nudge notifications that
//! [`app_core::notifications`] picks.
//!
//! - Desktop: a task wakes at each reminder or nudge time and shows what is
//!   due. It runs while the app is open or hidden in the tray (see `tray.rs`).
//! - Android: the OS holds the next week of notifications, so they fire with
//!   the app closed and survive a reboot. Each sync records the ones that went
//!   out since the last, then schedules the week again.

use std::sync::Arc;
use std::time::Duration;

use app_core::notifications::{self, Alert};
use app_core::DBManager;
use app_sync::SyncService;
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::Notify;

/// Managed state: commands call [`Notifier::changed`] after changing notes,
/// reminders or settings.
pub struct Notifier {
    schedule: Arc<Notify>,
    sync: SyncService,
}

impl Notifier {
    /// Something changed on this device: work out the schedule again, and
    /// sync.
    pub fn changed(&self) {
        self.reschedule();
        self.sync.changed();
    }

    /// Work out the schedule again, after a change from the other device.
    pub fn reschedule(&self) {
        self.schedule.notify_one();
    }
}

/// Start sending notifications. Call once, from setup.
pub fn start(app: &AppHandle, db: Arc<dyn DBManager>, sync: SyncService) {
    let changed = Arc::new(Notify::new());
    app.manage(Notifier {
        schedule: changed.clone(),
        sync,
    });
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        #[cfg(desktop)]
        desktop::run(app, db, changed).await;
        #[cfg(mobile)]
        mobile::run(app, db, changed).await;
    });
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn builder(
    app: &AppHandle,
    alert: &Alert,
) -> tauri_plugin_notification::NotificationBuilder<tauri::Wry> {
    let builder = app
        .notification()
        .builder()
        .title(&alert.title)
        .body(&alert.body)
        // Android: shows the whole text when expanded (without it, the
        // expanded view is an empty list).
        .large_body(&alert.body);
    // Android: the note glyph from res/drawable (the default is a generic
    // "i"). On desktop an icon is an image path, so leave it out there.
    #[cfg(mobile)]
    let builder = builder.icon("ic_stat_note");
    builder
}

#[cfg(desktop)]
mod desktop {
    use super::*;

    /// Look again at least this often, in case the clock jumped (sleep,
    /// time zone change) while waiting.
    const MAX_WAIT_MS: i64 = 60_000;
    /// And no more often than this, should the database keep failing.
    const MIN_WAIT_MS: i64 = 1_000;

    pub async fn run(app: AppHandle, db: Arc<dyn DBManager>, changed: Arc<Notify>) {
        // Nudge times missed while the app was not running are skipped;
        // overdue reminders still go out.
        let mut last = now_ms();
        loop {
            let now = now_ms();
            match notifications::due(&*db, last, now).await {
                Ok(alerts) => {
                    for alert in alerts {
                        if let Err(e) = builder(&app, &alert).show() {
                            tracing::warn!("notification failed: {e}");
                        }
                        if let Err(e) = alert.mark_sent(&*db).await {
                            tracing::warn!("could not record a notification: {e}");
                        }
                    }
                    last = now;
                }
                Err(e) => tracing::warn!("could not check for notifications: {e}"),
            }
            let next = notifications::next_due(&*db, now).await.ok().flatten();
            let wait = next
                .map_or(MAX_WAIT_MS, |at| at - now_ms())
                .clamp(MIN_WAIT_MS, MAX_WAIT_MS);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(wait as u64)) => {}
                _ = changed.notified() => {}
            }
        }
    }
}

#[cfg(mobile)]
mod mobile {
    use std::path::PathBuf;

    use serde::{Deserialize, Serialize};
    use tauri::plugin::PermissionState;
    use tauri_plugin_notification::Schedule;

    use super::*;
    use app_core::notifications::{Source, DAY_MS, MINUTE_MS};

    /// How far ahead the OS is given notifications.
    const HORIZON_MS: i64 = 7 * DAY_MS;
    /// Most notifications handed to the OS at once (Android allows 500
    /// alarms per app).
    const MAX_SCHEDULED: usize = 200;
    /// Sync this often while the app runs, so the week ahead stays full.
    const RESYNC_MS: i64 = 15 * MINUTE_MS;

    /// A notification handed to the OS, remembered until its time passes.
    #[derive(Serialize, Deserialize)]
    struct Scheduled {
        id: i32,
        alert: Alert,
    }

    pub async fn run(app: AppHandle, db: Arc<dyn DBManager>, changed: Arc<Notify>) {
        // Android 13 and later ask the user once.
        if !matches!(
            app.notification().permission_state(),
            Ok(PermissionState::Granted)
        ) {
            if let Err(e) = app.notification().request_permission() {
                tracing::warn!("could not ask for notification permission: {e}");
            }
        }
        loop {
            if let Err(e) = sync(&app, &*db).await {
                tracing::warn!("could not schedule notifications: {e}");
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(RESYNC_MS as u64)) => {}
                _ = changed.notified() => {}
            }
        }
    }

    fn state_file(app: &AppHandle) -> tauri::Result<PathBuf> {
        Ok(app
            .path()
            .app_data_dir()?
            .join("scheduled-notifications.json"))
    }

    /// Ids stay clear of each other: reminders by their id, nudges above.
    fn notification_id(alert: &Alert, index: usize) -> i32 {
        const NUDGES: i64 = 1_000_000_000;
        match alert.source {
            Source::Reminder { id } => (1 + id.rem_euclid(NUDGES - 1)) as i32,
            Source::Nudge => (NUDGES + index as i64) as i32,
        }
    }

    async fn sync(app: &AppHandle, db: &dyn DBManager) -> Result<(), Box<dyn std::error::Error>> {
        let now = now_ms();
        let path = state_file(app)?;
        let previous: Vec<Scheduled> = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();

        // What the OS showed since the last sync goes on record; the rest is
        // cancelled and planned again from the notes as they are now.
        for s in &previous {
            if s.alert.at <= now {
                s.alert.mark_sent(db).await?;
            }
        }
        let ids: Vec<i32> = previous.iter().map(|s| s.id).collect();
        if !ids.is_empty() {
            app.notification().cancel(ids)?;
        }

        let mut scheduled = Vec::new();
        for (index, alert) in notifications::plan(db, now, HORIZON_MS, MAX_SCHEDULED)
            .await?
            .into_iter()
            .enumerate()
        {
            let id = notification_id(&alert, index);
            let notification = builder(app, &alert).id(id).auto_cancel();
            if alert.at <= now {
                notification.show()?;
                alert.mark_sent(db).await?;
                continue;
            }
            let date =
                time::OffsetDateTime::from_unix_timestamp_nanos(alert.at as i128 * 1_000_000)?;
            notification
                .schedule(Schedule::At {
                    date,
                    repeating: false,
                    allow_while_idle: true,
                })
                .show()?;
            scheduled.push(Scheduled { id, alert });
        }
        std::fs::write(&path, serde_json::to_vec(&scheduled)?)?;
        tracing::info!("{} notifications scheduled", scheduled.len());
        Ok(())
    }
}
