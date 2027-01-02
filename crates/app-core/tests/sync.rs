//! Syncing databases, with no network in between.

use std::time::Duration;

use app_core::sync::{Changes, SYNC_OVERLAP_MS};
use app_core::{DBManager, DeletedFilter, Error, LocalDBManager, Note, NoteQuery, Repeat, Theme};
use serde_json::json;

const WEEK: i64 = 7 * 24 * 3_600_000;

async fn pair() -> (LocalDBManager, LocalDBManager) {
    (
        LocalDBManager::open_in_memory().await.unwrap(),
        LocalDBManager::open_in_memory().await.unwrap(),
    )
}

/// Let the clock move on, so "later" is well defined.
async fn tick() {
    tokio::time::sleep(Duration::from_millis(3)).await;
}

/// What `to` is missing from `from`. Without the overlap, which would hide
/// changes that were skipped.
async fn pending(from: &LocalDBManager, to: &LocalDBManager) -> Changes {
    let device = from.device_id().await.unwrap();
    let since = to.last_sync(&device).await.unwrap();
    from.changes_since(since + SYNC_OVERLAP_MS).await.unwrap()
}

async fn sync(a: &LocalDBManager, b: &LocalDBManager) {
    let to_b = pending(a, b).await;
    let to_a = pending(b, a).await;
    b.apply_changes(&to_b).await.unwrap();
    a.apply_changes(&to_a).await.unwrap();
}

async fn notes(db: &LocalDBManager) -> Vec<Note> {
    db.list_notes(&NoteQuery::new()).await.unwrap().items
}

async fn texts(db: &LocalDBManager) -> Vec<String> {
    let mut texts: Vec<_> = notes(db).await.into_iter().map(|n| n.text).collect();
    texts.sort();
    texts
}

/// Everything a device holds, with what may differ between them left out.
async fn contents(db: &LocalDBManager) -> Vec<app_core::sync::SyncNote> {
    let mut all = db.changes_since(0).await.unwrap();
    for note in &mut all.notes {
        for r in note.reminders.values_mut() {
            r.notified_at = None;
            if r.repeat.is_some() {
                r.remind_at = 0;
            }
        }
    }
    all.notes.sort_by(|x, y| x.guid.cmp(&y.guid));
    all.notes
}

/// The two devices with one note, "milk", on both. Returns its two ids.
async fn synced_note() -> (LocalDBManager, LocalDBManager, i64, i64) {
    let (a, b) = pair().await;
    // Different ids on the two devices, as they would be.
    let other = b.create_note("other").await.unwrap().id;
    b.purge_note(other).await.unwrap();
    let id = a.create_note("milk").await.unwrap().id;
    sync(&a, &b).await;
    let there = notes(&b).await[0].id;
    assert_ne!(id, there);
    tick().await;
    (a, b, id, there)
}

#[tokio::test]
async fn first_sync_brings_both_sides_together() {
    let (a, b) = pair().await;
    let id = a.create_note("from a").await.unwrap().id;
    a.add_reminder(id, 5_000, Some(Repeat::Weekly))
        .await
        .unwrap();
    a.add_reminder_from_text(id, 6_000, "tomorrow")
        .await
        .unwrap();
    b.create_note("from b").await.unwrap();
    sync(&a, &b).await;

    assert_eq!(texts(&a).await, ["from a", "from b"]);
    assert_eq!(contents(&a).await, contents(&b).await);
    let hit = b.search_notes("a", &NoteQuery::new()).await.unwrap();
    let there = &hit.items[0].note;
    let reminders = b.reminders_for(there.id).await.unwrap();
    assert_eq!(reminders[0].repeat, Some(Repeat::Weekly));
    assert_eq!(reminders[1].phrase.as_deref(), Some("tomorrow"));
    // Search follows a synced edit.
    a.update_note(id, "changed").await.unwrap();
    sync(&a, &b).await;
    let query = NoteQuery::new();
    assert_eq!(b.search_notes("changed", &query).await.unwrap().total, 1);
}

#[tokio::test]
async fn the_last_save_wins() {
    let (a, b, id, there) = synced_note().await;
    b.update_note(there, "milk from b").await.unwrap();
    tick().await;
    a.update_note(id, "milk from a").await.unwrap();
    sync(&a, &b).await;
    assert_eq!(texts(&a).await, ["milk from a"]);
    assert_eq!(contents(&a).await, contents(&b).await);
    // Sent again, an old change does nothing.
    let all = a.changes_since(0).await.unwrap();
    b.update_note(there, "newer").await.unwrap();
    assert_eq!(b.apply_changes(&all).await.unwrap().changed, 0);
    assert_eq!(texts(&b).await, ["newer"]);
}

#[tokio::test]
async fn done_syncs_without_moving_the_note() {
    let (a, b, id, there) = synced_note().await;
    let before = b.get_note(there).await.unwrap().unwrap().note_changed_at;
    a.set_note_done(id, true).await.unwrap();
    sync(&a, &b).await;
    let note = b.get_note(there).await.unwrap().unwrap();
    assert_eq!((note.done, note.note_changed_at), (true, before));
    tick().await;
    b.set_note_done(there, false).await.unwrap();
    sync(&a, &b).await;
    assert!(!a.get_note(id).await.unwrap().unwrap().done);
}

#[tokio::test]
async fn the_later_of_edit_and_deletion_wins() {
    for delete_first in [true, false] {
        let (a, b, id, there) = synced_note().await;
        b.add_reminder(there, 9_000, None).await.unwrap();
        sync(&a, &b).await;
        if delete_first {
            a.delete_note(id).await.unwrap();
            tick().await;
            b.update_note(there, "oat milk").await.unwrap();
        } else {
            b.update_note(there, "oat milk").await.unwrap();
            tick().await;
            a.delete_note(id).await.unwrap();
        }
        sync(&a, &b).await;
        assert_eq!(contents(&a).await, contents(&b).await);
        assert_eq!(notes(&a).await.len(), usize::from(delete_first));
        assert_eq!(a.reminders_for(id).await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn deleting_and_restoring_reach_the_other_device() {
    let (a, b, id, there) = synced_note().await;
    a.delete_note(id).await.unwrap();
    sync(&a, &b).await;
    assert!(notes(&b).await.is_empty());
    tick().await;
    b.restore_note(there).await.unwrap();
    sync(&a, &b).await;
    assert_eq!(texts(&a).await, ["milk"]);
}

#[tokio::test]
async fn reminders_follow_the_later_change() {
    let (a, b, id, there) = synced_note().await;
    let r = a.add_reminder(id, 1_000, None).await.unwrap();
    let gone = a.add_reminder(id, 2_000, None).await.unwrap();
    sync(&a, &b).await;
    let on_b = b.reminders_for(there).await.unwrap();
    assert_eq!(on_b.len(), 2);

    a.delete_reminder(gone.id).await.unwrap();
    a.update_reminder(r.id, 3_000, None).await.unwrap();
    tick().await;
    b.update_reminder(on_b[0].id, 4_000, None).await.unwrap();
    sync(&a, &b).await;
    let on_a = a.reminders_for(id).await.unwrap();
    assert_eq!(on_a.len(), 1);
    // Same local id, so a notification still finds it.
    assert_eq!((on_a[0].id, on_a[0].remind_at), (r.id, 4_000));
    assert_eq!(contents(&a).await, contents(&b).await);

    // The same words on both devices make one reminder, not two.
    a.add_reminder_from_text(id, 8_000, "friday").await.unwrap();
    b.add_reminder_from_text(there, 8_000, "friday")
        .await
        .unwrap();
    sync(&a, &b).await;
    assert_eq!(a.reminders_for(id).await.unwrap().len(), 2);
    assert_eq!(contents(&a).await, contents(&b).await);
}

#[tokio::test]
async fn going_off_is_not_a_change() {
    let (a, b, id, there) = synced_note().await;
    let start = 1_700_000_000_000;
    let once = a.add_reminder(id, start, None).await.unwrap();
    let weekly = a
        .add_reminder(id, start, Some(Repeat::Weekly))
        .await
        .unwrap();
    tick().await;
    sync(&a, &b).await;
    for r in [&once, &weekly] {
        a.mark_reminder_notified(r.id, start).await.unwrap();
    }
    a.mark_note_notified(id, start).await.unwrap();
    assert!(pending(&a, &b).await.notes.is_empty());
    // It still goes off on the other device, even after another change.
    a.set_note_done(id, true).await.unwrap();
    a.set_note_done(id, false).await.unwrap();
    sync(&a, &b).await;
    assert_eq!(b.due_reminders(start).await.unwrap().len(), 2);
    for r in b.reminders_for(there).await.unwrap() {
        b.mark_reminder_notified(r.id, start + 2 * WEEK)
            .await
            .unwrap();
    }
    // And one that went off before the note arrived stays quiet.
    let late = a.create_note("late").await.unwrap().id;
    let r = a.add_reminder(late, start, None).await.unwrap();
    a.mark_reminder_notified(r.id, start).await.unwrap();
    sync(&a, &b).await;
    assert!(b.due_reminders(start).await.unwrap().is_empty());
}

#[tokio::test]
async fn refuses_other_versions_and_its_own_changes() {
    let (a, b, ..) = synced_note().await;
    let mut changes = a.changes_since(0).await.unwrap();
    assert!(matches!(
        a.apply_changes(&changes).await,
        Err(Error::InvalidArgument(_))
    ));
    changes.version += 1;
    assert!(matches!(
        b.apply_changes(&changes).await,
        Err(Error::InvalidArgument(_))
    ));
}

#[tokio::test]
async fn a_watch_note_that_arrives_late_is_sent() {
    let (a, b, ..) = synced_note().await;
    a.import_note("watch-1", "from the watch", 1_000)
        .await
        .unwrap();
    sync(&a, &b).await;
    assert_eq!(texts(&b).await, ["from the watch", "milk"]);
    assert_eq!(notes(&b).await[1].note_changed_at, 1_000);
}

#[tokio::test]
async fn settings_sync_by_section() {
    let (a, b) = pair().await;
    a.update_settings(json!({"nudge": {"times": ["18:00"]}, "llm": {"top_k": 9}}))
        .await
        .unwrap();
    b.update_settings(json!({"nudge": {"times": ["07:00"]}, "suggest": {"prompt": "Hi"}}))
        .await
        .unwrap();
    tick().await;
    // Later than the nudge times on `b`, which it leaves alone.
    a.update_settings(json!({"appearance": {"theme": "dark"}}))
        .await
        .unwrap();
    sync(&a, &b).await;
    let (on_a, on_b) = (
        a.get_settings().await.unwrap(),
        b.get_settings().await.unwrap(),
    );
    assert_eq!(on_a.nudge, on_b.nudge);
    assert_eq!(on_b.appearance.theme, Theme::Dark);
    assert_eq!(on_a.suggest.prompt, "Hi");
    assert_eq!((on_a.llm.top_k, on_b.llm.top_k), (9, 40));

    tick().await;
    b.update_settings(json!({"nudge": {"times": ["06:00"]}}))
        .await
        .unwrap();
    let report = a.apply_changes(&pending(&b, &a).await).await.unwrap();
    assert!(report.settings_changed);
    let times = a.get_settings().await.unwrap().nudge.times;
    assert_eq!(times, ["06:00".parse().unwrap()]);
    let report = a.apply_changes(&pending(&b, &a).await).await.unwrap();
    assert!(!report.settings_changed);

    // A reset is a change like any other.
    tick().await;
    a.reset_settings().await.unwrap();
    sync(&a, &b).await;
    let on_b = b.get_settings().await.unwrap();
    assert_eq!((on_b.nudge, on_b.suggest), Default::default());
}

/// Random edits on both devices, with syncs that are lost, repeated or
/// one-sided, must still leave both with the same notes.
#[tokio::test]
async fn random_changes_end_up_the_same() {
    for seed in 1..=40u64 {
        let (a, b) = pair().await;
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut next = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut stale: Option<Changes> = None;
        let all = NoteQuery::new().deleted(DeletedFilter::Include);
        for step in 0..120 {
            let on_a = next(2) == 0;
            let (db, other) = if on_a { (&a, &b) } else { (&b, &a) };
            let notes = db.list_notes(&all).await.unwrap().items;
            let note = match notes.len() as u64 {
                0 => db.create_note(&format!("{seed} {step}")).await.unwrap(),
                n => notes[next(n) as usize].clone(),
            };
            let reminders = db.reminders_for(note.id).await.unwrap();
            let reminder = reminders.first();
            match next(14) {
                0 => drop(db.create_note(&format!("new {step}")).await.unwrap()),
                1..=3 => {
                    let text = format!("edit {}", next(5));
                    db.update_note(note.id, &text).await.unwrap();
                }
                4 => drop(db.set_note_done(note.id, !note.done).await.unwrap()),
                5 => drop(db.delete_note(note.id).await.unwrap()),
                6 => drop(db.restore_note(note.id).await.unwrap()),
                8 => {
                    let at = 1_000 + next(3) as i64;
                    // Like the app, never two at one time.
                    if reminders.iter().all(|r| r.remind_at != at) {
                        db.add_reminder_from_text(note.id, at, "soon")
                            .await
                            .unwrap();
                    }
                }
                9 => drop(db.add_reminder(note.id, 5, Some(Repeat::Weekly)).await),
                10 => {
                    if let Some(r) = reminder {
                        let at = next(9) as i64;
                        db.update_reminder(r.id, at, None).await.unwrap();
                        db.mark_reminder_notified(r.id, 10).await.unwrap();
                    }
                }
                11 => {
                    if let Some(r) = reminder {
                        db.delete_reminder(r.id).await.unwrap();
                    }
                }
                _ => {
                    let changes = pending(other, db).await;
                    if next(3) > 0 {
                        db.apply_changes(&changes).await.unwrap();
                    }
                    // Now and then, an old message once more.
                    if let Some(old) = &stale {
                        if old.from != db.device_id().await.unwrap() {
                            db.apply_changes(old).await.unwrap();
                        }
                    }
                    stale = Some(changes);
                }
            }
        }
        sync(&a, &b).await;
        assert_eq!(contents(&a).await, contents(&b).await, "seed {seed}");
        // The full-text index kept up.
        for db in [&a, &b] {
            for note in db.list_notes(&all).await.unwrap().items {
                let hits = db.search_notes(&note.text, &all).await.unwrap();
                assert!(hits.items.iter().any(|h| h.note.id == note.id));
            }
        }
    }
}

#[tokio::test]
async fn changes_are_passed_on_however_old() {
    let (a, b, id, _) = synced_note().await;
    let c = LocalDBManager::open_in_memory().await.unwrap();
    sync(&b, &c).await;
    let theme = json!({"appearance": {"theme": "dark"}});
    a.update_note(id, "from a").await.unwrap();
    a.update_settings(theme).await.unwrap();
    tick().await;
    // After the change, but before `b` knows of it.
    sync(&b, &c).await;
    tick().await;
    sync(&a, &b).await;
    sync(&b, &c).await;
    assert_eq!(texts(&c).await, ["from a"]);
    let settings = c.get_settings().await.unwrap();
    assert_eq!(settings.appearance.theme, Theme::Dark);

    // It stops there: once all have it, nothing is new to anyone.
    for (x, y) in [(&a, &b), (&b, &c), (&a, &c)] {
        let report = y.apply_changes(&pending(x, y).await).await.unwrap();
        assert_eq!(report, Default::default());
    }

    // Pairing again asks that one device for everything, not the others.
    let (from_a, from_b) = (a.device_id().await.unwrap(), b.device_id().await.unwrap());
    c.forget_last_sync(&from_b).await.unwrap();
    assert_eq!(c.last_sync(&from_b).await.unwrap(), 0);
    assert!(c.last_sync(&from_a).await.unwrap() > 0);
}

/// Three devices that only ever sync in pairs, and seldom, end up the same.
#[tokio::test]
async fn random_changes_on_three_devices_end_up_the_same() {
    for seed in 1..=40u64 {
        let (a, b) = pair().await;
        let c = LocalDBManager::open_in_memory().await.unwrap();
        let all = [&a, &b, &c];
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut next = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n) as usize
        };
        for step in 0..120 {
            let i = next(3);
            let db = all[i];
            let query = NoteQuery::new().deleted(DeletedFilter::Include);
            let notes = db.list_notes(&query).await.unwrap().items;
            if notes.is_empty() {
                db.create_note(&format!("{seed} {step}")).await.unwrap();
                continue;
            }
            let note = &notes[next(notes.len() as u64)];
            let reminders = db.reminders_for(note.id).await.unwrap();
            match next(9) {
                0 => drop(db.create_note(&format!("new {step}")).await.unwrap()),
                1 | 2 => {
                    let text = format!("edit {step}");
                    db.update_note(note.id, &text).await.unwrap();
                }
                3 => drop(db.delete_note(note.id).await.unwrap()),
                4 => drop(db.set_note_done(note.id, !note.done).await.unwrap()),
                5 if reminders.is_empty() => {
                    db.add_reminder_from_text(note.id, 1_000, "soon")
                        .await
                        .unwrap();
                }
                6 => {
                    if let Some(r) = reminders.first() {
                        db.delete_reminder(r.id).await.unwrap();
                    }
                }
                _ => sync(db, all[(i + 1 + next(2)) % 3]).await,
            }
        }
        // `b` carries what `a` and `c` have to each other.
        for (x, y) in [(&a, &b), (&b, &c), (&a, &b)] {
            sync(x, y).await;
        }
        assert_eq!(contents(&a).await, contents(&b).await, "seed {seed}");
        assert_eq!(contents(&b).await, contents(&c).await, "seed {seed}");
    }
}
