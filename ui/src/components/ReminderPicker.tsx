import { useState, type KeyboardEvent } from "react";
import type { Repeat } from "../lib/api";
import { arrows, SpinPart } from "./SpinPart";
import { TimePicker } from "./settings/TimePicker";

export type When = "date" | "today" | "tomorrow" | "weekly";

/** What the picker holds; `toReminder` turns it into a reminder time. */
export interface ReminderChoice {
  when: When;
  /** For "date". */
  year: number;
  month: number; // 0-11
  day: number;
  /** For "weekly": 0 is Sunday. */
  weekday: number;
  /** Minutes since midnight. */
  time: number;
}

const WHEN: { value: When; label: string }[] = [
  { value: "date", label: "Date" },
  { value: "today", label: "Today" },
  { value: "tomorrow", label: "Tomorrow" },
  { value: "weekly", label: "Weekly" },
];

const DAY_MS = 24 * 3_600_000;
const daysIn = (year: number, month: number) => new Date(year, month + 1, 0).getDate();
const monthName = (month: number) => new Date(2000, month, 1).toLocaleDateString(undefined, { month: "short" });
const weekdayName = (weekday: number) =>
  // 2000-01-02 was a Sunday.
  new Date(2000, 0, 2 + weekday).toLocaleDateString(undefined, { weekday: "short" });

/** Today at the start of the next hour, or tomorrow if that is past midnight. */
export function initialChoice(now = new Date()): ReminderChoice {
  const next = new Date(now);
  next.setHours(now.getHours() + 1, 0, 0, 0);
  const tomorrow = new Date(now.getTime() + DAY_MS);
  return {
    when: next.getDate() === now.getDate() ? "today" : "tomorrow",
    year: tomorrow.getFullYear(),
    month: tomorrow.getMonth(),
    day: tomorrow.getDate(),
    weekday: now.getDay(),
    time: next.getHours() * 60,
  };
}

/** The first time the choice comes round, and how it repeats. */
export function toReminder(c: ReminderChoice, now = new Date()): { at: number; repeat: Repeat | null } {
  const h = Math.floor(c.time / 60);
  const m = c.time % 60;
  const on = (date: Date) => new Date(date.getFullYear(), date.getMonth(), date.getDate(), h, m).getTime();
  switch (c.when) {
    case "date":
      return { at: new Date(c.year, c.month, c.day, h, m).getTime(), repeat: null };
    case "today":
      return { at: on(now), repeat: null };
    case "tomorrow":
      return { at: on(new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1)), repeat: null };
    case "weekly": {
      const ahead = (c.weekday - now.getDay() + 7) % 7;
      let at = on(new Date(now.getFullYear(), now.getMonth(), now.getDate() + ahead));
      if (at <= now.getTime()) at = on(new Date(now.getFullYear(), now.getMonth(), now.getDate() + ahead + 7));
      return { at, repeat: "weekly" };
    }
  }
}

/**
 * When to remind: Date, Today, Tomorrow or Weekly, then the date parts
 * (month, day, year) or the weekday, then the time. Every part has up and
 * down arrows, and Tab moves from one to the next.
 */
export function ReminderPicker({
  value,
  onChange,
}: {
  value: ReminderChoice;
  onChange: (value: ReminderChoice) => void;
}) {
  const set = (patch: Partial<ReminderChoice>) => {
    const next = { ...value, ...patch };
    next.day = Math.min(next.day, daysIn(next.year, next.month));
    onChange(next);
  };
  const thisYear = new Date().getFullYear();

  const stepMonth = (dir: 1 | -1) => {
    const total = value.year * 12 + value.month + dir;
    const year = Math.floor(total / 12);
    if (year < thisYear) return;
    set({ year, month: total - year * 12 });
  };
  const stepDay = (dir: 1 | -1) => {
    const n = daysIn(value.year, value.month);
    set({ day: ((value.day - 1 + dir + n) % n) + 1 });
  };
  const stepYear = (dir: 1 | -1) => set({ year: Math.max(thisYear, value.year + dir) });
  const stepWeekday = (dir: 1 | -1) => set({ weekday: (value.weekday + dir + 7) % 7 });

  // Typing a day: one digit, or two in a row.
  const [typedDay, setTypedDay] = useState("");
  const onDayKey = (e: KeyboardEvent) => {
    if (arrows(e, stepDay)) return;
    if (!/^\d$/.test(e.key)) return;
    e.preventDefault();
    const two = Number(typedDay + e.key);
    const max = daysIn(value.year, value.month);
    if (typedDay && two >= 1 && two <= max) {
      set({ day: two });
      setTypedDay("");
    } else if (Number(e.key) >= 1) {
      set({ day: Number(e.key) });
      setTypedDay(Number(e.key) * 10 <= max ? e.key : "");
    } else {
      setTypedDay(e.key);
    }
  };

  return (
    <div className="reminder-picker">
      <select
        aria-label="When"
        value={value.when}
        onChange={(e) => set({ when: e.target.value as When })}
      >
        {WHEN.map((w) => (
          <option key={w.value} value={w.value}>
            {w.label}
          </option>
        ))}
      </select>
      {value.when === "date" && (
        <div className="time-picker" role="group" aria-label="Date">
          <SpinPart
            label="Month"
            text={monthName(value.month)}
            width={3.6}
            valueNow={value.month + 1}
            range={[1, 12]}
            onStep={stepMonth}
            onKeyDown={(e) => arrows(e, stepMonth)}
          />
          <SpinPart
            label="Day"
            text={String(value.day)}
            valueNow={value.day}
            range={[1, daysIn(value.year, value.month)]}
            onStep={stepDay}
            onKeyDown={onDayKey}
            onBlur={() => setTypedDay("")}
          />
          <SpinPart
            label="Year"
            text={String(value.year)}
            width={4.4}
            valueNow={value.year}
            onStep={stepYear}
            onKeyDown={(e) => arrows(e, stepYear)}
          />
        </div>
      )}
      {value.when === "weekly" && (
        <div className="time-picker" role="group" aria-label="Day of the week">
          <SpinPart
            label="Day of the week"
            text={weekdayName(value.weekday)}
            width={3.6}
            onStep={stepWeekday}
            onKeyDown={(e) => arrows(e, stepWeekday)}
          />
        </div>
      )}
      <TimePicker label="Time" value={value.time} onChange={(time) => set({ time })} />
    </div>
  );
}
