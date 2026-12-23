//! The service surface of Duly Noted.
//!
//! Everything is reached through the [`Manager`] trait, which hands out three
//! sub-managers:
//!
//! * [`DBManager`]: notes (soft-deletable text with full-text search), their
//!   reminders, and the app's [`Settings`].
//! * [`LLMManager`]: prompt a language model, whole or streamed.
//! * [`TranscriptionManager`]: speech to text.
//!
//! This crate holds only the traits and the types they use, and has no
//! native dependencies. Implementations live elsewhere: `app-core` provides
//! local ones (libSQL, llama.cpp, sherpa-onnx), and a client for a remote
//! service can implement the same traits.

pub mod db;
pub mod error;
pub mod llm;
pub mod manager;
pub mod settings;
pub mod status;
pub mod sync;
pub mod transcription;

pub use db::{
    DBManager, DeletedFilter, DueReminder, Note, NoteHit, NoteId, NoteQuery, Page, Reminder,
    ReminderId, Repeat,
};
pub use error::{Error, Result};
pub use llm::{GenerateOptions, LLMManager, TokenStream, UnavailableLLM};
pub use manager::Manager;
pub use settings::{
    AppearanceSettings, LlmSettings, ModelPreset, ModelSource, NudgeSettings, ReminderSettings,
    Settings, SuggestSettings, Theme, TimeOfDay, TranscriptionSettings, DEFAULT_MODEL,
    MODEL_PRESETS,
};
pub use status::ModelStatus;
pub use transcription::{AudioClip, Transcript, TranscriptionManager, UnavailableTranscriber};
