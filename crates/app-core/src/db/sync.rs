//! Reading and applying changes for sync. The rules for combining two
//! versions of a note are in [`crate::sync`].

use std::collections::BTreeMap;

use app_surface::sync::{
    Changes, SyncNote, SyncReminder, SyncReport, SyncSetting, SYNC_OVERLAP_MS, SYNC_VERSION,
};
use libsql::{params, Connection, Row};
use serde_json::Value;

use super::{NoteId, Repeat};
use crate::sync::{merge, replaces};
use crate::{Error, Result, Settings};

const NOTE: &str = "id, guid, text, created_at, modified_at, deleted_at, note_changed_at, done";

pub(super) async fn device_id(conn: &Connection) -> Result<String> {
    let mut rows = conn.query("SELECT device_id FROM sync_device", ()).await?;
    match rows.next().await? {
        Some(row) => Ok(row.get(0)?),
        None => Err(Error::Db("sync_device is empty".into())),
    }
}

pub(super) async fn last_sync(conn: &Connection, device: &str) -> Result<i64> {
    let mut rows = conn
        .query(
            "SELECT synced_at FROM sync_peer WHERE device_id = ?1",
            [device],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get(0)?,
        None => 0,
    })
}

/// Call in a transaction, so the parts belong together. `now` is the time.
pub(super) async fn changes_since(conn: &Connection, since: i64, now: i64) -> Result<Changes> {
    let since = since - SYNC_OVERLAP_MS;
    let mut found = Vec::new();
    let mut rows = conn
        .query(
            &format!(
                "SELECT {NOTE} FROM note n
                 WHERE modified_at >= ?1 OR received_at >= ?1
                    OR EXISTS (SELECT 1 FROM reminder r
                               WHERE r.note_id = n.id AND r.modified_at >= ?1)"
            ),
            [since],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        found.push(note_from_row(&row)?);
    }
    drop(rows);
    let mut notes = Vec::with_capacity(found.len());
    for (id, mut note) in found {
        load_reminders(conn, id, &mut note).await?;
        notes.push(note);
    }

    let mut settings = BTreeMap::new();
    for section in Settings::SYNCED {
        let received_at = setting_received_at(conn, section).await?;
        if let Some(setting) = find_setting(conn, section).await? {
            if setting.updated_at.max(received_at) >= since {
                settings.insert(section.to_owned(), setting);
            }
        }
    }

    Ok(Changes {
        version: SYNC_VERSION,
        from: device_id(conn).await?,
        notes,
        settings,
        at: now,
    })
}

/// Call in a transaction: either everything is stored, with the time of
/// the sync, or nothing is. `now` is the time.
pub(super) async fn apply(conn: &Connection, changes: &Changes, now: i64) -> Result<SyncReport> {
    if changes.version != SYNC_VERSION {
        return Err(Error::InvalidArgument(format!(
            "the other device uses sync version {}, this one {SYNC_VERSION}",
            changes.version
        )));
    }
    if changes.from == device_id(conn).await? {
        return Err(Error::InvalidArgument(
            "these changes come from this device".into(),
        ));
    }
    let mut report = SyncReport::default();
    for theirs in &changes.notes {
        let Some((id, ours)) = find_note(conn, &theirs.guid).await? else {
            insert_note(conn, theirs, now).await?;
            report.changed += 1;
            continue;
        };
        let merged = merge(&ours, theirs);
        if merged != ours {
            store_note(conn, id, &ours, &merged, now).await?;
            report.changed += 1;
        }
    }
    for (section, theirs) in &changes.settings {
        if !Settings::SYNCED.contains(&section.as_str()) {
            continue;
        }
        let ours = find_setting(conn, section).await?;
        if ours.is_none_or(|ours| replaces(theirs, &ours)) {
            store_setting(conn, section, &theirs.value, theirs.updated_at, Some(now)).await?;
            report.settings_changed = true;
        }
    }
    conn.execute(
        "INSERT INTO sync_peer (device_id, synced_at) VALUES (?1, ?2)
         ON CONFLICT(device_id) DO UPDATE SET synced_at = excluded.synced_at",
        params![changes.from.as_str(), changes.at],
    )
    .await?;
    Ok(report)
}

pub(super) async fn find_setting(conn: &Connection, section: &str) -> Result<Option<SyncSetting>> {
    let mut rows = conn
        .query(
            "SELECT value, updated_at FROM setting WHERE key = ?1",
            [section],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(SyncSetting {
            value: serde_json::from_str(&row.get::<String>(0)?)?,
            updated_at: row.get(1)?,
        })),
        None => Ok(None),
    }
}

/// When another device's version of `section` was stored here; 0 if none was.
async fn setting_received_at(conn: &Connection, section: &str) -> Result<i64> {
    let sql = "SELECT received_at FROM setting WHERE key = ?1";
    let mut rows = conn.query(sql, [section]).await?;
    Ok(match rows.next().await? {
        Some(row) => row.get::<Option<i64>>(0)?.unwrap_or(0),
        None => 0,
    })
}

/// `received_at` is for one that came from another device.
pub(super) async fn store_setting(
    conn: &Connection,
    section: &str,
    value: &Value,
    updated_at: i64,
    received_at: Option<i64>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO setting (key, value, updated_at, received_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value,
                                        updated_at = excluded.updated_at,
                                        received_at = excluded.received_at",
        params![
            section,
            serde_json::to_string(value)?,
            updated_at,
            received_at
        ],
    )
    .await?;
    Ok(())
}

async fn find_note(conn: &Connection, guid: &str) -> Result<Option<(NoteId, SyncNote)>> {
    let mut rows = conn
        .query(&format!("SELECT {NOTE} FROM note WHERE guid = ?1"), [guid])
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    let (id, mut note) = note_from_row(&row)?;
    drop(rows);
    load_reminders(conn, id, &mut note).await?;
    Ok(Some((id, note)))
}

async fn load_reminders(conn: &Connection, id: NoteId, note: &mut SyncNote) -> Result<()> {
    let mut rows = conn
        .query(
            "SELECT guid, remind_at, notified_at, created_at, modified_at, phrase, repeat,
                    deleted_at
             FROM reminder WHERE note_id = ?1",
            [id],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let reminder = SyncReminder {
            remind_at: row.get(1)?,
            notified_at: row.get(2)?,
            created_at: row.get(3)?,
            modified_at: row.get(4)?,
            phrase: row.get(5)?,
            repeat: row
                .get::<Option<String>>(6)?
                .as_deref()
                .and_then(Repeat::parse),
            deleted_at: row.get(7)?,
        };
        note.reminders.insert(row.get(0)?, reminder);
    }
    Ok(())
}

async fn insert_note(conn: &Connection, note: &SyncNote, now: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO note (guid, text, created_at, modified_at, deleted_at, note_changed_at,
                           done, received_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            note.guid.as_str(),
            note.text.as_str(),
            note.created_at,
            note.modified_at,
            note.deleted_at,
            note.note_changed_at,
            note.done as i64,
            now
        ],
    )
    .await?;
    let id = conn.last_insert_rowid();
    store_reminders(conn, id, &BTreeMap::new(), &note.reminders).await
}

/// Bring the stored note `old` to `new`.
async fn store_note(
    conn: &Connection,
    id: NoteId,
    old: &SyncNote,
    new: &SyncNote,
    now: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE note SET text = ?2, created_at = ?3, modified_at = ?4,
                         deleted_at = ?5, note_changed_at = ?6, done = ?7,
                         received_at = ?8
         WHERE id = ?1",
        params![
            id,
            new.text.as_str(),
            new.created_at,
            new.modified_at,
            new.deleted_at,
            new.note_changed_at,
            new.done as i64,
            now
        ],
    )
    .await?;
    store_reminders(conn, id, &old.reminders, &new.reminders).await
}

async fn store_reminders(
    conn: &Connection,
    id: NoteId,
    old: &BTreeMap<String, SyncReminder>,
    new: &BTreeMap<String, SyncReminder>,
) -> Result<()> {
    for (guid, r) in new {
        if old.get(guid) == Some(r) {
            continue;
        }
        // Updating in place keeps its local id, which notifications use.
        conn.execute(
            "INSERT INTO reminder (guid, note_id, remind_at, notified_at, created_at,
                                   modified_at, phrase, repeat, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(guid) DO UPDATE SET
                 remind_at = excluded.remind_at, notified_at = excluded.notified_at,
                 modified_at = excluded.modified_at, phrase = excluded.phrase,
                 repeat = excluded.repeat, deleted_at = excluded.deleted_at",
            params![
                guid.as_str(),
                id,
                r.remind_at,
                r.notified_at,
                r.created_at,
                r.modified_at,
                r.phrase.as_deref(),
                r.repeat.map(Repeat::as_str),
                r.deleted_at
            ],
        )
        .await?;
    }
    Ok(())
}

/// A note (without its reminders) laid out as `NOTE`.
fn note_from_row(row: &Row) -> Result<(NoteId, SyncNote)> {
    let note = SyncNote {
        guid: row.get(1)?,
        text: row.get(2)?,
        created_at: row.get(3)?,
        modified_at: row.get(4)?,
        deleted_at: row.get(5)?,
        note_changed_at: row.get(6)?,
        done: row.get::<i64>(7)? != 0,
        reminders: BTreeMap::new(),
    };
    Ok((row.get(0)?, note))
}
