//! Downloading model files, against a small HTTP server that can hang up.

use std::path::Path;
use std::sync::{Arc, Mutex};

use app_core::models::{downloads, ensure_files};
use app_core::{ModelFile, ModelStatus};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

#[derive(Clone, Copy)]
struct Server {
    /// Honor `Range` requests.
    ranges: bool,
    /// Hang up after this many bytes of body, for the first `cuts` requests.
    cut_after: usize,
    cuts: usize,
}

/// Serve `data`; returns its URL and the start each request asked for.
async fn serve(data: Vec<u8>, server: Server) -> (String, Arc<Mutex<Vec<usize>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/model.bin", listener.local_addr().unwrap());
    let starts = Arc::new(Mutex::new(Vec::new()));
    let log = starts.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(socket.read_u8().await.unwrap());
            }
            let head = String::from_utf8(head).unwrap().to_lowercase();
            let start = head
                .lines()
                .find_map(|l| l.strip_prefix("range: bytes=")?.strip_suffix('-'))
                .map_or(0, |s| s.parse().unwrap());
            let request = {
                let mut log = log.lock().unwrap();
                log.push(start);
                log.len()
            };
            let total = data.len();
            let (head, mut body) = if start == 0 || !server.ranges {
                (format!("200 OK\r\nContent-Length: {total}"), &data[..])
            } else if start >= total {
                let head = "416 Range Not Satisfiable\r\nContent-Length: 0";
                (format!("{head}\r\nContent-Range: bytes */{total}"), &[][..])
            } else {
                let head = format!("206 Partial Content\r\nContent-Length: {}", total - start);
                let range = format!("bytes {start}-{}/{total}", total - 1);
                (format!("{head}\r\nContent-Range: {range}"), &data[start..])
            };
            if request <= server.cuts {
                body = &body[..server.cut_after.min(body.len())];
            }
            let head = format!("HTTP/1.1 {head}\r\nConnection: close\r\n\r\n");
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(body).await;
            let _ = socket.shutdown().await;
        }
    });
    (url, starts)
}

fn data() -> Vec<u8> {
    (0..300_000u32).map(|i| (i % 251) as u8).collect()
}

async fn download(url: &str, dir: &Path) -> app_core::Result<Vec<u8>> {
    let (status, _rx) = watch::channel(ModelStatus::Pending);
    let files = [ModelFile::new(url, "model.bin")];
    let paths = ensure_files(&files, dir, &status).await?;
    Ok(std::fs::read(&paths[0]).unwrap())
}

fn names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[tokio::test]
async fn interrupted_download_continues() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server {
        ranges: true,
        cut_after: 100_000,
        cuts: 1,
    };
    let (url, starts) = serve(data(), server).await;
    assert_eq!(download(&url, dir.path()).await.unwrap(), data());
    assert_eq!(*starts.lock().unwrap(), [0, 100_000]);
    assert_eq!(names(dir.path()), ["model.bin"]);
}

#[tokio::test]
async fn stopped_download_continues_next_time() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server {
        ranges: true,
        cut_after: 100_000,
        cuts: 1,
    };
    let (url, starts) = serve(data(), server).await;
    // Stopped while it waits to continue, as when the app is closed.
    let stopped = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        download(&url, dir.path()),
    );
    assert!(stopped.await.is_err());
    assert!(names(dir.path())[0].ends_with(".part"));
    assert_eq!(download(&url, dir.path()).await.unwrap(), data());
    assert_eq!(*starts.lock().unwrap(), [0, 100_000]);
}

#[tokio::test]
async fn starts_over_when_the_server_cannot_continue() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server {
        ranges: false,
        cut_after: 100_000,
        cuts: 1,
    };
    let (url, starts) = serve(data(), server).await;
    assert_eq!(download(&url, dir.path()).await.unwrap(), data());
    assert_eq!(starts.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn complete_part_is_used() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server {
        ranges: true,
        cut_after: 100_000,
        cuts: 1,
    };
    let (url, starts) = serve(data(), server).await;
    let stopped = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        download(&url, dir.path()),
    );
    assert!(stopped.await.is_err());
    // As if the app stopped just before renaming the finished download.
    let part = dir.path().join(&names(dir.path())[0]);
    std::fs::write(part, data()).unwrap();
    assert_eq!(download(&url, dir.path()).await.unwrap(), data());
    assert_eq!(*starts.lock().unwrap(), [0, 300_000]);
}

#[tokio::test]
async fn simultaneous_downloads_share_one() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server {
        ranges: true,
        cut_after: 0,
        cuts: 0,
    };
    let (url, starts) = serve(data(), server).await;
    let (a, b) = tokio::join!(download(&url, dir.path()), download(&url, dir.path()));
    assert_eq!(a.unwrap(), data());
    assert_eq!(b.unwrap(), data());
    assert_eq!(*starts.lock().unwrap(), [0]);
}

#[tokio::test]
async fn download_is_listed_until_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    // A length no other test uses: they run in the same process.
    let data = vec![7; 123_456];
    let server = Server {
        ranges: true,
        cut_after: 100_000,
        cuts: 1,
    };
    let (url, _) = serve(data.clone(), server).await;
    let mut listed = downloads();
    let is_ours = |d: &app_core::models::Download| d.total == Some(123_456);
    let path = dir.path().to_owned();
    let task = tokio::spawn(async move { download(&url, &path).await });
    listed
        .wait_for(|all| all.iter().any(is_ours))
        .await
        .unwrap();
    // Cut off by now, and still listed while it waits to continue.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!task.is_finished());
    assert!(listed.borrow().iter().any(is_ours));
    assert_eq!(task.await.unwrap().unwrap(), data);
    assert!(!listed.borrow().iter().any(is_ours));
}
