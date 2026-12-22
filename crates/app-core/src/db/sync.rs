//! Reading and applying changes for sync. The rules for combining two
//! versions of a note are in [`crate::sync`].

use app_surface::sync::{
    Changes, PurgedNote, SyncNote, SyncReminder, SyncReport, TextVersion, SYNC_VERSION,
};
use libsql::{params, Connection, Row};

use super::{NoteId, Repeat};
use crate::sync::{merge, survives};
use crate::{Error, Result};

const NOTE: &str = "id, guid, text, text_version, created_at, modified_at, deleted, done, \
                    status_at";

pub(super) async fn device_id(conn: &Connection) -> Result<String> {
    Ok(state(conn).await?.0)
}

/// This device's id and the number of its latest change.
async fn state(conn: &Connection) -> Result<(String, i64)> {
    let mut rows = conn
        .query("SELECT device_id, last_change FROM sync_state", ())
        .await?;
    match rows.next().await? {
        Some(row) => Ok((row.get(0)?, row.get(1)?)),
        None => Err(Error::Db("sync_state is empty".into())),
    }
}

pub(super) async fn cursor(conn: &Connection, device: &str) -> Result<i64> {
    let mut rows = conn
        .query(
            "SELECT received FROM sync_peer WHERE device_id = ?1",
            [device],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get(0)?,
        None => 0,
    })
}

pub(super) async fn forget(conn: &Connection, device: &str) -> Result<()> {
    conn.execute("DELETE FROM sync_peer WHERE device_id = ?1", [device])
        .await?;
    Ok(())
}

/// Call in a transaction, so the parts belong together.
pub(super) async fn changes_since(conn: &Connection, since: i64, limit: u32) -> Result<Changes> {
    if limit == 0 {
        return Err(Error::InvalidArgument("limit must be at least 1".into()));
    }
    let (from, last_change) = state(conn).await?;
    // A number this device has not reached: it was restored from a backup.
    let since = if since > last_change { 0 } else { since };

    // The numbers to send, one past the limit to see whether there are more.
    let mut numbers: Vec<i64> = Vec::new();
    let mut rows = conn
        .query(
            "SELECT change_no FROM note WHERE change_no > ?1
             UNION ALL SELECT change_no FROM purged_note WHERE change_no > ?1
             ORDER BY change_no LIMIT ?2",
            [since, i64::from(limit) + 1],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        numbers.push(row.get(0)?);
    }
    drop(rows);
    let more = numbers.len() > limit as usize;
    let up_to = if more {
        numbers[limit as usize - 1]
    } else {
        last_change
    };

    let mut found = Vec::new();
    let mut rows = conn
        .query(
            &format!(
                "SELECT {NOTE} FROM note WHERE change_no > ?1 AND change_no <= ?2
                 ORDER BY change_no"
            ),
            [since, up_to],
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

    let mut purged = Vec::new();
    let mut rows = conn
        .query(
            "SELECT guid, purged_at, text_version FROM purged_note
             WHERE change_no > ?1 AND change_no <= ?2 ORDER BY change_no",
            [since, up_to],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        purged.push(purged_from_row(&row)?);
    }
    Ok(Changes {
        version: SYNC_VERSION,
        from,
        notes,
        purged,
        up_to,
        more,
    })
}

/// Call in a transaction: either everything is stored, with the number to go
/// on from, or nothing is.
pub(super) async fn apply(conn: &Connection, changes: &Changes) -> Result<SyncReport> {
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
            if let Some(purged) = find_purged(conn, &theirs.guid).await? {
                if !survives(theirs, &purged) {
                    continue;
                }
                conn.execute(
                    "DELETE FROM purged_note WHERE guid = ?1",
                    [theirs.guid.as_str()],
                )
                .await?;
            }
            insert_note(conn, theirs).await?;
            report.changed += 1;
            continue;
        };
        let (merged, copy) = merge(&ours, theirs);
        if merged != ours {
            store_note(conn, id, &ours, &merged).await?;
            report.changed += 1;
        }
        if let Some(copy) = copy {
            // The other device may have made (or even removed) it already.
            if find_note(conn, &copy.guid).await?.is_none()
                && find_purged(conn, &copy.guid).await?.is_none()
            {
                insert_note(conn, &copy).await?;
                report.copies += 1;
            }
        }
    }
    for purged in &changes.purged {
        if let Some((id, ours)) = find_note(conn, &purged.guid).await? {
            if survives(&ours, purged) {
                continue;
            }
            conn.execute("DELETE FROM note WHERE id = ?1", [id]).await?;
            report.changed += 1;
        }
        conn.execute(
            "INSERT INTO purged_note (guid, purged_at, text_version) VALUES (?1, ?2, ?3)
             ON CONFLICT(guid) DO NOTHING",
            params![
                purged.guid.as_str(),
                purged.purged_at,
                serde_json::to_string(&purged.text_version)?
            ],
        )
        .await?;
    }
    conn.execute(
        "INSERT INTO sync_peer (device_id, received) VALUES (?1, ?2)
         ON CONFLICT(device_id) DO UPDATE SET received = excluded.received",
        params![changes.from.as_str(), changes.up_to],
    )
    .await?;
    Ok(report)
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

async fn find_purged(conn: &Connection, guid: &str) -> Result<Option<PurgedNote>> {
    let mut rows = conn
        .query(
            "SELECT guid, purged_at, text_version FROM purged_note WHERE guid = ?1",
            [guid],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(purged_from_row(&row)?)),
        None => Ok(None),
    }
}

async fn load_reminders(conn: &Connection, id: NoteId, note: &mut SyncNote) -> Result<()> {
    let mut rows = conn
        .query(
            "SELECT guid, remind_at, notified_at, created_at, modified_at, phrase, repeat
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
        };
        note.reminders.insert(row.get(0)?, reminder);
    }
    let mut rows = conn
        .query(
            "SELECT guid, deleted_at FROM deleted_reminder WHERE note_id = ?1",
            [id],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        note.deleted_reminders.insert(row.get(0)?, row.get(1)?);
    }
    Ok(())
}

async fn insert_note(conn: &Connection, note: &SyncNote) -> Result<()> {
    conn.execute(
        "INSERT INTO note (guid, text, text_version, created_at, modified_at, deleted, done,
                           status_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            note.guid.as_str(),
            note.text.as_str(),
            serde_json::to_string(&note.text_version)?,
            note.created_at,
            note.modified_at,
            note.deleted as i64,
            note.done as i64,
            note.status_at
        ],
    )
    .await?;
    let id = conn.last_insert_rowid();
    let empty = SyncNote {
        reminders: Default::default(),
        deleted_reminders: Default::default(),
        ..note.clone()
    };
    store_reminders(conn, id, &empty, note).await
}

/// Bring the stored note `old` to `new`.
async fn store_note(conn: &Connection, id: NoteId, old: &SyncNote, new: &SyncNote) -> Result<()> {
    conn.execute(
        "UPDATE note SET text = ?2, text_version = ?3, created_at = ?4, modified_at = ?5,
                         deleted = ?6, done = ?7, status_at = ?8
         WHERE id = ?1",
        params![
            id,
            new.text.as_str(),
            serde_json::to_string(&new.text_version)?,
            new.created_at,
            new.modified_at,
            new.deleted as i64,
            new.done as i64,
            new.status_at
        ],
    )
    .await?;
    store_reminders(conn, id, old, new).await
}

async fn store_reminders(
    conn: &Connection,
    id: NoteId,
    old: &SyncNote,
    new: &SyncNote,
) -> Result<()> {
    for guid in old.reminders.keys() {
        if !new.reminders.contains_key(guid) {
            conn.execute("DELETE FROM reminder WHERE guid = ?1", [guid.as_str()])
                .await?;
        }
    }
    for guid in old.deleted_reminders.keys() {
        if !new.deleted_reminders.contains_key(guid) {
            conn.execute(
                "DELETE FROM deleted_reminder WHERE guid = ?1",
                [guid.as_str()],
            )
            .await?;
        }
    }
    for (guid, r) in &new.reminders {
        if old.reminders.get(guid) == Some(r) {
            continue;
        }
        // Updating in place keeps its local id, which notifications use.
        conn.execute(
            "INSERT INTO reminder (guid, note_id, remind_at, notified_at, created_at,
                                   modified_at, phrase, repeat)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(guid) DO UPDATE SET
                 remind_at = excluded.remind_at, notified_at = excluded.notified_at,
                 modified_at = excluded.modified_at, phrase = excluded.phrase,
                 repeat = excluded.repeat",
            params![
                guid.as_str(),
                id,
                r.remind_at,
                r.notified_at,
                r.created_at,
                r.modified_at,
                r.phrase.as_deref(),
                r.repeat.map(Repeat::as_str)
            ],
        )
        .await?;
    }
    for (guid, at) in &new.deleted_reminders {
        if old.deleted_reminders.get(guid) != Some(at) {
            conn.execute(
                "INSERT INTO deleted_reminder (guid, note_id, deleted_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(guid) DO UPDATE SET deleted_at = excluded.deleted_at",
                params![guid.as_str(), id, *at],
            )
            .await?;
        }
    }
    Ok(())
}

/// A note (without its reminders) laid out as `NOTE`.
fn note_from_row(row: &Row) -> Result<(NoteId, SyncNote)> {
    let note = SyncNote {
        guid: row.get(1)?,
        text: row.get(2)?,
        text_version: version_from(row.get(3)?)?,
        created_at: row.get(4)?,
        modified_at: row.get(5)?,
        deleted: row.get::<i64>(6)? != 0,
        done: row.get::<i64>(7)? != 0,
        status_at: row.get(8)?,
        reminders: Default::default(),
        deleted_reminders: Default::default(),
    };
    Ok((row.get(0)?, note))
}

fn purged_from_row(row: &Row) -> Result<PurgedNote> {
    Ok(PurgedNote {
        guid: row.get(0)?,
        purged_at: row.get(1)?,
        text_version: version_from(row.get(2)?)?,
    })
}

fn version_from(json: String) -> Result<TextVersion> {
    Ok(serde_json::from_str(&json)?)
}
