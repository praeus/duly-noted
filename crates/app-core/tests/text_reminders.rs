//! Reminders found in a note's text, kept in step with edits.

use app_core::text_reminders::sync_at;
use app_core::{DBManager, LocalDBManager, Note};
use chrono::{DateTime, FixedOffset, TimeZone};
use serde_json::json;

/// Sunday, Dec 20 2026, 10:30 at UTC-5.
fn now() -> DateTime<FixedOffset> {
    FixedOffset::west_opt(5 * 3600)
        .unwrap()
        .with_ymd_and_hms(2026, 12, 20, 10, 30, 0)
        .unwrap()
}

/// Local "YYYY-MM-DD HH:MM" for Unix milliseconds.
fn local(ms: i64) -> String {
    now()
        .timezone()
        .timestamp_millis_opt(ms)
        .unwrap()
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

async fn reminders(db: &LocalDBManager, note: &Note) -> Vec<(String, Option<String>)> {
    db.reminders_for(note.id)
        .await
        .unwrap()
        .into_iter()
        .map(|r| (local(r.remind_at), r.phrase))
        .collect()
}

async fn save(db: &LocalDBManager, note: &Note, text: &str) -> Note {
    let updated = db.update_note(note.id, text).await.unwrap();
    sync_at(db, &updated, Some(&note.text), now())
        .await
        .unwrap();
    updated
}

fn r(at: &str, phrase: &str) -> (String, Option<String>) {
    (at.into(), Some(phrase.into()))
}

#[tokio::test]
async fn new_note_gets_reminders() {
    let db = LocalDBManager::open_in_memory().await.unwrap();
    let note = db
        .create_note("Dentist Tuesday at 3pm, call Bob tomorrow")
        .await
        .unwrap();
    let added = sync_at(&db, &note, None, now()).await.unwrap();
    assert_eq!(added.len(), 2);
    assert_eq!(
        reminders(&db, &note).await,
        [
            r("2026-12-21 09:00", "tomorrow"),
            r("2026-12-22 15:00", "Tuesday at 3pm")
        ]
    );
}

#[tokio::test]
async fn past_and_duplicate_times_are_skipped() {
    let db = LocalDBManager::open_in_memory().await.unwrap();
    let note = db
        .create_note("today at 9am; tomorrow and tomorrow at 9")
        .await
        .unwrap();
    sync_at(&db, &note, None, now()).await.unwrap();
    // 9am today has passed; "tomorrow" and "tomorrow at 9" are the same time.
    assert_eq!(
        reminders(&db, &note).await,
        [r("2026-12-21 09:00", "tomorrow")]
    );
}

#[tokio::test]
async fn edits_add_and_remove_only_what_changed() {
    let db = LocalDBManager::open_in_memory().await.unwrap();
    let note = db.create_note("call Bob tomorrow").await.unwrap();
    sync_at(&db, &note, None, now()).await.unwrap();

    // A reminder the user deleted stays deleted while its words stay.
    let first = db.reminders_for(note.id).await.unwrap()[0].clone();
    db.delete_reminder(first.id).await.unwrap();
    let note = save(&db, &note, "call Bob tomorrow about the car").await;
    assert!(reminders(&db, &note).await.is_empty());

    // New words add one; removed words take theirs away.
    let note = save(&db, &note, "call Bob tomorrow about the car, then Friday").await;
    assert_eq!(
        reminders(&db, &note).await,
        [r("2026-12-25 09:00", "Friday")]
    );
    let note = save(
        &db,
        &note,
        "call Bob tomorrow about the car, then Saturday at 10",
    )
    .await;
    assert_eq!(
        reminders(&db, &note).await,
        [r("2026-12-26 10:00", "Saturday at 10")]
    );

    // A reminder moved by hand is the user's: edits leave it alone.
    let moved = db.reminders_for(note.id).await.unwrap()[0].clone();
    let moved = db
        .update_reminder(moved.id, moved.remind_at + 3_600_000, None)
        .await
        .unwrap();
    assert_eq!(moved.phrase, None);
    let note = save(&db, &note, "call Bob").await;
    assert_eq!(
        reminders(&db, &note).await,
        [("2026-12-26 11:00".into(), None)]
    );
}

#[tokio::test]
async fn setting_off_or_done_note_adds_nothing() {
    let db = LocalDBManager::open_in_memory().await.unwrap();
    db.update_settings(json!({ "reminders": { "from_text": false } }))
        .await
        .unwrap();
    let note = db.create_note("call Bob tomorrow").await.unwrap();
    assert!(sync_at(&db, &note, None, now()).await.unwrap().is_empty());

    db.update_settings(json!({ "reminders": { "from_text": true, "default_time": "07:15" } }))
        .await
        .unwrap();
    let done = db.set_note_done(note.id, true).await.unwrap();
    assert!(sync_at(&db, &done, None, now()).await.unwrap().is_empty());
    let note = db.set_note_done(note.id, false).await.unwrap();
    sync_at(&db, &note, None, now()).await.unwrap();
    assert_eq!(
        reminders(&db, &note).await,
        [r("2026-12-21 07:15", "tomorrow")]
    );
}
