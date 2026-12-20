import { useRef, type KeyboardEvent } from "react";
import { arrows, SpinPart } from "../SpinPart";

/** Minutes since midnight. */
type Minutes = number;

const DAY = 24 * 60;
const MINUTE_STEP = 5;

export const toMinutes = (time: string): Minutes => {
  const [h, m] = time.split(":").map(Number);
  return h * 60 + m;
};

export const toTimeOfDay = (value: Minutes): string =>
  `${String(Math.floor(value / 60)).padStart(2, "0")}:${String(value % 60).padStart(2, "0")}`;

const wrap = (value: Minutes) => ((value % DAY) + DAY) % DAY;

/**
 * A 12-hour time: hour, minute and AM/PM, each with an up button above and
 * a down button below. Tab moves from one part to the next; arrow keys step
 * the focused part, and digits (or A / P) type it.
 */
export function TimePicker({
  value,
  onChange,
  label,
}: {
  value: Minutes;
  onChange: (value: Minutes) => void;
  label: string;
}) {
  const hours24 = Math.floor(value / 60);
  const minutes = value % 60;
  const pm = hours24 >= 12;
  const hours12 = hours24 % 12 || 12;

  const hourRef = useRef<HTMLSpanElement>(null);
  const minuteRef = useRef<HTMLSpanElement>(null);
  const periodRef = useRef<HTMLSpanElement>(null);
  // The digit typed so far into the hour or minute, waiting for a second one.
  const typed = useRef("");

  const setHour12 = (h: number) => onChange((pm ? 12 : 0) * 60 + (h % 12) * 60 + minutes);
  const setMinute = (m: number) => onChange(hours24 * 60 + m);

  const stepHour = (dir: 1 | -1) => onChange(wrap(value + dir * 60));
  const stepMinute = (dir: 1 | -1) => {
    // Go to the next multiple of the step, keeping the hour.
    const next = dir > 0 ? Math.floor(minutes / MINUTE_STEP + 1) * MINUTE_STEP : Math.ceil(minutes / MINUTE_STEP - 1) * MINUTE_STEP;
    setMinute((next + 60) % 60);
  };
  const togglePeriod = () => onChange(wrap(value + 12 * 60));

  const onHourKey = (e: KeyboardEvent) => {
    if (arrows(e, stepHour)) return;
    if (!/^\d$/.test(e.key)) return;
    e.preventDefault();
    const digits = typed.current + e.key;
    const n = Number(digits);
    if (typed.current && n >= 1 && n <= 12) {
      setHour12(n);
      typed.current = "";
      minuteRef.current?.focus();
    } else if (Number(e.key) >= 2) {
      setHour12(Number(e.key));
      typed.current = "";
      minuteRef.current?.focus();
    } else {
      if (Number(e.key) === 1) setHour12(1);
      typed.current = e.key;
    }
  };

  const onMinuteKey = (e: KeyboardEvent) => {
    if (arrows(e, stepMinute)) return;
    if (!/^\d$/.test(e.key)) return;
    e.preventDefault();
    if (typed.current) {
      setMinute(Number(typed.current + e.key));
      typed.current = "";
      periodRef.current?.focus();
    } else if (Number(e.key) >= 6) {
      setMinute(Number(e.key));
      periodRef.current?.focus();
    } else {
      setMinute(Number(e.key));
      typed.current = e.key;
    }
  };

  const onPeriodKey = (e: KeyboardEvent) => {
    if (arrows(e, togglePeriod)) return;
    const key = e.key.toLowerCase();
    if (key === "a" || key === "p") {
      e.preventDefault();
      if ((key === "p") !== pm) togglePeriod();
    }
  };

  return (
    <div className="time-picker" role="group" aria-label={label}>
      <SpinPart
        partRef={hourRef}
        label="Hour"
        text={String(hours12)}
        valueNow={hours12}
        range={[1, 12]}
        onStep={stepHour}
        onKeyDown={onHourKey}
        onBlur={() => (typed.current = "")}
      />
      <span className="time-sep" aria-hidden="true">
        :
      </span>
      <SpinPart
        partRef={minuteRef}
        label="Minute"
        text={String(minutes).padStart(2, "0")}
        valueNow={minutes}
        range={[0, 59]}
        onStep={stepMinute}
        onKeyDown={onMinuteKey}
        onBlur={() => (typed.current = "")}
      />
      <SpinPart
        partRef={periodRef}
        label="AM or PM"
        text={pm ? "PM" : "AM"}
        onStep={togglePeriod}
        onKeyDown={onPeriodKey}
      />
    </div>
  );
}
