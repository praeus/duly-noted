//! How the two devices' versions of a note become one: the last save wins.
//!
//! Both devices merge on their own and must arrive at the same result, so
//! everything here depends only on the two versions, never on which one is
//! local, on the clock, or on the order changes arrive in.
//!
//! * Text goes by `modified_at`, done and deleted by `status_at`, so an edit
//!   on one device does not undo "done" on the other.
//! * An edit later than the deletion brings a note back.
//! * Reminders: each on its own, by its `modified_at` or deletion time.

use std::cmp::Ordering;
use std::collections::BTreeMap;

pub use app_surface::sync::*;

/// Merge two versions of the same note.
pub fn merge(a: &SyncNote, b: &SyncNote) -> SyncNote {
    let text = if (a.modified_at, &a.text) >= (b.modified_at, &b.text) {
        a
    } else {
        b
    };
    let (deleted, done) = match a.status_at.cmp(&b.status_at) {
        Ordering::Greater => (a.deleted, a.done),
        Ordering::Less => (b.deleted, b.done),
        Ordering::Equal => (a.deleted || b.deleted, a.done || b.done),
    };
    let status_at = a.status_at.max(b.status_at);
    let (reminders, deleted_reminders) = merge_reminders(a, b);
    SyncNote {
        guid: a.guid.clone(),
        text: text.text.clone(),
        created_at: a.created_at.min(b.created_at),
        modified_at: text.modified_at,
        deleted: deleted && text.modified_at <= status_at,
        done,
        status_at,
        reminders,
        deleted_reminders,
    }
}

type Reminders = (BTreeMap<String, SyncReminder>, BTreeMap<String, i64>);

fn merge_reminders(a: &SyncNote, b: &SyncNote) -> Reminders {
    let mut deleted = a.deleted_reminders.clone();
    for (guid, at) in &b.deleted_reminders {
        let mine = deleted.entry(guid.clone()).or_insert(*at);
        *mine = (*mine).max(*at);
    }
    // On a tie `a` stays: the same change, which may since have gone off (and
    // moved on, if weekly) at different times on the two devices.
    let mut live = a.reminders.clone();
    for (guid, theirs) in &b.reminders {
        match live.get(guid) {
            Some(mine) if change_key(mine) >= change_key(theirs) => {}
            _ => {
                live.insert(guid.clone(), theirs.clone());
            }
        }
    }
    live.retain(|guid, r| match deleted.get(guid) {
        Some(at) if *at >= r.modified_at => false,
        _ => {
            deleted.remove(guid);
            true
        }
    });

    // The same date written on both devices gave each its own reminder.
    let mut seen: Vec<(String, i64)> = Vec::new();
    live.retain(|guid, r| {
        let Some(phrase) = &r.phrase else { return true };
        let key = (phrase.clone(), r.remind_at);
        if seen.contains(&key) {
            deleted.insert(guid.clone(), r.modified_at);
            return false;
        }
        seen.push(key);
        true
    });
    (live, deleted)
}

/// Orders versions of a reminder. Edits of the same millisecond are told apart
/// by what they set, but not by the time of a weekly one, which moves on.
fn change_key(r: &SyncReminder) -> (i64, bool, i64) {
    let weekly = r.repeat.is_some();
    (r.modified_at, weekly, if weekly { 0 } else { r.remind_at })
}

/// Whether a note outlives its removal on the other device, because it was
/// changed later.
pub fn survives(note: &SyncNote, purged: &PurgedNote) -> bool {
    note.modified_at.max(note.status_at) > purged.purged_at
}
