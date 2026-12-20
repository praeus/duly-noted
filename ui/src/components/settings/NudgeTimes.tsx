import { useState, type FormEvent } from "react";
import type { TimeOfDay } from "../../lib/api";
import { formatTimeOfDay } from "../../lib/format";
import { CloseIcon } from "../Icons";

/** Saved nudge times as chips, with a time input below to add one. */
export function NudgeTimes({
  times,
  onChange,
}: {
  times: TimeOfDay[];
  onChange: (times: TimeOfDay[]) => void;
}) {
  const [newTime, setNewTime] = useState("");

  const add = (e: FormEvent) => {
    e.preventDefault();
    if (!newTime) return;
    onChange([...times, newTime]); // the backend sorts and drops duplicates
    setNewTime("");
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
        <input
          type="time"
          required
          aria-label="New nudge time"
          value={newTime}
          onChange={(e) => setNewTime(e.target.value)}
        />
        <button type="submit">Add</button>
      </form>
    </>
  );
}
