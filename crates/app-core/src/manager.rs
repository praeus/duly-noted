//! The [`Manager`] that ties the services together.

#[cfg(feature = "llm")]
use std::path::Path;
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
    /// and the stored settings. Downloaded models load in the background;
    /// missing ones download on first use, never here. This returns as soon
    /// as the database is open; use `wait_ready` or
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
            // Dropping the old manager stops its download or model; one
            // generation in progress runs to its end.
            *self.llm.write().unwrap() = llm;
            // Free the space of every downloaded model but the one in use:
            // all of them when the LLM is turned off.
            if let Some(base) = self.base.as_ref().and_then(|b| b.llm.as_ref()) {
                let keep = wanted
                    .llm
                    .as_ref()
                    .filter(|c| c.model_dir == base.model_dir)
                    .map(|c| c.model.file_name.as_str());
                remove_soon(downloaded_llm_files(&base.model_dir, keep));
            }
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
            if let (None, Some(base)) = (
                &wanted.transcription,
                self.base.as_ref().and_then(|b| b.transcription.as_ref()),
            ) {
                remove_soon(transcriber_files(base));
            }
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

/// Every model file the LLM may have downloaded into `dir` (also custom
/// downloads), and their unfinished `.part` downloads, except `keep` and, while
/// it is not complete, its download.
#[cfg(feature = "llm")]
fn downloaded_llm_files(dir: &Path, keep: Option<&str>) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let complete = keep.is_some_and(|k| dir.join(k).is_file());
    entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let file_name = p.file_name().unwrap_or_default().to_string_lossy();
            if keep.is_some_and(|k| {
                file_name == k || !complete && file_name.starts_with(&format!("{k}."))
            }) {
                return false;
            }
            let name = file_name.to_lowercase();
            p.is_file()
                && (name.ends_with(".gguf") || name.contains(".gguf.") && name.ends_with(".part"))
        })
        .collect()
}

/// The transcriber's model files, their `.part` downloads, and the folders
/// they are in (removed if left empty).
#[cfg(feature = "transcription")]
fn transcriber_files(config: &TranscriberConfig) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for file in [&config.model, &config.tokens] {
        let path = config.model_dir.join(&file.file_name);
        if let (Some(dir), Some(name)) = (path.parent(), path.file_name()) {
            let prefix = format!("{}.", name.to_string_lossy());
            if let Ok(entries) = std::fs::read_dir(dir) {
                paths.extend(
                    entries
                        .filter_map(|e| e.ok())
                        .map(|e| e.path())
                        .filter(|p| {
                            let n = p.file_name().unwrap_or_default().to_string_lossy();
                            n.starts_with(&prefix) && n.ends_with(".part")
                        }),
                );
            }
            if dir != config.model_dir {
                paths.push(dir.to_owned());
            }
        }
        paths.insert(0, path);
    }
    paths
}

/// Delete files (and empty folders) in the background. A model that was just
/// stopped may still have its file open for a moment (Windows refuses to
/// delete an open file), so retry for a while.
#[cfg(any(feature = "llm", feature = "transcription"))]
fn remove_soon(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    tokio::spawn(async move {
        let mut left = paths;
        for _ in 0..20 {
            let mut failed = Vec::new();
            for path in left {
                let result = if path.is_dir() {
                    tokio::fs::remove_dir(&path).await
                } else {
                    tokio::fs::remove_file(&path).await
                };
                match result {
                    Ok(()) => tracing::info!("removed {}", path.display()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    // A folder that still holds other files stays.
                    Err(_)
                        if path.is_dir()
                            && std::fs::read_dir(&path)
                                .map_or(true, |mut d| d.next().is_some()) => {}
                    Err(_) => failed.push(path),
                }
            }
            if failed.is_empty() {
                return;
            }
            left = failed;
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        for path in left {
            tracing::warn!("could not remove {}", path.display());
        }
    });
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
            config.context_size = settings.llm.context_size;
            if let Some(threads) = settings.llm.threads {
                config.threads = Some(threads as i32);
            }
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
