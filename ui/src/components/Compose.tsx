import { useEffect, useRef, useState, type ReactNode } from "react";
import { createNote, listReminders, suggestNote, transcribe } from "../lib/api";
import { remindersSet } from "../lib/format";
import { Recorder } from "../lib/recorder";
import { useModelTask } from "../hooks/useModelTask";
import { MicIcon, NewNoteIcon, StopIcon, SuggestIcon } from "./Icons";
import { useToast } from "./Toast";

/** `addition` after `text`, a blank line between them. */
function append(text: string, addition: string): string {
  const base = text.trimEnd();
  return base ? `${base}\n\n${addition}` : addition;
}

/** An action button's content: its label, or on phones its icon. */
function ActionLabel({ icon, label }: { icon: ReactNode; label: string }) {
  return (
    <>
      {icon}
      <span>{label}</span>
    </>
  );
}

/** The new-note box with its Suggest, Transcribe and Note buttons. */
export function Compose({
  suggestEnabled,
  transcriptionEnabled,
  onCreated,
}: {
  suggestEnabled: boolean;
  transcriptionEnabled: boolean;
  onCreated: () => void;
}) {
  const { toast, report } = useToast();
  const [draft, setDraft] = useState("");
  const textarea = useRef<HTMLTextAreaElement>(null);

  // After the next render, so the new text is in the box.
  const focusEnd = () =>
    requestAnimationFrame(() => {
      const el = textarea.current;
      if (!el) return;
      el.focus();
      el.selectionStart = el.selectionEnd = el.value.length;
    });

  const save = async () => {
    if (!draft.trim()) return textarea.current?.focus();
    try {
      const note = await createNote(draft);
      setDraft("");
      onCreated();
      const found = remindersSet(await listReminders(note.id));
      if (found) toast(found);
    } catch (err) {
      report(err);
    }
  };

  // Suggest: stream a note from the model after what is already there.
  const suggestion = useModelTask("llm_status");
  const suggest = async () => {
    const before = draft;
    try {
      const text = await suggestion.run(() =>
        suggestNote((sofar) => setDraft(append(before, sofar.trimStart()))),
      );
      setDraft(append(before, text.trimStart()));
      focusEnd();
    } catch (err) {
      report(err);
    }
  };

  // Transcribe: record until pressed again, then add the text to the draft.
  const recorder = useRef(new Recorder());
  const [recording, setRecording] = useState(false);
  const transcription = useModelTask("transcription_status");
  const toggleRecording = async () => {
    try {
      if (!recorder.current.recording) {
        await recorder.current.start();
        setRecording(true);
        return;
      }
      setRecording(false);
      const pcm = await recorder.current.stop();
      if (pcm.length < 3200) return; // under 0.1 s: nothing said
      const text = (await transcription.run(() => transcribe(pcm))).trim();
      if (!text) return toast("Didn't catch that");
      setDraft((d) => append(d, text));
      focusEnd();
    } catch (err) {
      setRecording(false);
      report(err);
    }
  };

  // Turning transcription off mid-recording throws the recording away.
  useEffect(() => {
    if (!transcriptionEnabled && recorder.current.recording) {
      recorder.current.cancel();
      setRecording(false);
    }
  }, [transcriptionEnabled]);

  return (
    <section className="compose">
      <textarea
        ref={textarea}
        rows={4}
        placeholder="Note something"
        aria-label="New note"
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
            e.preventDefault();
            save();
          }
        }}
      />
      <div className="actions">
        <button type="button" disabled={!suggestEnabled || suggestion.busy} onClick={suggest}>
          {suggestion.progress ?? <ActionLabel icon={<SuggestIcon />} label="Suggest" />}
        </button>
        <button
          type="button"
          className={recording ? "active" : undefined}
          disabled={!transcriptionEnabled || transcription.busy}
          onClick={toggleRecording}
        >
          {transcription.progress ??
            (recording ? (
              <ActionLabel icon={<StopIcon />} label="Stop" />
            ) : (
              <ActionLabel icon={<MicIcon />} label="Transcribe" />
            ))}
        </button>
        <button type="button" className="primary" onClick={save}>
          <ActionLabel icon={<NewNoteIcon />} label="Note" />
        </button>
      </div>
    </section>
  );
}
