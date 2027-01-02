//! Pairs this device with others and keeps their notes, reminders and synced
//! settings the same.
//!
//! The devices connect over [iroh]: each has a key pair, finds the others by
//! their public keys, and talks to them directly or, where that is not possible,
//! through a relay that cannot read what passes. Neither needs an open port.
//!
//! - Pairing: one device shows a [`SyncService::pairing_text`] (as a QR code),
//!   which holds its key and a one-time code, and the other passes it to
//!   [`SyncService::pair`]. Each then saves the other's key, and they tell
//!   each other which more devices they are paired with, so one that is paired
//!   with any is soon paired with all. No other device is accepted. See
//!   `store.rs`.
//! - Syncing: [`SyncService::run`] syncs at start, after each
//!   [`SyncService::changed`], and every few minutes, with every
//!   other device that can be reached. Either of two may start one. See `session.rs` for what is sent.
//!
//! What to send and how to merge it is up to the
//! [`DBManager`](app_surface::DBManager).
//!
//! [iroh]: https://docs.rs/iroh

mod session;
mod store;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use app_surface::{DBManager, Error, Result};
use iroh::endpoint::{presets, Builder, Connection};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use serde::Serialize;
use tokio::sync::watch;
use tokio::task::JoinSet;

use session::{Purpose, Refusal, SessionError};
use store::{Member, Peer, Store};

const ALPN: &[u8] = b"duly-noted/sync/1";
/// Sync this often even if nothing changed here: another device may have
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
    /// Notes or reminders from another device were stored.
    Notes,
    /// Settings from another device were stored.
    Settings,
    /// [`SyncService::status`] changed.
    Status,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SyncStatus {
    /// The other devices.
    pub devices: Vec<SyncDevice>,
    /// Whether a [`SyncService::pairing_text`] can still be used.
    pub pairing: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SyncDevice {
    /// Its public key, for [`SyncService::unpair`].
    pub id: String,
    /// Empty if it has not told yet.
    pub name: String,
    /// When a sync with it last completed (Unix milliseconds).
    pub last_synced_at: Option<i64>,
    /// Set when syncing needs the user. The device being out of reach does
    /// not count.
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
    problems: Mutex<HashMap<EndpointId, String>>,
    /// Changes when it is time to sync.
    wake: watch::Sender<()>,
}

struct Code {
    text: String,
    expires: Instant,
}

impl SyncService {
    /// Keeps this device's key and the paired devices in the file `path`. The
    /// others show this one as `name`.
    pub fn open(
        db: Arc<dyn DBManager>,
        path: PathBuf,
        name: &str,
        on_event: impl Fn(SyncEvent) + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::with_endpoint(db, path, name, on_event, || Endpoint::builder(presets::N0))
    }

    /// Like [`open`](Self::open), with other iroh settings than the default
    /// public relays and address lookup.
    pub fn with_endpoint(
        db: Arc<dyn DBManager>,
        path: PathBuf,
        name: &str,
        on_event: impl Fn(SyncEvent) + Send + Sync + 'static,
        new_endpoint: impl Fn() -> Builder + Send + Sync + 'static,
    ) -> Result<Self> {
        Ok(Self(Arc::new(Inner {
            db,
            store: Store::open(path, name)?,
            on_event: Box::new(on_event),
            new_endpoint: Box::new(new_endpoint),
            router: Default::default(),
            code: Default::default(),
            problems: Default::default(),
            wake: watch::Sender::new(()),
        })))
    }

    pub fn status(&self) -> SyncStatus {
        let problems = self.0.problems.lock().unwrap();
        let device = |peer: Peer| SyncDevice {
            id: peer.id.to_string(),
            name: peer.name,
            last_synced_at: peer.last_synced_at,
            problem: problems.get(&peer.id).cloned(),
        };
        SyncStatus {
            devices: self.0.store.peers().into_iter().map(device).collect(),
            pairing: self.0.is_pairing(),
        }
    }

    /// Keep the devices in sync, for as long as the app runs.
    pub async fn run(&self) {
        // One task for each, so that a device that is off does not hold up the
        // others.
        let mut tasks = JoinSet::new();
        let mut running = HashSet::new();
        let mut wake = self.0.wake.subscribe();
        loop {
            for peer in self.0.store.peers() {
                if running.insert(peer.id) {
                    tasks.spawn(self.clone().keep_synced(peer.id));
                }
            }
            tokio::select! {
                Some(Ok(id)) = tasks.join_next() => {
                    running.remove(&id);
                }
                // There may be a new one.
                _ = wake.changed() => tokio::time::sleep(SETTLE).await,
            }
        }
    }

    /// Sync with `id` for as long as it is paired. Returns it.
    async fn keep_synced(self, id: EndpointId) -> EndpointId {
        let mut wake = self.0.wake.subscribe();
        let mut retrying = false;
        while self.0.store.is_peer(id) {
            let result = self.sync_with(id).await;
            retrying = result.is_err() && !retrying;
            let wait = if retrying { RETRY } else { INTERVAL };
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = wake.changed() => tokio::time::sleep(SETTLE).await,
            }
            // What changed until here goes with the next one.
            wake.mark_unchanged();
        }
        id
    }

    /// Something changed here: sync soon.
    pub fn changed(&self) {
        self.0.wake();
    }

    /// The app is back from the background, where the system may have cut its
    /// connections: look at the network again, and sync.
    pub async fn resumed(&self) {
        if let Some(router) = &*self.0.router.lock().await {
            router.endpoint().network_change().await;
        }
        self.changed();
    }

    /// Sync now. Returns when it has with one device, and goes on with the
    /// others. Fails if none could be reached.
    pub async fn sync(&self) -> Result<()> {
        let mut syncs = JoinSet::new();
        for peer in self.0.store.peers() {
            let this = self.clone();
            syncs.spawn(async move { this.sync_with(peer.id).await });
        }
        let mut failure = Error::InvalidArgument("not paired".into());
        while let Some(result) = syncs.join_next().await {
            match result {
                Ok(Ok(())) => {
                    syncs.detach_all();
                    return Ok(());
                }
                Ok(Err(e)) => failure = e.into(),
                Err(e) => failure = Error::Sync(e.to_string()),
            }
        }
        Err(failure)
    }

    async fn sync_with(&self, peer: EndpointId) -> Result<(), SessionError> {
        let result = self.dial(peer, Purpose::Sync).await;
        match &result {
            Ok(()) => {}
            Err(SessionError::Refused(Refusal::NotPaired(why))) => {
                // It can speak for itself, and tell why it refuses this one.
                let me = self.0.store.secret_key().public();
                if let Some(why) = why.as_ref().filter(|m| m.id == peer || m.id == me) {
                    self.0.merge(std::slice::from_ref(why))?;
                    self.stop_if_idle().await;
                }
            }
            Err(e @ SessionError::Refused(_)) => self.0.set_problem(peer, Some(e.to_string())),
            Err(_) => {}
        }
        if let Err(e) = &result {
            // Most often the other device is off or its app closed.
            tracing::info!("sync with {}: {e}", peer.fmt_short());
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
        (self.0.on_event)(SyncEvent::Status);
        let this = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            tokio::time::sleep(CODE_LIFETIME).await;
            if let Some(inner) = this.upgrade() {
                (inner.on_event)(SyncEvent::Status);
                SyncService(inner).stop_if_idle().await;
            }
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

    /// Pair with the device showing `text` and all it is paired with, and
    /// sync.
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
            if !self.0.store.is_peer(id) {
                self.stop_if_idle().await;
                return Err(e.into());
            }
            // Paired, but the first sync failed: `run` tries again.
            tracing::warn!("first sync: {e}");
        }
        // The others should hear of the new one.
        self.changed();
        Ok(())
    }

    /// Remove the device `id` from the group, and tell it and the others in the
    /// background. Those out of reach find out at their next sync.
    pub async fn unpair(&self, id: &str) -> Result<()> {
        let id = id.parse::<EndpointId>().ok();
        let id = id.filter(|id| self.0.store.is_peer(*id));
        let id = id.ok_or_else(|| Error::InvalidArgument("not paired".into()))?;
        self.0.store.remove(id)?;
        self.0.set_problem(id, None);
        (self.0.on_event)(SyncEvent::Status);
        self.changed();
        let this = self.clone();
        tokio::spawn(async move {
            let _ = this.dial(id, Purpose::Goodbye).await;
            this.stop_if_idle().await;
        });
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
            .secret_key(self.0.store.secret_key())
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
        if self.0.is_pairing() || !self.0.store.peers().is_empty() {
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
    fn wake(&self) {
        self.wake.send_replace(());
    }

    fn set_problem(&self, id: EndpointId, problem: Option<String>) {
        let mut problems = self.problems.lock().unwrap();
        let old = match problem.clone() {
            Some(problem) => problems.insert(id, problem),
            None => problems.remove(&id),
        };
        drop(problems);
        if old != problem {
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

    /// Save `peer`, whose database is `device`, as paired. All notes go across
    /// at the next sync, whatever happened since an earlier pairing.
    async fn paired_with(&self, peer: EndpointId, device: &str) -> Result<()> {
        self.db.forget_last_sync(device).await?;
        self.store.add(peer)?;
        *self.code.lock().unwrap() = None;
        self.set_problem(peer, None);
        (self.on_event)(SyncEvent::Status);
        self.wake();
        Ok(())
    }

    /// Another device removed this one from the group.
    fn removed(&self) -> Result<()> {
        self.store.leave()?;
        (self.on_event)(SyncEvent::Status);
        Ok(())
    }

    /// Take over what another device knows of the group, and meet any device
    /// that is new.
    fn merge(&self, members: &[Member]) -> Result<()> {
        let before = self.store.peers().len();
        if self.store.merge(members)? {
            (self.on_event)(SyncEvent::Status);
            if self.store.peers().len() > before {
                self.wake();
            }
        }
        Ok(())
    }
}

/// Answers the other devices.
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
            Ok(Err(e)) => tracing::info!("sync from another device: {e}"),
            Err(_) => tracing::info!("sync from another device timed out"),
        }
        // If it said goodbye.
        SyncService(inner).stop_if_idle().await;
        Ok(())
    }
}
