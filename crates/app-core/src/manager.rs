//! The [`Manager`] that ties the services together.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;

use serde::{Deserialize, Serialize};

pub use app_surface::Manager;

use crate::db::{DBManager, LocalDBManager};
use crate::llm::{LLMManager, UnavailableLLM};
use crate::transcription::{TranscriptionManager, UnavailableTranscriber};
#[cfg(feature = "llm")]
use crate::ModelSource;
use crate::{Result, Settings};

#[cfg(feature = "llm")]
pub use crate::llm::LlmConfig;
#[cfg(feature = "transcription")]
pub use crate::transcription::TranscriberConfig;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManagerConfig {
    /// SQLite database file.
    pub db_path: PathBuf,
    /// `None` disables the LLM.
    #[cfg(feature = "llm")]
    pub llm: Option<LlmConfig>,
    /// `None` disables transcription.
    #[cfg(feature = "transcription")]
    pub transcription: Option<TranscriberConfig>,
}

impl ManagerConfig {
    /// Everything enabled with default models: the database at
    /// `<data_dir>/app.db` and models under `<data_dir>/models`.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        #[cfg(any(feature = "llm", feature = "transcription"))]
        let models = data_dir.join("models");
        Self {
            db_path: data_dir.join("app.db"),
            #[cfg(feature = "llm")]
            llm: Some(LlmConfig::new(&models)),
            #[cfg(feature = "transcription")]
            transcription: Some(TranscriberConfig::new(&models)),
        }
    }
}

/// [`Manager`] with every service running in this process.
///
/// The LLM and transcription services follow the stored [`Settings`]: they
/// start from them, and [`Manager::apply_settings`] restarts one whose
/// settings changed.
pub struct LocalManager {
    db: Arc<dyn DBManager>,
    llm: RwLock<Arc<dyn LLMManager>>,
    transcription: RwLock<Arc<dyn TranscriptionManager>>,
    /// The configuration the settings apply to; `None` for [`from_parts`],
    /// whose services are fixed.
    ///
    /// [`from_parts`]: LocalManager::from_parts
    base: Option<ManagerConfig>,
    /// What the running services were started with, to restart only those
    /// that change. Also serializes `apply_settings` calls.
    running: tokio::sync::Mutex<Services>,
}

#[derive(Default, PartialEq)]
struct Services {
    #[cfg(feature = "llm")]
    llm: Option<LlmConfig>,
    #[cfg(feature = "transcription")]
    transcription: Option<TranscriberConfig>,
}

impl LocalManager {
    /// Open the database and start the model services, configured by `config`
    /// and the stored settings. Models download and load in the background,
    /// so this returns as soon as the database is open; use `wait_ready` or
    /// `status` on the sub-managers to follow them. Must be called inside a
    /// tokio runtime.
    pub async fn start(config: ManagerConfig) -> Result<Self> {
        let db: Arc<dyn DBManager> = Arc::new(LocalDBManager::open(&config.db_path).await?);
        let settings = db.get_settings().await?;
        let services = services(&config, &settings);
        let manager = Self {
            db,
            llm: RwLock::new(Arc::new(UnavailableLLM("starting".into()))),
            transcription: RwLock::new(Arc::new(UnavailableTranscriber("starting".into()))),
            base: Some(config),
            running: tokio::sync::Mutex::new(Services::default()),
        };
        manager.start_services(services, true).await;
        Ok(manager)
    }

    /// Assemble a manager from any implementations (local, remote or fakes).
    /// Settings do not change them.
    pub fn from_parts(
        db: Arc<dyn DBManager>,
        llm: Arc<dyn LLMManager>,
        transcription: Arc<dyn TranscriptionManager>,
    ) -> Self {
        Self {
            db,
            llm: RwLock::new(llm),
            transcription: RwLock::new(transcription),
            base: None,
            running: tokio::sync::Mutex::new(Services::default()),
        }
    }

    /// (Re)start the services whose configuration differs from the running
    /// one (all of them with `all`).
    #[cfg_attr(
        not(any(feature = "llm", feature = "transcription")),
        allow(unused_variables)
    )]
    async fn start_services(&self, wanted: Services, all: bool) {
        let mut running = self.running.lock().await;

        #[cfg(feature = "llm")]
        if all || wanted.llm != running.llm {
            let llm: Arc<dyn LLMManager> = match &wanted.llm {
                Some(c) => Arc::new(crate::llm::LocalLLMManager::start(c.clone())),
                None => Arc::new(UnavailableLLM("the LLM is turned off".into())),
            };
            // Dropping the old manager stops its model once its current
            // request (if any) finishes.
            *self.llm.write().unwrap() = llm;
        }
        #[cfg(not(feature = "llm"))]
        if all {
            *self.llm.write().unwrap() =
                Arc::new(UnavailableLLM("built without the `llm` feature".into()));
        }

        #[cfg(feature = "transcription")]
        if all || wanted.transcription != running.transcription {
            let transcription: Arc<dyn TranscriptionManager> = match &wanted.transcription {
                Some(c) => Arc::new(crate::transcription::LocalTranscriptionManager::start(
                    c.clone(),
                )),
                None => Arc::new(UnavailableTranscriber("transcription is turned off".into())),
            };
            *self.transcription.write().unwrap() = transcription;
        }
        #[cfg(not(feature = "transcription"))]
        if all {
            *self.transcription.write().unwrap() = Arc::new(UnavailableTranscriber(
                "built without the `transcription` feature".into(),
            ));
        }

        *running = wanted;
    }
}

/// The service configurations `settings` ask for, on top of `base`. A service
/// that `base` disables stays disabled.
#[cfg_attr(
    not(any(feature = "llm", feature = "transcription")),
    allow(unused_variables)
)]
fn services(base: &ManagerConfig, settings: &Settings) -> Services {
    Services {
        #[cfg(feature = "llm")]
        llm: base.llm.as_ref().and_then(|base| {
            if !settings.llm.enabled {
                return None;
            }
            let mut config = base.clone();
            match settings.llm.model_source() {
                Ok(ModelSource::Download { url, file_name }) => {
                    config.model = crate::ModelFile::new(url, file_name);
                }
                Ok(ModelSource::File { path }) => {
                    let path = std::path::Path::new(&path);
                    config.model_dir = path.parent().map(Into::into).unwrap_or_default();
                    let file_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    // Never downloaded: the URL only names the missing file
                    // in the error if it is gone.
                    config.model =
                        crate::ModelFile::new(format!("file://{}", path.display()), file_name);
                }
                // Stored settings are validated, so this is a model removed
                // from the presets by an update: keep the default.
                Err(e) => tracing::warn!("{e}; using the default model"),
            }
            Some(config)
        }),
        #[cfg(feature = "transcription")]
        transcription: base.transcription.as_ref().and_then(|base| {
            let t = &settings.transcription;
            t.enabled.then(|| TranscriberConfig {
                language: t.language.clone(),
                use_itn: t.use_itn,
                ..base.clone()
            })
        }),
    }
}

#[async_trait]
impl Manager for LocalManager {
    fn db(&self) -> Arc<dyn DBManager> {
        self.db.clone()
    }

    fn llm(&self) -> Arc<dyn LLMManager> {
        self.llm.read().unwrap().clone()
    }

    fn transcription(&self) -> Arc<dyn TranscriptionManager> {
        self.transcription.read().unwrap().clone()
    }

    async fn apply_settings(&self) -> Result<()> {
        let Some(base) = &self.base else {
            return Ok(());
        };
        let settings = self.db.get_settings().await?;
        self.start_services(services(base, &settings), false).await;
        Ok(())
    }
}
