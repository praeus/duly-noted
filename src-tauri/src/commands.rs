//! Tauri commands: a thin layer over the [`app_core::Manager`] traits.
//!
//! Arguments arrive camelCased from JavaScript (`invoke("reminder_add",
//! { noteId, remindAt })`); errors are `{ kind, message }` objects.

use std::borrow::Cow;

use app_core::{
    suggest, AudioClip, Error, GenerateOptions, ModelPreset, ModelStatus, Note, NoteHit, NoteId,
    NoteQuery, Page, Reminder, ReminderId, Repeat, Settings, TokenStream, Transcript,
    MODEL_PRESETS,
};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::ipc::{Channel, InvokeBody};
use tauri::State;

use crate::notify::Notifier;
use crate::AppState;

type Result<T> = std::result::Result<T, Error>;

// ----- notes -------------------------------------------------------------

/// Store a new note, with a reminder for each date or time in its text.
#[tauri::command]
pub async fn note_create(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
    text: String,
) -> Result<Note> {
    let db = state.0.db();
    let note = db.create_note(&text).await?;
    remind_from_text(db.as_ref(), &note, None).await;
    notifier.changed();
    Ok(note)
}

#[tauri::command]
pub async fn note_get(state: State<'_, AppState>, id: NoteId) -> Result<Option<Note>> {
    state.0.db().get_note(id).await
}

/// Replace a note's text, and its reminders found in the text to match.
#[tauri::command]
pub async fn note_update(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
    id: NoteId,
    text: String,
) -> Result<Note> {
    let db = state.0.db();
    let old = db.get_note(id).await?;
    let note = db.update_note(id, &text).await?;
    remind_from_text(db.as_ref(), &note, old.as_ref().map(|n| n.text.as_str())).await;
    notifier.changed();
    Ok(note)
}

/// Reminders from the note's text. The note is saved either way, so a
/// failure here is only logged.
async fn remind_from_text(db: &dyn app_core::DBManager, note: &Note, old_text: Option<&str>) {
    if let Err(e) = app_core::text_reminders::sync(db, note, old_text).await {
        tracing::warn!("reminders from the text of note {}: {e}", note.id);
    }
}

/// Soft-delete (move to the trash).
#[tauri::command]
pub async fn note_delete(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
    id: NoteId,
) -> Result<Note> {
    let result = state.0.db().delete_note(id).await?;
    notifier.changed();
    Ok(result)
}

#[tauri::command]
pub async fn note_restore(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
    id: NoteId,
) -> Result<Note> {
    let result = state.0.db().restore_note(id).await?;
    notifier.changed();
    Ok(result)
}

/// Mark done (still listed, but no more reminders or nudges) or not done.
#[tauri::command]
pub async fn note_set_done(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
    id: NoteId,
    done: bool,
) -> Result<Note> {
    let result = state.0.db().set_note_done(id, done).await?;
    notifier.changed();
    Ok(result)
}

/// Delete for good, with its reminders.
#[tauri::command]
pub async fn note_purge(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
    id: NoteId,
) -> Result<bool> {
    let result = state.0.db().purge_note(id).await?;
    notifier.changed();
    Ok(result)
}

/// Empty the trash.
#[tauri::command]
pub async fn note_purge_deleted(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
) -> Result<u64> {
    let result = state.0.db().purge_deleted().await?;
    notifier.changed();
    Ok(result)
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
    notifier: State<'_, Notifier>,
    note_id: NoteId,
    remind_at: i64,
    repeat: Option<Repeat>,
) -> Result<Reminder> {
    let result = state
        .0
        .db()
        .add_reminder(note_id, remind_at, repeat)
        .await?;
    notifier.changed();
    Ok(result)
}

#[tauri::command]
pub async fn reminder_list(state: State<'_, AppState>, note_id: NoteId) -> Result<Vec<Reminder>> {
    state.0.db().reminders_for(note_id).await
}

#[tauri::command]
pub async fn reminder_update(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
    id: ReminderId,
    remind_at: i64,
    repeat: Option<Repeat>,
) -> Result<Reminder> {
    let result = state.0.db().update_reminder(id, remind_at, repeat).await?;
    notifier.changed();
    Ok(result)
}

#[tauri::command]
pub async fn reminder_delete(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
    id: ReminderId,
) -> Result<bool> {
    let result = state.0.db().delete_reminder(id).await?;
    notifier.changed();
    Ok(result)
}

// ----- settings ----------------------------------------------------------

#[tauri::command]
pub async fn settings_get(state: State<'_, AppState>) -> Result<Settings> {
    state.0.db().get_settings().await
}

/// Merge `patch` into the settings (JSON Merge Patch), restart any service
/// whose settings changed (the model, ...), and return the settings.
#[tauri::command]
pub async fn settings_update(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
    patch: Value,
) -> Result<Settings> {
    let settings = state.0.db().update_settings(patch).await?;
    state.0.apply_settings().await?;
    notifier.changed();
    Ok(settings)
}

#[tauri::command]
pub async fn settings_reset(
    state: State<'_, AppState>,
    notifier: State<'_, Notifier>,
) -> Result<Settings> {
    let settings = state.0.db().reset_settings().await?;
    state.0.apply_settings().await?;
    notifier.changed();
    Ok(settings)
}

/// The models offered for `llm.model`, smallest first.
#[tauri::command]
pub fn llm_models() -> &'static [ModelPreset] {
    MODEL_PRESETS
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
    Error(Error),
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
    let stream = state
        .0
        .llm()
        .prompt_stream(&prompt, options.unwrap_or_default())
        .await?;
    forward(stream, &on_event).await;
    Ok(())
}

/// Suggest a note from a sample of recent ones, streamed like
/// `llm_prompt_stream`. Tidy the finished text with `note_suggest_clean`.
#[tauri::command]
pub async fn note_suggest(
    state: State<'_, AppState>,
    on_event: Channel<StreamEvent>,
) -> Result<()> {
    let stream = suggest::suggest(&*state.0.db(), &*state.0.llm()).await?;
    forward(stream, &on_event).await;
    Ok(())
}

#[tauri::command]
pub fn note_suggest_clean(text: String) -> String {
    suggest::clean(&text)
}

async fn forward(mut stream: TokenStream, on_event: &Channel<StreamEvent>) {
    while let Some(piece) = stream.next().await {
        let event = match piece {
            Ok(token) => StreamEvent::Token(token),
            Err(e) => StreamEvent::Error(e),
        };
        let failed = matches!(event, StreamEvent::Error(_));
        if on_event.send(event).is_err() || failed {
            return; // the webview went away; dropping the stream stops generation
        }
    }
    let _ = on_event.send(StreamEvent::Done);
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

/// Transcribe 16-bit little-endian mono PCM sent as the raw request body, with
/// its rate in a `sample-rate` header:
/// `invoke("transcribe_pcm16", bytes, { headers: { "sample-rate": "16000" } })`.
/// Far smaller over IPC than `transcribe`'s JSON array of floats.
#[tauri::command]
pub async fn transcribe_pcm16(
    state: State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<Transcript> {
    let bytes = body_bytes(request.body())?;
    let sample_rate = request
        .headers()
        .get("sample-rate")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u32>().ok())
        .ok_or_else(|| Error::InvalidArgument("missing or bad sample-rate header".into()))?;
    let samples: Vec<i16> = bytes
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    state
        .0
        .transcription()
        .transcribe(AudioClip::from_i16(&samples, sample_rate))
        .await
}

/// The bytes of a request body. On Android, Tauri cannot send a raw body: a
/// `Uint8Array` arrives as a JSON array of numbers instead.
fn body_bytes(body: &InvokeBody) -> Result<Cow<'_, [u8]>> {
    match body {
        InvokeBody::Raw(bytes) => Ok(Cow::Borrowed(bytes)),
        InvokeBody::Json(json) => Vec::<u8>::deserialize(json)
            .map(Cow::Owned)
            .map_err(|_| Error::InvalidArgument("send the samples as bytes".into())),
    }
}

/// Transcribe the bytes of a WAV file.
#[tauri::command]
pub async fn transcribe_wav(state: State<'_, AppState>, wav: Vec<u8>) -> Result<Transcript> {
    state.0.transcription().transcribe_wav(wav).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn body_bytes_takes_raw_and_json_bytes() {
        let raw = InvokeBody::Raw(vec![0, 127, 255]);
        assert_eq!(*body_bytes(&raw).unwrap(), [0, 127, 255]);
        // What Android sends for a Uint8Array.
        let array = InvokeBody::Json(json!([0, 127, 255]));
        assert_eq!(*body_bytes(&array).unwrap(), [0, 127, 255]);
        for bad in [json!([256]), json!([-1]), json!({"pcm": [1]}), json!("AAA="), json!(null)] {
            assert!(body_bytes(&InvokeBody::Json(bad.clone())).is_err(), "{bad}");
        }
    }
}
