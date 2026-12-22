//! Syncing two databases, with no network in between.

use std::time::Duration;

use app_core::sync::Changes;
use app_core::{DBManager, DeletedFilter, Error, LocalDBManager, Note, NoteQuery, Repeat};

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

/// What `to` is still missing from `from`.
async fn pending(from: &LocalDBManager, to: &LocalDBManager, limit: u32) -> Changes {
    let since = to
        .sync_cursor(&from.device_id().await.unwrap())
        .await
        .unwrap();
    from.changes_since(since, limit).await.unwrap()
}

/// Sync until neither has anything new. Returns how many copies were kept.
async fn sync(a: &LocalDBManager, b: &LocalDBManager) -> u32 {
    let mut copies = 0;
    for _ in 0..200 {
        let to_b = pending(a, b, 3).await;
        let to_a = pending(b, a, 3).await;
        if [&to_a, &to_b]
            .iter()
            .all(|c| c.notes.is_empty() && c.purged.is_empty())
        {
            return copies;
        }
        copies += b.apply_changes(&to_b).await.unwrap().copies;
        copies += a.apply_changes(&to_a).await.unwrap().copies;
    }
    panic!("the devices keep sending each other changes");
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
async fn contents(db: &LocalDBManager) -> (Vec<app_core::sync::SyncNote>, Vec<String>) {
    let mut all = db.changes_since(0, 100_000).await.unwrap();
    for note in &mut all.notes {
        for r in note.reminders.values_mut() {
            r.notified_at = None;
            if r.repeat.is_some() {
                r.remind_at = 0;
            }
        }
    }
    all.notes.sort_by(|x, y| x.guid.cmp(&y.guid));
    let mut purged: Vec<_> = all.purged.into_iter().map(|p| p.guid).collect();
    purged.sort();
    (all.notes, purged)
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
    assert_eq!(sync(&a, &b).await, 0);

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
async fn an_edit_replaces_the_text_it_was_made_from() {
    let (a, b, id, there) = synced_note().await;
    a.update_note(id, "milk, eggs").await.unwrap();
    a.update_note(id, "milk, eggs, tea").await.unwrap();
    assert_eq!(sync(&a, &b).await, 0);
    b.update_note(there, "milk, tea").await.unwrap();
    assert_eq!(sync(&a, &b).await, 0);
    assert_eq!(texts(&a).await, ["milk, tea"]);
    assert_eq!(contents(&a).await, contents(&b).await);
}

#[tokio::test]
async fn editing_while_a_sync_is_under_way_makes_no_copy() {
    let (a, b, id, there) = synced_note().await;
    a.update_note(id, "one").await.unwrap();
    let first = pending(&a, &b, 100).await;
    a.update_note(id, "two").await.unwrap();
    b.apply_changes(&first).await.unwrap();
    b.update_note(there, "one!").await.unwrap();
    a.update_note(id, "one").await.unwrap();
    // "one!" was made from "one", and `a` went on to "two" meanwhile: those
    // are apart. But resending what `b` already built on is not.
    let report = b.apply_changes(&first).await.unwrap();
    assert_eq!((report.changed, report.copies), (0, 0));
    assert_eq!(texts(&b).await, ["one!"]);
}

#[tokio::test]
async fn texts_edited_on_both_are_both_kept() {
    let (a, b, id, there) = synced_note().await;
    a.update_note(id, "milk from a").await.unwrap();
    tick().await;
    b.update_note(there, "milk from b").await.unwrap();
    sync(&a, &b).await;
    assert_eq!(texts(&a).await, ["milk from a", "milk from b"]);
    assert_eq!(contents(&a).await, contents(&b).await);
    // The later edit keeps the note's place.
    let note = a.get_note(id).await.unwrap().unwrap();
    assert_eq!(note.text, "milk from b");

    // The same edit on both is no conflict.
    a.update_note(id, "same").await.unwrap();
    b.update_note(there, "same").await.unwrap();
    assert_eq!(sync(&a, &b).await, 0);
}

#[tokio::test]
async fn done_survives_an_edit_on_the_other_device() {
    let (a, b, id, there) = synced_note().await;
    let before = a.get_note(id).await.unwrap().unwrap().modified_at;
    a.set_note_done(id, true).await.unwrap();
    assert_eq!(a.get_note(id).await.unwrap().unwrap().modified_at, before);
    tick().await;
    b.update_note(there, "oat milk").await.unwrap();
    sync(&a, &b).await;
    for (db, id) in [(&a, id), (&b, there)] {
        let note = db.get_note(id).await.unwrap().unwrap();
        assert_eq!((note.text.as_str(), note.done), ("oat milk", true));
    }
    tick().await;
    b.set_note_done(there, false).await.unwrap();
    sync(&a, &b).await;
    assert!(!a.get_note(id).await.unwrap().unwrap().done);
}

#[tokio::test]
async fn an_edited_note_outlives_its_deletion() {
    // Deleting before or after the edit, to the trash or for good.
    for (delete_first, purge) in [(true, false), (false, false), (true, true), (false, true)] {
        let (a, b, id, there) = synced_note().await;
        b.add_reminder(there, 9_000, None).await.unwrap();
        sync(&a, &b).await;
        if !delete_first {
            b.update_note(there, "oat milk").await.unwrap();
            tick().await;
        }
        if purge {
            a.purge_note(id).await.unwrap();
        } else {
            a.delete_note(id).await.unwrap();
        }
        if delete_first {
            tick().await;
            b.update_note(there, "oat milk").await.unwrap();
        }
        assert_eq!(sync(&a, &b).await, 0);
        assert_eq!(texts(&a).await, ["oat milk"]);
        assert_eq!(contents(&a).await, contents(&b).await);
        let back = &notes(&a).await[0];
        assert_eq!(a.reminders_for(back.id).await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn deleted_notes_do_not_come_back() {
    let (a, b, id, there) = synced_note().await;
    a.delete_note(id).await.unwrap();
    sync(&a, &b).await;
    assert!(notes(&b).await.is_empty());
    let trash = NoteQuery::new().deleted(DeletedFilter::Only);
    assert_eq!(b.list_notes(&trash).await.unwrap().total, 1);

    assert_eq!(b.purge_deleted().await.unwrap(), 1);
    sync(&a, &b).await;
    assert_eq!(a.get_note(id).await.unwrap(), None);
    // Not even when everything is sent again.
    a.forget_device(&b.device_id().await.unwrap())
        .await
        .unwrap();
    b.forget_device(&a.device_id().await.unwrap())
        .await
        .unwrap();
    sync(&a, &b).await;
    assert_eq!(a.get_note(id).await.unwrap(), None);
    assert_eq!(b.get_note(there).await.unwrap(), None);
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
    sync(&a, &b).await;
    for r in [&once, &weekly] {
        a.mark_reminder_notified(r.id, start).await.unwrap();
    }
    assert!(pending(&a, &b, 100).await.notes.is_empty());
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
    let mut changes = a.changes_since(0, 100).await.unwrap();
    assert!(matches!(
        a.apply_changes(&changes).await,
        Err(Error::InvalidArgument(_))
    ));
    changes.version += 1;
    assert!(matches!(
        b.apply_changes(&changes).await,
        Err(Error::InvalidArgument(_))
    ));
    // A number never reached means a restored database: send everything.
    assert_eq!(a.changes_since(9_999, 100).await.unwrap().notes.len(), 1);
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
                7 => drop(db.purge_note(note.id).await.unwrap()),
                8 => {
                    let at = 1_000 + next(3) as i64;
                    db.add_reminder_from_text(note.id, at, "soon")
                        .await
                        .unwrap();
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
                    let changes = pending(other, db, 1 + next(4) as u32).await;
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
