//! This device's key and the paired device, in a JSON file.

use std::path::PathBuf;
use std::sync::Mutex;

use app_surface::Result;
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Stored {
    /// Proves to the other device that this is the one it paired with.
    pub secret_key: SecretKey,
    pub peer: Option<EndpointId>,
    pub last_synced_at: Option<i64>,
}

pub struct Store {
    path: PathBuf,
    stored: Mutex<Stored>,
}

impl Store {
    /// A missing or unreadable file means a new key, not paired.
    pub fn open(path: PathBuf) -> Result<Self> {
        let stored = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .inspect_err(|e| tracing::warn!("{} is damaged: {e}", path.display()))
                .ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let stored = stored.unwrap_or_else(|| Stored {
            secret_key: SecretKey::generate(),
            peer: None,
            last_synced_at: None,
        });
        Ok(Self {
            path,
            stored: Mutex::new(stored),
        })
    }

    pub fn get(&self) -> Stored {
        self.stored.lock().unwrap().clone()
    }

    pub fn set_peer(&self, peer: Option<EndpointId>) -> Result<()> {
        self.update(|s| {
            s.peer = peer;
            s.last_synced_at = None;
        })
    }

    pub fn set_last_synced_at(&self, at: i64) -> Result<()> {
        self.update(|s| s.last_synced_at = Some(at))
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
