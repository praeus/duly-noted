//! Two devices on this machine, connected directly: no relay, no internet.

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
        self.sync.status().paired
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
    assert!(desktop.sync.status().last_synced_at.is_some());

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

    let text = desktop.sync.pairing_text().await.unwrap();
    lookup.set_endpoint_info(desktop.sync.address().await.unwrap());
    phone.sync.pair(&text).await.unwrap();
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

#[tokio::test]
async fn a_new_phone_replaces_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let lookup = MemoryLookup::new();
    let desktop = Device::open(dir.path(), "desktop", &lookup).await;
    let old = Device::open(dir.path(), "old", &lookup).await;
    let new = Device::open(dir.path(), "new", &lookup).await;
    pair(&desktop, &old, &lookup).await;
    desktop.db.create_note("shared").await.unwrap();
    pair(&desktop, &new, &lookup).await;
    assert_eq!(new.texts().await, ["shared"]);

    // The old one gets nothing more, and learns that it is no longer paired.
    old.sync.sync().await.unwrap_err();
    assert!(old.texts().await.is_empty());
    assert!(!old.paired());

    // Disconnecting one disconnects both.
    new.sync.unpair().await.unwrap();
    eventually(|| !desktop.paired()).await;
    desktop.sync.sync().await.unwrap_err();
    new.db.create_note("kept here").await.unwrap();

    // Pairing again catches up on what each missed.
    pair(&desktop, &new, &lookup).await;
    assert_eq!(desktop.texts().await, ["kept here", "shared"]);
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
