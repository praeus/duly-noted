//! Model files: where they come from, downloading them, and load status.

use std::future::Future;
use std::hash::{Hash, Hasher};
use std::io::Seek;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use futures::{FutureExt, StreamExt};
use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch, Notify};

pub use app_surface::ModelStatus;

use crate::{Error, Result};

/// One file a model needs, fetched from `url` into the model directory as
/// `file_name` when it is not there yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFile {
    pub url: String,
    pub file_name: String,
}

impl ModelFile {
    pub fn new(url: impl Into<String>, file_name: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            file_name: file_name.into(),
        }
    }
}

/// Whether every file is in `dir` already, so using the model needs no
/// download. A `file://` model is never downloaded, so it counts as present
/// (loading it reports a missing file).
pub fn files_present(files: &[ModelFile], dir: &Path) -> bool {
    files
        .iter()
        .all(|f| f.url.starts_with("file://") || dir.join(&f.file_name).is_file())
}

/// The status a model service starts in: [`ModelStatus::NotDownloaded`] when
/// files are missing, else [`ModelStatus::Pending`] (it loads right away).
#[cfg_attr(not(any(feature = "llm", feature = "transcription")), allow(dead_code))]
pub(crate) fn initial_status(files: &[ModelFile], dir: &Path) -> ModelStatus {
    if files_present(files, dir) {
        ModelStatus::Pending
    } else {
        ModelStatus::NotDownloaded
    }
}

/// The downloads under way in this process.
static DOWNLOADS: LazyLock<watch::Sender<Vec<Download>>> =
    LazyLock::new(|| watch::Sender::new(Vec::new()));

/// Follow the downloads under way, of any model: Android needs to know to
/// keep them running in the background. One counts until it is finished or
/// given up, also while it waits for the network.
pub fn downloads() -> watch::Receiver<Vec<Download>> {
    DOWNLOADS.subscribe()
}

/// How far a model's download is, in bytes of its current file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    id: uuid::Uuid,
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// Lists a download in [`downloads`] until dropped.
struct Listed(uuid::Uuid);

impl Listed {
    fn new() -> Self {
        let id = uuid::Uuid::new_v4();
        DOWNLOADS.send_modify(|all| {
            all.push(Download {
                id,
                downloaded: 0,
                total: None,
            })
        });
        Self(id)
    }

    fn report(&self, downloaded: u64, total: Option<u64>) {
        DOWNLOADS.send_modify(|all| {
            if let Some(d) = all.iter_mut().find(|d| d.id == self.0) {
                (d.downloaded, d.total) = (downloaded, total);
            }
        });
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        DOWNLOADS.send_modify(|all| all.retain(|d| d.id != self.0));
    }
}

/// Make sure every file is in `dir`, downloading the missing ones, and return
/// their paths in the same order. Progress is reported through `status`.
pub async fn ensure_files(
    files: &[ModelFile],
    dir: &Path,
    status: &watch::Sender<ModelStatus>,
) -> Result<Vec<PathBuf>> {
    if files_present(files, dir) {
        return Ok(files.iter().map(|f| dir.join(&f.file_name)).collect());
    }
    tokio::fs::create_dir_all(dir).await?;
    // One entry for all files, so there is no gap between them.
    let listed = Listed::new();
    let client = reqwest::Client::builder()
        .user_agent(concat!("app-core/", env!("CARGO_PKG_VERSION")))
        // Notice a connection that went dead without being closed.
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| Error::Download(e.to_string()))?;
    let mut paths = Vec::with_capacity(files.len());
    for file in files {
        paths.push(ensure_file(&client, file, dir, status, &listed).await?);
    }
    Ok(paths)
}

async fn ensure_file(
    client: &reqwest::Client,
    file: &ModelFile,
    dir: &Path,
    status: &watch::Sender<ModelStatus>,
    listed: &Listed,
) -> Result<PathBuf> {
    let dest = dir.join(&file.file_name);
    if tokio::fs::try_exists(&dest).await? {
        return Ok(dest);
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tracing::info!(url = %file.url, dest = %dest.display(), "downloading model file");

    // Download next to the destination and rename at the end, so an
    // interrupted download is never mistaken for a complete file. The name
    // is the same every time for a URL, so the next try continues it.
    let partial = partial_path(&dest, &file.url);
    let mut out = tokio::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&partial)
        .await?
        .into_std()
        .await;
    // One download writes to it at a time; another waits here, and finds the
    // finished file or continues the unfinished one.
    loop {
        match out.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => tokio::time::sleep(LOCK_POLL).await,
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    if tokio::fs::try_exists(&dest).await? {
        return Ok(dest);
    }
    out.seek(std::io::SeekFrom::End(0))?;
    let mut out = tokio::fs::File::from_std(out);

    // The network can go away in the middle (Android closes the connections
    // of an app in the background or behind a locked screen): continue once
    // it is back. A download that cannot even start fails right away.
    let mut progressed = false;
    let mut retries = 0;
    loop {
        let before = out.metadata().await?.len();
        let error = match fetch(client, file, &mut out, status, listed).await {
            Ok(()) => break,
            Err(FetchError::Fatal(e)) => return Err(e),
            Err(FetchError::Interrupted(e)) => e,
        };
        out.flush().await?;
        if out.metadata().await?.len() > before {
            progressed = true;
            retries = 0;
        }
        if !progressed || retries == MAX_RETRIES {
            return Err(error);
        }
        let delay = RETRY_DELAY * 2u32.pow(retries);
        retries += 1;
        tracing::warn!("{error}; continuing in {delay:?}");
        tokio::time::sleep(delay).await;
    }
    out.sync_all().await?;
    // Renamed while still locked, so a waiting download finds it in place.
    tokio::fs::rename(&partial, &dest).await?;
    Ok(dest)
}

/// How often a download waiting for another one of the same file looks again.
const LOCK_POLL: Duration = Duration::from_millis(200);
/// Tries in a row without receiving anything before giving up, waiting twice
/// as long before each: about two minutes in all.
const MAX_RETRIES: u32 = 7;
const RETRY_DELAY: Duration = Duration::from_secs(1);

/// The unfinished download of `url` to `dest`. Named after the URL too: files
/// of different models can have the same name.
fn partial_path(dest: &Path, url: &str) -> PathBuf {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut hasher);
    dest.with_file_name(format!(
        "{}.{:016x}.part",
        dest.file_name().unwrap_or_default().to_string_lossy(),
        hasher.finish()
    ))
}

enum FetchError {
    /// Worth trying again.
    Interrupted(Error),
    Fatal(Error),
}

impl From<std::io::Error> for FetchError {
    fn from(e: std::io::Error) -> Self {
        Self::Fatal(e.into())
    }
}

/// Download the rest of `file` to the end of `out`.
async fn fetch(
    client: &reqwest::Client,
    file: &ModelFile,
    out: &mut tokio::fs::File,
    status: &watch::Sender<ModelStatus>,
    listed: &Listed,
) -> std::result::Result<(), FetchError> {
    let failed = |e: &reqwest::Error| Error::Download(format!("{}: {}", file.url, with_causes(e)));
    let mut downloaded = out.metadata().await?.len();
    let mut request = client.get(&file.url);
    if downloaded > 0 {
        request = request.header(RANGE, format!("bytes={downloaded}-"));
    }
    let response = request
        .send()
        .await
        .map_err(|e| FetchError::Interrupted(failed(&e)))?;
    let range = response
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range);
    if downloaded > 0 && response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
        if range == Some((None, Some(downloaded))) {
            return Ok(()); // it was complete already
        }
        // Not a part of this file: start over.
        restart(out).await?;
        return Err(FetchError::Interrupted(Error::Download(format!(
            "{}: the unfinished download does not match the file",
            file.url
        ))));
    }
    let response = response.error_for_status().map_err(|e| {
        let error = failed(&e);
        if e.status().is_some_and(|s| s.is_client_error()) {
            FetchError::Fatal(error)
        } else {
            FetchError::Interrupted(error)
        }
    })?;
    let total = match (response.status(), range) {
        (StatusCode::PARTIAL_CONTENT, Some((Some(start), total))) if start == downloaded => total,
        (StatusCode::PARTIAL_CONTENT, _) => {
            return Err(FetchError::Fatal(Error::Download(format!(
                "{}: the server sent another part than asked for",
                file.url
            ))));
        }
        // The whole file, also when the server ignores the range.
        _ => {
            if downloaded > 0 {
                restart(out).await?;
                downloaded = 0;
            }
            response.content_length()
        }
    };

    let report = |downloaded| {
        listed.report(downloaded, total);
        status.send_replace(ModelStatus::Downloading {
            file: file.file_name.clone(),
            downloaded,
            total,
        });
    };
    report(downloaded);
    let mut last_report = downloaded;
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| FetchError::Interrupted(failed(&e)))?;
        out.write_all(&chunk).await?;
        downloaded += chunk.len() as u64;
        // Report roughly every MiB rather than per chunk.
        if downloaded - last_report >= 1 << 20 {
            last_report = downloaded;
            report(downloaded);
        }
    }
    out.flush().await?;
    match total {
        Some(total) if downloaded != total => {
            if downloaded > total {
                restart(out).await?;
            }
            Err(FetchError::Interrupted(Error::Download(format!(
                "{}: expected {total} bytes, got {downloaded}",
                file.url
            ))))
        }
        _ => Ok(()),
    }
}

async fn restart(out: &mut tokio::fs::File) -> std::io::Result<()> {
    out.set_len(0).await?;
    out.seek(std::io::SeekFrom::Start(0)).await?;
    Ok(())
}

/// The start and total of `bytes 5-9/10`, `bytes 5-9/*` or `bytes */10`.
fn parse_content_range(value: &str) -> Option<(Option<u64>, Option<u64>)> {
    let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let start = range.split_once('-').and_then(|(s, _)| s.parse().ok());
    Some((start, total.parse().ok()))
}

/// An error with what caused it, which reqwest leaves out of its message.
fn with_causes(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    text
}

/// Use the model: have its task start (or, after a failure, retry) through
/// `use_now`, and wait until it reports [`ModelStatus::Ready`]. Fails if it
/// reports [`ModelStatus::Failed`] or its task is gone.
#[cfg_attr(not(any(feature = "llm", feature = "transcription")), allow(dead_code))]
pub(crate) async fn wait_ready(
    mut rx: watch::Receiver<ModelStatus>,
    use_now: &Notify,
    service: &'static str,
) -> Result<()> {
    let stopped = |_| Error::ServiceStopped(service);
    let now = rx.borrow_and_update().clone();
    if waits_for_use(&now) {
        use_now.notify_one();
        // Do not take the last failure for the outcome of this try.
        rx.changed().await.map_err(stopped)?;
    }
    let status = rx
        .wait_for(|s| matches!(s, ModelStatus::Ready | ModelStatus::Failed { .. }))
        .await
        .map_err(stopped)?;
    match &*status {
        ModelStatus::Failed { error } => Err(Error::ModelUnavailable(error.clone())),
        _ => Ok(()),
    }
}

/// Whether a model's task waits for the model to be used before it does
/// anything: to download it, or to try again after a failure.
#[cfg_attr(not(any(feature = "llm", feature = "transcription")), allow(dead_code))]
pub(crate) fn waits_for_use(status: &ModelStatus) -> bool {
    matches!(
        status,
        ModelStatus::NotDownloaded | ModelStatus::Failed { .. }
    )
}

/// Get a model ready for its task: `load` it (which downloads it if needed),
/// waiting for first use if it is not downloaded. After a failure, the
/// requests waiting for the model get the error through `fail`, and the next
/// use tries again. Returns the model and the request that asked for it, or
/// `None` when the manager is gone.
#[cfg_attr(not(any(feature = "llm", feature = "transcription")), allow(dead_code))]
pub(crate) async fn load_on_use<M, R, F: Future<Output = Result<M>>>(
    status: &watch::Sender<ModelStatus>,
    requests: &mut mpsc::Receiver<R>,
    use_now: &Notify,
    load: impl Fn() -> F,
    fail: impl Fn(R, Error),
) -> Option<(M, Option<R>)> {
    let mut first = None;
    loop {
        let wait = waits_for_use(&status.borrow());
        if wait {
            tokio::select! {
                request = requests.recv() => first = Some(request?),
                _ = use_now.notified() => {}
            }
            status.send_replace(ModelStatus::Pending);
        }
        let error = match load().await {
            Ok(model) => {
                status.send_replace(ModelStatus::Ready);
                return Some((model, first));
            }
            Err(e) => e.to_string(),
        };
        tracing::error!("model failed to load: {error}");
        // A use that came before the failure is answered by it.
        let _ = use_now.notified().now_or_never();
        status.send_replace(ModelStatus::Failed {
            error: error.clone(),
        });
        let mut waiting = first.take().or_else(|| requests.try_recv().ok());
        while let Some(request) = waiting {
            fail(request, Error::ModelUnavailable(error.clone()));
            waiting = requests.try_recv().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn failed_model_is_tried_again_on_use() {
        let (status, rx) = watch::channel(ModelStatus::NotDownloaded);
        let (tx, mut requests) = mpsc::channel::<oneshot::Sender<Result<()>>>(4);
        let use_now = std::sync::Arc::new(Notify::new());
        let notify = use_now.clone();
        let task = tokio::spawn(async move {
            let tries = AtomicUsize::new(0);
            let load = || async {
                match tries.fetch_add(1, Ordering::SeqCst) {
                    n @ 0..2 => Err(Error::Download(format!("try {n}"))),
                    n => Ok(n),
                }
            };
            let fail = |reply: oneshot::Sender<Result<()>>, e| {
                let _ = reply.send(Err(e));
            };
            let loaded = load_on_use(&status, &mut requests, &notify, load, fail).await;
            loaded.map(|(n, first)| (n, first.is_some()))
        });

        let (reply, answer) = oneshot::channel();
        tx.send(reply).await.unwrap();
        let error = answer.await.unwrap().unwrap_err().to_string();
        assert!(error.contains("try 0"), "{error}");
        // Not the first failure again, but the outcome of a new try.
        let error = wait_ready(rx.clone(), &use_now, "test").await.unwrap_err();
        assert!(error.to_string().contains("try 1"), "{error}");
        let (reply, _answer) = oneshot::channel();
        tx.send(reply).await.unwrap();
        assert_eq!(task.await.unwrap(), Some((2, true)));
        assert_eq!(*rx.borrow(), ModelStatus::Ready);
    }
}
