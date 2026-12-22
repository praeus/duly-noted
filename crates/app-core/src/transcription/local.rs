//! [`TranscriptionManager`] on sherpa-onnx with the SenseVoice model.
//!
//! Same shape as the LLM: a tokio task loads the model in the background,
//! downloading it on first use, then runs queued requests one at a time on
//! the blocking pool.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sherpa_onnx::{OfflineRecognizer, OfflineRecognizerConfig, OfflineSenseVoiceModelConfig};
use tokio::sync::{mpsc, oneshot, watch, Notify};

use super::{AudioClip, Transcript, TranscriptionManager};
use crate::models::{ensure_files, initial_status, wait_ready};
use crate::{Error, ModelFile, ModelStatus, Result};

const SERVICE: &str = "transcription";
const SENSE_VOICE_REPO: &str =
    "https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TranscriberConfig {
    /// Where model files are kept (and downloaded to).
    pub model_dir: PathBuf,
    /// The SenseVoice ONNX model.
    pub model: ModelFile,
    /// Its `tokens.txt`.
    pub tokens: ModelFile,
    /// `auto`, `zh`, `en`, `ja`, `ko` or `yue`.
    pub language: String,
    /// Inverse text normalization: punctuation and "twenty" -> "20".
    pub use_itn: bool,
    pub threads: i32,
}

impl TranscriberConfig {
    /// SenseVoice small, int8 (~240 MB): Chinese, English, Japanese, Korean
    /// and Cantonese.
    pub fn new(model_dir: impl Into<PathBuf>) -> Self {
        Self {
            model_dir: model_dir.into(),
            model: ModelFile::new(
                format!("{SENSE_VOICE_REPO}/model.int8.onnx"),
                "sense-voice-2024-07-17/model.int8.onnx",
            ),
            tokens: ModelFile::new(
                format!("{SENSE_VOICE_REPO}/tokens.txt"),
                "sense-voice-2024-07-17/tokens.txt",
            ),
            language: "auto".into(),
            use_itn: true,
            threads: 2,
        }
    }
}

struct Request {
    clip: AudioClip,
    reply: oneshot::Sender<Result<Transcript>>,
}

pub struct LocalTranscriptionManager {
    requests: mpsc::Sender<Request>,
    status: watch::Receiver<ModelStatus>,
    /// Starts a download that waits for first use.
    use_now: Arc<Notify>,
    task: tokio::task::AbortHandle,
}

impl Drop for LocalTranscriptionManager {
    /// Stop downloading or loading the model, and free it.
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl LocalTranscriptionManager {
    /// Start the model task: load the model in the background if it is
    /// downloaded, else wait for first use to download it; then serve
    /// requests. Returns immediately; must be called inside a tokio runtime.
    pub fn start(config: TranscriberConfig) -> Self {
        let initial = initial_status(
            &[config.model.clone(), config.tokens.clone()],
            &config.model_dir,
        );
        let (status_tx, status) = watch::channel(initial);
        let (requests, rx) = mpsc::channel(16);
        let use_now = Arc::new(Notify::new());
        let task = tokio::spawn(run(config, status_tx, rx, use_now.clone())).abort_handle();
        Self {
            requests,
            status,
            use_now,
            task,
        }
    }
}

#[async_trait]
impl TranscriptionManager for LocalTranscriptionManager {
    async fn status(&self) -> ModelStatus {
        self.status.borrow().clone()
    }

    async fn wait_ready(&self) -> Result<()> {
        self.use_now.notify_one();
        wait_ready(self.status.clone(), SERVICE).await
    }

    async fn transcribe(&self, clip: AudioClip) -> Result<Transcript> {
        if clip.sample_rate == 0 {
            return Err(Error::Audio("sample rate is 0".into()));
        }
        let (reply, rx) = oneshot::channel();
        self.requests
            .send(Request { clip, reply })
            .await
            .map_err(|_| Error::ServiceStopped(SERVICE))?;
        rx.await.map_err(|_| Error::ServiceStopped(SERVICE))?
    }
}

async fn run(
    config: TranscriberConfig,
    status: watch::Sender<ModelStatus>,
    mut requests: mpsc::Receiver<Request>,
    use_now: Arc<Notify>,
) {
    // Not downloaded: wait for first use.
    let mut first = None;
    if *status.borrow() == ModelStatus::NotDownloaded {
        tokio::select! {
            request = requests.recv() => match request {
                Some(request) => first = Some(request),
                None => return,
            },
            _ = use_now.notified() => {}
        }
    }
    let recognizer = match load(&config, &status).await {
        Ok(recognizer) => {
            status.send_replace(ModelStatus::Ready);
            Ok(Arc::new(recognizer))
        }
        Err(e) => {
            tracing::error!("transcriber failed to load: {e}");
            status.send_replace(ModelStatus::Failed {
                error: e.to_string(),
            });
            Err(e.to_string())
        }
    };
    loop {
        let Request { clip, reply } = match first.take() {
            Some(request) => request,
            None => match requests.recv().await {
                Some(request) => request,
                None => break,
            },
        };
        let result = match &recognizer {
            Ok(recognizer) => {
                let recognizer = recognizer.clone();
                tokio::task::spawn_blocking(move || transcribe(&recognizer, clip))
                    .await
                    .unwrap_or_else(|e| Err(Error::Transcription(e.to_string())))
            }
            Err(e) => Err(Error::ModelUnavailable(e.clone())),
        };
        let _ = reply.send(result);
    }
}

async fn load(
    config: &TranscriberConfig,
    status: &watch::Sender<ModelStatus>,
) -> Result<OfflineRecognizer> {
    let files = [config.model.clone(), config.tokens.clone()];
    let paths = ensure_files(&files, &config.model_dir, status).await?;
    status.send_replace(ModelStatus::Loading);

    let mut recognizer_config = OfflineRecognizerConfig::default();
    recognizer_config.model_config.sense_voice = OfflineSenseVoiceModelConfig {
        model: Some(paths[0].to_string_lossy().into_owned()),
        language: Some(config.language.clone()),
        use_itn: config.use_itn,
    };
    recognizer_config.model_config.tokens = Some(paths[1].to_string_lossy().into_owned());
    recognizer_config.model_config.num_threads = config.threads.max(1);
    recognizer_config.model_config.provider = Some("cpu".into());

    tokio::task::spawn_blocking(move || {
        OfflineRecognizer::create(&recognizer_config).ok_or_else(|| {
            Error::Transcription("sherpa-onnx could not create the SenseVoice recognizer".into())
        })
    })
    .await
    .map_err(|e| Error::Transcription(e.to_string()))?
}

fn transcribe(recognizer: &OfflineRecognizer, clip: AudioClip) -> Result<Transcript> {
    let stream = recognizer.create_stream();
    stream.accept_waveform(clip.sample_rate as i32, &clip.samples);
    recognizer.decode(&stream);
    let result = stream
        .get_result()
        .ok_or_else(|| Error::Transcription("no result".into()))?;
    // SenseVoice reports the language as a tag such as `<|en|>`.
    let language = result
        .lang
        .trim_start_matches("<|")
        .trim_end_matches("|>")
        .to_owned();
    Ok(Transcript {
        text: result.text.trim().to_owned(),
        language: (!language.is_empty()).then_some(language),
        tokens: result.tokens,
        timestamps: result.timestamps,
    })
}
