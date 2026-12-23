//! DBManager behaviour against a real libSQL database.

use app_core::{
    DBManager, DeletedFilter, Error, LocalDBManager, NoteQuery, Repeat, Settings, TimeOfDay,
};
use serde_json::json;

async fn db() -> LocalDBManager {
    LocalDBManager::open_in_memory().await.unwrap()
}

/// A database with these notes, created in order. Returns their ids.
async fn db_with_notes(texts: &[&str]) -> (LocalDBManager, Vec<i64>) {
    let db = db().await;
    let mut ids = Vec::new();
    for text in texts {
        ids.push(db.create_note(text).await.unwrap().id);
        // Distinct modification times, so "newest first" is well defined.
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    (db, ids)
}

fn texts(notes: &[app_core::Note]) -> Vec<&str> {
    notes.iter().map(|n| n.text.as_str()).collect()
}

// ----- notes ---------------------------------------------------------------

#[tokio::test]
async fn import_note_once_per_key() {
    let db = db().await;
    let note = db
        .import_note("watch-1", "from the watch", 1_000)
        .await
        .unwrap()
        .expect("first import stores the note");
    assert_eq!(note.text, "from the watch");
    assert_eq!((note.created_at, note.note_changed_at), (1_000, 1_000));
    assert_eq!(db.get_note(note.id).await.unwrap(), Some(note.clone()));

    // Delivered again: nothing new, even after the note is purged.
    assert_eq!(
        db.import_note("watch-1", "from the watch", 1_000)
            .await
            .unwrap(),
        None
    );
    db.purge_note(note.id).await.unwrap();
    assert_eq!(
        db.import_note("watch-1", "from the watch", 1_000)
            .await
            .unwrap(),
        None
    );

    let other = db
        .import_note("watch-2", "another", 2_000)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(other.id, note.id);

    let err = db.import_note("watch-3", "  ", 3_000).await.unwrap_err();
    assert!(matches!(err, Error::InvalidArgument(_)));
    assert_eq!(
        db.import_note("watch-3", "now with text", 3_000)
            .await
            .unwrap()
            .map(|n| n.text),
        Some("now with text".into())
    );
}

#[tokio::test]
async fn create_get_update() {
    let db = db().await;
    let note = db.create_note("buy milk").await.unwrap();
    assert_eq!(note.text, "buy milk");
    assert_eq!(note.created_at, note.modified_at);
    assert_eq!(note.notified_at, None);
    assert!(note.deleted_at.is_none());
    assert_eq!(db.get_note(note.id).await.unwrap(), Some(note.clone()));

    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let updated = db.update_note(note.id, "buy oat milk").await.unwrap();
    assert_eq!(updated.text, "buy oat milk");
    assert_eq!(updated.created_at, note.created_at);
    assert!(updated.modified_at > note.modified_at);
    assert_eq!(updated.note_changed_at, updated.modified_at);
}

#[tokio::test]
async fn blank_notes_are_rejected() {
    let db = db().await;
    for text in ["", "  \n\t"] {
        let err = db.create_note(text).await.unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    }
    let note = db.create_note("x").await.unwrap();
    assert!(matches!(
        db.update_note(note.id, " ").await,
        Err(Error::InvalidArgument(_))
    ));
}

#[tokio::test]
async fn missing_notes_are_not_found() {
    let db = db().await;
    assert_eq!(db.get_note(42).await.unwrap(), None);
    for result in [
        db.update_note(42, "x").await,
        db.delete_note(42).await,
        db.restore_note(42).await,
        db.mark_note_notified(42, 1).await,
    ] {
        assert!(matches!(result, Err(Error::NotFound(_))), "{result:?}");
    }
    assert!(!db.purge_note(42).await.unwrap());
}

#[tokio::test]
async fn soft_delete_restore_and_purge() {
    let (db, ids) = db_with_notes(&["one", "two", "three"]).await;
    let deleted = db.delete_note(ids[1]).await.unwrap();
    assert_eq!(deleted.deleted_at, Some(deleted.modified_at));

    let visible = db.list_notes(&NoteQuery::new()).await.unwrap();
    assert_eq!(texts(&visible.items), ["three", "one"]);
    let trash = db
        .list_notes(&NoteQuery::new().deleted(DeletedFilter::Only))
        .await
        .unwrap();
    assert_eq!(texts(&trash.items), ["two"]);
    let all = db
        .list_notes(&NoteQuery::new().deleted(DeletedFilter::Include))
        .await
        .unwrap();
    assert_eq!(all.total, 3);

    let restored = db.restore_note(ids[1]).await.unwrap();
    assert_eq!(restored.deleted_at, None);
    assert!(restored.modified_at > deleted.modified_at);
    assert_eq!(db.list_notes(&NoteQuery::new()).await.unwrap().total, 3);

    db.delete_note(ids[0]).await.unwrap();
    db.delete_note(ids[2]).await.unwrap();
    assert_eq!(db.purge_deleted().await.unwrap(), 2);
    assert_eq!(db.get_note(ids[0]).await.unwrap(), None);
    assert!(db.purge_note(ids[1]).await.unwrap());
    assert_eq!(
        db.list_notes(&NoteQuery::new().deleted(DeletedFilter::Include))
            .await
            .unwrap()
            .total,
        0
    );
}

#[tokio::test]
async fn purged_ids_are_not_reused() {
    let db = db().await;
    let first = db.create_note("first").await.unwrap();
    db.purge_note(first.id).await.unwrap();
    let second = db.create_note("second").await.unwrap();
    assert!(second.id > first.id);
}

#[tokio::test]
async fn list_pages_newest_first() {
    let (db, ids) = db_with_notes(&["a", "b", "c", "d", "e"]).await;
    let first = db.list_notes(&NoteQuery::new().page(0, 2)).await.unwrap();
    assert_eq!(texts(&first.items), ["e", "d"]);
    assert_eq!(first.total, 5);
    assert!(first.has_more());
    let last = db.list_notes(&NoteQuery::new().page(4, 2)).await.unwrap();
    assert_eq!(texts(&last.items), ["a"]);
    assert!(!last.has_more());

    // Editing a note moves it to the top.
    db.update_note(ids[0], "a again").await.unwrap();
    let page = db.list_notes(&NoteQuery::new().page(0, 1)).await.unwrap();
    assert_eq!(texts(&page.items), ["a again"]);

    for limit in [0, 1001] {
        assert!(matches!(
            db.list_notes(&NoteQuery::new().page(0, limit)).await,
            Err(Error::InvalidArgument(_))
        ));
    }
}

#[tokio::test]
async fn search_matches_words_and_prefixes() {
    let (db, ids) = db_with_notes(&[
        "Call the dentist about Tuesday",
        "Dentist bill paid",
        "Ideas for the garden: tomatoes, basil",
        "Café opening hours",
    ])
    .await;

    let hits = db.search_notes("dentist", &NoteQuery::new()).await.unwrap();
    assert_eq!(hits.total, 2);
    assert!(
        hits.items[0].snippet.contains("[Dentist]") || hits.items[0].snippet.contains("[dentist]")
    );

    // Every word must match; the last one as a prefix.
    let hits = db
        .search_notes("dentist tue", &NoteQuery::new())
        .await
        .unwrap();
    assert_eq!(
        texts(
            &hits
                .items
                .iter()
                .map(|h| h.note.clone())
                .collect::<Vec<_>>()
        ),
        ["Call the dentist about Tuesday"]
    );
    // Diacritics are folded, punctuation is literal.
    assert_eq!(
        db.search_notes("cafe", &NoteQuery::new())
            .await
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        db.search_notes("garden:", &NoteQuery::new())
            .await
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        db.search_notes("\"OR", &NoteQuery::new())
            .await
            .unwrap()
            .total,
        0
    );
    assert!(matches!(
        db.search_notes("  ", &NoteQuery::new()).await,
        Err(Error::InvalidArgument(_))
    ));

    // Edits are reindexed; deleted notes are left out unless asked for.
    db.update_note(ids[2], "Ideas for the balcony")
        .await
        .unwrap();
    assert_eq!(
        db.search_notes("garden", &NoteQuery::new())
            .await
            .unwrap()
            .total,
        0
    );
    assert_eq!(
        db.search_notes("balcony", &NoteQuery::new())
            .await
            .unwrap()
            .total,
        1
    );
    db.delete_note(ids[1]).await.unwrap();
    assert_eq!(
        db.search_notes("dentist", &NoteQuery::new())
            .await
            .unwrap()
            .total,
        1
    );
    let trash = NoteQuery::new().deleted(DeletedFilter::Only);
    assert_eq!(db.search_notes("dentist", &trash).await.unwrap().total, 1);
    db.purge_note(ids[1]).await.unwrap();
    assert_eq!(db.search_notes("bill", &trash).await.unwrap().total, 0);
}

#[tokio::test]
async fn sample_comes_from_recent_notes() {
    let (db, ids) = db_with_notes(&["1", "2", "3", "4", "5", "6"]).await;
    db.delete_note(ids[5]).await.unwrap();
    for _ in 0..20 {
        let sample = db.sample_notes(2, 3).await.unwrap();
        assert_eq!(sample.len(), 2);
        // From the 3 most recent that are not deleted, newest first.
        for note in &sample {
            assert!(["3", "4", "5"].contains(&note.text.as_str()), "{note:?}");
        }
        assert!(sample[0].note_changed_at >= sample[1].note_changed_at);
    }
    assert_eq!(db.sample_notes(10, 100).await.unwrap().len(), 5);
    assert!(db.sample_notes(0, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn nudge_picks_a_quiet_note() {
    let (db, ids) = db_with_notes(&[
        "never notified",
        "notified long ago",
        "just notified",
        "gone",
    ])
    .await;
    db.mark_note_notified(ids[1], 1_000).await.unwrap();
    db.mark_note_notified(ids[2], 9_000).await.unwrap();
    db.delete_note(ids[3]).await.unwrap();

    let mut seen = std::collections::HashSet::new();
    for _ in 0..50 {
        let note = db.nudge_candidate(5_000).await.unwrap().unwrap();
        seen.insert(note.text);
    }
    let expected: std::collections::HashSet<String> = ["never notified", "notified long ago"]
        .map(String::from)
        .into();
    assert_eq!(seen, expected);

    db.mark_note_notified(ids[0], 9_000).await.unwrap();
    db.mark_note_notified(ids[1], 9_000).await.unwrap();
    assert_eq!(db.nudge_candidate(5_000).await.unwrap(), None);
}

#[tokio::test]
async fn done_notes_stay_listed_but_stop_notifying() {
    let (db, ids) = db_with_notes(&["dentist", "garden"]).await;
    db.add_reminder(ids[0], 1_000, None).await.unwrap();
    db.add_reminder(ids[1], 2_000, None).await.unwrap();

    let before = db.get_note(ids[0]).await.unwrap().unwrap();
    let done = db.set_note_done(ids[0], true).await.unwrap();
    assert!(done.done);
    assert!(done.modified_at > before.modified_at);
    assert_eq!(done.note_changed_at, before.note_changed_at);
    // It keeps its place in the list.
    let listed = db.list_notes(&NoteQuery::new()).await.unwrap().items;
    assert_eq!(texts(&listed), ["garden", "dentist"]);
    assert_eq!(db.list_notes(&NoteQuery::new()).await.unwrap().total, 2);
    assert_eq!(
        db.search_notes("dentist", &NoteQuery::new())
            .await
            .unwrap()
            .total,
        1
    );

    // No reminders or nudges from a done note.
    assert_eq!(db.next_reminder_at().await.unwrap(), Some(2_000));
    let due = db.due_reminders(5_000).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].note.id, ids[1]);
    for _ in 0..20 {
        assert_eq!(db.nudge_candidate(0).await.unwrap().unwrap().id, ids[1]);
    }

    assert!(!db.set_note_done(ids[0], false).await.unwrap().done);
    assert_eq!(db.next_reminder_at().await.unwrap(), Some(1_000));
    assert!(matches!(
        db.set_note_done(999, true).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn databases_from_older_versions_are_upgraded() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    {
        // The first schema version, as an earlier release created it.
        let db = libsql::Builder::new_local(&path).build().await.unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch(
            "CREATE TABLE note (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, text TEXT NOT NULL,
                 created_at INTEGER NOT NULL, modified_at INTEGER NOT NULL,
                 notified_at INTEGER, deleted INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE reminder (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 note_id INTEGER NOT NULL REFERENCES note(id) ON DELETE CASCADE,
                 remind_at INTEGER NOT NULL, notified_at INTEGER,
                 created_at INTEGER NOT NULL);
             CREATE INDEX reminder_pending_idx ON reminder(remind_at) WHERE notified_at IS NULL;
             INSERT INTO note (text, created_at, modified_at) VALUES ('old note', 1, 1);
             INSERT INTO note (text, created_at, modified_at, deleted)
                 VALUES ('old trash', 1, 2, 1);
             INSERT INTO reminder (note_id, remind_at, created_at) VALUES (1, 5, 1);
             CREATE TABLE setting (
                 key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL,
                 updated_at INTEGER NOT NULL);
             INSERT INTO setting (key, value, updated_at) VALUES
                 ('appearance', '{\"theme\":\"dark\"}', 7),
                 ('nudge', '{\"enabled\":true,\"quiet_hours\":72,\"times\":[\"10:00\"]}', 7),
                 ('reminders', '{\"from_text\":true,\"default_time\":\"09:00\"}', 7),
                 ('llm', '{\"suggest_prompt\":\"Be kind.\",\"top_k\":9}', 7);
             PRAGMA user_version = 1;",
        )
        .await
        .unwrap();
    }
    let db = LocalDBManager::open(&path).await.unwrap();
    let note = db.get_note(1).await.unwrap().unwrap();
    assert_eq!(note.text, "old note");
    assert!(!note.done);
    let reminders = db.reminders_for(1).await.unwrap();
    assert_eq!(reminders.len(), 1);
    assert_eq!(reminders[0].phrase, None);
    let found = db.add_reminder_from_text(1, 9, "tomorrow").await.unwrap();
    assert_eq!(found.phrase.as_deref(), Some("tomorrow"));
    assert_eq!(db.add_reminder(1, 5, None).await.unwrap().repeat, None);

    // The Suggest prompt moved out of `llm`.
    let settings = db.get_settings().await.unwrap();
    assert_eq!(settings.suggest.prompt, "Be kind.");
    assert_eq!(settings.llm.top_k, 9);

    // Notes and reminders from before sync can be synced, and the settings
    // that were changed from their defaults.
    let changes = db.changes_since(0).await.unwrap();
    let sections: Vec<_> = changes.settings.keys().collect();
    assert_eq!(sections, ["appearance", "suggest"]);
    assert_eq!(changes.notes[1].deleted_at, Some(2));
    assert_eq!(db.list_notes(&NoteQuery::new()).await.unwrap().total, 1);
    let old = &changes.notes[0];
    assert_eq!((old.guid.len(), old.note_changed_at), (36, 1));
    assert_eq!(old.reminders.len(), 3);
    assert!(old.reminders.keys().all(|guid| guid.len() == 36));
}

// ----- reminders -----------------------------------------------------------

#[tokio::test]
async fn reminders_belong_to_notes() {
    let (db, ids) = db_with_notes(&["dentist", "garden"]).await;
    let later = db.add_reminder(ids[0], 2_000, None).await.unwrap();
    let sooner = db.add_reminder(ids[0], 1_000, None).await.unwrap();
    db.add_reminder(ids[1], 1_500, None).await.unwrap();
    assert!(later.is_pending());
    assert_eq!(later.note_id, ids[0]);
    assert_eq!(
        db.get_reminder(later.id).await.unwrap(),
        Some(later.clone())
    );

    let for_dentist = db.reminders_for(ids[0]).await.unwrap();
    assert_eq!(for_dentist, [sooner.clone(), later.clone()]);

    assert!(matches!(
        db.add_reminder(999, 1, None).await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        db.update_reminder(999, 1, None).await,
        Err(Error::NotFound(_))
    ));

    assert!(db.delete_reminder(sooner.id).await.unwrap());
    assert!(!db.delete_reminder(sooner.id).await.unwrap());
    assert_eq!(db.get_reminder(sooner.id).await.unwrap(), None);
    assert_eq!(db.next_reminder_at().await.unwrap(), Some(1_500));
    assert_eq!(db.due_reminders(9_000).await.unwrap().len(), 2);
    for result in [
        db.update_reminder(sooner.id, 1, None).await,
        db.mark_reminder_notified(sooner.id, 1).await,
    ] {
        assert!(matches!(result, Err(Error::NotFound(_))));
    }
    assert_eq!(
        db.reminders_for(ids[0]).await.unwrap(),
        std::slice::from_ref(&later)
    );

    // Purging a note takes its reminders with it.
    db.purge_note(ids[0]).await.unwrap();
    assert_eq!(db.get_reminder(later.id).await.unwrap(), None);
}

#[tokio::test]
async fn weekly_reminders_move_on_a_week_when_they_fire() {
    const WEEK: i64 = 7 * 24 * 3_600_000;
    let (db, ids) = db_with_notes(&["bins out"]).await;
    let start = 1_700_000_000_000;
    let weekly = db
        .add_reminder(ids[0], start, Some(Repeat::Weekly))
        .await
        .unwrap();
    assert_eq!(weekly.repeat, Some(Repeat::Weekly));

    assert_eq!(db.due_reminders(start).await.unwrap().len(), 1);
    let fired = db
        .mark_reminder_notified(weekly.id, start + 5)
        .await
        .unwrap();
    assert_eq!(fired.notified_at, Some(start + 5));
    assert!(fired.is_pending());
    // Same weekday and local time a week on (to the hour, in case daylight
    // saving changed in between).
    let next = fired.remind_at - start;
    assert!((next - WEEK).abs() <= 3_600_000, "moved by {next} ms");
    assert!(db.due_reminders(start + 10).await.unwrap().is_empty());
    assert_eq!(db.next_reminder_at().await.unwrap(), Some(fired.remind_at));

    // Made one-off again, it fires once.
    let once = db.update_reminder(weekly.id, start, None).await.unwrap();
    assert_eq!(once.repeat, None);
    db.mark_reminder_notified(once.id, start + 5).await.unwrap();
    assert_eq!(db.next_reminder_at().await.unwrap(), None);
}

#[tokio::test]
async fn due_reminders_fire_once() {
    let (db, ids) = db_with_notes(&["dentist", "garden", "trash"]).await;
    let r1 = db.add_reminder(ids[0], 1_000, None).await.unwrap();
    let r2 = db.add_reminder(ids[1], 2_000, None).await.unwrap();
    let r3 = db.add_reminder(ids[1], 3_000, None).await.unwrap();
    db.add_reminder(ids[2], 500, None).await.unwrap();
    db.delete_note(ids[2]).await.unwrap();

    // Reminders on deleted notes never come due.
    assert_eq!(db.next_reminder_at().await.unwrap(), Some(1_000));
    assert!(db.due_reminders(999).await.unwrap().is_empty());

    let due = db.due_reminders(2_000).await.unwrap();
    let due_ids: Vec<i64> = due.iter().map(|d| d.reminder.id).collect();
    assert_eq!(due_ids, [r1.id, r2.id]);
    assert_eq!(due[0].note.text, "dentist");

    let fired = db.mark_reminder_notified(r1.id, 2_001).await.unwrap();
    assert_eq!(fired.notified_at, Some(2_001));
    assert_eq!(
        db.get_note(ids[0]).await.unwrap().unwrap().notified_at,
        Some(2_001)
    );
    db.mark_reminder_notified(r2.id, 2_002).await.unwrap();
    assert!(db.due_reminders(2_500).await.unwrap().is_empty());
    assert_eq!(db.next_reminder_at().await.unwrap(), Some(3_000));

    // Moving a fired reminder makes it pending again.
    let moved = db.update_reminder(r1.id, 4_000, None).await.unwrap();
    assert!(moved.is_pending());
    db.mark_reminder_notified(r3.id, 3_001).await.unwrap();
    assert_eq!(db.next_reminder_at().await.unwrap(), Some(4_000));

    // Restoring a note brings its reminders back.
    db.restore_note(ids[2]).await.unwrap();
    assert_eq!(db.next_reminder_at().await.unwrap(), Some(500));

    assert!(matches!(
        db.mark_reminder_notified(999, 1).await,
        Err(Error::NotFound(_))
    ));
}

// ----- settings ------------------------------------------------------------

#[tokio::test]
async fn settings_default_until_changed() {
    let db = db().await;
    assert_eq!(db.get_settings().await.unwrap(), Settings::default());

    let settings = db
        .update_settings(json!({
            "llm": {"temperature": 0.2, "model": "custom", "custom_model": "https://example.com/m.gguf"},
            "nudge": {"times": ["18:30", "08:05", "18:30"]}
        }))
        .await
        .unwrap();
    assert_eq!(settings.llm.temperature, 0.2);
    assert_eq!(settings.llm.max_tokens, Settings::default().llm.max_tokens);
    // Sorted, without duplicates.
    assert_eq!(
        settings.nudge.times,
        [
            TimeOfDay::new(8, 5).unwrap(),
            TimeOfDay::new(18, 30).unwrap()
        ]
    );
    assert_eq!(db.get_settings().await.unwrap(), settings);
    assert_eq!(
        serde_json::to_value(&settings.nudge.times).unwrap(),
        json!(["08:05", "18:30"])
    );

    // A patch merges into what is stored; null goes back to the default.
    let settings = db
        .update_settings(json!({"llm": {"model": null, "custom_model": null}, "transcription": {"language": "en"}}))
        .await
        .unwrap();
    assert_eq!(settings.llm.model, app_core::DEFAULT_MODEL);
    assert_eq!(settings.llm.custom_model, None);
    assert_eq!(settings.llm.temperature, 0.2);
    assert_eq!(settings.transcription.language, "en");

    let settings = db
        .update_settings(json!({"appearance": {"theme": "dark"}}))
        .await
        .unwrap();
    assert_eq!(settings.appearance.theme, app_core::Theme::Dark);

    assert_eq!(db.reset_settings().await.unwrap(), Settings::default());
    assert_eq!(db.get_settings().await.unwrap(), Settings::default());
}

#[tokio::test]
async fn invalid_settings_change_nothing() {
    let db = db().await;
    db.update_settings(json!({"llm": {"temperature": 1.0}}))
        .await
        .unwrap();
    for patch in [
        json!({"llm": {"temperature": 5}}),
        json!({"llm": {"temperature": "hot"}}),
        json!({"llm": {"sample_size": 20, "sample_window": 10}}),
        json!({"llm": {"model": "gpt-9"}}),
        json!({"llm": {"top_k": 0}}),
        json!({"llm": {"top_p": 0}}),
        json!({"llm": {"top_p": 1.5}}),
        json!({"llm": {"context_size": 100}}),
        json!({"llm": {"threads": 0}}),
        json!({"llm": {"seed": -1}}),
        json!({"llm": {"model": "custom"}}),
        json!({"llm": {"model": "custom", "custom_model": "file:///etc/passwd"}}),
        json!({"llm": {"model": "custom", "custom_model": "https://example.com/model"}}),
        json!({"llm": {"model": "custom", "custom_model": "models/m.gguf"}}),
        json!({"transcription": {"language": "xx"}}),
        json!({"nudge": {"times": ["25:00"]}}),
        json!({"nudge": {"times": ["9"]}}),
        json!({"appearance": {"theme": "sepia"}}),
        json!("not an object"),
    ] {
        let err = db.update_settings(patch.clone()).await.unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{patch}: {err:?}");
    }
    assert_eq!(db.get_settings().await.unwrap().llm.temperature, 1.0);
}

#[tokio::test]
async fn advanced_llm_settings_save_and_reset() {
    let db = db().await;
    let patch =
        json!({"llm": {"top_k": 20, "top_p": 0.5, "seed": 7, "context_size": 2048, "threads": 2}});
    let llm = db.update_settings(patch).await.unwrap().llm;
    assert_eq!(
        (
            llm.top_k,
            llm.top_p,
            llm.seed,
            llm.context_size,
            llm.threads
        ),
        (20, 0.5, Some(7), 2048, Some(2))
    );
    let patch = json!({"llm": {"top_k": null, "top_p": null, "seed": null, "context_size": null, "threads": null}});
    let llm = db.update_settings(patch).await.unwrap().llm;
    assert_eq!(llm, Settings::default().llm);
}

#[test]
fn model_sources() {
    use app_core::{LlmSettings, ModelSource, MODEL_PRESETS};
    let source = |model: &str, custom: Option<&str>| {
        LlmSettings {
            model: model.into(),
            custom_model: custom.map(Into::into),
            ..LlmSettings::default()
        }
        .model_source()
    };
    for preset in MODEL_PRESETS {
        assert_eq!(
            source(preset.id, None).unwrap(),
            ModelSource::Download {
                url: preset.url.into(),
                file_name: preset.file_name.into()
            }
        );
        assert!(preset.url.ends_with(preset.file_name));
    }
    assert!(MODEL_PRESETS
        .iter()
        .any(|p| p.id == app_core::DEFAULT_MODEL));
    assert_eq!(
        source(
            "custom",
            Some("https://x.org/a/b/Tiny-Q4.gguf?download=true")
        )
        .unwrap(),
        ModelSource::Download {
            url: "https://x.org/a/b/Tiny-Q4.gguf?download=true".into(),
            file_name: "Tiny-Q4.gguf".into()
        }
    );
    for path in ["/home/me/m.GGUF", "C:\\models\\m.gguf", "D:/m.gguf"] {
        assert_eq!(
            source("custom", Some(path)).unwrap(),
            ModelSource::File { path: path.into() }
        );
    }
    for bad in [
        "",
        "m.gguf",
        "/home/me/m.bin",
        "ftp://x/m.gguf",
        "https://x.org/",
    ] {
        assert!(source("custom", Some(bad)).is_err(), "{bad}");
    }
}

#[test]
fn time_of_day_parses_hh_mm() {
    assert_eq!("9:05".parse::<TimeOfDay>().unwrap().to_string(), "09:05");
    assert_eq!(
        "23:59".parse::<TimeOfDay>().unwrap().minutes(),
        23 * 60 + 59
    );
    for bad in ["24:00", "12:60", "12", "12:5", ":30", "ab:cd", "123:00"] {
        assert!(bad.parse::<TimeOfDay>().is_err(), "{bad}");
    }
}
