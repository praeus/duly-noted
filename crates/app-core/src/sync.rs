//! How the two devices' versions of a note become one: the last save wins.
//!
//! Both devices merge on their own and must arrive at the same result, so
//! everything here depends only on the two versions, never on which one is
//! local, on the clock, or on the order changes arrive in.
//!
//! * A note as a whole goes by its `modified_at`, which changing the text,
//!   marking it done, deleting and restoring all set.
//! * Reminders go one by one, each by its own `modified_at`.
//! * Settings go by section, each by its `updated_at`.

use std::collections::BTreeMap;

pub use app_surface::sync::*;

/// Merge two versions of the same note.
pub fn merge(a: &SyncNote, b: &SyncNote) -> SyncNote {
    // The rest only settles changes of the same millisecond.
    let key = |n: &SyncNote| (n.modified_at, n.deleted_at, n.done, n.note_changed_at);
    let latest = if (key(a), &a.text) >= (key(b), &b.text) {
        a
    } else {
        b
    };
    SyncNote {
        reminders: merge_reminders(a, b),
        ..latest.clone()
    }
}

/// Whether the setting `theirs` replaces `ours`.
pub fn replaces(theirs: &SyncSetting, ours: &SyncSetting) -> bool {
    let key = |s: &SyncSetting| (s.updated_at, s.value.to_string());
    key(theirs) > key(ours)
}

fn merge_reminders(a: &SyncNote, b: &SyncNote) -> BTreeMap<String, SyncReminder> {
    // On a tie `a` stays: the same change, which may since have gone off (and
    // moved on, if weekly) at different times on the two devices.
    let mut all = a.reminders.clone();
    for (guid, theirs) in &b.reminders {
        match all.get(guid) {
            Some(mine) if change_key(mine) >= change_key(theirs) => {}
            _ => {
                all.insert(guid.clone(), theirs.clone());
            }
        }
    }

    // The same date written on both devices gave each its own reminder.
    let mut seen: Vec<(String, i64)> = Vec::new();
    for r in all.values_mut().filter(|r| r.deleted_at.is_none()) {
        let Some(phrase) = &r.phrase else { continue };
        let key = (phrase.clone(), r.remind_at);
        if seen.contains(&key) {
            r.deleted_at = Some(r.modified_at);
        } else {
            seen.push(key);
        }
    }
    all
}

/// Orders versions of a reminder. Changes of the same millisecond are told
/// apart by what they set, but not by the time of a weekly one, which moves
/// on.
fn change_key(r: &SyncReminder) -> (i64, bool, bool, i64) {
    let weekly = r.repeat.is_some();
    let at = if weekly { 0 } else { r.remind_at };
    (r.modified_at, r.deleted_at.is_some(), weekly, at)
}
