# duly-noted

Note taking and reminder app for Android and Desktop (Tauri 2) with
transcription and suggestions using on-device models: SQLite (libSQL) storage
of notes, reminders and settings with FTS5 search, a local LLM (llama.cpp) and
speech-to-text (sherpa-onnx + SenseVoice).

## Status

- [x] LLM and transcription services
- [x] `DBManager` for notes, reminders and settings, with Tauri commands
- [x] Notes UI: text box with Suggest / Transcribe / Note, paginated and
      searchable list, editor panel with reminders
- [x] Suggest (LLM prompt over a sample of recent notes)
- [x] Settings button and page: theme, nudge times, model (preset or custom GGUF URL/file)
- [x] Settings page: transcription on/off, "No model" (both delete their model files)
- [x] Reminders from dates and times written in a note ("tomorrow at 3pm")
- [x] Notifications on desktop and Android: reminders and nudges

## Layout

```
crates/app-surface/   the service surface: Manager, DBManager, LLMManager,
                      TranscriptionManager traits, their types and Error
                      (no native deps; share this with UIs, clients, other crates)
crates/app-core/      local implementations (no Tauri dependency); re-exports the surface
  src/manager.rs      LocalManager + ManagerConfig
  src/db/             LocalDBManager (libSQL): notes, reminders, settings
  src/llm/            LocalLLMManager (llama.cpp)
  src/transcription/  LocalTranscriptionManager (sherpa-onnx)
  src/models.rs       model download
  src/notifications.rs  which reminders and nudges go out, and when
  tests/              db, llm, transcription and manager tests
crates/app-sync/      pairs two devices and syncs them over iroh
src-tauri/            the Tauri app: starts LocalManager, exposes it as commands
  src/notify.rs       sends notifications (desktop: in-app timer; Android: OS schedule)
  src/sync.rs         runs app-sync, exposes it as commands
  src/tray.rs         desktop tray icon
  gen/android/        generated Android project (`tauri android init`), plus
                      the watch listener service (WatchListenerService.kt)
  src/watch.rs        notes from the watch, called from Kotlin through JNI
  src/downloads.rs    model download progress for ModelDownloadService.kt, which
                      keeps downloads running in the background on Android
wear/                 Wear OS watch app (Kotlin, Compose; its own Gradle build)
ui/                   frontend: React + TypeScript, built by Vite (vite.config.ts)
  src/lib/            typed wrappers for the Tauri commands, formatting, audio recorder
  src/hooks/          settings, note list paging, panels, model status
  src/components/     Compose, NoteList, Editor, settings/ (one file per setting)
```

## Services

The traits live in `app-surface`, which depends only on serde, futures,
async-trait, thiserror and hound, so code outside the core (a UI crate, a
remote client, another service) can use them without pulling in libSQL,
llama.cpp or onnxruntime. `app-core` implements them and re-exports the whole
surface, so `app_core::DBManager` and `app_surface::DBManager` are the same
trait.

Everything is reached through `Manager`, whose sub-managers are trait objects:
`db()` → `DBManager`, `llm()` → `LLMManager`, `transcription()` →
`TranscriptionManager`. All methods are async (tokio). `LocalManager` runs
them in-process; `LocalManager::from_parts` accepts any implementations, so a
client for a remote service can replace a local one later.

### DBManager

Three kinds of record, in a schema versioned with `PRAGMA user_version`
(migrations in `crates/app-core/src/db/local.rs`). All times are Unix
milliseconds.

**Notes** are text blobs with no title: `id`, `text`, `created_at`,
`modified_at` (any change by the user, for sync), `note_changed_at` (the text
only, for sorting and display), `notified_at` (last reminder or nudge about
it), `deleted_at` for soft delete, and a `done` flag: a done note stays listed but sends
no reminders or nudges. Ids are never reused.

| | |
|---|---|
| Write | `create_note`, `update_note` (also bumps `note_changed_at`), `delete_note` / `restore_note` (`deleted_at`), `purge_note`, `purge_deleted` (empty the trash), `set_note_done`, `mark_note_notified` |
| Read | `get_note`; `list_notes` (newest first) and `search_notes` (FTS5, best match first, with a snippet), both paged by `NoteQuery { deleted: exclude/include/only, offset, limit }` |
| Notifications | `sample_notes(count, window)`: random notes from the most recent ones, for Suggest; `nudge_candidate(quiet_since)`: a random note not notified about since then |

Blank text is refused. Search requires every word, the last as a prefix
(search-as-you-type), ignores diacritics and takes punctuation literally.

**Reminders** belong to a note (any number per note; purged with it):
`id`, `note_id`, `remind_at`, `notified_at` (`None` while pending), and
`phrase`: the words it was found from in the note's text (`None` if added by
hand). `add_reminder`, `add_reminder_from_text`, `get_reminder`,
`reminders_for(note)`, `update_reminder` (makes it pending again and clears
`phrase`), `delete_reminder`. For the scheduler:
`due_reminders(now)` (pending, with their notes), `next_reminder_at()` and
`mark_reminder_notified` (also stamps the note). Reminders on deleted or
done notes never come due.

**Reminders from text** (`app-core` `dates` and `text_reminders`): saving a
note (`note_create`, `note_update`) adds a reminder for each date or time
newly written in it, by fixed English rules ("tomorrow at 3pm", "Friday
morning", "Dec 25", "12/25/2026", "in 2 hours"; see `dates.rs` for how
ambiguous text resolves), and deletes pending ones whose words were removed.
Phrases left unchanged are not looked at again, so a reminder the user
deleted or moved stays that way.

**Settings** are typed (`Settings` in `app-surface`) with a default for every
field, stored one row per section:

| Section | Fields |
|---|---|
| `appearance` | `theme` (`system`, `light`, `dark`) |
| `llm` | `enabled`, `model` (a preset id or `custom`), `custom_model` (GGUF URL or absolute path), `temperature`, `max_tokens`, `sample_size`, `sample_window` |
| `transcription` | `enabled`, `language` (`auto`, `en`, `zh`, `ja`, `ko`, `yue`), `use_itn` |
| `nudge` | `enabled`, `times` (`["HH:MM", ...]`, local), `quiet_hours` |
| `reminders` | `from_text` (add reminders for dates written in notes), `default_time` (`"HH:MM"`, for a date without a time) |
| `suggest` | `prompt` (the system prompt for Suggest) |

`get_settings`, `update_settings(patch)` (JSON Merge Patch: `null` restores a
default; the result is validated and nothing changes if it is invalid) and
`reset_settings`. A stored section that no longer parses falls back to its
defaults, so the app always starts.

`LocalManager` starts the LLM and transcriber from the stored settings, and
`Manager::apply_settings` (called by the `settings_update` command) restarts
whichever one's settings changed. Turning one off (`llm.enabled` or
`transcription.enabled` false: "No model" and Transcription Off in the
settings panel) stops it and deletes its downloaded model files; the UI
disables Suggest or Transcribe.

Model presets (`MODEL_PRESETS`, all GGUF Q4_K_M from Hugging Face):

| id | Size | For |
|---|---|---|
| `qwen2.5-0.5b` | 490 MB | Fastest; any phone |
| `gemma-3-1b` | 806 MB | Best for phones |
| `llama-3.2-1b` (default) | 808 MB | Phones |
| `llama-3.2-3b` | 2.0 GB | Recent phones and laptops |
| `qwen3-4b-2507` | 2.5 GB | Best for laptops and desktops |

**Sync** (notes, reminders and settings, between devices; see
[Sync](#sync) for the connection). `changes_since(time)` returns what changed or arrived here,
`apply_changes` merges it on the other device, and `last_sync(device)` is the
time to ask from next. Across devices, notes and reminders go by `guid`;
the integer ids are local. Rules (`crates/app-core/src/sync.rs`):

- A note as a whole: the last save wins, by `modified_at`. Changing the text,
  marking done, deleting and restoring all set it.
- Reminders: each on its own. Going off is not a change, so they go off on
  every device.
- Settings: each section on its own, by the date it last changed. `llm` and
  `transcription` stay per device.
- Deleted reminders stay in the table with a `deleted_at`, so the deletion
  syncs. Purging a note does not sync.

### LLMManager

`prompt(text, options) -> String` and `prompt_stream(text, options) ->
Stream<String>` (dropping the stream stops generation). `GenerateOptions` has
system prompt, max tokens, temperature/top-k/top-p, seed, and `raw` to skip the
chat template. A tokio task loads the model (Qwen2.5-0.5B-Instruct Q4_K_M,
~490 MB) on the blocking pool, downloading it on first use, then serves queued
requests one at a time. `status()` reports
pending/downloading (with progress)/loading/ready/failed; requests made
before the model is ready wait for it. After a failure the next request tries
again, and an interrupted download continues where it stopped.

### TranscriptionManager

`transcribe(AudioClip)` and `transcribe_wav(bytes)` return text, language and
tokens. `AudioClip` is mono f32 at any sample rate (resampled internally);
WAV decoding mixes channels down. Same background task design as the LLM,
with SenseVoice int8 (~240 MB, zh/en/ja/ko/yue). SenseVoice is an offline
model, so there is no streaming; sherpa-onnx's VAD could chunk live audio
into clips if that is needed later.

Models are stored under `<app data dir>/models`. On Android a foreground
service with a progress notification runs while one downloads: without it,
Android closes the app's connections once the screen is off or another app is
open. It can only start while the app is open.

## Notifications

Reminders go out when due; nudges go out at each `nudge.times`, about a note
not notified about for `quiet_hours`. Done and deleted notes are left out.
The choosing is in `app_core::notifications`; `src-tauri/src/notify.rs` shows
them.

- **Desktop**: a background task wakes at the next reminder or nudge time.
  Closing the window hides it to the tray, so notifications keep coming; the
  tray menu's Quit ends the app. A second launch shows the running window.
  Overdue reminders go out at start; nudge times missed while the app was not
  running are skipped.
- **Android**: the OS is handed the next 7 days of notifications (AlarmManager
  through `tauri-plugin-notification`), so they fire with the app closed and
  are restored after a reboot. Each nudge's note is picked when scheduled.
  The app syncs at start, when it comes back to the foreground, after any
  change to notes, reminders or settings, and every 15 minutes while running:
  it records what went out since (`scheduled-notifications.json` in the data
  dir), cancels the rest and schedules again. Android 13+ asks for the
  notification permission at first start. `USE_EXACT_ALARM` makes them come
  on time (without it Android 14+ delivers them minutes late). Force-stopping
  the app clears its alarms until it is opened again (Android does this);
  swiping it away does not.

## Sync

`app-sync` keeps a phone and any number of desktops the same. They connect over
[iroh](https://docs.rs/iroh), encrypted end to end: directly where the network
allows it, otherwise through one of iroh's public relays, which see who is
talking but not the notes. No device needs an open port or an account.

- **Pairing**: Settings > Connect shows a QR code on the desktop, which the
  phone scans the same way. It holds the desktop's public key and a code that
  works once, for ten minutes. Each app accepts only the devices it is paired
  with.
- **More devices**: scan each desktop's code with the phone. Paired devices
  tell each other who else they are paired with, so the desktops then sync
  directly too, without the phone. Disconnect removes a device from all of
  them (one that cannot be reached finds out at its next sync). The last
  change to the list wins, as for notes (`crates/app-sync/src/store.rs`).
- **When**: at start, two seconds after a change, every five minutes, when
  Sync now is pressed, and on the phone when the app comes back to the
  foreground. The desktop syncs while hidden in the tray; the phone does not
  sync with the app closed yet.
- **What**: each asks for what changed since it last stored the other's
  changes, or arrived from a third device since
  (`crates/app-sync/src/session.rs`). A sync that breaks off is done
  again. Apps with a different `SYNC_VERSION` do not sync, and say so in
  Settings.

The key and the paired devices are in `sync.json` in the data dir. The
connection only runs while paired or pairing. The UI reloads on the
`notes-changed`, `settings-changed` and `sync-changed` events.

## Tauri commands

`note_create/get/update/delete/restore/set_done/purge/purge_deleted/list/search`,
`note_suggest` (streams a suggestion like `llm_prompt_stream`),
`note_suggest_clean`,
`reminder_add/list/update/delete`, `settings_get/update/reset`,
`sync_status`, `sync_pairing_code` (an SVG), `sync_pair`, `sync_now`, `sync_unpair`,
`llm_models` (the presets), `llm_status`, `llm_prompt`, `llm_prompt_stream` (streams `{event: "token" |
"done" | "error"}` over a `Channel`), `transcription_status`, `transcribe`
(samples + sample rate), `transcribe_pcm16` (raw 16-bit PCM body, rate in a
`sample-rate` header), `transcribe_wav`. Errors are `{kind, message}`.

```js
const { invoke, Channel } = window.__TAURI__.core;
const note = await invoke("note_create", { text: "Call the dentist" });
await invoke("reminder_add", { noteId: note.id, remindAt: Date.now() + 3600e3 });
const page = await invoke("note_list", { query: { offset: 0, limit: 20 } });
const hits = await invoke("note_search", { text: "dent" });
await invoke("settings_update", { patch: { nudge: { times: ["09:00", "18:00"] } } });
```

## Watch app

`wear/` is a Wear OS app (Galaxy Watch 4 and later, Wear OS 3+) for taking a
note by voice: its screen and its tile have one button, New note, which opens
the watch's speech input (or its keyboard, if it has no speech recognizer).
A checkmark then means the note was sent, a clock that it is saved on the
watch until the phone is in reach, and a cross that it could not be saved.

The note reaches the phone over the Wearable Data Layer (Google Play
services; on a Samsung phone the Galaxy Wearable app provides the link):

1. The watch writes it as a data item at `/outbox/<uuid>` holding
   `{"op": "create", "text": ..., "created_at": <Unix ms>}`. The Data Layer
   keeps it on the watch until the phone is in reach.
2. On the phone, `WatchListenerService` receives it, even when the app is
   closed, and passes it through `WatchBridge.importItem` (JNI) to
   `src-tauri/src/watch.rs`, which stores it with `DBManager::import_note`.
   The uuid makes a note delivered twice count once. If the app is open, a
   `notes-changed` event makes its list reload.
3. The service then deletes the item, which removes it from the watch.
   Items it could not store stay, and are retried when the app next starts.

Both apps declare a capability (`dulynoted_phone`, `dulynoted_watch` in
`res/values/wear.xml`) so each can tell whether the other is installed.

The Data Layer only links apps with the same application id and signing key:
both are `org.praeus.dulynoted`, and debug builds on one machine share
`~/.android/debug.keystore`. Release builds share the
key described in [Release signing](#release-signing).

Build and install it with Android Studio (open `wear/`) or:

```
cd wear
./gradlew assembleDebug          # app/build/outputs/apk/debug/app-debug.apk
./gradlew installDebug           # to a watch paired over Wi-Fi debugging
```

To debug on a Galaxy Watch: Settings > About watch > Software information,
tap Software version until developer mode is on; then Developer options >
ADB debugging and Wireless debugging, and `adb pair` / `adb connect` with the
address it shows.

## Building

Prerequisites: Rust with the Android targets, [Bun](https://bun.sh), CMake, LLVM
(`LIBCLANG_PATH`), Visual Studio Build Tools on Windows, and for Android the
SDK + NDK with `ANDROID_HOME` and `NDK_HOME` set.

```
bun install
bun run tauri dev                                    # desktop
bun run tauri build                                  # desktop installer
bun run tauri android dev                            # emulator or USB device
bun run tauri android build --target aarch64 --apk  # Android
bun run typecheck                                    # TypeScript only
```

`tauri dev` starts the Vite dev server (port 1420) itself, and UI changes
reload without a rebuild.

Android emulator: create an x86_64 virtual device in Android Studio (Device
Manager), install the Rust target (`rustup target add x86_64-linux-android`),
start it (`emulator -avd <name>`, names from `emulator -list-avds`), then run
`bun run tauri android dev`, which builds for it, installs and starts the app.
For a phone, enable USB debugging and plug it in instead.

In VS Code, the Run and Debug view has `Desktop (tauri dev)` and
`Android (tauri android dev)`, plus a native Rust debugger for the desktop app
(`cppvsdbg` on Windows, CodeLLDB elsewhere), which starts the Vite dev server
first. Tasks (Terminal > Run Task) start
the emulator and build a debug APK.

### Release signing

The phone and watch release builds are signed with one key, read from
`%USERPROFILE%\.android\dulynoted\keystore.properties` (`~/.android/dulynoted/`
elsewhere), or from the file named by `DULYNOTED_KEYSTORE_PROPERTIES`:

```
storeFile=dulynoted.jks
storePassword=...
keyAlias=dulynoted
keyPassword=...
```

A relative `storeFile` is next to the properties file. Without the file,
release builds still work but are unsigned, and cannot be installed.

**Back up the whole `dulynoted` folder** (key and password) somewhere safe and
private. Android only accepts an update signed with the same key, so if it is
lost, neither the phone nor the watch app can be updated: they would have to
be uninstalled, which deletes their data. Never commit it.

For the same reason a release build does not install over a debug build, and
the watch only links to a phone app signed the same way: move both to release
builds together.

```
bun run tauri android build --target aarch64 --apk
cd wear && ./gradlew assembleRelease
apksigner verify --print-certs <apk>        # in the SDK's build-tools; compare the SHA-256
```

## Tests

```
cargo test -p app-core                       # fast tests (no model downloads)
cargo test -p app-core -- --include-ignored  # also the model tests
cargo test -p app-core --no-default-features # database only, no native ML deps
```

The model tests download ~730 MB into `target/test-models` once (override
with `APP_CORE_MODEL_DIR`).
