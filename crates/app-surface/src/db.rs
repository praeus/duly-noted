//! Notes, their reminders, and the app's settings.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::sync::{Changes, SyncReport};
use crate::{Result, Settings};

pub type NoteId = i64;
pub type ReminderId = i64;

/// A note: a text blob with no title.
///
/// All times are Unix time in milliseconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: NoteId,
    pub text: String,
    pub created_at: i64,
    /// Last change by the user of any kind (text, done, deleted), for sync.
    /// Notifications do not count.
    pub modified_at: i64,
    /// Last change to the text, for sorting and display.
    pub note_changed_at: i64,
    /// Last notification sent about this note (a reminder or a nudge).
    pub notified_at: Option<i64>,
    /// When it was soft-deleted: in the trash, hidden from listings and notifications
    /// unless asked for. [`DBManager::restore_note`] brings it back.
    pub deleted_at: Option<i64>,
    /// Done: still listed, but its reminders no longer fire and it is never
    /// used for a nudge.
    pub done: bool,
}

/// A time to notify about a note. A note can have any number.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reminder {
    pub id: ReminderId,
    pub note_id: NoteId,
    /// When to notify.
    pub remind_at: i64,
    /// When the notification last went out; `None` while a one-off reminder
    /// is pending (a repeating one stays pending after it fires).
    pub notified_at: Option<i64>,
    pub created_at: i64,
    /// The words in the note's text it was found from, such as "tomorrow at
    /// 3pm"; `None` for a reminder added by hand (or moved by hand since).
    #[serde(default)]
    pub phrase: Option<String>,
    /// `None` for a one-off reminder. A repeating one moves `remind_at` on to
    /// its next time when it fires, so `remind_at` is always the next time.
    #[serde(default)]
    pub repeat: Option<Repeat>,
}

impl Reminder {
    pub fn is_pending(&self) -> bool {
        self.notified_at.is_none() || self.repeat.is_some()
    }
}

/// How a reminder repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    /// Every week, on the weekday and at the local time of `remind_at`.
    Weekly,
}

impl Repeat {
    pub fn as_str(self) -> &'static str {
        match self {
            Repeat::Weekly => "weekly",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "weekly" => Some(Repeat::Weekly),
            _ => None,
        }
    }
}

/// A pending reminder whose time has come, with its note.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DueReminder {
    pub reminder: Reminder,
    pub note: Note,
}

/// Which notes a listing or search includes, by whether they are deleted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeletedFilter {
    /// Only notes that are not deleted.
    #[default]
    Exclude,
    /// Every note.
    Include,
    /// Only deleted notes (the trash).
    Only,
}

pub const DEFAULT_PAGE_SIZE: u32 = 50;
pub const MAX_PAGE_SIZE: u32 = 1000;

fn default_limit() -> u32 {
    DEFAULT_PAGE_SIZE
}

/// Paging and filtering for [`DBManager::list_notes`] and
/// [`DBManager::search_notes`].
///
/// Listings are newest first (by `note_changed_at`); searches are best match
/// first. Ties are broken by id, so pages are stable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteQuery {
    #[serde(default)]
    pub deleted: DeletedFilter,
    /// Page size, 1 to [`MAX_PAGE_SIZE`].
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default)]
    pub offset: u64,
}

impl Default for NoteQuery {
    fn default() -> Self {
        Self {
            deleted: DeletedFilter::Exclude,
            limit: DEFAULT_PAGE_SIZE,
            offset: 0,
        }
    }
}

impl NoteQuery {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn deleted(mut self, deleted: DeletedFilter) -> Self {
        self.deleted = deleted;
        self
    }

    pub fn page(mut self, offset: u64, limit: u32) -> Self {
        self.offset = offset;
        self.limit = limit;
        self
    }
}

/// One page of results.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// Number of matches across all pages.
    pub total: u64,
    pub offset: u64,
    pub limit: u32,
}

impl<T> Page<T> {
    pub fn has_more(&self) -> bool {
        self.offset + (self.items.len() as u64) < self.total
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteHit {
    pub note: Note,
    /// FTS5 bm25 score: lower is more relevant.
    pub rank: f64,
    /// Matching text with hits wrapped in `[` `]`.
    pub snippet: String,
}

/// Storage for notes, reminders and settings.
#[async_trait]
pub trait DBManager: Send + Sync {
    // ----- notes ---------------------------------------------------------

    /// Store a new note. Fails with `InvalidArgument` if `text` is blank.
    async fn create_note(&self, text: &str) -> Result<Note>;
    /// Store a note made elsewhere (on the watch), at most once per `key`:
    /// returns the new note, or `None` if a note with this key was already
    /// imported (even if it has since been purged). `created_at` (Unix ms)
    /// becomes its creation and modification time. Fails with
    /// `InvalidArgument` if `text` is blank.
    async fn import_note(&self, key: &str, text: &str, created_at: i64) -> Result<Option<Note>>;
    /// A note by id, deleted or not.
    async fn get_note(&self, id: NoteId) -> Result<Option<Note>>;
    /// Replace a note's text and bump `modified_at` and `note_changed_at`. Fails with `NotFound` if
    /// absent and `InvalidArgument` if `text` is blank.
    async fn update_note(&self, id: NoteId, text: &str) -> Result<Note>;
    /// Soft-delete: set `deleted_at`. Its reminders stay but do not fire.
    /// Fails with `NotFound` if absent.
    async fn delete_note(&self, id: NoteId) -> Result<Note>;
    /// Clear `deleted_at`. Fails with `NotFound` if absent.
    async fn restore_note(&self, id: NoteId) -> Result<Note>;
    /// Mark a note done or not done. Does not change
    /// `note_changed_at`, so it keeps its place in the list. Fails
    /// with `NotFound` if absent.
    async fn set_note_done(&self, id: NoteId, done: bool) -> Result<Note>;
    /// Remove a note and its reminders for good. `false` if it was absent.
    async fn purge_note(&self, id: NoteId) -> Result<bool>;
    /// Empty the trash: purge every deleted note. Returns how many.
    async fn purge_deleted(&self) -> Result<u64>;
    /// Record that a notification about the note went out at `at`.
    async fn mark_note_notified(&self, id: NoteId, at: i64) -> Result<Note>;

    /// Notes, most recently changed first.
    async fn list_notes(&self, query: &NoteQuery) -> Result<Page<Note>>;
    /// Full-text search (FTS5). Each whitespace separated word must appear;
    /// the last one matches as a prefix, for search-as-you-type.
    async fn search_notes(&self, text: &str, query: &NoteQuery) -> Result<Page<NoteHit>>;
    /// Up to `count` notes picked at random from the `window` most recently
    /// modified ones that are not deleted, newest first. For prompting the
    /// LLM with a sample of recent notes.
    async fn sample_notes(&self, count: u32, window: u32) -> Result<Vec<Note>>;
    /// A note to nudge the user with: picked at random from those not deleted,
    /// not done, and not notified about since `quiet_since` (never notified
    /// counts).
    /// `None` if every note was notified about recently.
    async fn nudge_candidate(&self, quiet_since: i64) -> Result<Option<Note>>;

    // ----- reminders -----------------------------------------------------

    /// Add a reminder to a note, first due at `remind_at`. Fails with
    /// `NotFound` if the note is absent.
    async fn add_reminder(
        &self,
        note_id: NoteId,
        remind_at: i64,
        repeat: Option<Repeat>,
    ) -> Result<Reminder>;
    /// Add a one-off reminder found in the note's text, recording the words
    /// it came from. Fails with `NotFound` if the note is absent.
    async fn add_reminder_from_text(
        &self,
        note_id: NoteId,
        remind_at: i64,
        phrase: &str,
    ) -> Result<Reminder>;
    async fn get_reminder(&self, id: ReminderId) -> Result<Option<Reminder>>;
    /// A note's reminders, earliest first.
    async fn reminders_for(&self, note_id: NoteId) -> Result<Vec<Reminder>>;
    /// Move a reminder (and set how it repeats), making it pending again and
    /// no longer tied to the note's text (`phrase` is cleared). Fails with
    /// `NotFound` if absent.
    async fn update_reminder(
        &self,
        id: ReminderId,
        remind_at: i64,
        repeat: Option<Repeat>,
    ) -> Result<Reminder>;
    async fn delete_reminder(&self, id: ReminderId) -> Result<bool>;
    /// Pending reminders due at or before `now` on notes that are neither
    /// deleted nor done, earliest first.
    async fn due_reminders(&self, now: i64) -> Result<Vec<DueReminder>>;
    /// When the next pending reminder (on a note neither deleted nor done) is due,
    /// so a scheduler knows how long to sleep. It may be in the past.
    async fn next_reminder_at(&self) -> Result<Option<i64>>;
    /// Record that the reminder's notification went out at `at`. Also marks
    /// its note as notified. A repeating reminder moves on to its next time
    /// after `at` and stays pending.
    async fn mark_reminder_notified(&self, id: ReminderId, at: i64) -> Result<Reminder>;

    // ----- settings ------------------------------------------------------

    /// The stored settings, with defaults for anything never set.
    async fn get_settings(&self) -> Result<Settings>;
    /// Apply `patch` to the settings as a JSON Merge Patch (RFC 7396) and
    /// store the result. Fails with `InvalidArgument`, changing nothing, if the
    /// result is not valid settings.
    async fn update_settings(&self, patch: Value) -> Result<Settings>;
    /// Put every setting back to its default and return them.
    async fn reset_settings(&self) -> Result<Settings>;

    // ----- sync ----------------------------------------------------------
    // Notes, reminders and some settings; see [`crate::sync`]. Purging is not synced:
    // the other devices keep the note.

    /// This database's id, by which the other devices know it.
    async fn device_id(&self) -> Result<String>;
    /// When `device`'s changes were last stored here, by its own clock, to
    /// pass to its `changes_since`; 0 if never.
    async fn last_sync(&self, device: &str) -> Result<i64>;
    /// Notes (or their reminders) and settings that were changed here, or
    /// arrived from another device, since `since` and
    /// [`SYNC_OVERLAP_MS`](crate::sync::SYNC_OVERLAP_MS) before it.
    async fn changes_since(&self, since: i64) -> Result<Changes>;
    /// Merge another device's changes into this database and remember the
    /// time of the sync, all or nothing. Reminders come with the notes, so do not
    /// look for dates in the texts. Fails with `InvalidArgument` if the other
    /// device's sync version differs.
    async fn apply_changes(&self, changes: &Changes) -> Result<SyncReport>;
    /// Ask `device` for everything at the next sync.
    async fn forget_last_sync(&self, device: &str) -> Result<()>;
}
