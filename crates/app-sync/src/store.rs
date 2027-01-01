//! This device's key and the group of paired devices, in a JSON file.
//!
//! Every device in the group keeps the whole list, itself included, and they
//! send it to each other with every sync. So pairing with one device pairs
//! with all of its group, and removing a device on one removes it on all.
//! As with notes, the last change to an entry wins; a removed device stays on
//! the list, marked as removed, so that the removal spreads too.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use app_surface::Result;
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};

/// A device in the group, as the devices tell each other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub id: EndpointId,
    /// What to call it in Settings. Empty until it is known.
    pub name: String,
    /// When it was last paired or removed (Unix milliseconds).
    pub changed_at: i64,
    pub removed: bool,
}

impl Member {
    /// Orders versions of one member: the last is the one to keep.
    fn key(&self) -> (i64, bool) {
        (self.changed_at, self.removed)
    }

    fn change(&mut self, removed: bool) {
        // After the change it replaces, whatever the clocks say.
        self.changed_at = now_ms().max(self.changed_at + 1);
        self.removed = removed;
    }
}

/// Another device to sync with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub id: EndpointId,
    pub name: String,
    pub last_synced_at: Option<i64>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    #[serde(flatten)]
    member: Member,
    /// When this device last synced with it.
    last_synced_at: Option<i64>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    /// Proves to the others that this is the device they paired with.
    secret_key: SecretKey,
    /// This device first.
    #[serde(default)]
    members: Vec<Entry>,
    /// The only other device, from before there could be more.
    #[serde(default, skip_serializing)]
    peer: Option<EndpointId>,
}

impl Stored {
    fn entry(&mut self, id: EndpointId) -> &mut Entry {
        let at = self.members.iter().position(|e| e.member.id == id);
        let at = at.unwrap_or_else(|| {
            self.members.push(Entry {
                member: Member {
                    id,
                    name: String::new(),
                    changed_at: 0,
                    removed: false,
                },
                last_synced_at: None,
            });
            self.members.len() - 1
        });
        &mut self.members[at]
    }

    /// This device was removed: the group is no longer its business. It
    /// remembers when, so that pairing again counts as later.
    fn leave_if_removed(&mut self) {
        if self.members[0].member.removed {
            self.members.truncate(1);
        }
    }
}

pub struct Store {
    path: PathBuf,
    stored: Mutex<Stored>,
}

impl Store {
    /// `name` is this device's. A missing or unreadable file means a new key,
    /// not paired.
    pub fn open(path: PathBuf, name: &str) -> Result<Self> {
        let stored = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .inspect_err(|e| tracing::warn!("{} is damaged: {e}", path.display()))
                .ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let mut stored = stored.unwrap_or_else(|| Stored {
            secret_key: SecretKey::generate(),
            members: Vec::new(),
            peer: None,
        });
        let me = stored.secret_key.public();
        stored.entry(me).member.name = name.to_owned();
        if let Some(peer) = stored.peer.take() {
            stored.entry(peer);
        }
        Ok(Self {
            path,
            stored: Mutex::new(stored),
        })
    }

    pub fn secret_key(&self) -> SecretKey {
        self.stored.lock().unwrap().secret_key.clone()
    }

    /// The whole group, to send to the others.
    pub fn members(&self) -> Vec<Member> {
        let stored = self.stored.lock().unwrap();
        stored.members.iter().map(|e| e.member.clone()).collect()
    }

    /// The other devices, those removed left out.
    pub fn peers(&self) -> Vec<Peer> {
        let stored = self.stored.lock().unwrap();
        let others = stored.members.iter().skip(1);
        others
            .filter(|e| !e.member.removed)
            .map(|e| Peer {
                id: e.member.id,
                name: e.member.name.clone(),
                last_synced_at: e.last_synced_at,
            })
            .collect()
    }

    pub fn is_peer(&self, id: EndpointId) -> bool {
        self.peers().iter().any(|p| p.id == id)
    }

    /// Why `id` is not a peer, for it to know: one of the two was removed.
    pub fn removal(&self, id: EndpointId) -> Option<Member> {
        let members = self.members();
        let about = |m: &&Member| m.removed && (m.id == id || m.id == members[0].id);
        members.iter().find(about).cloned()
    }

    /// Be in a group with `id`.
    pub fn add(&self, id: EndpointId) -> Result<()> {
        self.update(|s| {
            s.members[0].member.change(false);
            let entry = s.entry(id);
            entry.member.change(false);
            entry.last_synced_at = None;
        })
    }

    pub fn remove(&self, id: EndpointId) -> Result<()> {
        self.update(|s| {
            s.entry(id).member.change(true);
            s.leave_if_removed();
        })
    }

    /// This device was removed by another.
    pub fn leave(&self) -> Result<()> {
        let me = self.secret_key().public();
        self.remove(me)
    }

    /// Take over what another device, the first of `theirs`, knows of the
    /// group. Returns whether that changed anything.
    pub fn merge(&self, theirs: &[Member]) -> Result<bool> {
        let before = self.members();
        let me = before[0].id;
        self.update(|s| {
            for (i, theirs) in theirs.iter().enumerate() {
                let ours = &mut s.entry(theirs.id).member;
                if theirs.key() > ours.key() {
                    ours.changed_at = theirs.changed_at;
                    ours.removed = theirs.removed;
                }
                // Each device knows its own name best.
                if ours.name.is_empty() || (i == 0 && theirs.id != me) {
                    ours.name = theirs.name.clone();
                }
            }
            s.leave_if_removed();
        })?;
        Ok(self.members() != before)
    }

    pub fn set_synced(&self, id: EndpointId) -> Result<()> {
        self.update(|s| {
            // Not `entry`: it may have been removed meanwhile.
            if let Some(entry) = s.members.iter_mut().find(|e| e.member.id == id) {
                entry.last_synced_at = Some(now_ms());
            }
        })
    }

    fn update(&self, change: impl FnOnce(&mut Stored)) -> Result<()> {
        let mut stored = self.stored.lock().unwrap();
        let mut new = stored.clone();
        change(&mut new);
        // Written aside first, so that a crash cannot leave half a file.
        let temporary = self.path.with_extension("tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        serde_json::to_writer(options.open(&temporary)?, &new)?;
        std::fs::rename(&temporary, &self.path)?;
        *stored = new;
        Ok(())
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_pairing_from_before_groups() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.json");
        let key = SecretKey::generate();
        let peer = SecretKey::generate().public();
        let old = serde_json::json!({"secret_key": key, "peer": peer, "last_synced_at": 5});
        std::fs::write(&path, old.to_string()).unwrap();

        let store = Store::open(path.clone(), "desktop").unwrap();
        assert_eq!(store.secret_key().to_bytes(), key.to_bytes());
        assert!(store.is_peer(peer));
        // The peer's own name for itself replaces the one here.
        let name = |name: &str| Member {
            id: peer,
            name: name.into(),
            changed_at: 0,
            removed: false,
        };
        assert!(store.merge(&[name("phone")]).unwrap());
        assert!(!store.merge(&[name("phone")]).unwrap());
        drop(store);
        let store = Store::open(path, "desktop").unwrap();
        assert_eq!(store.peers()[0].name, "phone");
        assert_eq!(store.members()[0].name, "desktop");
    }

    #[test]
    fn the_last_change_to_a_member_wins() {
        let dir = tempfile::tempdir().unwrap();
        let open = |name: &str| Store::open(dir.path().join(name), name).unwrap();
        let (a, b, c) = (open("a"), open("b"), open("c"));
        let id = |s: &Store| s.secret_key().public();
        a.add(id(&b)).unwrap();
        b.merge(&a.members()).unwrap();
        b.add(id(&c)).unwrap();
        c.merge(&b.members()).unwrap();
        a.merge(&b.members()).unwrap();
        assert!(a.is_peer(id(&c)) && c.is_peer(id(&a)));

        // Removed on `a`, which `b` passes on. `c` then leaves.
        let before = c.members();
        a.remove(id(&c)).unwrap();
        b.merge(&a.members()).unwrap();
        b.merge(&before).unwrap();
        assert!(!b.is_peer(id(&c)));
        c.merge(&[b.removal(id(&c)).unwrap()]).unwrap();
        assert!(c.peers().is_empty());

        // Pairing again is later than the removal, which `a` still has.
        c.add(id(&b)).unwrap();
        b.merge(&c.members()).unwrap();
        c.merge(&a.members()).unwrap();
        a.merge(&b.members()).unwrap();
        assert!(a.is_peer(id(&c)) && c.is_peer(id(&a)));
    }
}
