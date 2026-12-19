//! Tauri commands: a thin layer over the [`app_core::Manager`] traits.
//!
//! Arguments arrive camelCased from JavaScript (`invoke("reminder_add",
//! { noteId, remindAt })`); errors are `{ kind, message }` objects.

use app_core::{
    AudioClip, GenerateOptions, ModelStatus, Note, NoteHit, NoteId, NoteQuery, Page, Reminder,
    ReminderId, Settings, Transcript,
};
use futures::StreamExt;
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::State;

use crate::AppState;

type Result<T> = std::result::Result<T, app_core::Error>;

// ----- notes -------------------------------------------------------------

#[tauri::command]
pub async fn note_create(state: State<'_, AppState>, text: String) -> Result<Note> {
    state.0.db().create_note(&text).await
}

#[tauri::command]
pub async fn note_get(state: State<'_, AppState>, id: NoteId) -> Result<Option<Note>> {
    state.0.db().get_note(id).await
}

#[tauri::command]
pub async fn note_update(state: State<'_, AppState>, id: NoteId, text: String) -> Result<Note> {
    state.0.db().update_note(id, &text).await
}

/// Soft-delete (move to the trash).
#[tauri::command]
pub async fn note_delete(state: State<'_, AppState>, id: NoteId) -> Result<Note> {
    state.0.db().delete_note(id).await
}

#[tauri::command]
pub async fn note_restore(state: State<'_, AppState>, id: NoteId) -> Result<Note> {
    state.0.db().restore_note(id).await
}

/// Delete for good, with its reminders.
#[tauri::command]
pub async fn note_purge(state: State<'_, AppState>, id: NoteId) -> Result<bool> {
    state.0.db().purge_note(id).await
}

/// Empty the trash.
#[tauri::command]
pub async fn note_purge_deleted(state: State<'_, AppState>) -> Result<u64> {
    state.0.db().purge_deleted().await
}

/// A page of notes, newest first: `query` is `{ deleted?, offset?, limit? }`.
#[tauri::command]
pub async fn note_list(state: State<'_, AppState>, query: Option<NoteQuery>) -> Result<Page<Note>> {
    state.0.db().list_notes(&query.unwrap_or_default()).await
}

#[tauri::command]
pub async fn note_search(
    state: State<'_, AppState>,
    text: String,
    query: Option<NoteQuery>,
) -> Result<Page<NoteHit>> {
    state
        .0
        .db()
        .search_notes(&text, &query.unwrap_or_default())
        .await
}

// ----- reminders ---------------------------------------------------------

#[tauri::command]
pub async fn reminder_add(
    state: State<'_, AppState>,
    note_id: NoteId,
    remind_at: i64,
) -> Result<Reminder> {
    state.0.db().add_reminder(note_id, remind_at).await
}

#[tauri::command]
pub async fn reminder_list(state: State<'_, AppState>, note_id: NoteId) -> Result<Vec<Reminder>> {
    state.0.db().reminders_for(note_id).await
}

#[tauri::command]
pub async fn reminder_update(
    state: State<'_, AppState>,
    id: ReminderId,
    remind_at: i64,
) -> Result<Reminder> {
    state.0.db().update_reminder(id, remind_at).await
}

#[tauri::command]
pub async fn reminder_delete(state: State<'_, AppState>, id: ReminderId) -> Result<bool> {
    state.0.db().delete_reminder(id).await
}

// ----- settings ----------------------------------------------------------

#[tauri::command]
pub async fn settings_get(state: State<'_, AppState>) -> Result<Settings> {
    state.0.db().get_settings().await
}

/// Merge `patch` into the settings (JSON Merge Patch) and return the result.
#[tauri::command]
pub async fn settings_update(state: State<'_, AppState>, patch: Value) -> Result<Settings> {
    state.0.db().update_settings(patch).await
}

#[tauri::command]
pub async fn settings_reset(state: State<'_, AppState>) -> Result<Settings> {
    state.0.db().reset_settings().await
}

// ----- llm ---------------------------------------------------------------

#[tauri::command]
pub async fn llm_status(state: State<'_, AppState>) -> Result<ModelStatus> {
    Ok(state.0.llm().status().await)
}

#[tauri::command]
pub async fn llm_prompt(
    state: State<'_, AppState>,
    prompt: String,
    options: Option<GenerateOptions>,
) -> Result<String> {
    state
        .0
        .llm()
        .prompt(&prompt, options.unwrap_or_default())
        .await
}

#[derive(Serialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum StreamEvent {
    Token(String),
    Error(app_core::Error),
    Done,
}

/// Stream a response to `on_event` as `{event: "token", data}` messages,
/// ending with `{event: "done"}` or `{event: "error", data}`.
#[tauri::command]
pub async fn llm_prompt_stream(
    state: State<'_, AppState>,
    prompt: String,
    options: Option<GenerateOptions>,
    on_event: Channel<StreamEvent>,
) -> Result<()> {
    let mut stream = state
        .0
        .llm()
        .prompt_stream(&prompt, options.unwrap_or_default())
        .await?;
    while let Some(piece) = stream.next().await {
        let event = match piece {
            Ok(token) => StreamEvent::Token(token),
            Err(e) => StreamEvent::Error(e),
        };
        let failed = matches!(event, StreamEvent::Error(_));
        if on_event.send(event).is_err() {
            return Ok(()); // the webview went away; dropping the stream stops generation
        }
        if failed {
            return Ok(());
        }
    }
    let _ = on_event.send(StreamEvent::Done);
    Ok(())
}

// ----- transcription -----------------------------------------------------

#[tauri::command]
pub async fn transcription_status(state: State<'_, AppState>) -> Result<ModelStatus> {
    Ok(state.0.transcription().status().await)
}

/// Transcribe mono float samples (for example from the Web Audio API).
#[tauri::command]
pub async fn transcribe(
    state: State<'_, AppState>,
    samples: Vec<f32>,
    sample_rate: u32,
) -> Result<Transcript> {
    state
        .0
        .transcription()
        .transcribe(AudioClip::new(samples, sample_rate))
        .await
}

/// Transcribe the bytes of a WAV file.
#[tauri::command]
pub async fn transcribe_wav(state: State<'_, AppState>, wav: Vec<u8>) -> Result<Transcript> {
    state.0.transcription().transcribe_wav(wav).await
}
