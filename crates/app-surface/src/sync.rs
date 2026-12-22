//! What two paired devices send each other to keep their notes the same.
//!
//! Each device numbers its changes. A device asks the other for everything
//! after the last number it saved ([`DBManager::sync_cursor`]), gets it as
//! [`Changes`], and merges it with [`DBManager::apply_changes`]. Sending the
//! same changes twice is harmless.
//!
//! [`DBManager::sync_cursor`]: crate::DBManager::sync_cursor
//! [`DBManager::apply_changes`]: crate::DBManager::apply_changes

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Repeat;

/// The version of these types and of the merge rules. Devices sync only when
/// theirs are the same.
pub const SYNC_VERSION: u32 = 1;

/// Which edits a text includes: how many each device made, by device id.
/// Comparing two tells an outdated text from one edited on both devices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TextVersion(pub BTreeMap<String, u64>);

impl TextVersion {
    /// Whether every edit in `other` is in this one too.
    pub fn includes(&self, other: &Self) -> bool {
        other
            .0
            .iter()
            .all(|(device, n)| self.0.get(device).copied().unwrap_or(0) >= *n)
    }

    /// The edits of both.
    pub fn join(&self, other: &Self) -> Self {
        let mut all = self.0.clone();
        for (device, n) in &other.0 {
            let mine = all.entry(device.clone()).or_default();
            *mine = (*mine).max(*n);
        }
        Self(all)
    }
}

/// A note with its reminders, as it is on the sending device. Times are Unix
/// milliseconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncNote {
    pub guid: String,
    pub text: String,
    pub text_version: TextVersion,
    pub created_at: i64,
    /// Last change to the text.
    pub modified_at: i64,
    pub deleted: bool,
    pub done: bool,
    /// Last change to `deleted` or `done`.
    pub status_at: i64,
    /// By guid, like `deleted_reminders`.
    pub reminders: BTreeMap<String, SyncReminder>,
    /// When each deleted reminder was deleted.
    pub deleted_reminders: BTreeMap<String, i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncReminder {
    pub remind_at: i64,
    /// When it last went off on the sending device, so that one arriving
    /// after its time does not go off again.
    pub notified_at: Option<i64>,
    pub created_at: i64,
    /// Last change by the user. Going off is not a change.
    pub modified_at: i64,
    pub phrase: Option<String>,
    pub repeat: Option<Repeat>,
}

/// A note removed for good.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PurgedNote {
    pub guid: String,
    pub purged_at: i64,
    /// The text that was removed: an edit it does not include brings the
    /// note back.
    pub text_version: TextVersion,
}

/// One device's changes after some number, oldest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Changes {
    /// [`SYNC_VERSION`] of the sender.
    pub version: u32,
    /// The sending device's id.
    pub from: String,
    pub notes: Vec<SyncNote>,
    pub purged: Vec<PurgedNote>,
    /// The number to ask from next time.
    pub up_to: i64,
    /// There are more: ask again from `up_to`.
    pub more: bool,
}

/// What applying [`Changes`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    /// Notes added, changed or removed here.
    pub changed: u32,
    /// Texts edited on both devices whose older version was kept as a
    /// separate note.
    pub copies: u32,
}
