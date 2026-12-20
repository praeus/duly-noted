use std::sync::Arc;

use async_trait::async_trait;

use crate::{DBManager, LLMManager, Result, TranscriptionManager};

/// Entry point to every service.
///
/// Today's implementation is `LocalManager` (in `app-core`); a client that
/// forwards to a remote service can implement the same traits later.
#[async_trait]
pub trait Manager: Send + Sync {
    fn db(&self) -> Arc<dyn DBManager>;
    fn llm(&self) -> Arc<dyn LLMManager>;
    fn transcription(&self) -> Arc<dyn TranscriptionManager>;

    /// Bring the services in line with the stored settings (the model, the
    /// transcription language, ...), restarting the ones whose configuration
    /// changed. Call it after updating the settings. The default does nothing.
    async fn apply_settings(&self) -> Result<()> {
        Ok(())
    }
}
