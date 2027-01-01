//! Devices on this machine, connected directly: no relay, no internet.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{DBManager, LocalDBManager, NoteQuery, Theme};
use app_sync::{SyncEvent, SyncService};
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{presets, Builder};
use iroh::{Endpoint, RelayMode};

struct Device {
    db: Arc<LocalDBManager>,
    sync: SyncService,
    events: Arc<Mutex<Vec<SyncEvent>>>,
}

impl Device {
    async fn open(dir: &Path, name: &str, lookup: &MemoryLookup) -> Self {
        let lookup = lookup.clone();
        Self::open_with(dir, name, move || {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .address_lookup(lookup.clone())
        })
        .await
    }

    async fn open_with(
        dir: &Path,
        name: &str,
        new_endpoint: impl Fn() -> Builder + Send + Sync + 'static,
    ) -> Self {
        let db = LocalDBManager::open(dir.join(format!("{name}.db")))
            .await
            .unwrap();
        let db = Arc::new(db);
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let sync = SyncService::with_endpoint(
            db.clone(),
            dir.join(format!("{name}.json")),
            name,
            move |e| seen.lock().unwrap().push(e),
            new_endpoint,
        )
        .unwrap();
        Self { db, sync, events }
    }

    async fn texts(&self) -> Vec<String> {
        let notes = self.db.list_notes(&NoteQuery::new()).await.unwrap().items;
        let mut texts: Vec<_> = notes.into_iter().map(|n| n.text).collect();
        texts.sort();
        texts
    }

    fn paired(&self) -> bool {
        !self.sync.status().devices.is_empty()
    }

    /// The names of the devices it is paired with.
    fn peers(&self) -> Vec<String> {
        let devices = self.sync.status().devices.into_iter();
        let mut names: Vec<_> = devices.map(|d| d.name).collect();
        names.sort();
        names
    }

    async fn unpair(&self, name: &str) {
        let devices = self.sync.status().devices;
        let id = &devices.iter().find(|d| d.name == name).unwrap().id;
        self.sync.unpair(id).await.unwrap();
    }

    /// Whether its database has a note that reads `text`.
    async fn has(&self, text: &str) -> bool {
        self.texts().await.iter().any(|t| t == text)
    }

    fn took(&self, event: SyncEvent) -> bool {
        let mut events = self.events.lock().unwrap();
        let had = events.contains(&event);
        events.clear();
        had
    }
}

async fn pair(shows: &Device, scans: &Device, lookup: &MemoryLookup) {
    let text = shows.sync.pairing_text().await.unwrap();
    lookup.set_endpoint_info(shows.sync.address().await.unwrap());
    scans.sync.pair(&text).await.unwrap();
    lookup.set_endpoint_info(scans.sync.address().await.unwrap());
}

/// Wait for `check`: the side that answers finishes a moment later.
async fn eventually(check: impl Fn() -> bool) {
    for _ in 0..100 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("still not so after 5 seconds");
}

#[tokio::test]
async fn pairs_and_syncs_both_ways() {
    let dir = tempfile::tempdir().unwrap();
    let lookup = MemoryLookup::new();
    let desktop = Device::open(dir.path(), "desktop", &lookup).await;
    let phone = Device::open(dir.path(), "phone", &lookup).await;
    desktop.db.create_note("from the desktop").await.unwrap();
    let note = phone.db.create_note("from the phone").await.unwrap();
    let dark = serde_json::json!({"appearance": {"theme": "dark"}});
    desktop.db.update_settings(dark).await.unwrap();

    pair(&desktop, &phone, &lookup).await;
    let both = ["from the desktop", "from the phone"];
    assert_eq!(phone.texts().await, both);
    assert_eq!(desktop.texts().await, both);
    let theme = phone.db.get_settings().await.unwrap().appearance.theme;
    assert_eq!(theme, Theme::Dark);
    assert!(phone.took(SyncEvent::Settings));
    assert!(desktop.took(SyncEvent::Notes));
    assert!(desktop.paired() && phone.paired());
    assert_eq!(
        (desktop.peers(), phone.peers()),
        (vec!["phone".into()], vec!["desktop".into()])
    );
    assert!(desktop.sync.status().devices[0].last_synced_at.is_some());

    // Either side can start a sync.
    phone.db.delete_note(note.id).await.unwrap();
    desktop.sync.sync().await.unwrap();
    assert_eq!(desktop.texts().await, ["from the desktop"]);
    desktop.db.create_note("later").await.unwrap();
    phone.sync.sync().await.unwrap();
    assert_eq!(phone.texts().await, ["from the desktop", "later"]);

    // With nothing new, nothing is reported.
    phone.took(SyncEvent::Notes);
    phone.sync.sync().await.unwrap();
    assert!(!phone.took(SyncEvent::Notes));
}

#[tokio::test]
async fn stays_paired_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let lookup = MemoryLookup::new();
    let desktop = Device::open(dir.path(), "desktop", &lookup).await;
    let phone = Device::open(dir.path(), "phone", &lookup).await;
    pair(&desktop, &phone, &lookup).await;
    drop(phone);

    let phone = Device::open(dir.path(), "phone", &lookup).await;
    phone.db.create_note("after a restart").await.unwrap();
    // `run` syncs at start.
    let sync = phone.sync.clone();
    let running = tokio::spawn(async move { sync.run().await });
    eventually(|| desktop.took(SyncEvent::Notes)).await;
    assert_eq!(desktop.texts().await, ["after a restart"]);

    // And soon after a change.
    phone.db.create_note("one more").await.unwrap();
    phone.sync.changed();
    eventually(|| desktop.took(SyncEvent::Notes)).await;
    assert_eq!(desktop.texts().await, ["after a restart", "one more"]);
    running.abort();
}

#[tokio::test]
async fn a_code_works_once() {
    let dir = tempfile::tempdir().unwrap();
    let lookup = MemoryLookup::new();
    let desktop = Device::open(dir.path(), "desktop", &lookup).await;
    let phone = Device::open(dir.path(), "phone", &lookup).await;
    let other = Device::open(dir.path(), "other", &lookup).await;
    desktop.db.create_note("private").await.unwrap();

    assert!(!desktop.sync.status().pairing);
    let text = desktop.sync.pairing_text().await.unwrap();
    assert!(desktop.sync.status().pairing);
    lookup.set_endpoint_info(desktop.sync.address().await.unwrap());
    phone.sync.pair(&text).await.unwrap();
    assert!(!desktop.sync.status().pairing);
    let error = other.sync.pair(&text).await.unwrap_err();
    assert_eq!(error.kind(), "sync");
    assert!(error.to_string().contains("no longer works"), "{error}");
    assert!(!other.paired());
    assert!(other.texts().await.is_empty());

    for bad in ["", "https://example.com", "dulynoted:abc:def"] {
        let error = other.sync.pair(bad).await.unwrap_err();
        assert_eq!(error.kind(), "invalid_argument", "{bad}");
    }

    // Showing a new one leaves it paired.
    let new = desktop.sync.pairing_text().await.unwrap();
    assert_ne!(new, text);
    phone.sync.sync().await.unwrap();

    // Asked for twice, as React does in development, both answers work.
    let again = desktop.sync.pairing_text().await.unwrap();
    assert_eq!(again, new);
    other.sync.pair(&new).await.unwrap();
}

/// A phone that scans the codes of two computers.
async fn three(dir: &Path, lookup: &MemoryLookup) -> (Device, Device, Device) {
    let desktop = Device::open(dir, "desktop", lookup).await;
    let laptop = Device::open(dir, "laptop", lookup).await;
    let phone = Device::open(dir, "phone", lookup).await;
    pair(&desktop, &phone, lookup).await;
    pair(&laptop, &phone, lookup).await;
    // The laptop heard of the desktop while pairing; now the desktop does of
    // the laptop.
    phone.sync.sync().await.unwrap();
    (desktop, laptop, phone)
}

#[tokio::test]
async fn the_phone_introduces_two_computers() {
    let dir = tempfile::tempdir().unwrap();
    let lookup = MemoryLookup::new();
    let (desktop, laptop, phone) = three(dir.path(), &lookup).await;
    assert_eq!(phone.peers(), ["desktop", "laptop"]);
    eventually(|| desktop.peers() == ["laptop", "phone"]).await;
    assert_eq!(laptop.peers(), ["desktop", "phone"]);

    // They sync without it from now on.
    phone.sync.unpair("no such device").await.unwrap_err();
    drop(phone);
    laptop.db.create_note("from the laptop").await.unwrap();
    desktop.db.create_note("from the desktop").await.unwrap();
    // The phone being off is no failure.
    laptop.sync.sync().await.unwrap();
    let both = ["from the desktop", "from the laptop"];
    assert_eq!(laptop.texts().await, both);
    assert_eq!(desktop.texts().await, both);
}

#[tokio::test]
async fn the_phone_passes_changes_on() {
    let dir = tempfile::tempdir().unwrap();
    let lookup = MemoryLookup::new();
    let (desktop, laptop, phone) = three(dir.path(), &lookup).await;
    desktop.db.create_note("old news").await.unwrap();
    drop(laptop);
    phone.sync.sync().await.unwrap();
    drop(desktop);
    let laptop = Device::open(dir.path(), "laptop", &lookup).await;
    lookup.set_endpoint_info(laptop.sync.address().await.unwrap());

    // By itself, once it runs.
    let sync = phone.sync.clone();
    let running = tokio::spawn(async move { sync.run().await });
    eventually(|| laptop.took(SyncEvent::Notes)).await;
    assert_eq!(laptop.texts().await, ["old news"]);
    running.abort();
}

#[tokio::test]
async fn disconnecting_removes_a_device_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let lookup = MemoryLookup::new();
    let (desktop, laptop, phone) = three(dir.path(), &lookup).await;
    desktop.sync.sync().await.unwrap();

    // One that can be reached is told, and keeps its notes.
    phone.db.create_note("shared").await.unwrap();
    phone.sync.sync().await.unwrap();
    phone.unpair("laptop").await;
    eventually(|| !laptop.paired()).await;
    assert!(laptop.has("shared").await);
    phone.sync.sync().await.unwrap();
    eventually(|| desktop.peers() == ["phone"]).await;
    phone.db.create_note("without the laptop").await.unwrap();
    phone.sync.sync().await.unwrap();
    laptop.sync.sync().await.unwrap_err();
    assert!(!laptop.has("without the laptop").await);

    // Back again, through the other computer's code this time.
    pair(&laptop, &phone, &lookup).await;
    phone.sync.sync().await.unwrap();
    eventually(|| desktop.peers() == ["laptop", "phone"]).await;
    desktop.sync.sync().await.unwrap();
    assert!(laptop.has("without the laptop").await);

    // One that is off finds out when it is back, from any of the others.
    drop(laptop);
    phone.unpair("laptop").await;
    phone.sync.sync().await.unwrap();
    eventually(|| desktop.peers() == ["phone"]).await;
    drop(phone);
    let laptop = Device::open(dir.path(), "laptop", &lookup).await;
    assert_eq!(laptop.peers(), ["desktop", "phone"]);
    laptop.sync.sync().await.unwrap_err();
    assert!(!laptop.paired());
}

/// As the app does it: found through iroh's public servers.
#[tokio::test]
#[ignore = "needs the internet"]
async fn pairs_over_the_internet() {
    let dir = tempfile::tempdir().unwrap();
    let n0 = || Endpoint::builder(presets::N0);
    let desktop = Device::open_with(dir.path(), "desktop", n0).await;
    let phone = Device::open_with(dir.path(), "phone", n0).await;
    desktop.db.create_note("hello").await.unwrap();
    let text = desktop.sync.pairing_text().await.unwrap();
    desktop.sync.online().await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await; // someone picks up a phone
    let start = std::time::Instant::now();
    phone.sync.pair(&text).await.unwrap();
    println!("paired and synced in {:?}", start.elapsed());
    assert_eq!(phone.texts().await, ["hello"]);
}
