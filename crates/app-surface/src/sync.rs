//! What paired devices send each other to keep their notes, and the
//! settings in [`Settings::SYNCED`](crate::Settings::SYNCED), the same.
//!
//! A device asks the other for everything changed since they last synced
//! ([`DBManager::last_sync`]), gets it as [`Changes`], and merges it with
//! [`DBManager::apply_changes`]. Sending the same changes twice is harmless.
//! What one device got from another counts as changed when it arrived, so it is
//! passed on to a third.
//!
//! [`DBManager::last_sync`]: crate::DBManager::last_sync
//! [`DBManager::apply_changes`]: crate::DBManager::apply_changes

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Repeat;

/// The version of these types and of the merge rules. Devices sync only when
/// theirs are the same.
pub const SYNC_VERSION: u32 = 2;

/// How far before the last sync to look for changes (one hour), in case the
/// clock was set back or a change was being saved just then.
pub const SYNC_OVERLAP_MS: i64 = 3_600_000;

/// A note with its reminders, as it is on the sending device. Times are Unix
/// milliseconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncNote {
    pub guid: String,
    pub text: String,
    pub created_at: i64,
    /// Last change of any kind by the user: the later one wins.
    pub modified_at: i64,
    pub deleted_at: Option<i64>,
    /// Last change to the text, for sorting. Plays no part in the merge.
    pub note_changed_at: i64,
    pub done: bool,
    /// By guid, deleted ones included.
    pub reminders: BTreeMap<String, SyncReminder>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncReminder {
    pub remind_at: i64,
    /// When it last went off on the sending device, so that one arriving
    /// after its time does not go off again.
    pub notified_at: Option<i64>,
    pub created_at: i64,
    /// Last change by the user, deleting included. Going off is not a change.
    pub modified_at: i64,
    pub deleted_at: Option<i64>,
    pub phrase: Option<String>,
    pub repeat: Option<Repeat>,
}

/// One section of the settings. Times are Unix milliseconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncSetting {
    pub value: Value,
    /// Last change: the later one wins.
    pub updated_at: i64,
}

/// What changed on one device, or arrived there, since some time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Changes {
    /// [`SYNC_VERSION`] of the sender.
    pub version: u32,
    /// The sending device's id.
    pub from: String,
    pub notes: Vec<SyncNote>,
    /// By section name.
    pub settings: BTreeMap<String, SyncSetting>,
    /// When these were collected, by the sender's clock: what to ask from
    /// next time.
    pub at: i64,
}

/// What applying [`Changes`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    /// Notes added or changed here.
    pub changed: u32,
    /// Whether any settings changed here.
    pub settings_changed: bool,
}
