//! [`DBManager`] on a local libSQL (SQLite) database.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use libsql::{params, Connection, Database, Row, TransactionBehavior};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use tokio::sync::Mutex;
use uuid::Uuid;

use app_surface::sync::{Changes, SyncReport};

use super::{
    sync, DBManager, DeletedFilter, DueReminder, Note, NoteHit, NoteId, NoteQuery, Page, Reminder,
    ReminderId, Repeat, MAX_PAGE_SIZE,
};
use crate::{Error, Result, Settings};

/// Schema versions, in order. `PRAGMA user_version` records how many have
/// been applied; append new ones, never edit old ones.
const MIGRATIONS: &[&str] = &[
    r#"
-- AUTOINCREMENT so a purged note's id is never reused: a notification that
-- is still on screen must not open a different note.
CREATE TABLE note (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    text        TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    modified_at INTEGER NOT NULL,
    notified_at INTEGER,
    deleted     INTEGER NOT NULL DEFAULT 0 CHECK (deleted IN (0, 1))
);
CREATE INDEX note_modified_idx ON note(deleted, modified_at DESC, id DESC);
CREATE INDEX note_notified_idx ON note(deleted, notified_at);

-- Full-text index over the note text. External content: the text lives only
-- in `note`, and these triggers keep the index in step with it.
CREATE VIRTUAL TABLE note_fts USING fts5(
    text,
    content = 'note',
    content_rowid = 'id',
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER note_fts_insert AFTER INSERT ON note BEGIN
    INSERT INTO note_fts(rowid, text) VALUES (new.id, new.text);
END;
CREATE TRIGGER note_fts_update AFTER UPDATE OF text ON note BEGIN
    INSERT INTO note_fts(note_fts, rowid, text) VALUES ('delete', old.id, old.text);
    INSERT INTO note_fts(rowid, text) VALUES (new.id, new.text);
END;
CREATE TRIGGER note_fts_delete AFTER DELETE ON note BEGIN
    INSERT INTO note_fts(note_fts, rowid, text) VALUES ('delete', old.id, old.text);
END;

CREATE TABLE reminder (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    note_id     INTEGER NOT NULL REFERENCES note(id) ON DELETE CASCADE,
    remind_at   INTEGER NOT NULL,
    notified_at INTEGER,
    created_at  INTEGER NOT NULL
);
CREATE INDEX reminder_note_idx ON reminder(note_id, remind_at);
CREATE INDEX reminder_pending_idx ON reminder(remind_at) WHERE notified_at IS NULL;

-- One row per settings section (`appearance`, `llm`, ...).
CREATE TABLE setting (
    key        TEXT PRIMARY KEY NOT NULL,
    value      TEXT NOT NULL CHECK (json_valid(value)),
    updated_at INTEGER NOT NULL
);
"#,
    r#"
-- A done note still shows, but no longer sends reminders or nudges.
ALTER TABLE note ADD COLUMN done INTEGER NOT NULL DEFAULT 0 CHECK (done IN (0, 1));
"#,
    r#"
-- The words a reminder was found from in its note's text; NULL when it was
-- added by hand.
ALTER TABLE reminder ADD COLUMN phrase TEXT;
"#,
    r#"
-- NULL for a one-off reminder, else how it repeats ('weekly'). A repeating
-- reminder stays pending: firing moves remind_at on to its next time.
ALTER TABLE reminder ADD COLUMN repeat TEXT CHECK (repeat IN ('weekly'));
DROP INDEX reminder_pending_idx;
CREATE INDEX reminder_pending_idx ON reminder(remind_at)
    WHERE notified_at IS NULL OR repeat IS NOT NULL;
"#,
    r#"
-- Keys of notes imported from elsewhere (the watch), so a note delivered
-- twice is stored once. No foreign key: the key outlives a purged note.
CREATE TABLE note_import (
    key         TEXT PRIMARY KEY NOT NULL,
    note_id     INTEGER NOT NULL,
    imported_at INTEGER NOT NULL
);
"#,
    r#"
-- Sync with a paired device. Notes and reminders get a guid, the same on both
-- devices; the integer ids stay local. Every change is dated, so a device can
-- ask for what is new since the last sync.
CREATE TABLE sync_device (
    device_id TEXT NOT NULL
);
INSERT INTO sync_device (device_id)
VALUES (lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' || substr(hex(randomblob(2)), 2)
        || '-' || substr('89ab', 1 + (random() & 3), 1) || substr(hex(randomblob(2)), 2)
        || '-' || hex(randomblob(6))));

-- The paired device, and when (by its clock) its changes were last stored
-- here.
CREATE TABLE sync_peer (
    device_id TEXT PRIMARY KEY NOT NULL,
    synced_at INTEGER NOT NULL
);

ALTER TABLE note ADD COLUMN guid TEXT NOT NULL DEFAULT '';
-- modified_at now dates any change by the user, for sync; note_changed_at
-- dates the text, for sorting. deleted_at replaces the deleted flag.
ALTER TABLE note ADD COLUMN note_changed_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE note ADD COLUMN deleted_at INTEGER;
UPDATE note SET note_changed_at = modified_at,
    deleted_at = iif(deleted, modified_at, NULL),
    guid = lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' || substr(hex(randomblob(2)), 2)
        || '-' || substr('89ab', 1 + (random() & 3), 1) || substr(hex(randomblob(2)), 2)
        || '-' || hex(randomblob(6)));
CREATE UNIQUE INDEX note_guid_idx ON note(guid);
DROP INDEX IF EXISTS note_modified_idx;
DROP INDEX IF EXISTS note_notified_idx;
ALTER TABLE note DROP COLUMN deleted;
CREATE INDEX note_changed_idx ON note(note_changed_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE INDEX note_notified_idx ON note(notified_at) WHERE deleted_at IS NULL;

ALTER TABLE reminder ADD COLUMN guid TEXT NOT NULL DEFAULT '';
-- Last change by the user, deleting included; going off does not count.
ALTER TABLE reminder ADD COLUMN modified_at INTEGER NOT NULL DEFAULT 0;
UPDATE reminder SET modified_at = created_at,
    guid = lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' || substr(hex(randomblob(2)), 2)
        || '-' || substr('89ab', 1 + (random() & 3), 1) || substr(hex(randomblob(2)), 2)
        || '-' || hex(randomblob(6)));
CREATE UNIQUE INDEX reminder_guid_idx ON reminder(guid);
-- Deleted reminders stay, so that the deletion can be synced.
ALTER TABLE reminder ADD COLUMN deleted_at INTEGER;

-- The Suggest prompt gets its own section: it is synced, the rest of llm not.
INSERT INTO setting (key, value, updated_at)
SELECT 'suggest', json_object('prompt', json_extract(value, '$.suggest_prompt')), updated_at
FROM setting WHERE key = 'llm' AND json_extract(value, '$.suggest_prompt') IS NOT NULL;
UPDATE setting SET value = json_remove(value, '$.suggest_prompt') WHERE key = 'llm';
-- Until now, saving one setting stored and dated them all. Forget those left at
-- their defaults, so that they do not replace ones chosen on the other device.
DELETE FROM setting WHERE
    (key = 'appearance' AND json_extract(value, '$.theme') = 'system')
    OR (key = 'nudge' AND json_extract(value, '$.enabled') = 1
        AND json_extract(value, '$.times') = '["10:00"]'
        AND json_extract(value, '$.quiet_hours') = 72)
    OR (key = 'reminders' AND json_extract(value, '$.from_text') = 1
        AND json_extract(value, '$.default_time') = '09:00')
    OR (key = 'suggest' AND json_extract(value, '$.prompt') = 'You help the user keep notes. Given some of their recent notes, write one new short note they would find useful: a follow-up, a next step, or a connection between notes. Reply with the note text only.');
"#,
    r#"
-- With more than two devices, a change can arrive here long after it was made.
-- When it did, by this device's clock, so that it is passed on to the others.
ALTER TABLE note ADD COLUMN received_at INTEGER;
ALTER TABLE setting ADD COLUMN received_at INTEGER;
-- What arrived until now has no such date, so send everything once more.
DELETE FROM sync_peer;
"#,
];

/// A reminder that has not fired, or that repeats.
const PENDING: &str = "(r.deleted_at IS NULL AND (r.notified_at IS NULL OR r.repeat IS NOT NULL))";

const NOTE_COLUMNS: &str =
    "n.id, n.text, n.created_at, n.modified_at, n.note_changed_at, n.notified_at, n.deleted_at, n.done";
/// `NOTE_COLUMNS` unqualified, for RETURNING.
const NOTE_FIELDS: &str =
    "id, text, created_at, modified_at, note_changed_at, notified_at, deleted_at, done";
const NOTE_COLUMN_COUNT: i32 = 8;
const REMINDER_COLUMNS: &str =
    "r.id, r.note_id, r.remind_at, r.notified_at, r.created_at, r.phrase, r.repeat";
const REMINDER_FIELDS: &str = "id, note_id, remind_at, notified_at, created_at, phrase, repeat";
const REMINDER_COLUMN_COUNT: i32 = 7;

/// Local libSQL-backed [`DBManager`].
///
/// Statements run on one connection behind an async mutex, so every method is
/// atomic with respect to the others. Methods that take more than one
/// statement also run inside an immediate transaction, which keeps them
/// atomic against other processes using the same file.
pub struct LocalDBManager {
    conn: Mutex<Connection>,
    // Keeps the database open for the connection's lifetime.
    _db: Database,
}

impl LocalDBManager {
    /// Open (or create) a database file and bring its tables up to date.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        let db = libsql::Builder::new_local(path.as_ref()).build().await?;
        Self::init(db, true).await
    }

    /// A private, throwaway in-memory database. Handy for tests.
    pub async fn open_in_memory() -> Result<Self> {
        let db = libsql::Builder::new_local(":memory:").build().await?;
        Self::init(db, false).await
    }

    async fn init(db: Database, wal: bool) -> Result<Self> {
        let conn = db.connect()?;
        // PRAGMAs that report a value return a row, so go through query().
        if wal {
            conn.query("PRAGMA journal_mode = WAL", ()).await?;
        }
        conn.query("PRAGMA busy_timeout = 5000", ()).await?;
        conn.execute("PRAGMA foreign_keys = ON", ()).await?;
        migrate(&conn).await?;
        Ok(Self {
            conn: Mutex::new(conn),
            _db: db,
        })
    }

    /// Run a statement that returns at most one note.
    async fn note_query(
        &self,
        sql: &str,
        params: impl libsql::params::IntoParams,
    ) -> Result<Option<Note>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query(sql, params).await?;
        match rows.next().await? {
            Some(row) => Ok(Some(note_from_row(&row, 0)?)),
            None => Ok(None),
        }
    }

    /// Run a statement that returns at most one reminder.
    async fn reminder_query(
        &self,
        sql: &str,
        params: impl libsql::params::IntoParams,
    ) -> Result<Option<Reminder>> {
        let conn = self.conn.lock().await;
        let mut rows = conn.query(sql, params).await?;
        match rows.next().await? {
            Some(row) => Ok(Some(reminder_from_row(&row, 0)?)),
            None => Ok(None),
        }
    }
}

impl LocalDBManager {
    async fn insert_reminder(
        &self,
        note_id: NoteId,
        remind_at: i64,
        phrase: Option<&str>,
        repeat: Option<Repeat>,
    ) -> Result<Reminder> {
        let result = self
            .reminder_query(
                &format!(
                    "INSERT INTO reminder (note_id, remind_at, created_at, modified_at, phrase, repeat,
                                           guid)
                     VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6)
                     RETURNING {REMINDER_FIELDS}"
                ),
                params![
                    note_id,
                    remind_at,
                    now_ms(),
                    phrase,
                    repeat.map(Repeat::as_str),
                    new_guid()
                ],
            )
            .await;
        match result {
            Ok(Some(reminder)) => Ok(reminder),
            Ok(None) => Err(Error::Db("insert returned no row".into())),
            Err(Error::Db(msg)) if msg.contains("FOREIGN KEY") => Err(note_not_found(note_id)),
            Err(e) => Err(e),
        }
    }
}

async fn migrate(conn: &Connection) -> Result<()> {
    let mut rows = conn.query("PRAGMA user_version", ()).await?;
    let version = match rows.next().await? {
        Some(row) => row.get::<i64>(0)? as usize,
        None => 0,
    };
    drop(rows);
    if version > MIGRATIONS.len() {
        return Err(Error::Db(format!(
            "the database is at version {version}, newer than this app ({})",
            MIGRATIONS.len()
        )));
    }
    for (i, migration) in MIGRATIONS.iter().enumerate().skip(version) {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        tx.execute_batch(migration).await?;
        // PRAGMA takes no bound parameters.
        tx.execute(&format!("PRAGMA user_version = {}", i + 1), ())
            .await?;
        tx.commit().await?;
    }
    Ok(())
}

#[async_trait]
impl DBManager for LocalDBManager {
    // ----- notes ---------------------------------------------------------

    async fn create_note(&self, text: &str) -> Result<Note> {
        check_text(text)?;
        let now = now_ms();
        self.note_query(
            &format!(
                "INSERT INTO note (text, created_at, modified_at, note_changed_at, guid)
                 VALUES (?1, ?2, ?2, ?2, ?3)
                 RETURNING {NOTE_FIELDS}"
            ),
            params![text, now, new_guid()],
        )
        .await?
        .ok_or_else(|| Error::Db("insert returned no row".into()))
    }

    async fn import_note(&self, key: &str, text: &str, created_at: i64) -> Result<Option<Note>> {
        check_text(text)?;
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let mut rows = tx
            .query("SELECT 1 FROM note_import WHERE key = ?1", [key])
            .await?;
        if rows.next().await?.is_some() {
            return Ok(None);
        }
        drop(rows);
        let mut rows = tx
            .query(
                &format!(
                    "INSERT INTO note (text, created_at, modified_at, note_changed_at, guid)
                     VALUES (?1, ?2, ?3, ?2, ?4)
                     RETURNING {NOTE_FIELDS}"
                ),
                // Modified now, for sync: it may have been written before
                // the last one.
                params![text, created_at, now_ms(), new_guid()],
            )
            .await?;
        let note = match rows.next().await? {
            Some(row) => note_from_row(&row, 0)?,
            None => return Err(Error::Db("insert returned no row".into())),
        };
        drop(rows);
        tx.execute(
            "INSERT INTO note_import (key, note_id, imported_at) VALUES (?1, ?2, ?3)",
            params![key, note.id, now_ms()],
        )
        .await?;
        tx.commit().await?;
        Ok(Some(note))
    }

    async fn get_note(&self, id: NoteId) -> Result<Option<Note>> {
        self.note_query(
            &format!("SELECT {NOTE_COLUMNS} FROM note n WHERE n.id = ?1"),
            [id],
        )
        .await
    }

    async fn update_note(&self, id: NoteId, text: &str) -> Result<Note> {
        check_text(text)?;
        // Always later than the last change, even if that came from a device
        // whose clock is ahead.
        self.note_query(
            &format!(
                "UPDATE note SET text = ?2, modified_at = max(?3, modified_at + 1),
                     note_changed_at = max(?3, modified_at + 1)
                 WHERE id = ?1 RETURNING {NOTE_FIELDS}"
            ),
            params![id, text, now_ms()],
        )
        .await?
        .ok_or_else(|| note_not_found(id))
    }

    async fn delete_note(&self, id: NoteId) -> Result<Note> {
        self.note_query(
            &format!(
                "UPDATE note SET deleted_at = max(?2, modified_at + 1),
                     modified_at = max(?2, modified_at + 1)
                 WHERE id = ?1 RETURNING {NOTE_FIELDS}"
            ),
            [id, now_ms()],
        )
        .await?
        .ok_or_else(|| note_not_found(id))
    }

    async fn restore_note(&self, id: NoteId) -> Result<Note> {
        self.note_query(
            &format!(
                "UPDATE note SET deleted_at = NULL, modified_at = max(?2, modified_at + 1)
                 WHERE id = ?1 RETURNING {NOTE_FIELDS}"
            ),
            [id, now_ms()],
        )
        .await?
        .ok_or_else(|| note_not_found(id))
    }

    async fn set_note_done(&self, id: NoteId, done: bool) -> Result<Note> {
        self.note_query(
            &format!(
                "UPDATE note SET done = ?2, modified_at = max(?3, modified_at + 1)
                 WHERE id = ?1 RETURNING {NOTE_FIELDS}"
            ),
            [id, done as i64, now_ms()],
        )
        .await?
        .ok_or_else(|| note_not_found(id))
    }

    async fn purge_note(&self, id: NoteId) -> Result<bool> {
        let conn = self.conn.lock().await;
        Ok(conn.execute("DELETE FROM note WHERE id = ?1", [id]).await? > 0)
    }

    async fn purge_deleted(&self) -> Result<u64> {
        let conn = self.conn.lock().await;
        Ok(conn
            .execute("DELETE FROM note WHERE deleted_at IS NOT NULL", ())
            .await?)
    }

    async fn mark_note_notified(&self, id: NoteId, at: i64) -> Result<Note> {
        self.note_query(
            &format!("UPDATE note SET notified_at = ?2 WHERE id = ?1 RETURNING {NOTE_FIELDS}"),
            [id, at],
        )
        .await?
        .ok_or_else(|| note_not_found(id))
    }

    async fn list_notes(&self, query: &NoteQuery) -> Result<Page<Note>> {
        let limit = page_size(query.limit)?;
        let where_ = deleted_clause(query.deleted, "WHERE");
        let conn = self.conn.lock().await;
        let total = count(&conn, &format!("SELECT count(*) FROM note n {where_}"), ()).await?;
        let mut rows = conn
            .query(
                &format!(
                    "SELECT {NOTE_COLUMNS} FROM note n {where_}
                     ORDER BY n.note_changed_at DESC, n.id DESC LIMIT {limit} OFFSET {}",
                    query.offset
                ),
                (),
            )
            .await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(note_from_row(&row, 0)?);
        }
        Ok(Page {
            items,
            total,
            offset: query.offset,
            limit,
        })
    }

    async fn search_notes(&self, text: &str, query: &NoteQuery) -> Result<Page<NoteHit>> {
        let fts = fts_query(text)
            .ok_or_else(|| Error::InvalidArgument("search text has no words".into()))?;
        let limit = page_size(query.limit)?;
        let from = format!(
            "FROM note_fts JOIN note n ON n.id = note_fts.rowid
             WHERE note_fts MATCH ?1 {}",
            deleted_clause(query.deleted, "AND")
        );
        let conn = self.conn.lock().await;
        let total = count(&conn, &format!("SELECT count(*) {from}"), [fts.as_str()]).await?;
        let mut rows = conn
            .query(
                &format!(
                    "SELECT {NOTE_COLUMNS}, bm25(note_fts) AS score,
                            snippet(note_fts, 0, '[', ']', '…', 16)
                     {from}
                     ORDER BY score ASC, n.note_changed_at DESC, n.id DESC
                     LIMIT {limit} OFFSET {}",
                    query.offset
                ),
                [fts.as_str()],
            )
            .await?;
        let mut items = Vec::new();
        while let Some(row) = rows.next().await? {
            items.push(NoteHit {
                note: note_from_row(&row, 0)?,
                rank: row.get::<f64>(NOTE_COLUMN_COUNT)?,
                snippet: row.get::<String>(NOTE_COLUMN_COUNT + 1)?,
            });
        }
        Ok(Page {
            items,
            total,
            offset: query.offset,
            limit,
        })
    }

    async fn sample_notes(&self, count: u32, window: u32) -> Result<Vec<Note>> {
        if count == 0 || window == 0 {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query(
                &format!(
                    "SELECT * FROM (
                         SELECT {NOTE_COLUMNS} FROM note n WHERE n.deleted_at IS NULL
                         ORDER BY n.note_changed_at DESC, n.id DESC LIMIT ?1
                     ) ORDER BY random() LIMIT ?2"
                ),
                [window as i64, count as i64],
            )
            .await?;
        let mut notes = Vec::new();
        while let Some(row) = rows.next().await? {
            notes.push(note_from_row(&row, 0)?);
        }
        notes.sort_by_key(|n| std::cmp::Reverse((n.note_changed_at, n.id)));
        Ok(notes)
    }

    async fn nudge_candidate(&self, quiet_since: i64) -> Result<Option<Note>> {
        self.note_query(
            &format!(
                "SELECT {NOTE_COLUMNS} FROM note n
                 WHERE n.deleted_at IS NULL AND n.done = 0
                   AND (n.notified_at IS NULL OR n.notified_at < ?1)
                 ORDER BY random() LIMIT 1"
            ),
            [quiet_since],
        )
        .await
    }

    // ----- reminders -----------------------------------------------------

    async fn add_reminder(
        &self,
        note_id: NoteId,
        remind_at: i64,
        repeat: Option<Repeat>,
    ) -> Result<Reminder> {
        self.insert_reminder(note_id, remind_at, None, repeat).await
    }

    async fn add_reminder_from_text(
        &self,
        note_id: NoteId,
        remind_at: i64,
        phrase: &str,
    ) -> Result<Reminder> {
        self.insert_reminder(note_id, remind_at, Some(phrase), None)
            .await
    }

    async fn get_reminder(&self, id: ReminderId) -> Result<Option<Reminder>> {
        self.reminder_query(
            &format!(
                "SELECT {REMINDER_COLUMNS} FROM reminder r
                 WHERE r.id = ?1 AND r.deleted_at IS NULL"
            ),
            [id],
        )
        .await
    }

    async fn reminders_for(&self, note_id: NoteId) -> Result<Vec<Reminder>> {
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query(
                &format!(
                    "SELECT {REMINDER_COLUMNS} FROM reminder r
                     WHERE r.note_id = ?1 AND r.deleted_at IS NULL
                     ORDER BY r.remind_at, r.id"
                ),
                [note_id],
            )
            .await?;
        let mut reminders = Vec::new();
        while let Some(row) = rows.next().await? {
            reminders.push(reminder_from_row(&row, 0)?);
        }
        Ok(reminders)
    }

    async fn update_reminder(
        &self,
        id: ReminderId,
        remind_at: i64,
        repeat: Option<Repeat>,
    ) -> Result<Reminder> {
        self.reminder_query(
            &format!(
                "UPDATE reminder SET remind_at = ?2, notified_at = NULL, phrase = NULL, repeat = ?3,
                     modified_at = max(?4, modified_at + 1)
                 WHERE id = ?1 AND deleted_at IS NULL
                 RETURNING {REMINDER_FIELDS}"
            ),
            params![id, remind_at, repeat.map(Repeat::as_str), now_ms()],
        )
        .await?
        .ok_or_else(|| reminder_not_found(id))
    }

    async fn delete_reminder(&self, id: ReminderId) -> Result<bool> {
        let conn = self.conn.lock().await;
        Ok(conn
            .execute(
                "UPDATE reminder SET deleted_at = max(?2, modified_at + 1),
                                     modified_at = max(?2, modified_at + 1)
                 WHERE id = ?1 AND deleted_at IS NULL",
                [id, now_ms()],
            )
            .await?
            > 0)
    }

    async fn due_reminders(&self, now: i64) -> Result<Vec<DueReminder>> {
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query(
                &format!(
                    "SELECT {REMINDER_COLUMNS}, {NOTE_COLUMNS}
                     FROM reminder r JOIN note n ON n.id = r.note_id
                     WHERE {PENDING} AND r.remind_at <= ?1
                       AND n.deleted_at IS NULL AND n.done = 0
                     ORDER BY r.remind_at, r.id"
                ),
                [now],
            )
            .await?;
        let mut due = Vec::new();
        while let Some(row) = rows.next().await? {
            due.push(DueReminder {
                reminder: reminder_from_row(&row, 0)?,
                note: note_from_row(&row, REMINDER_COLUMN_COUNT)?,
            });
        }
        Ok(due)
    }

    async fn next_reminder_at(&self) -> Result<Option<i64>> {
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query(
                &format!(
                    "SELECT min(r.remind_at) FROM reminder r JOIN note n ON n.id = r.note_id
                     WHERE {PENDING} AND n.deleted_at IS NULL AND n.done = 0"
                ),
                (),
            )
            .await?;
        match rows.next().await? {
            Some(row) => Ok(row.get::<Option<i64>>(0)?),
            None => Ok(None),
        }
    }

    async fn mark_reminder_notified(&self, id: ReminderId, at: i64) -> Result<Reminder> {
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let mut rows = tx
            .query(
                "SELECT remind_at, repeat FROM reminder WHERE id = ?1 AND deleted_at IS NULL",
                [id],
            )
            .await?;
        let (remind_at, repeat) = match rows.next().await? {
            Some(row) => (row.get::<i64>(0)?, repeat_from(row.get(1)?)),
            None => return Err(reminder_not_found(id)),
        };
        drop(rows);
        let next = match repeat {
            None => remind_at,
            Some(Repeat::Weekly) => crate::repeat::next_weekly(remind_at, at),
        };
        let mut rows = tx
            .query(
                &format!(
                    "UPDATE reminder SET notified_at = ?2, remind_at = ?3 WHERE id = ?1
                     RETURNING {REMINDER_FIELDS}"
                ),
                [id, at, next],
            )
            .await?;
        let reminder = match rows.next().await? {
            Some(row) => reminder_from_row(&row, 0)?,
            None => return Err(reminder_not_found(id)),
        };
        drop(rows);
        tx.execute(
            "UPDATE note SET notified_at = ?2 WHERE id = ?1",
            [reminder.note_id, at],
        )
        .await?;
        tx.commit().await?;
        Ok(reminder)
    }

    // ----- settings ------------------------------------------------------

    async fn get_settings(&self) -> Result<Settings> {
        let conn = self.conn.lock().await;
        load_settings(&conn).await
    }

    async fn update_settings(&self, patch: Value) -> Result<Settings> {
        if !patch.is_object() {
            return Err(Error::InvalidArgument(
                "a settings patch must be a JSON object".into(),
            ));
        }
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let old = load_settings(&tx).await?;
        let mut merged = serde_json::to_value(&old)?;
        json_patch::merge(&mut merged, &patch);
        let mut settings: Settings = serde_json::from_value(merged)
            .map_err(|e| Error::InvalidArgument(format!("invalid settings: {e}")))?;
        settings.validate()?;

        save_settings(&tx, &old, &settings).await?;
        tx.commit().await?;
        Ok(settings)
    }

    async fn reset_settings(&self) -> Result<Settings> {
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let settings = Settings::default();
        save_settings(&tx, &load_settings(&tx).await?, &settings).await?;
        tx.commit().await?;
        Ok(settings)
    }

    // ----- sync ----------------------------------------------------------

    async fn device_id(&self) -> Result<String> {
        let conn = self.conn.lock().await;
        sync::device_id(&conn).await
    }

    async fn last_sync(&self, device: &str) -> Result<i64> {
        let conn = self.conn.lock().await;
        sync::last_sync(&conn, device).await
    }

    async fn changes_since(&self, since: i64) -> Result<Changes> {
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .await?;
        let changes = sync::changes_since(&tx, since, now_ms()).await?;
        tx.commit().await?;
        Ok(changes)
    }

    async fn apply_changes(&self, changes: &Changes) -> Result<SyncReport> {
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let report = sync::apply(&tx, changes, now_ms()).await?;
        tx.commit().await?;
        Ok(report)
    }

    async fn forget_last_sync(&self, device: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        conn.execute("DELETE FROM sync_peer WHERE device_id = ?1", [device])
            .await?;
        Ok(())
    }
}

/// The stored settings. A section that no longer parses (say, written by a
/// newer version) is logged and replaced by its defaults rather than failing:
/// the app must always be able to start.
async fn load_settings(conn: &Connection) -> Result<Settings> {
    let mut rows = conn.query("SELECT key, value FROM setting", ()).await?;
    let mut stored = Map::new();
    while let Some(row) = rows.next().await? {
        stored.insert(
            row.get::<String>(0)?,
            serde_json::from_str(&row.get::<String>(1)?)?,
        );
    }
    let mut settings = Settings {
        appearance: section(&mut stored, "appearance"),
        llm: section(&mut stored, "llm"),
        transcription: section(&mut stored, "transcription"),
        nudge: section(&mut stored, "nudge"),
        reminders: section(&mut stored, "reminders"),
        suggest: section(&mut stored, "suggest"),
    };
    if let Err(e) = settings.validate() {
        tracing::warn!("stored settings are invalid ({e}); using the defaults");
        settings = Settings::default();
    }
    Ok(settings)
}

/// Store the sections of `new` that differ from `old`. The others keep their
/// date, so that saving one setting does not make them win a sync.
async fn save_settings(conn: &Connection, old: &Settings, new: &Settings) -> Result<()> {
    let old = serde_json::to_value(old)?;
    let new = serde_json::to_value(new)?;
    for key in Settings::SECTIONS {
        if new[key] != old[key] {
            // After the change it replaces, even if that came from a device
            // whose clock is ahead.
            let last = sync::find_setting(conn, key).await?;
            let now = last.map_or(now_ms(), |s| now_ms().max(s.updated_at + 1));
            sync::store_setting(conn, key, &new[key], now, None).await?;
        }
    }
    Ok(())
}

fn section<T: DeserializeOwned + Default>(stored: &mut Map<String, Value>, key: &str) -> T {
    match stored.remove(key) {
        None => T::default(),
        Some(value) => serde_json::from_value(value).unwrap_or_else(|e| {
            tracing::warn!("stored `{key}` settings are invalid ({e}); using the defaults");
            T::default()
        }),
    }
}

fn check_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(Error::InvalidArgument("a note needs some text".into()));
    }
    Ok(())
}

fn note_not_found(id: NoteId) -> Error {
    Error::NotFound(format!("note {id}"))
}

fn reminder_not_found(id: ReminderId) -> Error {
    Error::NotFound(format!("reminder {id}"))
}

/// The SQL condition for a [`DeletedFilter`], after `keyword` (`WHERE` or
/// `AND`), or nothing.
fn deleted_clause(filter: DeletedFilter, keyword: &str) -> String {
    match filter {
        DeletedFilter::Exclude => format!("{keyword} n.deleted_at IS NULL"),
        DeletedFilter::Only => format!("{keyword} n.deleted_at IS NOT NULL"),
        DeletedFilter::Include => String::new(),
    }
}

fn page_size(limit: u32) -> Result<u32> {
    match limit {
        0 => Err(Error::InvalidArgument("limit must be at least 1".into())),
        l if l > MAX_PAGE_SIZE => Err(Error::InvalidArgument(format!(
            "limit must be at most {MAX_PAGE_SIZE}"
        ))),
        l => Ok(l),
    }
}

/// Turn user text into an FTS5 query: every word quoted (so punctuation and
/// FTS operators are taken literally), all required, the last one as a prefix.
fn fts_query(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect();
    if words.is_empty() {
        return None;
    }
    Some(format!("{}*", words.join(" ")))
}

async fn count(
    conn: &Connection,
    sql: &str,
    params: impl libsql::params::IntoParams,
) -> Result<u64> {
    let mut rows = conn.query(sql, params).await?;
    let row = rows.next().await?.expect("count(*) returns a row");
    Ok(row.get::<i64>(0)? as u64)
}

/// A note from `row`'s columns starting at `at` (laid out as `NOTE_COLUMNS`).
fn note_from_row(row: &Row, at: i32) -> Result<Note> {
    Ok(Note {
        id: row.get(at)?,
        text: row.get(at + 1)?,
        created_at: row.get(at + 2)?,
        modified_at: row.get(at + 3)?,
        note_changed_at: row.get(at + 4)?,
        notified_at: row.get(at + 5)?,
        deleted_at: row.get(at + 6)?,
        done: row.get::<i64>(at + 7)? != 0,
    })
}

/// A reminder from `row`'s columns starting at `at` (laid out as
/// `REMINDER_COLUMNS`).
fn reminder_from_row(row: &Row, at: i32) -> Result<Reminder> {
    Ok(Reminder {
        id: row.get(at)?,
        note_id: row.get(at + 1)?,
        remind_at: row.get(at + 2)?,
        notified_at: row.get(at + 3)?,
        created_at: row.get(at + 4)?,
        phrase: row.get(at + 5)?,
        repeat: repeat_from(row.get(at + 6)?),
    })
}

fn repeat_from(stored: Option<String>) -> Option<Repeat> {
    stored.as_deref().and_then(Repeat::parse)
}

fn new_guid() -> String {
    Uuid::new_v4().to_string()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}
