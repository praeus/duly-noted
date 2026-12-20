"use strict";

const { invoke, Channel } = window.__TAURI__.core;

const PAGE_SIZE = 30;
const $ = (id) => document.getElementById(id);

// ----- helpers ---------------------------------------------------------------

let toastTimer;
function toast(message) {
  const el = $("toast");
  el.textContent = message;
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (el.hidden = true), 4000);
}

/** Show a command error ({kind, message}) or any thrown value. */
function report(error) {
  console.error(error);
  toast(error?.message ?? String(error));
}

function formatDate(ms) {
  const date = new Date(ms);
  const now = new Date();
  if (date.toDateString() === now.toDateString()) {
    return date.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  }
  const options = { month: "short", day: "numeric" };
  if (date.getFullYear() !== now.getFullYear()) options.year = "numeric";
  return date.toLocaleDateString(undefined, options);
}

function formatDateTime(ms) {
  return new Date(ms).toLocaleString(undefined, {
    weekday: "short",
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

/** `datetime-local` value for a time, in local time. */
function toLocalInput(ms) {
  const d = new Date(ms);
  const pad = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** While `work` runs, show download progress of a model on `button`. */
async function withModelProgress(button, statusCommand, work) {
  const label = button.textContent;
  button.disabled = true;
  let polling = true;
  (async () => {
    while (polling) {
      try {
        const s = await invoke(statusCommand);
        if (!polling) break;
        button.textContent =
          s.state === "downloading" && s.total
            ? `${Math.floor((100 * s.downloaded) / s.total)}%`
            : "…";
      } catch {
        break;
      }
      await new Promise((r) => setTimeout(r, 500));
    }
  })();
  try {
    return await work();
  } finally {
    polling = false;
    button.textContent = label;
    button.disabled = false;
  }
}

// ----- compose -----------------------------------------------------------------

const draft = $("draft");

function insertIntoDraft(text) {
  text = text.trim();
  if (!text) return;
  const current = draft.value.trimEnd();
  draft.value = current ? `${current}\n\n${text}` : text;
  draft.focus();
  draft.selectionStart = draft.selectionEnd = draft.value.length;
}

async function saveDraft() {
  const text = draft.value;
  if (!text.trim()) return draft.focus();
  try {
    await invoke("note_create", { text });
    draft.value = "";
    await reloadNotes();
  } catch (e) {
    report(e);
  }
}

$("note").addEventListener("click", saveDraft);
draft.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
    e.preventDefault();
    saveDraft();
  }
});

$("suggest").addEventListener("click", async (e) => {
  const button = e.currentTarget;
  const before = draft.value;
  let text = "";
  const show = () => {
    const base = before.trimEnd();
    draft.value = base ? `${base}\n\n${text.trimStart()}` : text.trimStart();
  };
  try {
    await withModelProgress(button, "llm_status", () =>
      new Promise((resolve, reject) => {
        const onEvent = new Channel();
        onEvent.onmessage = (m) => {
          if (m.event === "token") {
            text += m.data;
            show();
          } else if (m.event === "done") resolve();
          else if (m.event === "error") reject(m.data);
        };
        invoke("note_suggest", { onEvent }).catch(reject);
      }),
    );
    text = await invoke("note_suggest_clean", { text });
    show();
    draft.focus();
  } catch (err) {
    report(err);
  }
});

// Transcribe: record from the microphone until pressed again, then put the
// text in the draft.
const recorder = {
  stream: null,
  context: null,
  processor: null,
  chunks: [],
};

async function startRecording(button) {
  recorder.stream = await navigator.mediaDevices.getUserMedia({
    audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true },
  });
  recorder.context = new AudioContext();
  const source = recorder.context.createMediaStreamSource(recorder.stream);
  // ScriptProcessorNode is deprecated but works everywhere (WebView2,
  // WebKitGTK, WKWebView, Android WebView) with no extra module file.
  recorder.processor = recorder.context.createScriptProcessor(4096, 1, 1);
  recorder.chunks = [];
  recorder.processor.onaudioprocess = (e) =>
    recorder.chunks.push(new Float32Array(e.inputBuffer.getChannelData(0)));
  source.connect(recorder.processor);
  recorder.processor.connect(recorder.context.destination);
  button.textContent = "Stop";
  button.classList.add("active");
}

/** Stop recording; returns 16 kHz 16-bit PCM bytes. */
async function stopRecording(button) {
  const rate = recorder.context.sampleRate;
  recorder.processor.disconnect();
  recorder.stream.getTracks().forEach((t) => t.stop());
  await recorder.context.close();
  button.textContent = "Transcribe";
  button.classList.remove("active");

  const length = recorder.chunks.reduce((n, c) => n + c.length, 0);
  const samples = new Float32Array(length);
  let at = 0;
  for (const chunk of recorder.chunks) {
    samples.set(chunk, at);
    at += chunk.length;
  }
  recorder.chunks = [];
  recorder.stream = recorder.context = recorder.processor = null;
  return toPcm16(samples, rate, 16000);
}

/** Resample (linear) to `to` Hz and convert to little-endian 16-bit PCM. */
function toPcm16(samples, from, to) {
  const ratio = from / to;
  const length = Math.floor(samples.length / ratio);
  const out = new DataView(new ArrayBuffer(length * 2));
  for (let i = 0; i < length; i++) {
    const pos = i * ratio;
    const j = Math.floor(pos);
    const next = samples[Math.min(j + 1, samples.length - 1)];
    const v = samples[j] + (next - samples[j]) * (pos - j);
    out.setInt16(i * 2, Math.max(-1, Math.min(1, v)) * 0x7fff, true);
  }
  return new Uint8Array(out.buffer);
}

$("transcribe").addEventListener("click", async (e) => {
  const button = e.currentTarget;
  try {
    if (!recorder.stream) return await startRecording(button);
    const pcm = await stopRecording(button);
    if (pcm.length < 3200) return; // under 0.1 s: nothing said
    const transcript = await withModelProgress(button, "transcription_status", () =>
      invoke("transcribe_pcm16", pcm, { headers: { "sample-rate": "16000" } }),
    );
    if (transcript.text.trim()) insertIntoDraft(transcript.text);
    else toast("Didn't catch that");
  } catch (err) {
    button.textContent = "Transcribe";
    button.classList.remove("active");
    report(err);
  }
});

// ----- note list ---------------------------------------------------------------

const list = {
  el: $("notes"),
  search: "",
  offset: 0,
  total: 0,
  loading: false,
  /** Bumped on every reload, so late pages of an old query are dropped. */
  generation: 0,
};

function noteItem(note) {
  const li = document.createElement("li");
  li.dataset.id = note.id;

  const body = document.createElement("div");
  body.className = "body";
  const text = document.createElement("div");
  text.className = "text";
  text.textContent = note.text;
  const time = document.createElement("time");
  time.dateTime = new Date(note.modified_at).toISOString();
  time.textContent = formatDate(note.modified_at);
  body.append(text, time);

  const done = document.createElement("button");
  done.type = "button";
  done.className = "icon done";
  done.setAttribute("aria-label", "Done");
  done.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg>';
  const showDone = () => {
    li.classList.toggle("is-done", !!note.done);
    done.setAttribute("aria-pressed", String(!!note.done));
  };
  showDone();
  done.addEventListener("click", async (e) => {
    e.stopPropagation();
    try {
      note = await invoke("note_set_done", { id: note.id, done: !note.done });
      showDone();
    } catch (err) {
      report(err);
    }
  });

  const remove = document.createElement("button");
  remove.type = "button";
  remove.className = "icon";
  remove.setAttribute("aria-label", "Delete note");
  remove.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>';
  remove.addEventListener("click", async (e) => {
    e.stopPropagation();
    try {
      await invoke("note_delete", { id: note.id });
      li.remove();
      list.offset--;
      list.total--;
      if (!list.el.children.length) showEmpty();
    } catch (err) {
      report(err);
    }
  });

  li.append(body, done, remove);
  li.addEventListener("click", () => openEditor(note.id));
  return li;
}

function showEmpty() {
  const li = document.createElement("li");
  li.className = "empty";
  li.textContent = list.search ? "No matches" : "No notes yet";
  list.el.replaceChildren(li);
}

async function loadMore() {
  if (list.loading || (list.offset > 0 && list.offset >= list.total)) return;
  list.loading = true;
  const generation = list.generation;
  try {
    const query = { offset: list.offset, limit: PAGE_SIZE };
    const page = list.search
      ? await invoke("note_search", { text: list.search, query })
      : await invoke("note_list", { query });
    if (generation !== list.generation) return;
    const notes = list.search ? page.items.map((hit) => hit.note) : page.items;
    if (list.offset === 0) list.el.replaceChildren();
    list.el.append(...notes.map(noteItem));
    list.offset += notes.length;
    list.total = page.total;
    if (page.total === 0) showEmpty();
  } catch (err) {
    report(err);
  } finally {
    if (generation === list.generation) list.loading = false;
  }
  // Keep filling while the sentinel is still on screen.
  if (generation === list.generation && list.offset < list.total && sentinelVisible) loadMore();
}

function reloadNotes() {
  list.generation++;
  list.loading = false;
  list.offset = 0;
  list.total = 0;
  return loadMore();
}

let sentinelVisible = false;
new IntersectionObserver((entries) => {
  sentinelVisible = entries[0].isIntersecting;
  if (sentinelVisible) loadMore();
}).observe($("more"));

let searchTimer;
$("search").addEventListener("input", (e) => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => {
    const text = e.target.value.trim();
    if (text === list.search) return;
    list.search = text;
    reloadNotes();
  }, 200);
});

// ----- editor ------------------------------------------------------------------

const editor = {
  el: $("editor"),
  text: $("editor-text"),
  note: null,
};

async function openEditor(id) {
  try {
    const [note, reminders] = await Promise.all([
      invoke("note_get", { id }),
      invoke("reminder_list", { noteId: id }),
    ]);
    if (!note) return reloadNotes();
    editor.note = note;
    editor.text.value = note.text;
    renderReminders(reminders);
    $("reminder-at").value = toLocalInput(nextHour());
    showPanel(editor.el);
  } catch (err) {
    report(err);
  }
}

async function closeEditor() {
  const note = editor.note;
  const text = editor.text.value;
  editor.note = null;
  if (note && text !== note.text && text.trim()) {
    try {
      await invoke("note_update", { id: note.id, text });
      await reloadNotes();
    } catch (err) {
      report(err);
    }
  }
}

function nextHour() {
  const d = new Date();
  d.setHours(d.getHours() + 1, 0, 0, 0);
  return d.getTime();
}

function renderReminders(reminders) {
  $("reminders").replaceChildren(
    ...reminders.map((r) => {
      const li = document.createElement("li");
      if (r.notified_at !== null || r.remind_at <= Date.now()) li.className = "past";
      const time = document.createElement("time");
      time.dateTime = new Date(r.remind_at).toISOString();
      time.textContent = formatDateTime(r.remind_at);
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "icon";
      remove.setAttribute("aria-label", "Delete reminder");
      remove.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>';
      remove.addEventListener("click", async () => {
        try {
          await invoke("reminder_delete", { id: r.id });
          await refreshReminders();
        } catch (err) {
          report(err);
        }
      });
      li.append(time, remove);
      return li;
    }),
  );
}

async function refreshReminders() {
  if (!editor.note) return;
  renderReminders(await invoke("reminder_list", { noteId: editor.note.id }));
}

$("reminder-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const remindAt = new Date($("reminder-at").value).getTime();
  if (!Number.isFinite(remindAt)) return;
  if (remindAt <= Date.now()) return toast("Pick a time in the future");
  try {
    await invoke("reminder_add", { noteId: editor.note.id, remindAt });
    await refreshReminders();
  } catch (err) {
    report(err);
  }
});

// ----- settings ----------------------------------------------------------------

function applyTheme(theme) {
  document.documentElement.dataset.theme = theme;
  localStorage.setItem("theme", theme);
  for (const b of $("theme").children) b.setAttribute("aria-pressed", b.dataset.value === theme);
}

$("open-settings").addEventListener("click", () => {
  showPanel($("settings"));
  pollModelStatus();
});

$("theme").addEventListener("click", async (e) => {
  const theme = e.target.closest("button")?.dataset.value;
  if (!theme) return;
  const previous = document.documentElement.dataset.theme;
  applyTheme(theme);
  try {
    await invoke("settings_update", { patch: { appearance: { theme } } });
  } catch (err) {
    applyTheme(previous);
    report(err);
  }
});

// Nudge times.
let nudgeTimes = [];

// "HH:MM" as the time input shows it, e.g. 11:00 PM.
function formatTimeOfDay(time) {
  const [hours, minutes] = time.split(":").map(Number);
  return new Date(2000, 0, 1, hours, minutes).toLocaleTimeString(undefined, {
    hour: "numeric",
    minute: "2-digit",
  });
}

function renderNudgeTimes() {
  $("nudge-times").hidden = nudgeTimes.length === 0;
  $("nudge-times").replaceChildren(
    ...nudgeTimes.map((time) => {
      const label = formatTimeOfDay(time);
      const li = document.createElement("li");
      li.append(label);
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "icon";
      remove.setAttribute("aria-label", `Remove ${label}`);
      remove.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>';
      remove.addEventListener("click", () => saveNudgeTimes(nudgeTimes.filter((t) => t !== time)));
      li.append(remove);
      return li;
    }),
  );
}

async function saveNudgeTimes(times) {
  try {
    const settings = await invoke("settings_update", { patch: { nudge: { times } } });
    nudgeTimes = settings.nudge.times;
    renderNudgeTimes();
    showTranscription(settings.transcription.enabled);
  } catch (err) {
    report(err);
  }
}

$("nudge-form").addEventListener("submit", (e) => {
  e.preventDefault();
  const time = $("nudge-at").value; // "HH:MM"
  if (time) {
    saveNudgeTimes([...nudgeTimes, time]);
    e.target.reset();
  }
});

// Model.
const isAndroid = /Android/i.test(navigator.userAgent);
let llm = null; // the llm settings, as stored

async function fillModels() {
  const presets = await invoke("llm_models");
  const option = (value, text) => Object.assign(document.createElement("option"), { value, text });
  $("model").replaceChildren(
    option("none", "No model"),
    ...presets.map((p) => option(p.id, `${p.name} · ${formatSize(p.size_mb)} · ${p.note}`)),
    option("custom", "Custom GGUF…"),
  );
}

function formatSize(mb) {
  return mb >= 1000 ? `${(mb / 1000).toFixed(1)} GB` : `${mb} MB`;
}

function showModel() {
  $("model").value = llm.enabled ? llm.model : "none";
  $("custom-model").hidden = !llm.enabled || llm.model !== "custom";
  $("custom-model-input").value = llm.custom_model ?? "";
  $("suggest").disabled = !llm.enabled;
  if (!llm.enabled) $("model-status").textContent = "";
}

async function saveModel(patch) {
  try {
    const settings = await invoke("settings_update", { patch: { llm: patch } });
    llm = settings.llm;
    pollModelStatus();
  } catch (err) {
    report(err);
  }
  showModel();
}

$("model").addEventListener("change", (e) => {
  const value = e.target.value;
  if (value === "none") {
    // Stops the model and deletes its downloaded files.
    saveModel({ enabled: false });
  } else if (value === "custom") {
    // Wait for a URL or file before switching.
    $("custom-model").hidden = false;
    $("custom-model-input").focus();
  } else {
    saveModel({ enabled: true, model: value });
  }
});

$("custom-model").addEventListener("submit", (e) => {
  e.preventDefault();
  saveModel({ enabled: true, model: "custom", custom_model: $("custom-model-input").value.trim() });
});

// Android's file picker gives content URIs, not paths: there, use a URL.
$("browse-model").hidden = isAndroid;
$("browse-model").addEventListener("click", async () => {
  try {
    const path = await invoke("plugin:dialog|open", {
      options: { multiple: false, directory: false, filters: [{ name: "GGUF", extensions: ["gguf"] }] },
    });
    if (path) {
      $("custom-model-input").value = path;
      saveModel({ enabled: true, model: "custom", custom_model: path });
    }
  } catch (err) {
    report(err);
  }
});

let statusTimer;
async function pollModelStatus() {
  clearTimeout(statusTimer);
  if ($("settings").hidden || !llm?.enabled) return;
  let s;
  try {
    s = await invoke("llm_status");
  } catch {
    return;
  }
  const el = $("model-status");
  switch (s.state) {
    case "downloading":
      el.textContent = s.total
        ? `Downloading ${Math.floor((100 * s.downloaded) / s.total)}%`
        : "Downloading";
      break;
    case "loading":
      el.textContent = "Loading";
      break;
    case "failed":
      el.textContent = s.error;
      break;
    default:
      el.textContent = "";
  }
  if (s.state !== "ready" && s.state !== "failed") statusTimer = setTimeout(pollModelStatus, 1000);
}

// Transcription on or off. Off stops it and deletes its model files.
function showTranscription(enabled) {
  for (const b of $("transcription").children) {
    b.setAttribute("aria-pressed", String((b.dataset.value === "on") === enabled));
  }
  $("transcribe").disabled = !enabled;
  if (!enabled && recorder.stream) stopRecording($("transcribe")); // discard
}

$("transcription").addEventListener("click", async (e) => {
  const value = e.target.closest("button")?.dataset.value;
  if (!value) return;
  try {
    const settings = await invoke("settings_update", {
      patch: { transcription: { enabled: value === "on" } },
    });
    showTranscription(settings.transcription.enabled);
  } catch (err) {
    report(err);
  }
});

async function loadSettings() {
  try {
    const settings = await invoke("settings_get");
    applyTheme(settings.appearance.theme);
    nudgeTimes = settings.nudge.times;
    renderNudgeTimes();
    showTranscription(settings.transcription.enabled);
    llm = settings.llm;
    await fillModels();
    showModel();
  } catch (err) {
    report(err);
  }
}

// ----- panels --------------------------------------------------------------------

/** The open full-screen panel (editor or settings), if any. */
let openPanel = null;

function showPanel(panel) {
  openPanel = panel;
  panel.hidden = false;
  $("main").inert = true;
  $("open-settings").hidden = true;
  // The Android back button (and browser back) closes the panel.
  history.pushState({ panel: panel.id }, "");
}

function hidePanel() {
  if (!openPanel) return;
  const panel = openPanel;
  openPanel = null;
  panel.hidden = true;
  $("main").inert = false;
  $("open-settings").hidden = false;
  if (panel === editor.el) closeEditor();
}

for (const id of ["editor-close", "settings-close"]) {
  $(id).addEventListener("click", () => history.back());
}
window.addEventListener("popstate", hidePanel);
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && openPanel) history.back();
});

loadSettings();

reloadNotes();
