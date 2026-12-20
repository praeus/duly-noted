//! Which reminders and nudges go out, against a real database.

use app_core::notifications::{self, Source, DAY_MS, HOUR_MS};
use app_core::{DBManager, LocalDBManager};
use serde_json::json;

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

async fn db_with_notes(texts: &[&str]) -> (LocalDBManager, Vec<i64>) {
    let db = LocalDBManager::open_in_memory().await.unwrap();
    let mut ids = Vec::new();
    for text in texts {
        ids.push(db.create_note(text).await.unwrap().id);
    }
    (db, ids)
}

/// One nudge a day at 10:00, about any note not notified about since then.
async fn nudge_daily(db: &LocalDBManager, enabled: bool) {
    db.update_settings(
        json!({"nudge": {"enabled": enabled, "times": ["10:00"], "quiet_hours": 0}}),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn due_reminders_and_a_nudge() {
    let (db, ids) = db_with_notes(&["dentist", "garden"]).await;
    nudge_daily(&db, true).await;
    let now = now();
    let r = db.add_reminder(ids[0], now - 1_000, None).await.unwrap();
    db.add_reminder(ids[1], now + HOUR_MS, None).await.unwrap();

    // A window with no nudge time in it: only the due reminder.
    let alerts = notifications::due(&db, now, now).await.unwrap();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].source, Source::Reminder { id: r.id });
    assert_eq!(alerts[0].body, "dentist");
    assert_eq!(alerts[0].at, now);

    // A whole day always holds 10:00 once: the reminder and a nudge.
    let alerts = notifications::due(&db, now - DAY_MS, now).await.unwrap();
    assert_eq!(alerts.len(), 2);
    assert_eq!(alerts[1].source, Source::Nudge);

    for alert in &alerts {
        alert.mark_sent(&db).await.unwrap();
    }
    let nudged = db.get_note(alerts[1].note_id).await.unwrap().unwrap();
    assert_eq!(nudged.notified_at, Some(now));
    assert!(notifications::due(&db, now, now).await.unwrap().is_empty());
}

#[tokio::test]
async fn done_and_deleted_notes_are_left_out() {
    let (db, ids) = db_with_notes(&["done", "deleted"]).await;
    nudge_daily(&db, true).await;
    let now = now();
    db.add_reminder(ids[0], now - 1_000, None).await.unwrap();
    db.add_reminder(ids[1], now - 1_000, None).await.unwrap();
    db.set_note_done(ids[0], true).await.unwrap();
    db.delete_note(ids[1]).await.unwrap();

    assert!(notifications::due(&db, now - DAY_MS, now)
        .await
        .unwrap()
        .is_empty());
    assert!(notifications::plan(&db, now, 7 * DAY_MS, 100)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        notifications::next_due(&db, now).await.unwrap().map(|_| ()),
        Some(())
    );
    nudge_daily(&db, false).await;
    assert_eq!(notifications::next_due(&db, now).await.unwrap(), None);
}

#[tokio::test]
async fn nudges_can_be_turned_off() {
    let (db, _) = db_with_notes(&["one"]).await;
    nudge_daily(&db, false).await;
    let now = now();
    assert!(notifications::due(&db, now - DAY_MS, now)
        .await
        .unwrap()
        .is_empty());
    assert!(notifications::plan(&db, now, 7 * DAY_MS, 100)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn next_due_is_the_sooner_of_reminder_and_nudge() {
    let (db, ids) = db_with_notes(&["one"]).await;
    nudge_daily(&db, true).await;
    let now = now();
    let nudge = notifications::next_due(&db, now).await.unwrap().unwrap();
    assert!(nudge > now && nudge <= now + DAY_MS);

    db.add_reminder(ids[0], now + 60_000, None).await.unwrap();
    assert_eq!(
        notifications::next_due(&db, now).await.unwrap(),
        Some(now + 60_000)
    );
}

#[tokio::test]
async fn plan_covers_the_horizon() {
    let (db, ids) = db_with_notes(&["a", "b", "c", "d"]).await;
    nudge_daily(&db, true).await;
    let now = now();
    let overdue = db.add_reminder(ids[0], now - HOUR_MS, None).await.unwrap();
    let soon = db.add_reminder(ids[1], now + HOUR_MS, None).await.unwrap();
    db.add_reminder(ids[2], now + 10 * DAY_MS, None)
        .await
        .unwrap();

    let plan = notifications::plan(&db, now, 3 * DAY_MS, 100)
        .await
        .unwrap();
    let reminders: Vec<_> = plan
        .iter()
        .filter_map(|a| match a.source {
            Source::Reminder { id } => Some((id, a.at)),
            Source::Nudge => None,
        })
        .collect();
    assert_eq!(reminders, [(overdue.id, now), (soon.id, now + HOUR_MS)]);

    // 10:00 comes round three times in three days, each with its own note.
    let mut nudged: Vec<_> = plan
        .iter()
        .filter(|a| a.source == Source::Nudge)
        .map(|a| a.note_id)
        .collect();
    assert_eq!(nudged.len(), 3);
    nudged.sort_unstable();
    nudged.dedup();
    assert_eq!(nudged.len(), 3);
    assert!(plan.windows(2).all(|w| w[0].at <= w[1].at));

    let capped = notifications::plan(&db, now, 3 * DAY_MS, 2).await.unwrap();
    assert_eq!(capped.len(), 2);
}

#[tokio::test]
async fn plan_does_not_repeat_a_nudge_note() {
    let (db, _) = db_with_notes(&["only"]).await;
    nudge_daily(&db, true).await;
    let plan = notifications::plan(&db, now(), 7 * DAY_MS, 100)
        .await
        .unwrap();
    assert_eq!(plan.len(), 1);
}

#[tokio::test]
async fn marking_a_deleted_note_is_not_an_error() {
    let (db, ids) = db_with_notes(&["gone"]).await;
    let now = now();
    db.add_reminder(ids[0], now - 1_000, None).await.unwrap();
    let alerts = notifications::due(&db, now, now).await.unwrap();
    db.purge_note(ids[0]).await.unwrap();
    alerts[0].mark_sent(&db).await.unwrap();
}

#[tokio::test]
async fn a_weekly_reminder_comes_back_next_week() {
    let (db, ids) = db_with_notes(&["bins out"]).await;
    let now = now();
    let r = db
        .add_reminder(ids[0], now - 1_000, Some(app_core::Repeat::Weekly))
        .await
        .unwrap();
    let alerts = notifications::due(&db, now, now).await.unwrap();
    assert_eq!(alerts[0].source, Source::Reminder { id: r.id });
    alerts[0].mark_sent(&db).await.unwrap();
    assert!(notifications::due(&db, now, now).await.unwrap().is_empty());

    let next = db.get_reminder(r.id).await.unwrap().unwrap();
    assert!(next.is_pending());
    assert!(next.remind_at > now + 6 * DAY_MS && next.remind_at <= now + 8 * DAY_MS);
}
