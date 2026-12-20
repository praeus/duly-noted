import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  addReminder,
  deleteReminder,
  getNote,
  listReminders,
  updateNote,
  type Note,
  type NoteId,
  type Reminder,
} from "../lib/api";
import { formatDateTime, nextHour, remindersSet, toLocalInput } from "../lib/format";
import { BellIcon, CloseIcon } from "./Icons";
import { Panel } from "./Panel";
import { useToast } from "./Toast";

/**
 * Edit a note and its reminders. The text is saved when the panel closes;
 * `onSaved` follows a change.
 */
export function Editor({
  id,
  onBack,
  onSaved,
}: {
  id: NoteId;
  onBack: () => void;
  onSaved: () => void;
}) {
  const { toast, report } = useToast();
  const [note, setNote] = useState<Note | null>(null);
  const [text, setText] = useState("");
  const [reminders, setReminders] = useState<Reminder[]>([]);
  const [remindAt, setRemindAt] = useState(() => toLocalInput(nextHour()));

  useEffect(() => {
    Promise.all([getNote(id), listReminders(id)])
      .then(([n, r]) => {
        if (!n) return onBack(); // deleted meanwhile
        setNote(n);
        setText(n.text);
        setReminders(r);
      })
      .catch(report);
  }, [id, onBack, report]);

  // Save on close (unmount), with the latest text. Saving may add reminders
  // for dates in the text: say so, as the panel is gone by then.
  const latest = useRef({ note, text, reminders, onSaved });
  latest.current = { note, text, reminders, onSaved };
  useEffect(
    () => () => {
      const { note, text, reminders, onSaved } = latest.current;
      if (note && text !== note.text && text.trim()) {
        const before = new Set(reminders.map((r) => r.id));
        updateNote(note.id, text)
          .then(() => {
            onSaved();
            return listReminders(note.id);
          })
          .then((after) => {
            const found = remindersSet(after.filter((r) => !before.has(r.id) && r.phrase !== null));
            if (found) toast(found);
          }, report);
      }
    },
    [report, toast],
  );

  const refreshReminders = async () => setReminders(await listReminders(id));

  const add = async (e: FormEvent) => {
    e.preventDefault();
    const at = new Date(remindAt).getTime();
    if (!Number.isFinite(at)) return;
    if (at <= Date.now()) return toast("Pick a time in the future");
    try {
      await addReminder(id, at);
      await refreshReminders();
    } catch (err) {
      report(err);
    }
  };

  const remove = async (reminderId: number) => {
    try {
      await deleteReminder(reminderId);
      await refreshReminders();
    } catch (err) {
      report(err);
    }
  };

  return (
    <Panel onBack={onBack}>
      <textarea aria-label="Note" value={text} onChange={(e) => setText(e.target.value)} />
      <ul className="reminders">
        {reminders.map((r) => (
          <li key={r.id} className={r.notified_at !== null || r.remind_at <= Date.now() ? "past" : undefined}>
            <span>
              <time dateTime={new Date(r.remind_at).toISOString()}>{formatDateTime(r.remind_at)}</time>
              {r.phrase !== null && <q>{r.phrase}</q>}
            </span>
            <button type="button" className="icon" aria-label="Delete reminder" onClick={() => remove(r.id)}>
              <CloseIcon />
            </button>
          </li>
        ))}
      </ul>
      <form className="reminder-form" onSubmit={add}>
        <input
          type="datetime-local"
          required
          aria-label="Reminder time"
          value={remindAt}
          onChange={(e) => setRemindAt(e.target.value)}
        />
        <button type="submit" aria-label="Add reminder">
          <BellIcon />
          Remind
        </button>
      </form>
    </Panel>
  );
}
