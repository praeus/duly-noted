//! Find dates and times written in a note, such as "tomorrow at 3pm",
//! "Friday", "Dec 25", "12/25/2026" or "in 2 hours", by fixed rules: the same
//! text and the same "now" always give the same result.
//!
//! English only. Rules where the text is ambiguous:
//!
//! * A weekday alone ("Friday", "this Friday") is the next one after today,
//!   1 to 7 days ahead. "Next Friday" skips a week when that Friday is in the
//!   current week (weeks start on Monday).
//! * An hour without AM or PM ("at 3", "3:30") is PM from 1 to 7 and AM from
//!   8 to 11, unless a part of the day says otherwise ("tonight at 8").
//! * A time with no date is its next occurrence: today, or tomorrow if it has
//!   passed.
//! * A date with no time gets the caller's default time.
//! * A month and day with no year ("Dec 25") is the next one, this year or
//!   next. Numeric dates are month first ("12/25"); without a year they need a
//!   word such as "on" or "by" before them, so that "1/2 cup" is no date.
//! * "Sun", "Sat", "Wed", "May" and "March" alone are words, not dates:
//!   weekdays need "on", "this", "next" or "by" before the short name, and a
//!   month needs a day.
//! * Repeats ("every Monday") and the past ("last Friday", "yesterday") are
//!   left out.

use chrono::{Datelike, Days, Duration, Months, NaiveDate, NaiveDateTime, NaiveTime, Weekday};

/// When a mention points to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// A local date and time (wall clock).
    At(NaiveDateTime),
    /// This long after "now" ("in 2 hours").
    After(Duration),
}

/// A date or time found in text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateMention {
    /// Byte range of the mention in the text.
    pub start: usize,
    pub end: usize,
    /// The words as written, such as "tomorrow at 3pm".
    pub phrase: String,
    pub when: When,
}

impl DateMention {
    /// The local time it points to, given the same `now` it was found with.
    pub fn local(&self, now: NaiveDateTime) -> NaiveDateTime {
        match self.when {
            When::At(at) => at,
            When::After(d) => now + d,
        }
    }
}

/// Every date or time mentioned in `text`, in order, resolved against `now`
/// (local wall-clock time). Dates without a time get `default_time`. Mentions
/// may be in the past ("today at 9am" written at noon); callers decide what to
/// do with those.
pub fn find_dates(text: &str, now: NaiveDateTime, default_time: NaiveTime) -> Vec<DateMention> {
    let toks = tokenize(text);
    let cx = Cx {
        text,
        toks: &toks,
        today: now.date(),
        now,
    };
    let comps = cx.components();
    cx.combine(&comps, default_time)
}

// ----- tokens ----------------------------------------------------------------

#[derive(Debug)]
struct Tok {
    /// Lowercase, with "a.m." as "am".
    s: String,
    start: usize,
    end: usize,
}

/// Words and numbers. `:`, `/`, `-`, `'` and `.` stay inside a token between
/// letters or digits ("3:30pm", "12/25", "o'clock"); "a.m." and "p.m." (also
/// "3p.m.") become "am" and "pm".
fn tokenize(text: &str) -> Vec<Tok> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let at = |i: usize| chars.get(i).map(|c| c.1);
    let mut toks = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].1.is_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i + 1;
        loop {
            match at(j) {
                Some(c) if c.is_alphanumeric() => j += 1,
                Some(':' | '/' | '-' | '\'') if at(j + 1).is_some_and(|c| c.is_alphanumeric()) => {
                    j += 2
                }
                _ => break,
            }
        }
        let mut s: String = chars[start..j]
            .iter()
            .map(|c| c.1)
            .collect::<String>()
            .to_lowercase();
        // a.m. / p.m. after "a"/"p" alone or after a number ("3p.m.").
        let last = s.chars().last();
        let head_ok = s.len() == 1
            || s[..s.len() - 1]
                .chars()
                .all(|c| c.is_ascii_digit() || c == ':');
        if matches!(last, Some('a' | 'p'))
            && head_ok
            && at(j) == Some('.')
            && matches!(at(j + 1), Some('m' | 'M'))
            && !at(j + 2).is_some_and(|c| c.is_alphanumeric())
        {
            s.push('m');
            j += 2;
            if at(j) == Some('.') {
                j += 1;
            }
        }
        let end = chars.get(j).map_or(text.len(), |c| c.0);
        toks.push(Tok {
            s,
            start: chars[start].0,
            end,
        });
        i = j;
    }
    toks
}

// ----- components ------------------------------------------------------------

/// A piece of a mention: a date, a time, a part of the day, or a span of time.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Date {
        date: NaiveDate,
        /// Implied by the words, such as 20:00 for "tonight".
        part: Option<Part>,
        /// A weekday only, which a following explicit date replaces
        /// ("Tuesday, Dec 22").
        weekday: bool,
    },
    Time(Clock),
    /// "morning", "evening": a time only next to a date, or after "this" or
    /// "in the" (then `standalone`).
    Part {
        part: Part,
        standalone: bool,
    },
    After(Duration),
    /// Words that must not match ("every Monday", "last Friday").
    Skip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Morning,
    Afternoon,
    Evening,
    Night,
    EndOfDay,
}

impl Part {
    fn time(self) -> NaiveTime {
        let h = match self {
            Part::Morning => 9,
            Part::Afternoon => 15,
            Part::Evening => 18,
            Part::Night => 20,
            Part::EndOfDay => 17,
        };
        NaiveTime::from_hms_opt(h, 0, 0).unwrap()
    }

    fn is_pm(self) -> bool {
        !matches!(self, Part::Morning)
    }
}

/// A clock time as written.
#[derive(Clone, Copy, Debug)]
struct Clock {
    hour: u32,
    minute: u32,
    /// Written without AM/PM, as an hour from 1 to 12.
    ambiguous: bool,
}

impl Clock {
    fn exact(hour: u32, minute: u32) -> Self {
        Self {
            hour,
            minute,
            ambiguous: false,
        }
    }

    /// The time, using `part` (if any) to settle AM or PM.
    fn time(self, part: Option<Part>) -> NaiveTime {
        let mut hour = self.hour;
        if self.ambiguous {
            hour = match (part, hour) {
                (Some(p), 12) => {
                    if p == Part::Morning {
                        0
                    } else {
                        12
                    }
                }
                (Some(p), h) => {
                    if p.is_pm() {
                        h + 12
                    } else {
                        h
                    }
                }
                (None, 12) => 12,
                (None, h @ 1..=7) => h + 12,
                (None, h) => h,
            };
            // "tonight at 12" is midnight, which is the next day: keep noon
            // rather than move the date.
            if hour == 24 {
                hour = 12;
            }
        }
        NaiveTime::from_hms_opt(hour, self.minute, 0).unwrap()
    }
}

#[derive(Clone, Copy, Debug)]
struct Comp {
    first: usize,
    /// Inclusive.
    last: usize,
    kind: Kind,
}

struct Cx<'a> {
    text: &'a str,
    toks: &'a [Tok],
    today: NaiveDate,
    now: NaiveDateTime,
}

/// Words that may sit between a date and a time ("Friday at 3").
const CONNECTORS: &[&str] = &["at", "on", "by", "around", "about", "from", "@"];
/// Words before a short weekday or a numeric date that make it a date.
const DATE_PREPOSITIONS: &[&str] = &[
    "on", "by", "due", "before", "until", "till", "til", "this", "next", "for", "from", "after",
];

impl<'a> Cx<'a> {
    fn tok(&self, i: usize) -> Option<&str> {
        self.toks.get(i).map(|t| t.s.as_str())
    }

    fn is(&self, i: usize, words: &[&str]) -> bool {
        self.tok(i).is_some_and(|t| words.contains(&t))
    }

    /// Tokens `a` and `b` (`b` = `a + 1`) are in the same phrase: only spaces
    /// and commas between them, or a period after an abbreviated month.
    fn joined(&self, a: usize, b: usize) -> bool {
        let (Some(x), Some(y)) = (self.toks.get(a), self.toks.get(b)) else {
            return false;
        };
        let gap = &self.text[x.end..y.start];
        let abbrev = month(&x.s).is_some() && x.s.len() <= 4;
        gap.chars()
            .all(|c| c == ' ' || c == '\t' || c == ',' || (abbrev && c == '.'))
            && gap.matches(',').count() <= 1
    }

    /// Tokens `from..=to` form one phrase.
    fn run(&self, from: usize, to: usize) -> bool {
        (from..to).all(|i| self.joined(i, i + 1))
    }

    fn components(&self) -> Vec<Comp> {
        let mut comps = Vec::new();
        let mut i = 0;
        while i < self.toks.len() {
            match self.component(i) {
                Some(c) => {
                    i = c.last + 1;
                    comps.push(c);
                }
                None => i += 1,
            }
        }
        comps
    }

    /// The longest component starting at token `i`.
    fn component(&self, i: usize) -> Option<Comp> {
        let found = [
            self.skip(i),
            self.relative(i),
            self.named_day(i),
            self.weekday(i),
            self.month_day(i),
            self.day_month(i),
            self.numeric_date(i),
            self.week_month(i),
            self.clock(i),
            self.part(i),
        ];
        found
            .into_iter()
            .flatten()
            .max_by_key(|c| (c.last, matches!(c.kind, Kind::Skip)))
    }

    fn comp(&self, first: usize, last: usize, kind: Kind) -> Option<Comp> {
        self.run(first, last).then_some(Comp { first, last, kind })
    }

    fn date(&self, first: usize, last: usize, date: NaiveDate) -> Option<Comp> {
        self.comp(
            first,
            last,
            Kind::Date {
                date,
                part: None,
                weekday: false,
            },
        )
    }

    /// "every Monday", "each day", "last Friday", "yesterday".
    fn skip(&self, i: usize) -> Option<Comp> {
        let t = self.tok(i)?;
        if t == "yesterday" {
            return self.comp(i, i, Kind::Skip);
        }
        if matches!(t, "every" | "each" | "last" | "past" | "previous") {
            let next = self.tok(i + 1)?;
            if weekday(next).is_some()
                || month(next).is_some()
                || matches!(
                    next,
                    "day"
                        | "week"
                        | "month"
                        | "year"
                        | "morning"
                        | "evening"
                        | "night"
                        | "afternoon"
                        | "weekend"
                        | "other"
                )
            {
                return self.comp(i, i + 1, Kind::Skip);
            }
        }
        None
    }

    /// "in 2 hours", "in a week", "half an hour", "3 days from now".
    fn relative(&self, i: usize) -> Option<Comp> {
        let in_form = self.tok(i)? == "in";
        let mut j = if in_form { i + 1 } else { i };
        let mut minutes_only = None;
        // "half an hour"
        if self.tok(j)? == "half" && self.is(j + 1, &["an", "a"]) && self.is(j + 2, &["hour", "hr"])
        {
            minutes_only = Some(30);
            j += 2;
        }
        let (amount, unit_at) = match minutes_only {
            Some(_) => (1, j),
            None => {
                let (n, after) = self.amount(j)?;
                (n, after)
            }
        };
        let unit = self.tok(unit_at)?;
        let span = match unit.trim_end_matches('s') {
            "min" | "minute" | "mn" => Duration::minutes(amount),
            "hr" | "hour" | "h" => match minutes_only {
                Some(m) => Duration::minutes(m),
                None => Duration::hours(amount),
            },
            "day" => Duration::days(amount),
            "week" | "wk" => Duration::weeks(amount),
            "month" | "mo" => Duration::days(0), // handled below
            _ => return None,
        };
        let mut last = unit_at;
        if !in_form {
            // "3 days from now/today", "a week from today"
            if !(self.is(last + 1, &["from"]) && self.is(last + 2, &["now", "today"])) {
                return None;
            }
            last += 2;
        }
        let is_month = matches!(unit.trim_end_matches('s'), "month" | "mo");
        let is_clock = span < Duration::days(1) && !is_month;
        if is_clock {
            return self.comp(i, last, Kind::After(span));
        }
        let date = if is_month {
            self.today
                .checked_add_months(Months::new(u32::try_from(amount).ok()?))?
        } else {
            self.today.checked_add_signed(span)?
        };
        self.date(i, last, date)
    }

    /// A count: digits, "a"/"an", "a couple (of)", "a few" (3), or a number
    /// word. Returns the count and the token after it.
    fn amount(&self, j: usize) -> Option<(i64, usize)> {
        let t = self.tok(j)?;
        if let Ok(n) = t.parse::<i64>() {
            return (1..=999).contains(&n).then_some((n, j + 1));
        }
        if matches!(t, "a" | "an") {
            if self.is(j + 1, &["couple"]) {
                let k = if self.is(j + 2, &["of"]) {
                    j + 3
                } else {
                    j + 2
                };
                return Some((2, k));
            }
            if self.is(j + 1, &["few"]) {
                return Some((3, j + 2));
            }
            return Some((1, j + 1));
        }
        const WORDS: [&str; 12] = [
            "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
            "eleven", "twelve",
        ];
        let n = WORDS.iter().position(|w| *w == t)? as i64 + 1;
        Some((n, j + 1))
    }

    /// "today", "tonight", "tomorrow", "the day after tomorrow", "this
    /// weekend", "end of the week/month", "eod".
    fn named_day(&self, i: usize) -> Option<Comp> {
        let t = self.tok(i)?;
        let day = |n: u64| self.today.checked_add_days(Days::new(n));
        let dated = |last: usize, date: NaiveDate, part: Option<Part>| {
            self.comp(
                i,
                last,
                Kind::Date {
                    date,
                    part,
                    weekday: false,
                },
            )
        };
        match t {
            "today" => return dated(i, self.today, None),
            "tonight" | "tonite" => return dated(i, self.today, Some(Part::Night)),
            "tomorrow" | "tmrw" | "tmr" | "tomorow" | "tommorow" | "tommorrow" => {
                return dated(i, day(1)?, None)
            }
            "eod" => {
                return self.comp(
                    i,
                    i,
                    Kind::Part {
                        part: Part::EndOfDay,
                        standalone: true,
                    },
                )
            }
            "eow" => return dated(i, self.friday_this_week(), None),
            "eom" => return dated(i, end_of_month(self.today), None),
            _ => {}
        }
        // (the) day after tomorrow
        let k = if t == "the" { i + 1 } else { i };
        if self.is(k, &["day"]) && self.is(k + 1, &["after"]) && self.is(k + 2, &["tomorrow"]) {
            return dated(k + 2, day(2)?, None);
        }
        // (this|next) weekend
        if matches!(t, "this" | "next") && self.is(i + 1, &["weekend"]) {
            let monday = self.today - Days::new(self.today.weekday().num_days_from_monday() as u64);
            let mut saturday = monday + Days::new(5);
            if t == "next" {
                saturday = saturday + Days::new(7);
            } else if self.today > saturday {
                saturday = self.today; // Sunday
            }
            return dated(i + 1, saturday, None);
        }
        // end of (the) day|week|month
        if t == "end" && self.is(i + 1, &["of"]) {
            let k = if self.is(i + 2, &["the"]) {
                i + 3
            } else {
                i + 2
            };
            return match self.tok(k)? {
                "day" => self.comp(
                    i,
                    k,
                    Kind::Part {
                        part: Part::EndOfDay,
                        standalone: true,
                    },
                ),
                "week" => dated(k, self.friday_this_week(), None),
                "month" => dated(k, end_of_month(self.today), None),
                _ => None,
            };
        }
        None
    }

    /// This week's Friday, or next week's on a weekend.
    fn friday_this_week(&self) -> NaiveDate {
        let from_monday = self.today.weekday().num_days_from_monday() as i64;
        let ahead = (4 - from_monday).rem_euclid(7);
        self.today + Duration::days(ahead)
    }

    /// "Friday", "this Friday", "on Fri", "next Friday", "this coming
    /// Friday", with an optional part of the day ("Friday morning").
    fn weekday(&self, i: usize) -> Option<Comp> {
        let t = self.tok(i)?;
        let (prefix, at) = match t {
            "this" if self.is(i + 1, &["coming"]) => ("this", i + 2),
            "this" | "next" | "coming" => (t, i + 1),
            _ => ("", i),
        };
        let (wd, short) = weekday(self.tok(at)?)?;
        if short && prefix.is_empty() && !(at > 0 && self.is(at - 1, DATE_PREPOSITIONS)) {
            return None;
        }
        let from = self.today.weekday().num_days_from_monday() as i64;
        let to = wd.num_days_from_monday() as i64;
        let mut ahead = (to - from).rem_euclid(7);
        if ahead == 0 {
            ahead = 7;
        }
        if prefix == "next" && from + ahead < 7 {
            // That day is still in this week: "next" means the one after.
            ahead += 7;
        }
        let date = self.today + Duration::days(ahead);
        self.comp(
            i,
            at,
            Kind::Date {
                date,
                part: None,
                weekday: true,
            },
        )
    }

    /// "Dec 25", "December 25th", "Dec. 25, 2026", "on the 25th".
    fn month_day(&self, i: usize) -> Option<Comp> {
        let t = self.tok(i)?;
        if t == "the" {
            // "the 25th": this month, or next month once it has passed.
            let d = ordinal(self.tok(i + 1)?)?;
            if self.is(i + 2, &["of"]) || month(self.tok(i + 2).unwrap_or("")).is_some() {
                return None; // "the 25th of December" is day_month's
            }
            let this = self.today.with_day(d);
            let date = match this {
                Some(date) if date >= self.today => date,
                _ => (1..=12)
                    .filter_map(|m| {
                        self.today
                            .with_day(1)?
                            .checked_add_months(Months::new(m))?
                            .with_day(d)
                    })
                    .next()?,
            };
            return self.date(i, i + 1, date);
        }
        let m = month(t)?;
        let mut j = i + 1;
        if self.is(j, &["the"]) {
            j += 1;
        }
        let d = day_number(self.tok(j)?)?;
        let (year, last) = self.year_after(j);
        let date = self.resolve_month_day(m, d, year)?;
        self.date(i, last, date)
    }

    /// "25 Dec", "25th of December 2026".
    fn day_month(&self, i: usize) -> Option<Comp> {
        let k = if self.is(i, &["the"]) { i + 1 } else { i };
        let d = day_number(self.tok(k)?)?;
        let mut j = k + 1;
        if self.is(j, &["of"]) {
            j += 1;
        }
        let m = month(self.tok(j)?)?;
        let (year, last) = self.year_after(j);
        let date = self.resolve_month_day(m, d, year)?;
        self.date(i, last, date)
    }

    /// A four-digit year right after token `j`, and the last token used.
    fn year_after(&self, j: usize) -> (Option<i32>, usize) {
        match self.tok(j + 1).and_then(|y| y.parse::<i32>().ok()) {
            Some(y)
                if (1970..=2999).contains(&y)
                    && self.toks[j + 1].s.len() == 4
                    && self.joined(j, j + 1) =>
            {
                (Some(y), j + 1)
            }
            _ => (None, j),
        }
    }

    fn resolve_month_day(&self, month: u32, day: u32, year: Option<i32>) -> Option<NaiveDate> {
        if let Some(y) = year {
            return NaiveDate::from_ymd_opt(y, month, day);
        }
        let y = self.today.year();
        // Feb 29 may skip years.
        (y..y + 8)
            .filter_map(|y| NaiveDate::from_ymd_opt(y, month, day))
            .find(|d| *d >= self.today)
    }

    /// "2026-12-25", "12/25/2026", "12/25/26", and "12/25" after "on", "by"...
    fn numeric_date(&self, i: usize) -> Option<Comp> {
        let t = self.tok(i)?;
        let nums: Vec<&str> = t.split(['/', '-']).collect();
        if nums
            .iter()
            .any(|n| n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        let n = |k: usize| nums[k].parse::<u32>().ok();
        let date = match (nums.len(), t.contains('-')) {
            (3, true) if nums[0].len() == 4 => {
                NaiveDate::from_ymd_opt(nums[0].parse().ok()?, n(1)?, n(2)?)?
            }
            (3, false) => {
                let y = match nums[2].len() {
                    2 => 2000 + n(2)? as i32,
                    4 => n(2)? as i32,
                    _ => return None,
                };
                NaiveDate::from_ymd_opt(y, n(0)?, n(1)?)?
            }
            (2, false) if i > 0 && self.is(i - 1, DATE_PREPOSITIONS) && self.joined(i - 1, i) => {
                self.resolve_month_day(n(0)?, n(1)?, None)?
            }
            _ => return None,
        };
        self.date(i, i, date)
    }

    /// "next week" (its Monday), "next month" (its first day).
    fn week_month(&self, i: usize) -> Option<Comp> {
        if self.tok(i)? != "next" {
            return None;
        }
        let date = match self.tok(i + 1)? {
            "week" => {
                let from = self.today.weekday().num_days_from_monday() as u64;
                self.today + Days::new(7 - from)
            }
            "month" => self.today.with_day(1)?.checked_add_months(Months::new(1))?,
            _ => return None,
        };
        self.date(i, i + 1, date)
    }

    /// "3pm", "3 pm", "3:30", "15:00", "noon", "midnight", "3 o'clock", and
    /// a bare hour after "at" ("at 3").
    fn clock(&self, i: usize) -> Option<Comp> {
        let t = self.tok(i)?;
        match t {
            "noon" | "midday" => return self.comp(i, i, Kind::Time(Clock::exact(12, 0))),
            "midnight" => return self.comp(i, i, Kind::Time(Clock::exact(23, 59))),
            _ => {}
        }
        let (body, mut meridiem) = match t {
            _ if t.ends_with("am") || t.ends_with("pm") => {
                (&t[..t.len() - 2], Some(&t[t.len() - 2..]))
            }
            _ if t.ends_with('a') || t.ends_with('p') => {
                (&t[..t.len() - 1], Some(&t[t.len() - 1..]))
            }
            _ => (t, None),
        };
        let (h, m, colon) = match body.split_once(':') {
            Some((h, m)) if m.len() == 2 => (h, m, true),
            Some(_) => return None,
            None => (body, "00", false),
        };
        if h.is_empty()
            || h.len() > 2
            || !h.bytes().all(|b| b.is_ascii_digit())
            || !m.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let (hour, minute): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
        if minute > 59 {
            return None;
        }
        let mut last = i;
        if meridiem.is_none() && self.is(i + 1, &["am", "pm"]) && self.joined(i, i + 1) {
            meridiem = self.tok(i + 1);
            last = i + 1;
        }
        let clock = match meridiem.map(|s| s.starts_with('p')) {
            Some(pm) => {
                if !(1..=12).contains(&hour) {
                    return None;
                }
                let hour = match (pm, hour) {
                    (false, 12) => 0,
                    (true, 12) => 12,
                    (true, h) => h + 12,
                    (false, h) => h,
                };
                Clock::exact(hour, minute)
            }
            None => {
                let oclock = self.is(i + 1, &["o'clock", "oclock"]) && self.joined(i, i + 1);
                let after_at = i > 0
                    && self.is(i - 1, &["at", "@", "around", "til", "till", "until"])
                    && self.joined(i - 1, i);
                if oclock {
                    last = i + 1;
                } else if !(colon || after_at) {
                    return None;
                }
                if hour > 23 {
                    return None;
                }
                // "08:00", "15:30", "0:30" are 24-hour.
                if hour == 0 || hour > 12 || h.starts_with('0') {
                    Clock::exact(hour, minute)
                } else {
                    Clock {
                        hour,
                        minute,
                        ambiguous: true,
                    }
                }
            }
        };
        self.comp(i, last, Kind::Time(clock))
    }

    /// "morning", "afternoon", "evening", "night"; standalone after "this" or
    /// "in the".
    fn part(&self, i: usize) -> Option<Comp> {
        let (standalone, at) = match self.tok(i)? {
            "this" => (true, i + 1),
            "in" if self.is(i + 1, &["the"]) => (true, i + 2),
            _ => (false, i),
        };
        let part = match self.tok(at)? {
            "morning" => Part::Morning,
            "afternoon" => Part::Afternoon,
            "evening" => Part::Evening,
            "night" => Part::Night,
            _ => return None,
        };
        // "in the morning" is part of "tomorrow in the morning" too.
        self.comp(i, at, Kind::Part { part, standalone })
    }

    // ----- combining ----------------------------------------------------------

    /// Comps `a` and `b` are next to each other, with at most one connector
    /// word ("at", "on") between.
    fn adjacent(&self, a: &Comp, b: &Comp) -> bool {
        if b.first == a.last + 1 {
            return self.joined(a.last, b.first);
        }
        b.first == a.last + 2
            && self.is(a.last + 1, CONNECTORS)
            && self.joined(a.last, a.last + 1)
            && self.joined(a.last + 1, b.first)
    }

    fn combine(&self, comps: &[Comp], default_time: NaiveTime) -> Vec<DateMention> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < comps.len() {
            let first = comps[i];
            let mut last = first;
            let mut date = None;
            let mut part = None;
            let mut clock = None;
            let mut weekday_only = false;
            let mut standalone_part = false;
            let mut after = None;
            let mut j = i;
            // Take comps while they add something new and sit together.
            loop {
                let c = comps[j];
                let fits = match c.kind {
                    Kind::Skip => j == i,
                    Kind::After(_) => j == i,
                    Kind::Date { weekday, .. } => {
                        date.is_none()
                            || (weekday_only && !weekday && clock.is_none() && part.is_none())
                    }
                    Kind::Time(_) => clock.is_none() && after.is_none(),
                    Kind::Part { .. } => part.is_none() && clock.is_none() && after.is_none(),
                };
                if !fits || (j > i && !self.adjacent(&last, &c)) {
                    break;
                }
                match c.kind {
                    Kind::Skip => {}
                    Kind::After(d) => after = Some(d),
                    Kind::Date {
                        date: d,
                        part: p,
                        weekday,
                    } => {
                        date = Some(d);
                        weekday_only = weekday;
                        if p.is_some() {
                            part = p;
                            standalone_part = true;
                        }
                    }
                    Kind::Time(t) => clock = Some(t),
                    Kind::Part {
                        part: p,
                        standalone,
                    } => {
                        part = Some(p);
                        standalone_part |= standalone;
                    }
                }
                last = c;
                j += 1;
                if matches!(c.kind, Kind::Skip | Kind::After(_)) || j == comps.len() {
                    break;
                }
            }
            i = j.max(i + 1);

            let when = if let Some(d) = after {
                When::After(d)
            } else if let Some(date) = date {
                let time = match (clock, part) {
                    (Some(c), p) => c.time(p),
                    (None, Some(p)) => p.time(),
                    (None, None) => default_time,
                };
                When::At(date.and_time(time))
            } else if clock.is_some() || (part.is_some() && standalone_part) {
                let time = match clock {
                    Some(c) => c.time(part),
                    None => part.unwrap().time(),
                };
                let today = self.today.and_time(time);
                When::At(if today > self.now {
                    today
                } else {
                    today + Days::new(1)
                })
            } else {
                continue; // a bare part of the day or a skipped phrase
            };
            let (start, end) = (self.toks[first.first].start, self.toks[last.last].end);
            out.push(DateMention {
                start,
                end,
                phrase: self.text[start..end].to_string(),
                when,
            });
        }
        out
    }
}

fn weekday(t: &str) -> Option<(Weekday, bool)> {
    let t = t.trim_end_matches('.');
    Some(match t {
        "monday" | "mon" => (Weekday::Mon, t == "mon"),
        "tuesday" | "tue" | "tues" => (Weekday::Tue, false),
        "wednesday" | "wed" | "weds" => (Weekday::Wed, t != "wednesday"),
        "thursday" | "thu" | "thur" | "thurs" => (Weekday::Thu, false),
        "friday" | "fri" => (Weekday::Fri, false),
        "saturday" | "sat" => (Weekday::Sat, t == "sat"),
        "sunday" | "sun" => (Weekday::Sun, t == "sun"),
        _ => return None,
    })
}

fn month(t: &str) -> Option<u32> {
    const NAMES: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    if let Some(i) = NAMES.iter().position(|n| *n == t) {
        return Some(i as u32 + 1);
    }
    if t == "sept" {
        return Some(9);
    }
    if t.len() == 3 {
        return NAMES
            .iter()
            .position(|n| n.starts_with(t))
            .map(|i| i as u32 + 1);
    }
    None
}

/// "25", "25th", "1st".
fn day_number(t: &str) -> Option<u32> {
    let digits = t.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let suffix = &t[digits.len()..];
    if !matches!(suffix, "" | "st" | "nd" | "rd" | "th") || digits.is_empty() || digits.len() > 2 {
        return None;
    }
    let d: u32 = digits.parse().ok()?;
    (1..=31).contains(&d).then_some(d)
}

/// "25th", "1st" (a suffix is required).
fn ordinal(t: &str) -> Option<u32> {
    if t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    day_number(t)
}

fn end_of_month(d: NaiveDate) -> NaiveDate {
    let first_next = d.with_day(1).unwrap() + Months::new(1);
    first_next - Days::new(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sunday, Dec 20 2026, 10:30.
    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 20)
            .unwrap()
            .and_hms_opt(10, 30, 0)
            .unwrap()
    }

    fn nine() -> NaiveTime {
        NaiveTime::from_hms_opt(9, 0, 0).unwrap()
    }

    /// The mentions in `text` as (phrase, "YYYY-MM-DD HH:MM").
    fn found(text: &str) -> Vec<(String, String)> {
        find_dates(text, now(), nine())
            .into_iter()
            .map(|m| {
                (
                    m.phrase.clone(),
                    m.local(now()).format("%Y-%m-%d %H:%M").to_string(),
                )
            })
            .collect()
    }

    fn one(text: &str) -> String {
        let f = found(text);
        assert_eq!(f.len(), 1, "{text:?} gave {f:?}");
        f[0].1.clone()
    }

    fn none(text: &str) {
        let f = found(text);
        assert!(f.is_empty(), "{text:?} gave {f:?}");
    }

    #[test]
    fn relative_days() {
        assert_eq!(one("call mom tomorrow"), "2026-12-21 09:00");
        assert_eq!(one("call mom today at 5pm"), "2026-12-20 17:00");
        assert_eq!(one("pay rent tmrw"), "2026-12-21 09:00");
        assert_eq!(one("dinner tonight"), "2026-12-20 20:00");
        assert_eq!(one("dinner tonight at 7:30"), "2026-12-20 19:30");
        assert_eq!(one("tonight at 8"), "2026-12-20 20:00");
        assert_eq!(one("the day after tomorrow"), "2026-12-22 09:00");
        assert_eq!(one("tomorrow morning"), "2026-12-21 09:00");
        assert_eq!(one("tomorrow evening"), "2026-12-21 18:00");
        assert_eq!(one("tomorrow in the afternoon"), "2026-12-21 15:00");
        assert_eq!(one("tomorrow morning at 10"), "2026-12-21 10:00");
        assert_eq!(one("tomorrow night at 11"), "2026-12-21 23:00");
    }

    #[test]
    fn spans_of_time() {
        assert_eq!(one("check the oven in 20 minutes"), "2026-12-20 10:50");
        assert_eq!(one("in 2 hours"), "2026-12-20 12:30");
        assert_eq!(one("in an hour"), "2026-12-20 11:30");
        assert_eq!(one("in half an hour"), "2026-12-20 11:00");
        assert_eq!(one("in 3 days"), "2026-12-23 09:00");
        assert_eq!(one("in two weeks"), "2027-01-03 09:00");
        assert_eq!(one("in a couple of days at 4pm"), "2026-12-22 16:00");
        assert_eq!(one("in a month"), "2027-01-20 09:00");
        assert_eq!(one("3 days from now"), "2026-12-23 09:00");
        assert_eq!(one("a week from today"), "2026-12-27 09:00");
        none("in the box");
        none("in 3 ways");
    }

    #[test]
    fn weekdays() {
        // Today is Sunday.
        assert_eq!(one("dentist Tuesday at 3pm"), "2026-12-22 15:00");
        assert_eq!(one("dentist on Tue at 3"), "2026-12-22 15:00");
        assert_eq!(one("standup this Monday"), "2026-12-21 09:00");
        assert_eq!(one("next Monday"), "2026-12-21 09:00");
        assert_eq!(one("Sunday"), "2026-12-27 09:00");
        assert_eq!(one("on Sun"), "2026-12-27 09:00");
        assert_eq!(one("Friday morning"), "2026-12-25 09:00");
        assert_eq!(one("3pm on Friday"), "2026-12-25 15:00");
        assert_eq!(one("at 3 on Friday"), "2026-12-25 15:00");
        none("I sat down in the sun");
    }

    #[test]
    fn next_skips_this_week() {
        // Wednesday, Dec 23.
        let wed = NaiveDate::from_ymd_opt(2026, 12, 23)
            .unwrap()
            .and_hms_opt(8, 0, 0)
            .unwrap();
        let at = |t: &str| find_dates(t, wed, nine())[0].local(wed).date().to_string();
        assert_eq!(at("Friday"), "2026-12-25");
        assert_eq!(at("this Friday"), "2026-12-25");
        assert_eq!(at("next Friday"), "2027-01-01");
        assert_eq!(at("next Tuesday"), "2026-12-29");
        assert_eq!(at("Wednesday"), "2026-12-30");
        assert_eq!(at("next week"), "2026-12-28");
        assert_eq!(at("end of the week"), "2026-12-25");
        assert_eq!(at("this weekend"), "2026-12-26");
        assert_eq!(at("next weekend"), "2027-01-02");
    }

    #[test]
    fn calendar_dates() {
        assert_eq!(one("party Dec 31"), "2026-12-31 09:00");
        assert_eq!(one("party Dec. 31 at 8pm"), "2026-12-31 20:00");
        assert_eq!(one("December 31st, 2026"), "2026-12-31 09:00");
        assert_eq!(one("taxes April 15"), "2027-04-15 09:00");
        assert_eq!(one("31st of December"), "2026-12-31 09:00");
        assert_eq!(one("the 22nd of December at noon"), "2026-12-22 12:00");
        assert_eq!(one("on the 28th"), "2026-12-28 09:00");
        assert_eq!(one("on the 5th"), "2027-01-05 09:00");
        assert_eq!(one("Dec 1"), "2027-12-01 09:00");
        assert_eq!(one("Tuesday, Dec 22 at 3pm"), "2026-12-22 15:00");
        assert_eq!(one("may 3"), "2027-05-03 09:00");
        none("you may go");
        none("we march on");
    }

    #[test]
    fn numeric_dates() {
        assert_eq!(one("2027-01-05"), "2027-01-05 09:00");
        assert_eq!(one("due 1/5/2027"), "2027-01-05 09:00");
        assert_eq!(one("due 1/5/27 at 10am"), "2027-01-05 10:00");
        assert_eq!(one("by 1/5"), "2027-01-05 09:00");
        none("add 1/2 cup of flour");
        none("score was 3-2");
        none("13/45/2027");
    }

    #[test]
    fn times() {
        assert_eq!(one("call at 3pm"), "2026-12-20 15:00");
        assert_eq!(one("call at 3 PM"), "2026-12-20 15:00");
        assert_eq!(one("call at 3 p.m."), "2026-12-20 15:00");
        assert_eq!(one("call at 9:15am"), "2026-12-21 09:15");
        assert_eq!(one("call at 9"), "2026-12-21 09:00");
        assert_eq!(one("call at 11"), "2026-12-20 11:00");
        assert_eq!(one("at 14:30"), "2026-12-20 14:30");
        assert_eq!(one("08:00"), "2026-12-21 08:00");
        assert_eq!(one("at noon"), "2026-12-20 12:00");
        assert_eq!(one("at 5 o'clock"), "2026-12-20 17:00");
        assert_eq!(one("this evening"), "2026-12-20 18:00");
        assert_eq!(one("in the morning"), "2026-12-21 09:00");
        assert_eq!(one("by end of day"), "2026-12-20 17:00");
        none("good morning");
        none("I have 3 cats and 12 dogs");
        none("page 12");
    }

    #[test]
    fn several_and_none() {
        let f = found("Dentist Tuesday at 3pm. Call Bob tomorrow; pay bills Jan 5.");
        let at: Vec<&str> = f.iter().map(|(_, a)| a.as_str()).collect();
        assert_eq!(
            at,
            ["2026-12-22 15:00", "2026-12-21 09:00", "2027-01-05 09:00"]
        );
        assert_eq!(f[0].0, "Tuesday at 3pm");
        // A sentence break keeps a date and a time apart.
        assert_eq!(found("See you Friday. At 3 we eat").len(), 2);
        none("every Monday");
        none("last Friday");
        none("yesterday");
        none("Buy milk and eggs");
    }

    #[test]
    fn offsets() {
        let text = "Ça va: dîner demain? No: dinner tomorrow at 7!";
        let m = &find_dates(text, now(), nine())[0];
        assert_eq!(&text[m.start..m.end], "tomorrow at 7");
        assert_eq!(m.local(now()).to_string(), "2026-12-21 19:00:00");
    }
}
