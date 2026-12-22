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
-- devices; the integer ids stay local. Triggers number every change to a note
-- or its reminders, so a device can ask for what is new since a number.
CREATE TABLE sync_state (
    one         INTEGER PRIMARY KEY CHECK (one = 1),
    device_id   TEXT NOT NULL,
    last_change INTEGER NOT NULL
);
INSERT INTO sync_state (one, device_id, last_change)
VALUES (1, lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' || substr(hex(randomblob(2)), 2)
        || '-' || substr('89ab', 1 + (random() & 3), 1) || substr(hex(randomblob(2)), 2)
        || '-' || hex(randomblob(6))),
        (SELECT coalesce(max(id), 0) FROM note));

-- The paired device, and the number of its last change stored here.
CREATE TABLE sync_peer (
    device_id TEXT PRIMARY KEY NOT NULL,
    received  INTEGER NOT NULL
);

ALTER TABLE note ADD COLUMN guid TEXT NOT NULL DEFAULT '';
-- Edits made to the text by each device: {"<device id>": count}.
ALTER TABLE note ADD COLUMN text_version TEXT NOT NULL DEFAULT '{}';
-- Last change to deleted or done; modified_at is for the text.
ALTER TABLE note ADD COLUMN status_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE note ADD COLUMN change_no INTEGER NOT NULL DEFAULT 0;
UPDATE note SET status_at = modified_at, change_no = id,
    guid = lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' || substr(hex(randomblob(2)), 2)
        || '-' || substr('89ab', 1 + (random() & 3), 1) || substr(hex(randomblob(2)), 2)
        || '-' || hex(randomblob(6)));
CREATE UNIQUE INDEX note_guid_idx ON note(guid);
CREATE INDEX note_change_idx ON note(change_no);

ALTER TABLE reminder ADD COLUMN guid TEXT NOT NULL DEFAULT '';
-- Last change by the user; going off does not count.
ALTER TABLE reminder ADD COLUMN modified_at INTEGER NOT NULL DEFAULT 0;
UPDATE reminder SET modified_at = created_at,
    guid = lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' || substr(hex(randomblob(2)), 2)
        || '-' || substr('89ab', 1 + (random() & 3), 1) || substr(hex(randomblob(2)), 2)
        || '-' || hex(randomblob(6)));
CREATE UNIQUE INDEX reminder_guid_idx ON reminder(guid);

-- What was removed for good, so the other device removes it too.
CREATE TABLE deleted_reminder (
    guid       TEXT PRIMARY KEY NOT NULL,
    note_id    INTEGER NOT NULL REFERENCES note(id) ON DELETE CASCADE,
    deleted_at INTEGER NOT NULL
);
CREATE INDEX deleted_reminder_note_idx ON deleted_reminder(note_id);
CREATE TABLE purged_note (
    guid         TEXT PRIMARY KEY NOT NULL,
    purged_at    INTEGER NOT NULL,
    text_version TEXT NOT NULL,
    change_no    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX purged_note_change_idx ON purged_note(change_no);

CREATE TRIGGER note_change_insert AFTER INSERT ON note BEGIN
    UPDATE sync_state SET last_change = last_change + 1;
    UPDATE note SET change_no = (SELECT last_change FROM sync_state) WHERE id = new.id;
END;
CREATE TRIGGER note_change_update AFTER UPDATE OF text, text_version, modified_at, status_at ON note BEGIN
    UPDATE sync_state SET last_change = last_change + 1;
    UPDATE note SET change_no = (SELECT last_change FROM sync_state) WHERE id = new.id;
END;
CREATE TRIGGER purged_note_change AFTER INSERT ON purged_note BEGIN
    UPDATE sync_state SET last_change = last_change + 1;
    UPDATE purged_note SET change_no = (SELECT last_change FROM sync_state) WHERE guid = new.guid;
END;
CREATE TRIGGER reminder_change_insert AFTER INSERT ON reminder BEGIN
    UPDATE sync_state SET last_change = last_change + 1;
    UPDATE note SET change_no = (SELECT last_change FROM sync_state) WHERE id = new.note_id;
END;
CREATE TRIGGER reminder_change_update AFTER UPDATE OF modified_at ON reminder BEGIN
    UPDATE sync_state SET last_change = last_change + 1;
    UPDATE note SET change_no = (SELECT last_change FROM sync_state) WHERE id = new.note_id;
END;
CREATE TRIGGER deleted_reminder_change_insert AFTER INSERT ON deleted_reminder BEGIN
    UPDATE sync_state SET last_change = last_change + 1;
    UPDATE note SET change_no = (SELECT last_change FROM sync_state) WHERE id = new.note_id;
END;
CREATE TRIGGER deleted_reminder_change_update AFTER UPDATE OF deleted_at ON deleted_reminder BEGIN
    UPDATE sync_state SET last_change = last_change + 1;
    UPDATE note SET change_no = (SELECT last_change FROM sync_state) WHERE id = new.note_id;
END;
"#,
];

/// A reminder that has not fired, or that repeats.
const PENDING: &str = "(r.notified_at IS NULL OR r.repeat IS NOT NULL)";

const NOTE_COLUMNS: &str =
    "n.id, n.text, n.created_at, n.modified_at, n.notified_at, n.deleted, n.done";
/// `NOTE_COLUMNS` unqualified, for RETURNING.
const NOTE_FIELDS: &str = "id, text, created_at, modified_at, notified_at, deleted, done";
const NOTE_COLUMN_COUNT: i32 = 7;
const REMINDER_COLUMNS: &str =
    "r.id, r.note_id, r.remind_at, r.notified_at, r.created_at, r.phrase, r.repeat";
const REMINDER_FIELDS: &str = "id, note_id, remind_at, notified_at, created_at, phrase, repeat";
const REMINDER_COLUMN_COUNT: i32 = 7;
/// The JSON path in `text_version` of this device's edits.
const MY_EDITS: &str = r#"(SELECT '$."' || device_id || '"' FROM sync_state)"#;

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
    /// Remove the notes matching `condition` for good, leaving a record of
    /// each for sync.
    async fn purge(
        &self,
        condition: &str,
        params: impl libsql::params::IntoParams + Clone,
    ) -> Result<u64> {
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        tx.execute(
            &format!(
                "INSERT INTO purged_note (guid, purged_at, text_version)
                 SELECT guid, max({}, status_at), text_version FROM note WHERE {condition}",
                now_ms()
            ),
            params.clone(),
        )
        .await?;
        let purged = tx
            .execute(&format!("DELETE FROM note WHERE {condition}"), params)
            .await?;
        tx.commit().await?;
        Ok(purged)
    }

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
                "INSERT INTO note (text, created_at, modified_at, status_at, guid)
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
                    "INSERT INTO note (text, created_at, modified_at, status_at, guid)
                     VALUES (?1, ?2, ?2, ?2, ?3)
                     RETURNING {NOTE_FIELDS}"
                ),
                params![text, created_at, new_guid()],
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
        // Always later than the last edit, even if that came from a device
        // whose clock is ahead.
        self.note_query(
            &format!(
                "UPDATE note SET text = ?2, modified_at = max(?3, modified_at + 1),
                     text_version = json_set(text_version, {MY_EDITS},
                         coalesce(json_extract(text_version, {MY_EDITS}), 0) + 1)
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
                "UPDATE note SET deleted = 1, status_at = max(?2, status_at + 1)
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
                "UPDATE note SET deleted = 0, status_at = max(?2, status_at + 1)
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
                "UPDATE note SET done = ?2, status_at = max(?3, status_at + 1)
                 WHERE id = ?1 RETURNING {NOTE_FIELDS}"
            ),
            [id, done as i64, now_ms()],
        )
        .await?
        .ok_or_else(|| note_not_found(id))
    }

    async fn purge_note(&self, id: NoteId) -> Result<bool> {
        Ok(self.purge("id = ?1", [id]).await? > 0)
    }

    async fn purge_deleted(&self) -> Result<u64> {
        self.purge("deleted = 1", ()).await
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
                     ORDER BY n.modified_at DESC, n.id DESC LIMIT {limit} OFFSET {}",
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
                     ORDER BY score ASC, n.modified_at DESC, n.id DESC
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
                         SELECT {NOTE_COLUMNS} FROM note n WHERE n.deleted = 0
                         ORDER BY n.modified_at DESC, n.id DESC LIMIT ?1
                     ) ORDER BY random() LIMIT ?2"
                ),
                [window as i64, count as i64],
            )
            .await?;
        let mut notes = Vec::new();
        while let Some(row) = rows.next().await? {
            notes.push(note_from_row(&row, 0)?);
        }
        notes.sort_by_key(|n| std::cmp::Reverse((n.modified_at, n.id)));
        Ok(notes)
    }

    async fn nudge_candidate(&self, quiet_since: i64) -> Result<Option<Note>> {
        self.note_query(
            &format!(
                "SELECT {NOTE_COLUMNS} FROM note n
                 WHERE n.deleted = 0 AND n.done = 0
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
            &format!("SELECT {REMINDER_COLUMNS} FROM reminder r WHERE r.id = ?1"),
            [id],
        )
        .await
    }

    async fn reminders_for(&self, note_id: NoteId) -> Result<Vec<Reminder>> {
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query(
                &format!(
                    "SELECT {REMINDER_COLUMNS} FROM reminder r WHERE r.note_id = ?1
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
                 WHERE id = ?1
                 RETURNING {REMINDER_FIELDS}"
            ),
            params![id, remind_at, repeat.map(Repeat::as_str), now_ms()],
        )
        .await?
        .ok_or_else(|| reminder_not_found(id))
    }

    async fn delete_reminder(&self, id: ReminderId) -> Result<bool> {
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        tx.execute(
            "INSERT INTO deleted_reminder (guid, note_id, deleted_at)
             SELECT guid, note_id, max(?2, modified_at) FROM reminder WHERE id = ?1",
            [id, now_ms()],
        )
        .await?;
        let deleted = tx
            .execute("DELETE FROM reminder WHERE id = ?1", [id])
            .await?;
        tx.commit().await?;
        Ok(deleted > 0)
    }

    async fn due_reminders(&self, now: i64) -> Result<Vec<DueReminder>> {
        let conn = self.conn.lock().await;
        let mut rows = conn
            .query(
                &format!(
                    "SELECT {REMINDER_COLUMNS}, {NOTE_COLUMNS}
                     FROM reminder r JOIN note n ON n.id = r.note_id
                     WHERE {PENDING} AND r.remind_at <= ?1
                       AND n.deleted = 0 AND n.done = 0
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
                     WHERE {PENDING} AND n.deleted = 0 AND n.done = 0"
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
            .query("SELECT remind_at, repeat FROM reminder WHERE id = ?1", [id])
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
        let mut merged = serde_json::to_value(load_settings(&tx).await?)?;
        json_patch::merge(&mut merged, &patch);
        let mut settings: Settings = serde_json::from_value(merged)
            .map_err(|e| Error::InvalidArgument(format!("invalid settings: {e}")))?;
        settings.validate()?;

        let Value::Object(sections) = serde_json::to_value(&settings)? else {
            unreachable!("Settings serializes as an object");
        };
        let now = now_ms();
        for (key, value) in sections {
            tx.execute(
                "INSERT INTO setting (key, value, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value,
                                                updated_at = excluded.updated_at",
                params![key, serde_json::to_string(&value)?, now],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(settings)
    }

    async fn reset_settings(&self) -> Result<Settings> {
        let conn = self.conn.lock().await;
        conn.execute("DELETE FROM setting", ()).await?;
        Ok(Settings::default())
    }

    // ----- sync ----------------------------------------------------------

    async fn device_id(&self) -> Result<String> {
        let conn = self.conn.lock().await;
        sync::device_id(&conn).await
    }

    async fn sync_cursor(&self, device: &str) -> Result<i64> {
        let conn = self.conn.lock().await;
        sync::cursor(&conn, device).await
    }

    async fn forget_device(&self, device: &str) -> Result<()> {
        let conn = self.conn.lock().await;
        sync::forget(&conn, device).await
    }

    async fn changes_since(&self, since: i64, limit: u32) -> Result<Changes> {
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .await?;
        let changes = sync::changes_since(&tx, since, limit).await?;
        tx.commit().await?;
        Ok(changes)
    }

    async fn apply_changes(&self, changes: &Changes) -> Result<SyncReport> {
        let conn = self.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let report = sync::apply(&tx, changes).await?;
        tx.commit().await?;
        Ok(report)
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
    };
    if let Err(e) = settings.validate() {
        tracing::warn!("stored settings are invalid ({e}); using the defaults");
        settings = Settings::default();
    }
    Ok(settings)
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
        DeletedFilter::Exclude => format!("{keyword} n.deleted = 0"),
        DeletedFilter::Only => format!("{keyword} n.deleted = 1"),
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
        notified_at: row.get(at + 4)?,
        deleted: row.get::<i64>(at + 5)? != 0,
        done: row.get::<i64>(at + 6)? != 0,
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
