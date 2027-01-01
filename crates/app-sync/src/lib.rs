//! Pairs this device with one other and keeps their notes, reminders and
//! synced settings the same.
//!
//! The devices connect over [iroh]: each has a key pair, finds the other by
//! its public key, and talks to it directly or, where that is not possible,
//! through a relay that cannot read what passes. Neither needs an open port.
//!
//! - Pairing: one device shows a [`SyncService::pairing_text`] (as a QR code),
//!   which holds its key and a one-time code, and the other passes it to
//!   [`SyncService::pair`]. Each then saves the other's key and accepts no
//!   other device.
//! - Syncing: [`SyncService::run`] syncs at start, after each
//!   [`SyncService::changed`], and every few minutes. Either device may start
//!   one. See `session.rs` for what is sent.
//!
//! What to send and how to merge it is up to the
//! [`DBManager`](app_surface::DBManager).
//!
//! [iroh]: https://docs.rs/iroh

mod session;
mod store;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use app_surface::{DBManager, Error, Result};
use iroh::endpoint::{presets, Builder, Connection};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use serde::Serialize;
use tokio::sync::Notify;

use session::{Purpose, Refusal, SessionError};
use store::Store;

const ALPN: &[u8] = b"duly-noted/sync/1";
/// Sync this often even if nothing changed here: the other device may have
/// been out of reach when it tried.
const INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Try once more this soon after a failure, in case it was only the network.
const RETRY: Duration = Duration::from_secs(30);
/// Wait this long after a change, so that a few in a row go together.
const SETTLE: Duration = Duration::from_secs(2);
/// Give up on a sync after this long.
const TIMEOUT: Duration = Duration::from_secs(120);
const ONLINE_TIMEOUT: Duration = Duration::from_secs(15);
/// A pairing code can be used for this long.
const CODE_LIFETIME: Duration = Duration::from_secs(10 * 60);
const PAIRING_PREFIX: &str = "dulynoted";

/// Something the UI or the notifications should know about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncEvent {
    /// Notes or reminders from the other device were stored.
    Notes,
    /// Settings from the other device were stored.
    Settings,
    /// [`SyncService::status`] changed.
    Status,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SyncStatus {
    pub paired: bool,
    /// When a sync last completed (Unix milliseconds).
    pub last_synced_at: Option<i64>,
    /// Set when syncing needs the user. The other device being out of reach
    /// does not count.
    pub problem: Option<String>,
}

type OnEvent = Box<dyn Fn(SyncEvent) + Send + Sync>;
type NewEndpoint = Box<dyn Fn() -> Builder + Send + Sync>;

/// Cheap to clone; clones share one connection.
#[derive(Clone)]
pub struct SyncService(Arc<Inner>);

struct Inner {
    db: Arc<dyn DBManager>,
    store: Store,
    on_event: OnEvent,
    new_endpoint: NewEndpoint,
    /// Runs only while paired or pairing.
    router: tokio::sync::Mutex<Option<Router>>,
    code: Mutex<Option<Code>>,
    problem: Mutex<Option<String>>,
    wake: Notify,
}

struct Code {
    text: String,
    expires: Instant,
}

impl SyncService {
    /// Keeps this device's key and the other's in the file `path`.
    pub fn open(
        db: Arc<dyn DBManager>,
        path: PathBuf,
        on_event: impl Fn(SyncEvent) + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::with_endpoint(db, path, on_event, || Endpoint::builder(presets::N0))
    }

    /// Like [`open`](Self::open), with other iroh settings than the default
    /// public relays and address lookup.
    pub fn with_endpoint(
        db: Arc<dyn DBManager>,
        path: PathBuf,
        on_event: impl Fn(SyncEvent) + Send + Sync + 'static,
        new_endpoint: impl Fn() -> Builder + Send + Sync + 'static,
    ) -> Result<Self> {
        Ok(Self(Arc::new(Inner {
            db,
            store: Store::open(path)?,
            on_event: Box::new(on_event),
            new_endpoint: Box::new(new_endpoint),
            router: Default::default(),
            code: Default::default(),
            problem: Default::default(),
            wake: Notify::new(),
        })))
    }

    pub fn status(&self) -> SyncStatus {
        let stored = self.0.store.get();
        SyncStatus {
            paired: stored.peer.is_some(),
            last_synced_at: stored.last_synced_at,
            problem: self.0.problem.lock().unwrap().clone(),
        }
    }

    /// Keep the devices in sync, for as long as the app runs.
    pub async fn run(&self) {
        let mut retrying = false;
        loop {
            let mut wait = INTERVAL;
            if let Some(peer) = self.0.store.get().peer {
                let result = self.sync_with(peer).await;
                if let Err(e) = &result {
                    // Most often the other device is off or its app closed.
                    tracing::info!("sync: {e}");
                }
                retrying = result.is_err() && !retrying;
                if retrying {
                    wait = RETRY;
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = self.0.wake.notified() => tokio::time::sleep(SETTLE).await,
            }
        }
    }

    /// Something changed here: sync soon.
    pub fn changed(&self) {
        self.0.wake.notify_one();
    }

    /// The app is back from the background, where the system may have cut its
    /// connections: look at the network again, and sync.
    pub async fn resumed(&self) {
        if let Some(router) = &*self.0.router.lock().await {
            router.endpoint().network_change().await;
        }
        self.changed();
    }

    /// Sync now.
    pub async fn sync(&self) -> Result<()> {
        let peer = self.0.store.get().peer;
        let peer = peer.ok_or_else(|| Error::InvalidArgument("not paired".into()))?;
        Ok(self.sync_with(peer).await?)
    }

    async fn sync_with(&self, peer: EndpointId) -> Result<(), SessionError> {
        let result = self.dial(peer, Purpose::Sync).await;
        match &result {
            Ok(()) => {}
            // It was paired with another device, or disconnected.
            Err(SessionError::Refused(Refusal::NotPaired)) => {
                if self.0.store.get().peer == Some(peer) {
                    self.0.unpaired()?;
                    self.stop_if_idle().await;
                }
            }
            Err(e @ SessionError::Refused(_)) => self.0.set_problem(Some(e.to_string())),
            Err(_) => {}
        }
        result
    }

    async fn dial(&self, id: EndpointId, purpose: Purpose) -> Result<(), SessionError> {
        let endpoint = self.endpoint().await?;
        tokio::time::timeout(TIMEOUT, async {
            let connection = endpoint
                .connect(id, ALPN)
                .await
                .map_err(SessionError::connection)?;
            let result = session::start(&self.0, &connection, purpose).await;
            connection.close(0u32.into(), b"done");
            result
        })
        .await
        .map_err(|_| SessionError::Connection("timed out".into()))?
    }

    // ----- pairing -------------------------------------------------------

    /// Text for the other device's [`pair`](Self::pair), good once and for ten
    /// minutes. Until it is used, asking again gives the same text and ten
    /// more minutes, so that a code on screen keeps working.
    pub async fn pairing_text(&self) -> Result<String> {
        let id = self.endpoint().await?.id();
        let code = {
            let mut current = self.0.code.lock().unwrap();
            let text = match current.take() {
                Some(code) if Instant::now() < code.expires => code.text,
                _ => uuid::Uuid::new_v4().simple().to_string(),
            };
            *current = Some(Code {
                text: text.clone(),
                expires: Instant::now() + CODE_LIFETIME,
            });
            text
        };
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(CODE_LIFETIME).await;
            this.stop_if_idle().await;
        });
        Ok(format!("{PAIRING_PREFIX}:{id}:{code}"))
    }

    /// Wait until the other device can find this one.
    pub async fn online(&self) -> Result<()> {
        let endpoint = self.endpoint().await?;
        tokio::time::timeout(ONLINE_TIMEOUT, endpoint.online())
            .await
            .map_err(|_| Error::Sync("could not connect to the internet".into()))
    }

    /// Pair with the device showing `text`, in place of any other, and sync.
    pub async fn pair(&self, text: &str) -> Result<()> {
        let bad = || Error::InvalidArgument("not a Duly Noted pairing code".into());
        let mut parts = text.trim().split(':');
        let (Some(PAIRING_PREFIX), Some(id), Some(code), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(bad());
        };
        let id: EndpointId = id.parse().map_err(|_| bad())?;
        let result = self.dial(id, Purpose::Pair(code.to_owned())).await;
        if let Err(e) = result {
            if self.0.store.get().peer != Some(id) {
                self.stop_if_idle().await;
                return Err(e.into());
            }
            // Paired, but the first sync failed: `run` tries again.
            tracing::warn!("first sync: {e}");
            self.changed();
        }
        Ok(())
    }

    /// Forget the other device, and tell it in the background if it can be
    /// reached. If not, it stays paired but can no longer sync.
    pub async fn unpair(&self) -> Result<()> {
        let peer = self.0.store.get().peer;
        self.0.unpaired()?;
        if let Some(peer) = peer {
            let this = self.clone();
            tokio::spawn(async move {
                let _ = this.dial(peer, Purpose::Goodbye).await;
                this.stop_if_idle().await;
            });
        }
        Ok(())
    }

    // ----- connection ----------------------------------------------------

    /// This device's address, for an address lookup of your own.
    pub async fn address(&self) -> Result<EndpointAddr> {
        Ok(self.endpoint().await?.addr())
    }

    /// The running endpoint, started if need be.
    async fn endpoint(&self) -> Result<Endpoint> {
        let mut router = self.0.router.lock().await;
        if let Some(router) = &*router {
            return Ok(router.endpoint().clone());
        }
        let endpoint = (self.0.new_endpoint)()
            .secret_key(self.0.store.get().secret_key)
            .bind()
            .await
            .map_err(|e| Error::Sync(e.to_string()))?;
        let handler = Handler(Arc::downgrade(&self.0));
        *router = Some(
            Router::builder(endpoint.clone())
                .accept(ALPN, handler)
                .spawn(),
        );
        Ok(endpoint)
    }

    async fn stop_if_idle(&self) {
        let mut router = self.0.router.lock().await;
        if self.0.is_pairing() || self.0.store.get().peer.is_some() {
            return;
        }
        if let Some(router) = router.take() {
            // Waits for open connections to close.
            tokio::spawn(async move {
                if let Err(e) = router.shutdown().await {
                    tracing::warn!("sync: could not stop cleanly: {e}");
                }
            });
        }
    }
}

impl Inner {
    fn set_problem(&self, problem: Option<String>) {
        let mut current = self.problem.lock().unwrap();
        if *current != problem {
            *current = problem;
            drop(current);
            (self.on_event)(SyncEvent::Status);
        }
    }

    fn is_code(&self, code: &str) -> bool {
        let current = self.code.lock().unwrap();
        current
            .as_ref()
            .is_some_and(|c| c.text == code && Instant::now() < c.expires)
    }

    fn is_pairing(&self) -> bool {
        let current = self.code.lock().unwrap();
        current.as_ref().is_some_and(|c| Instant::now() < c.expires)
    }

    /// Save `peer` as the other device. All notes go across at the next sync,
    /// as either may have synced with another device since they last did.
    async fn paired_with(&self, peer: EndpointId) -> Result<()> {
        self.db.forget_last_sync().await?;
        self.store.set_peer(Some(peer))?;
        *self.code.lock().unwrap() = None;
        self.set_problem(None);
        (self.on_event)(SyncEvent::Status);
        Ok(())
    }

    fn unpaired(&self) -> Result<()> {
        self.store.set_peer(None)?;
        self.set_problem(None);
        (self.on_event)(SyncEvent::Status);
        Ok(())
    }
}

/// Answers the other device.
#[derive(Clone)]
struct Handler(Weak<Inner>);

impl std::fmt::Debug for Handler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handler")
    }
}

impl ProtocolHandler for Handler {
    async fn accept(&self, connection: Connection) -> std::result::Result<(), AcceptError> {
        let Some(inner) = self.0.upgrade() else {
            return Ok(());
        };
        match tokio::time::timeout(TIMEOUT, session::answer(&inner, &connection)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::info!("sync from the other device: {e}"),
            Err(_) => tracing::info!("sync from the other device timed out"),
        }
        // If it said goodbye.
        SyncService(inner).stop_if_idle().await;
        Ok(())
    }
}
