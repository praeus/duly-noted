//! Reminders from a note's text: each date or time written in a note
//! ([`crate::dates`]) becomes a reminder when the note is saved.
//!
//! Only what changes in the text changes the reminders, so a reminder the
//! user deleted or moved stays that way while its words are left alone:
//!
//! * a phrase new to the text adds a reminder, if its time is still ahead;
//! * a pending reminder whose phrase is gone from the text is deleted.
//!
//! Relative words resolve against the time of the save that added them, so
//! "tomorrow" in a note written on Monday stays Tuesday after later edits.

use std::collections::HashSet;

use chrono::{DateTime, Local, LocalResult, NaiveDateTime, NaiveTime, TimeZone};

use crate::dates::find_dates;
use crate::{DBManager, Note, Reminder, Result};

/// Bring a saved note's reminders in line with its text, `old_text` being
/// its text before this save (`None` for a new note). Returns the reminders
/// added. Does nothing when [`ReminderSettings::from_text`] is off.
///
/// [`ReminderSettings::from_text`]: crate::ReminderSettings::from_text
pub async fn sync(
    db: &dyn DBManager,
    note: &Note,
    old_text: Option<&str>,
) -> Result<Vec<Reminder>> {
    sync_at(db, note, old_text, Local::now()).await
}

/// [`sync`] at a given time and in a given time zone.
pub async fn sync_at<Tz: TimeZone>(
    db: &dyn DBManager,
    note: &Note,
    old_text: Option<&str>,
    now: DateTime<Tz>,
) -> Result<Vec<Reminder>> {
    let settings = db.get_settings().await?.reminders;
    if !settings.from_text || note.deleted_at.is_some() {
        return Ok(Vec::new());
    }
    let tz = now.timezone();
    let local_now = now.naive_local();
    let now_ms = now.timestamp_millis();
    let default_time = NaiveTime::from_hms_opt(
        settings.default_time.hour().into(),
        settings.default_time.minute().into(),
        0,
    )
    .expect("TimeOfDay is a valid time");

    let found = find_dates(&note.text, local_now, default_time);
    let new_keys: HashSet<String> = found.iter().map(|m| key(&m.phrase)).collect();
    let old_keys: HashSet<String> = old_text
        .map(|t| {
            find_dates(t, local_now, default_time)
                .iter()
                .map(|m| key(&m.phrase))
                .collect()
        })
        .unwrap_or_default();

    let existing = db.reminders_for(note.id).await?;
    for r in &existing {
        if let Some(phrase) = &r.phrase {
            if r.is_pending() && !new_keys.contains(&key(phrase)) {
                db.delete_reminder(r.id).await?;
            }
        }
    }

    let mut taken: HashSet<i64> = existing.iter().map(|r| r.remind_at).collect();
    let mut seen = HashSet::new();
    let mut added = Vec::new();
    if note.done {
        return Ok(added);
    }
    for m in found {
        let k = key(&m.phrase);
        if old_keys.contains(&k) || !seen.insert(k) {
            continue;
        }
        let at = match m.when {
            crate::dates::When::After(d) => now_ms + d.num_milliseconds(),
            crate::dates::When::At(local) => match to_ms(&tz, local) {
                Some(ms) => ms,
                None => continue,
            },
        };
        if at <= now_ms || !taken.insert(at) {
            continue;
        }
        added.push(db.add_reminder_from_text(note.id, at, &m.phrase).await?);
    }
    Ok(added)
}

/// A phrase compared case- and spacing-blind.
fn key(phrase: &str) -> String {
    phrase
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// A local wall-clock time as Unix milliseconds. In a DST gap (a time that
/// is skipped), the hour after; in an overlap, the first.
fn to_ms<Tz: TimeZone>(tz: &Tz, local: NaiveDateTime) -> Option<i64> {
    match tz.from_local_datetime(&local) {
        LocalResult::Single(t) => Some(t.timestamp_millis()),
        LocalResult::Ambiguous(a, _) => Some(a.timestamp_millis()),
        LocalResult::None => tz
            .from_local_datetime(&(local + chrono::Duration::hours(1)))
            .earliest()
            .map(|t| t.timestamp_millis()),
    }
}
