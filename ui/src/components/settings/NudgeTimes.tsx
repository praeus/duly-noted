import { useState, type FormEvent } from "react";
import type { TimeOfDay } from "../../lib/api";
import { formatTimeOfDay } from "../../lib/format";
import { CloseIcon } from "../Icons";
import { TimePicker, toMinutes, toTimeOfDay } from "./TimePicker";

/** Saved nudge times as chips, with Add and a time picker below to add one. */
export function NudgeTimes({
  times,
  onChange,
}: {
  times: TimeOfDay[];
  onChange: (times: TimeOfDay[]) => void;
}) {
  const [newTime, setNewTime] = useState(toMinutes("09:00"));

  const add = (e: FormEvent) => {
    e.preventDefault();
    onChange([...times, toTimeOfDay(newTime)]); // the backend sorts and drops duplicates
  };

  return (
    <>
      {times.length > 0 && (
        <ul className="chips-list" aria-label="Nudge times">
          {times.map((time) => {
            const label = formatTimeOfDay(time);
            return (
              <li key={time}>
                {label}
                <button
                  type="button"
                  className="icon"
                  aria-label={`Remove ${label}`}
                  onClick={() => onChange(times.filter((t) => t !== time))}
                >
                  <CloseIcon />
                </button>
              </li>
            );
          })}
        </ul>
      )}
      <form className="inline-form add-time" onSubmit={add}>
        <button type="submit">Add</button>
        <TimePicker label="New nudge time" value={newTime} onChange={setNewTime} />
      </form>
    </>
  );
}
