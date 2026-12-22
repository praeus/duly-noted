//! How the two devices' versions of a note become one.
//!
//! Both devices merge on their own and must arrive at the same result, so
//! everything here depends only on the two versions, never on which one is
//! local, on the clock, or on the order changes arrive in.
//!
//! * Text: an edit made with the other text in view replaces it. If both
//!   were edited apart, the later one wins and the other is kept as a new
//!   note.
//! * Done and deleted: the later change wins, whatever happened to the text.
//!   But a note deleted without having seen an edit is kept, with the edit.
//! * Reminders: each on its own, the later change (or deletion) wins.

use std::collections::BTreeMap;

pub use app_surface::sync::*;
use uuid::Uuid;

/// Merge two versions of the same note. The second result is a new note
/// holding the text that lost, if both were edited apart.
pub fn merge(a: &SyncNote, b: &SyncNote) -> (SyncNote, Option<SyncNote>) {
    let a_has_b = a.text_version.includes(&b.text_version);
    let b_has_a = b.text_version.includes(&a.text_version);
    let mut copy = None;
    let text = if a.text == b.text {
        if a.modified_at >= b.modified_at {
            a
        } else {
            b
        }
    } else if a_has_b != b_has_a {
        if a_has_b {
            a
        } else {
            b
        }
    } else if a.deleted != b.deleted {
        // Only the text still in use matters.
        if b.deleted {
            a
        } else {
            b
        }
    } else {
        let (winner, loser) = if (a.modified_at, &a.text) >= (b.modified_at, &b.text) {
            (a, b)
        } else {
            (b, a)
        };
        if !a.deleted {
            copy = Some(copy_of(loser));
        }
        winner
    };

    let (status, other) = if status_key(a) >= status_key(b) {
        (a, b)
    } else {
        (b, a)
    };
    let (mut deleted, mut done, mut status_at) = (status.deleted, status.done, status.status_at);
    let unseen_edit =
        other.text != status.text && !status.text_version.includes(&other.text_version);
    if deleted && !other.deleted && unseen_edit {
        deleted = false;
        done = other.done;
        // Later than the deletion, so it wins over it from here on.
        status_at += 1;
    }

    let (reminders, deleted_reminders) = merge_reminders(a, b);
    let merged = SyncNote {
        guid: a.guid.clone(),
        text: text.text.clone(),
        text_version: a.text_version.join(&b.text_version),
        created_at: a.created_at.min(b.created_at),
        modified_at: text.modified_at,
        deleted,
        done,
        status_at,
        reminders,
        deleted_reminders,
    };
    (merged, copy)
}

fn status_key(n: &SyncNote) -> (i64, bool, bool) {
    (n.status_at, n.deleted, n.done)
}

/// A new note with the text of `loser`. Its guid comes from the note and the
/// text, so both devices make the same one.
fn copy_of(loser: &SyncNote) -> SyncNote {
    let namespace = Uuid::parse_str(&loser.guid).unwrap_or(Uuid::NAMESPACE_OID);
    SyncNote {
        guid: Uuid::new_v5(&namespace, loser.text.as_bytes()).to_string(),
        text: loser.text.clone(),
        text_version: Default::default(),
        created_at: loser.created_at,
        modified_at: loser.modified_at,
        deleted: false,
        done: false,
        status_at: loser.modified_at,
        reminders: BTreeMap::new(),
        deleted_reminders: BTreeMap::new(),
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

/// Whether a note outlives its removal on the other device: its text, or
/// whether it is done or deleted, changed without the other having seen.
/// Further changes never undo this, so both devices agree whenever they ask.
pub fn survives(note: &SyncNote, purged: &PurgedNote) -> bool {
    !purged.text_version.includes(&note.text_version) || note.status_at > purged.purged_at
}
