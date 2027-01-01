//! One sync, over one stream. Each message is its length (4 bytes, big
//! endian) and then JSON.
//!
//! ```text
//! starts                                 answers
//! Hello { version, device, code } ->
//!                                     <- Welcome { device, since } or Refused
//! Changes since then, and since ->
//!                                        stores them
//!                                     <- Changes since then
//! stores them, closes
//! ```
//!
//! Each asks from the time it last stored the other's changes, so a sync that
//! breaks off is simply done again.

use std::fmt;

use app_surface::sync::{Changes, SYNC_VERSION};
use app_surface::Error;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{Inner, SyncEvent};

/// Far more than all of someone's notes.
const MAX_MESSAGE: u32 = 256 * 1024 * 1024;
/// For the messages before the other device is known.
const MAX_HELLO: u32 = 4096;

#[derive(Serialize, Deserialize)]
struct Hello {
    version: u32,
    /// The id of the database.
    device: String,
    /// From the pairing text, to pair.
    code: Option<String>,
    /// Instead of syncing, forget this device. The answer is `NotPaired`.
    goodbye: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Welcome { device: String, since: i64 },
    Refused(Refusal),
}

#[derive(Serialize, Deserialize)]
struct Push {
    changes: Changes,
    since: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    NotPaired,
    /// The pairing code is wrong, used or too old.
    Code,
    /// The two apps sync in different ways.
    Version,
}

#[derive(Debug)]
pub enum SessionError {
    Connection(String),
    Refused(Refusal),
    Local(Error),
}

impl SessionError {
    pub fn connection(e: impl fmt::Display) -> Self {
        Self::Connection(e.to_string())
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connection(e) => write!(f, "could not reach the other device: {e}"),
            Self::Refused(Refusal::NotPaired) => f.write_str("the devices are no longer paired"),
            Self::Refused(Refusal::Code) => {
                f.write_str("that code no longer works; show a new one and scan it")
            }
            Self::Refused(Refusal::Version) => {
                f.write_str("update Duly Noted on both devices to sync")
            }
            Self::Local(e) => e.fmt(f),
        }
    }
}

impl From<Error> for SessionError {
    fn from(e: Error) -> Self {
        Self::Local(e)
    }
}

impl From<SessionError> for Error {
    fn from(e: SessionError) -> Self {
        match e {
            SessionError::Local(e) => e,
            e => Error::Sync(e.to_string()),
        }
    }
}

type Result<T> = std::result::Result<T, SessionError>;

/// Why a device connects.
pub enum Purpose {
    Sync,
    /// Pair with this code, and sync.
    Pair(String),
    Goodbye,
}

/// The side that connected.
pub async fn start(inner: &Inner, connection: &Connection, purpose: Purpose) -> Result<()> {
    let (mut send, mut recv) = connection
        .open_bi()
        .await
        .map_err(SessionError::connection)?;
    let goodbye = matches!(purpose, Purpose::Goodbye);
    let code = match purpose {
        Purpose::Pair(code) => Some(code),
        Purpose::Sync | Purpose::Goodbye => None,
    };
    let pairing = code.is_some();
    let hello = Hello {
        version: SYNC_VERSION,
        device: inner.db.device_id().await?,
        code,
        goodbye,
    };
    write(&mut send, &hello).await?;
    let (device, since) = match read(&mut recv, MAX_HELLO).await? {
        Answer::Welcome { device, since } => (device, since),
        Answer::Refused(why) => return Err(SessionError::Refused(why)),
    };
    if pairing {
        inner.paired_with(connection.remote_id()).await?;
    }
    let push = Push {
        changes: inner.db.changes_since(since).await?,
        since: inner.db.last_sync(&device).await?,
    };
    write(&mut send, &push).await?;
    let theirs: Changes = read(&mut recv, MAX_MESSAGE).await?;
    store(inner, &theirs).await
}

/// The side that was connected to.
pub async fn answer(inner: &Inner, connection: &Connection) -> Result<()> {
    let (mut send, mut recv) = connection
        .accept_bi()
        .await
        .map_err(SessionError::connection)?;
    let hello: Hello = read(&mut recv, MAX_HELLO).await?;
    let result = exchange(inner, connection, hello, &mut send, &mut recv).await;
    if let Err(SessionError::Refused(why)) = &result {
        write(&mut send, &Answer::Refused(*why)).await?;
    }
    // The other device closes once it has everything.
    if matches!(result, Ok(()) | Err(SessionError::Refused(_))) {
        connection.closed().await;
    }
    result
}

async fn exchange(
    inner: &Inner,
    connection: &Connection,
    hello: Hello,
    send: &mut SendStream,
    recv: &mut RecvStream,
) -> Result<()> {
    let remote = connection.remote_id();
    match &hello.code {
        Some(code) if !inner.is_code(code) => return Err(SessionError::Refused(Refusal::Code)),
        None if inner.store.get().peer != Some(remote) => {
            return Err(SessionError::Refused(Refusal::NotPaired))
        }
        _ => {}
    }
    if hello.goodbye {
        inner.unpaired()?;
        return Err(SessionError::Refused(Refusal::NotPaired));
    }
    if hello.version != SYNC_VERSION {
        let why = SessionError::Refused(Refusal::Version);
        inner.set_problem(Some(why.to_string()));
        return Err(why);
    }
    if hello.code.is_some() {
        inner.paired_with(remote).await?;
    }
    let welcome = Answer::Welcome {
        device: inner.db.device_id().await?,
        since: inner.db.last_sync(&hello.device).await?,
    };
    write(send, &welcome).await?;
    let push: Push = read(recv, MAX_MESSAGE).await?;
    // Collected first, so as not to send its own changes back.
    let ours = inner.db.changes_since(push.since).await?;
    store(inner, &push.changes).await?;
    write(send, &ours).await
}

async fn store(inner: &Inner, changes: &Changes) -> Result<()> {
    let report = inner.db.apply_changes(changes).await?;
    tracing::info!(
        "synced: {} notes changed here, settings {}",
        report.changed,
        if report.settings_changed {
            "changed"
        } else {
            "the same"
        }
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    inner.store.set_last_synced_at(now)?;
    inner.set_problem(None);
    if report.changed > 0 {
        (inner.on_event)(SyncEvent::Notes);
    }
    if report.settings_changed {
        (inner.on_event)(SyncEvent::Settings);
    }
    (inner.on_event)(SyncEvent::Status);
    Ok(())
}

async fn write(send: &mut SendStream, message: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(message).map_err(Error::from)?;
    let length = u32::try_from(bytes.len())
        .ok()
        .filter(|n| *n <= MAX_MESSAGE)
        .ok_or_else(|| Error::Sync("too many changes to send".into()))?;
    send.write_all(&length.to_be_bytes())
        .await
        .map_err(SessionError::connection)?;
    send.write_all(&bytes)
        .await
        .map_err(SessionError::connection)
}

async fn read<T: DeserializeOwned>(recv: &mut RecvStream, limit: u32) -> Result<T> {
    let mut length = [0; 4];
    recv.read_exact(&mut length)
        .await
        .map_err(SessionError::connection)?;
    let length = u32::from_be_bytes(length);
    if length > limit {
        return Err(SessionError::Connection("message too long".into()));
    }
    let mut bytes = vec![0; length as usize];
    recv.read_exact(&mut bytes)
        .await
        .map_err(SessionError::connection)?;
    serde_json::from_slice(&bytes).map_err(SessionError::connection)
}
