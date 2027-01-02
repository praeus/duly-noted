// Typed wrappers for the Tauri commands in src-tauri/src/commands.rs.
// Times are Unix milliseconds.

import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type NoteId = number;
export type ReminderId = number;

export interface Note {
  id: NoteId;
  text: string;
  created_at: number;
  modified_at: number;
  /** Last change to the text: what lists sort by and show. */
  note_changed_at: number;
  notified_at: number | null;
  deleted_at: number | null;
  done: boolean;
}

export interface Reminder {
  id: ReminderId;
  note_id: NoteId;
  remind_at: number;
  notified_at: number | null;
  created_at: number;
  /** The words in the note it was found from; null if added by hand. */
  phrase: string | null;
  /** null for a one-off reminder; a weekly one keeps `remind_at` at its next time. */
  repeat: Repeat | null;
}

export type Repeat = "weekly";

interface Page<T> {
  items: T[];
  total: number;
  offset: number;
  limit: number;
}

interface NoteHit {
  note: Note;
  rank: number;
  snippet: string;
}

export type Theme = "system" | "light" | "dark";

/** A local time of day, "HH:MM". */
export type TimeOfDay = string;

export interface LlmSettings {
  enabled: boolean;
  /** A preset id, or "custom" for `custom_model`. */
  model: string;
  custom_model: string | null;
  /** 0 to 2. */
  temperature: number;
  /** 1 to 4096. */
  max_tokens: number;
  /** 1 to 1000. */
  top_k: number;
  /** Above 0, at most 1. */
  top_p: number;
  /** null is random. */
  seed: number | null;
  /** 256 to 32768. */
  context_size: number;
  /** 1 to 64; null is automatic. */
  threads: number | null;
  /** Notes shown to the model, 1 to 100... */
  sample_size: number;
  /** ...picked from this many of the latest (sample_size to 1000). */
  sample_window: number;
}

export interface Settings {
  appearance: { theme: Theme };
  llm: LlmSettings;
  transcription: { enabled: boolean };
  nudge: { times: TimeOfDay[] };
  /** Reminders from dates and times written in notes. */
  reminders: { from_text: boolean; default_time: TimeOfDay };
  /** The system prompt for Suggest. */
  suggest: { prompt: string };
}

/** A JSON Merge Patch of the settings: null puts a value back to its default. */
export type SettingsPatch = {
  [K in keyof Settings]?: { [F in keyof Settings[K]]?: Settings[K][F] | null };
};

export interface ModelPreset {
  id: string;
  name: string;
  size_mb: number;
  note: string;
}

export type ModelStatus =
  | { state: "pending" }
  | { state: "not_downloaded" }
  | { state: "downloading"; file: string; downloaded: number; total: number | null }
  | { state: "loading" }
  | { state: "ready" }
  | { state: "failed"; error: string };

export type StatusCommand = "llm_status" | "transcription_status";

interface Transcript {
  text: string;
}

/** What every command rejects with. */
export interface CommandError {
  kind: string;
  message: string;
}

type StreamEvent =
  | { event: "token"; data: string }
  | { event: "done" }
  | { event: "error"; data: CommandError };

// ----- notes -----------------------------------------------------------------

export const createNote = (text: string) => invoke<Note>("note_create", { text });
export const getNote = (id: NoteId) => invoke<Note | null>("note_get", { id });
export const updateNote = (id: NoteId, text: string) => invoke<Note>("note_update", { id, text });
export const deleteNote = (id: NoteId) => invoke<Note>("note_delete", { id });
export const setNoteDone = (id: NoteId, done: boolean) =>
  invoke<Note>("note_set_done", { id, done });

/** A page of notes: newest first, or best match first when searching. */
export async function listNotes(
  search: string,
  offset: number,
  limit: number,
): Promise<{ notes: Note[]; total: number }> {
  const query = { offset, limit };
  if (!search) {
    const page = await invoke<Page<Note>>("note_list", { query });
    return { notes: page.items, total: page.total };
  }
  const page = await invoke<Page<NoteHit>>("note_search", { text: search, query });
  return { notes: page.items.map((hit) => hit.note), total: page.total };
}

/** Stream a suggested note, calling `onText` with all the text so far. */
export async function suggestNote(onText: (text: string) => void): Promise<string> {
  let text = "";
  await new Promise<void>((resolve, reject) => {
    const onEvent = new Channel<StreamEvent>();
    onEvent.onmessage = (m) => {
      if (m.event === "token") {
        text += m.data;
        onText(text);
      } else if (m.event === "done") resolve();
      else reject(m.data);
    };
    invoke("note_suggest", { onEvent }).catch(reject);
  });
  return invoke<string>("note_suggest_clean", { text });
}

// ----- reminders ---------------------------------------------------------------

export const listReminders = (noteId: NoteId) => invoke<Reminder[]>("reminder_list", { noteId });
export const addReminder = (noteId: NoteId, remindAt: number, repeat: Repeat | null = null) =>
  invoke<Reminder>("reminder_add", { noteId, remindAt, repeat });
export const deleteReminder = (id: ReminderId) => invoke<boolean>("reminder_delete", { id });

// ----- settings and models -----------------------------------------------------

export const getSettings = () => invoke<Settings>("settings_get");
export const updateSettings = (patch: SettingsPatch) =>
  invoke<Settings>("settings_update", { patch });
export const listModels = () => invoke<ModelPreset[]>("llm_models");
export const modelStatus = (command: StatusCommand) => invoke<ModelStatus>(command);

/** Transcribe 16 kHz 16-bit little-endian mono PCM. */
export async function transcribe(pcm: Uint8Array): Promise<string> {
  const transcript = await invoke<Transcript>("transcribe_pcm16", pcm, {
    headers: { "sample-rate": "16000" },
  });
  return transcript.text;
}

// ----- sync ----------------------------------------------------------------------

export interface SyncDevice {
  id: string;
  /** Empty until it has told. */
  name: string;
  /** When a sync with it last completed (Unix milliseconds). */
  last_synced_at: number | null;
  /** What the user has to do to sync again. */
  problem: string | null;
}

export interface SyncStatus {
  /** The other devices. */
  devices: SyncDevice[];
  /** Whether a pairing code is waiting to be scanned. */
  pairing: boolean;
  /** Whether this device scans the pairing code (the phone) or shows it. */
  scans: boolean;
}

export const syncStatus = () => invoke<SyncStatus>("sync_status");
/** A QR code for the phone to scan, as an SVG image. */
export const pairingCode = () => invoke<string>("sync_pairing_code");
/** Pair with the device whose code reads `text`. */
export const pair = (text: string) => invoke<void>("sync_pair", { text });
export const syncNow = () => invoke<void>("sync_now");
/** Remove a device, on all the others too. */
export const unpair = (id: string) => invoke<void>("sync_unpair", { id });

// ----- events --------------------------------------------------------------------

/** Listen for `event`. Returns a function that stops listening. */
function on(event: string, onEvent: () => void): () => void {
  const unlisten = listen(event, onEvent);
  return () => void unlisten.then((stop) => stop());
}

/** Notes changed outside the UI: from the watch, or from another device. */
export const onNotesChanged = (onChange: () => void) => on("notes-changed", onChange);
/** Settings arrived from another device. */
export const onSettingsChanged = (onChange: () => void) => on("settings-changed", onChange);
/** `syncStatus` changed. */
export const onSyncChanged = (onChange: () => void) => on("sync-changed", onChange);
