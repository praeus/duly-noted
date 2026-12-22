//! Local implementations of the services defined in `app-surface`.
//!
//! * [`LocalDBManager`]: libSQL/SQLite with FTS5 search.
//! * `LocalLLMManager` (feature `llm`): llama.cpp.
//! * `LocalTranscriptionManager` (feature `transcription`): sherpa-onnx +
//!   SenseVoice.
//! * [`suggest`]: Suggest, a new note from the LLM based on recent ones.
//! * [`sync`]: how two devices' versions of a note are merged.
//! * [`LocalManager`] wires them together behind the [`Manager`] trait.
//!
//! The surface (traits, types, [`Error`]) is re-exported here, so users of
//! this crate need not depend on `app-surface` directly; code that only
//! consumes the services should depend on `app-surface` alone.

pub mod dates;
pub mod db;
pub mod llm;
pub mod manager;
pub mod models;
pub mod notifications;
pub mod repeat;
pub mod suggest;
pub mod sync;
pub mod text_reminders;
pub mod transcription;

pub use app_surface::*;
pub use app_surface::{error, status};
pub use db::LocalDBManager;
pub use manager::{LocalManager, ManagerConfig};
pub use models::ModelFile;
