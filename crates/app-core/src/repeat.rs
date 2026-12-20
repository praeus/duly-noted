//! When a repeating reminder is next due.

use chrono::{DateTime, Duration, Local, LocalResult, NaiveDateTime, TimeZone};

/// The first time after `after` that falls on the same weekday and local
/// time of day as `remind_at` (epoch ms), counting in whole weeks of the
/// local calendar so a daylight-saving change keeps the clock time.
pub fn next_weekly(remind_at: i64, after: i64) -> i64 {
    next_weekly_in(&Local, remind_at, after)
}

/// [`next_weekly`] in a given time zone.
pub fn next_weekly_in<Tz: TimeZone>(tz: &Tz, remind_at: i64, after: i64) -> i64 {
    let Some(start) = DateTime::from_timestamp_millis(remind_at) else {
        return remind_at;
    };
    let start = start.with_timezone(tz).naive_local();
    // Skip whole weeks at once, then step to the first one past `after`.
    let behind = (after - remind_at).max(0) / Duration::weeks(1).num_milliseconds();
    let mut weeks = behind.saturating_sub(1);
    loop {
        weeks += 1;
        let at = resolve(tz, start + Duration::weeks(weeks));
        if at > after {
            return at;
        }
    }
}

/// A local time as epoch ms: the earlier one when clocks go back, and an
/// hour on when it falls in the gap as they go forward.
fn resolve<Tz: TimeZone>(tz: &Tz, local: NaiveDateTime) -> i64 {
    match tz.from_local_datetime(&local) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => t.timestamp_millis(),
        LocalResult::None => resolve(tz, local + Duration::hours(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    const WEEK: i64 = 7 * 24 * 3_600_000;

    #[test]
    fn moves_on_by_whole_weeks_past_the_firing_time() {
        let t = 1_700_000_000_000;
        assert_eq!(next_weekly_in(&Utc, t, t), t + WEEK);
        assert_eq!(next_weekly_in(&Utc, t, t + 1), t + WEEK);
        // Fired late (the device was off for three weeks): the next one ahead.
        assert_eq!(next_weekly_in(&Utc, t, t + 3 * WEEK + 5), t + 4 * WEEK);
        let est = FixedOffset::west_opt(5 * 3600).unwrap();
        assert_eq!(next_weekly_in(&est, t, t + 10), t + WEEK);
    }
}
