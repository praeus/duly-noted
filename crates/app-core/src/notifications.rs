//! What to notify the user about, and when: reminders as they come due, and a
//! nudge about a note at each of the configured times of day.
//!
//! The Tauri shell shows the notifications. On desktop it calls [`due`] each
//! time [`next_due`] comes round, while the app runs in the tray. On Android
//! it hands the OS a [`plan`], so notifications fire with the app closed, and
//! records each one with [`Alert::mark_sent`] once its time has passed.
//!
//! Done and deleted notes are never notified about: `due_reminders` and
//! `nudge_candidate` leave them out.

use chrono::{Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use crate::{DBManager, Error, Note, NoteId, Reminder, ReminderId, Result, TimeOfDay};

pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 60 * MINUTE_MS;
pub const DAY_MS: i64 = 24 * HOUR_MS;

/// The longest notification text, in characters.
const MAX_BODY_CHARS: usize = 200;

/// Why a notification goes out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    Reminder { id: ReminderId },
    Nudge,
}

/// One notification about a note.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    pub source: Source,
    pub note_id: NoteId,
    /// When it goes out (Unix ms).
    pub at: i64,
    pub title: String,
    pub body: String,
}

impl Alert {
    fn reminder(reminder: &Reminder, note: &Note, at: i64) -> Self {
        Self {
            source: Source::Reminder { id: reminder.id },
            note_id: note.id,
            at,
            title: "Reminder".into(),
            body: body(&note.text),
        }
    }

    fn nudge(note: &Note, at: i64) -> Self {
        Self {
            source: Source::Nudge,
            note_id: note.id,
            at,
            title: "Nudge".into(),
            body: body(&note.text),
        }
    }

    /// Record that this notification went out at [`Alert::at`]. A note or
    /// reminder deleted since is not an error.
    pub async fn mark_sent(&self, db: &dyn DBManager) -> Result<()> {
        let marked = match self.source {
            Source::Reminder { id } => db.mark_reminder_notified(id, self.at).await.map(drop),
            Source::Nudge => db.mark_note_notified(self.note_id, self.at).await.map(drop),
        };
        match marked {
            Err(Error::NotFound(_)) => Ok(()),
            other => other,
        }
    }
}

/// The note's text on one line, shortened to fit a notification.
fn body(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= MAX_BODY_CHARS {
        return flat;
    }
    let cut: String = flat.chars().take(MAX_BODY_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// The moments in `(after, until]` (Unix ms) that fall on one of `times` in
/// the time zone `tz`, earliest first. A time skipped by a daylight saving
/// change is skipped; one that happens twice counts once.
pub fn nudge_times<Tz: TimeZone>(tz: &Tz, times: &[TimeOfDay], after: i64, until: i64) -> Vec<i64> {
    let day = |ms: i64| {
        tz.timestamp_millis_opt(ms)
            .earliest()
            .map(|t| t.date_naive())
    };
    let (Some(first), Some(last)) = (day(after), day(until)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut date: NaiveDate = first;
    while date <= last {
        for time in times {
            let Some(local) = date.and_hms_opt(time.hour().into(), time.minute().into(), 0) else {
                continue;
            };
            if let Some(at) = tz.from_local_datetime(&local).earliest() {
                let ms = at.timestamp_millis();
                if ms > after && ms <= until {
                    out.push(ms);
                }
            }
        }
        match date.succ_opt() {
            Some(next) => date = next,
            None => break,
        }
    }
    out.sort_unstable();
    out
}

/// What to notify about now (desktop): every reminder that has come due, and
/// a nudge if one of the nudge times fell in `(last, now]`. Mark each one
/// with [`Alert::mark_sent`] once shown.
pub async fn due(db: &dyn DBManager, last: i64, now: i64) -> Result<Vec<Alert>> {
    let mut alerts: Vec<Alert> = db
        .due_reminders(now)
        .await?
        .iter()
        .map(|due| Alert::reminder(&due.reminder, &due.note, now))
        .collect();
    let nudge = db.get_settings().await?.nudge;
    if nudge.enabled && !nudge_times(&Local, &nudge.times, last, now).is_empty() {
        let quiet_since = now - i64::from(nudge.quiet_hours) * HOUR_MS;
        if let Some(note) = db.nudge_candidate(quiet_since).await? {
            alerts.push(Alert::nudge(&note, now));
        }
    }
    Ok(alerts)
}

/// When [`due`] next has something to do: the next reminder or nudge time
/// after `now` (or a reminder already overdue). `None` if nothing is coming.
pub async fn next_due(db: &dyn DBManager, now: i64) -> Result<Option<i64>> {
    let reminder = db.next_reminder_at().await?;
    let nudge = db.get_settings().await?.nudge;
    let nudge = if nudge.enabled {
        nudge_times(&Local, &nudge.times, now, now + 2 * DAY_MS)
            .first()
            .copied()
    } else {
        None
    };
    Ok(reminder.into_iter().chain(nudge).min())
}

/// Every notification from `now` to `now + horizon` (Android), earliest
/// first, at most `max`. Overdue reminders come first with `at` set to
/// `now`: show them straight away. Each nudge picks its note now, a
/// different one for each nudge where there are enough notes.
pub async fn plan(db: &dyn DBManager, now: i64, horizon: i64, max: usize) -> Result<Vec<Alert>> {
    let until = now + horizon;
    let mut alerts: Vec<Alert> = db
        .due_reminders(until)
        .await?
        .iter()
        .map(|due| Alert::reminder(&due.reminder, &due.note, due.reminder.remind_at.max(now)))
        .collect();
    let nudge = db.get_settings().await?.nudge;
    if nudge.enabled {
        let mut picked: Vec<NoteId> = Vec::new();
        for at in nudge_times(&Local, &nudge.times, now, until) {
            let quiet_since = at - i64::from(nudge.quiet_hours) * HOUR_MS;
            // The pick is random: a few tries to find a note not already used.
            for _ in 0..5 {
                let Some(note) = db.nudge_candidate(quiet_since).await? else {
                    break;
                };
                if !picked.contains(&note.id) {
                    picked.push(note.id);
                    alerts.push(Alert::nudge(&note, at));
                    break;
                }
            }
        }
    }
    alerts.sort_by_key(|a| a.at);
    alerts.truncate(max);
    Ok(alerts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    fn t(h: u8, m: u8) -> TimeOfDay {
        TimeOfDay::new(h, m).unwrap()
    }

    fn utc(s: &str) -> i64 {
        s.parse::<chrono::DateTime<Utc>>()
            .unwrap()
            .timestamp_millis()
    }

    #[test]
    fn nudge_times_in_a_window() {
        let times = [t(10, 0), t(18, 30)];
        let got = nudge_times(
            &Utc,
            &times,
            utc("2026-12-20T10:00:00Z"),
            utc("2026-12-21T12:00:00Z"),
        );
        // 10:00 on the 20th is the window's open start, so it is left out.
        assert_eq!(
            got,
            vec![utc("2026-12-20T18:30:00Z"), utc("2026-12-21T10:00:00Z")]
        );
    }

    #[test]
    fn nudge_times_follow_the_time_zone() {
        let tz = FixedOffset::west_opt(5 * 3600).unwrap();
        let got = nudge_times(
            &tz,
            &[t(9, 0)],
            utc("2026-12-20T00:00:00Z"),
            utc("2026-12-21T00:00:00Z"),
        );
        assert_eq!(got, vec![utc("2026-12-20T14:00:00Z")]);
    }

    #[test]
    fn nudge_times_empty_window() {
        let now = utc("2026-12-20T10:00:00Z");
        assert!(nudge_times(&Utc, &[t(10, 0)], now, now).is_empty());
        assert!(nudge_times(&Utc, &[], now, now + DAY_MS).is_empty());
    }

    #[test]
    fn body_is_one_short_line() {
        assert_eq!(body("  buy\n milk  "), "buy milk");
        let long = "word ".repeat(100);
        let b = body(&long);
        assert!(b.chars().count() <= MAX_BODY_CHARS);
        assert!(b.ends_with('…'));
    }
}
