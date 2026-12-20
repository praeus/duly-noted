import { useEffect, useRef, type KeyboardEvent, type PointerEvent, type ReactNode, type RefObject } from "react";
import { ChevronDownIcon, ChevronUpIcon } from "../Icons";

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
      <Part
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
      <Part
        partRef={minuteRef}
        label="Minute"
        text={String(minutes).padStart(2, "0")}
        valueNow={minutes}
        range={[0, 59]}
        onStep={stepMinute}
        onKeyDown={onMinuteKey}
        onBlur={() => (typed.current = "")}
      />
      <Part
        partRef={periodRef}
        label="AM or PM"
        text={pm ? "PM" : "AM"}
        onStep={togglePeriod}
        onKeyDown={onPeriodKey}
      />
    </div>
  );
}

/** Handles the up and down arrow keys; true if it did. */
function arrows(e: KeyboardEvent, step: (dir: 1 | -1) => void): boolean {
  if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return false;
  e.preventDefault();
  step(e.key === "ArrowUp" ? 1 : -1);
  return true;
}

function Part({
  partRef,
  label,
  text,
  valueNow,
  range,
  onStep,
  onKeyDown,
  onBlur,
}: {
  partRef: RefObject<HTMLSpanElement | null>;
  label: string;
  text: string;
  valueNow?: number;
  range?: [number, number];
  onStep: (dir: 1 | -1) => void;
  onKeyDown: (e: KeyboardEvent) => void;
  onBlur?: () => void;
}) {
  return (
    <div className="time-part">
      <StepButton label={`${label} up`} onStep={() => onStep(1)}>
        <ChevronUpIcon />
      </StepButton>
      <span
        ref={partRef}
        className="time-value"
        role="spinbutton"
        tabIndex={0}
        aria-label={label}
        aria-valuenow={valueNow}
        aria-valuemin={range?.[0]}
        aria-valuemax={range?.[1]}
        aria-valuetext={text}
        onKeyDown={onKeyDown}
        onBlur={onBlur}
      >
        {text}
      </span>
      <StepButton label={`${label} down`} onStep={() => onStep(-1)}>
        <ChevronDownIcon />
      </StepButton>
    </div>
  );
}

/** An arrow button that steps once on press, then repeats while held. */
function StepButton({ label, onStep, children }: { label: string; onStep: () => void; children: ReactNode }) {
  const step = useRef(onStep);
  step.current = onStep;
  const timer = useRef<number | undefined>(undefined);

  const stop = () => {
    window.clearTimeout(timer.current);
    window.clearInterval(timer.current);
  };
  useEffect(() => stop, []);

  const start = (e: PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault(); // keep focus where it is
    step.current();
    timer.current = window.setTimeout(() => {
      timer.current = window.setInterval(() => step.current(), 90);
    }, 400);
  };

  return (
    <button
      type="button"
      className="icon time-step"
      tabIndex={-1}
      aria-label={label}
      onPointerDown={start}
      onPointerUp={stop}
      onPointerLeave={stop}
      onPointerCancel={stop}
    >
      {children}
    </button>
  );
}
