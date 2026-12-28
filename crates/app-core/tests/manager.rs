//! The Manager wiring: sub-managers reachable through trait objects.

mod common;

use std::sync::Arc;

use app_core::{
    db::LocalDBManager, llm::UnavailableLLM, transcription::UnavailableTranscriber, AudioClip,
    DBManager, Error, GenerateOptions, LocalManager, Manager, ManagerConfig, ModelStatus,
    NoteQuery,
};
use serde_json::json;

#[cfg_attr(
    not(any(feature = "llm", feature = "transcription")),
    allow(unused_mut)
)]
fn without_models(data_dir: &std::path::Path) -> ManagerConfig {
    let mut config = ManagerConfig::new(data_dir);
    #[cfg(feature = "llm")]
    {
        config.llm = None;
    }
    #[cfg(feature = "transcription")]
    {
        config.transcription = None;
    }
    config
}

#[tokio::test]
async fn database_works_through_the_manager() {
    let dir = tempfile::tempdir().unwrap();
    let manager: Arc<dyn Manager> = Arc::new(
        LocalManager::start(without_models(dir.path()))
            .await
            .unwrap(),
    );
    assert!(dir.path().join("app.db").exists());

    let db = manager.db();
    let note = db.create_note("write tests").await.unwrap();
    db.add_reminder(note.id, 1, None).await.unwrap();
    db.update_settings(json!({"nudge": {"quiet_hours": 1}}))
        .await
        .unwrap();
    let hits = db.search_notes("tests", &NoteQuery::new()).await.unwrap();
    assert_eq!(hits.items[0].note.id, note.id);
    assert_eq!(db.due_reminders(2).await.unwrap().len(), 1);

    // Everything is still there after reopening the file.
    drop((db, manager));
    let manager = LocalManager::start(without_models(dir.path()))
        .await
        .unwrap();
    let db = manager.db();
    assert_eq!(
        db.get_note(note.id).await.unwrap().unwrap().text,
        "write tests"
    );
    assert_eq!(db.get_settings().await.unwrap().nudge.quiet_hours, 1);
}

#[tokio::test]
async fn disabled_models_fail_fast() {
    let dir = tempfile::tempdir().unwrap();
    let manager = LocalManager::start(without_models(dir.path()))
        .await
        .unwrap();
    assert!(matches!(
        manager.llm().status().await,
        ModelStatus::Failed { .. }
    ));
    assert!(matches!(
        manager.llm().prompt("hi", GenerateOptions::default()).await,
        Err(Error::ModelUnavailable(_))
    ));
    assert!(matches!(
        manager.transcription().wait_ready().await,
        Err(Error::ModelUnavailable(_))
    ));
    assert!(matches!(
        manager
            .transcription()
            .transcribe(AudioClip::new(vec![0.0; 10], 16_000))
            .await,
        Err(Error::ModelUnavailable(_))
    ));
}

/// Starting with the default models downloads nothing: they wait for first
/// use.
#[cfg(all(feature = "llm", feature = "transcription"))]
#[tokio::test]
async fn start_downloads_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let manager = LocalManager::start(ManagerConfig::new(dir.path()))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(manager.llm().status().await, ModelStatus::NotDownloaded);
    assert_eq!(
        manager.transcription().status().await,
        ModelStatus::NotDownloaded
    );
    assert!(!dir.path().join("models").exists());
}

#[tokio::test]
async fn services_follow_the_settings() {
    let dir = tempfile::tempdir().unwrap();
    // Start with the LLM turned off in the stored settings, so no model
    // downloads.
    LocalDBManager::open(dir.path().join("app.db"))
        .await
        .unwrap()
        .update_settings(json!({"llm": {"enabled": false}}))
        .await
        .unwrap();
    #[allow(unused_mut)]
    let mut config = ManagerConfig::new(dir.path());
    #[cfg(feature = "transcription")]
    {
        config.transcription = None;
    }
    let manager = LocalManager::start(config).await.unwrap();
    assert!(matches!(
        manager.llm().wait_ready().await,
        Err(Error::ModelUnavailable(_))
    ));

    #[cfg(feature = "llm")]
    {
        assert!(
            matches!(manager.llm().status().await, ModelStatus::Failed { error } if error.contains("off"))
        );
        // Turned on with a custom file that does not exist: it fails to load,
        // naming the file.
        let missing = dir.path().join("missing.gguf");
        manager
            .db()
            .update_settings(json!({"llm": {
                "enabled": true, "model": "custom", "custom_model": missing.to_str().unwrap()
            }}))
            .await
            .unwrap();
        manager.apply_settings().await.unwrap();
        let err = manager.llm().wait_ready().await.unwrap_err();
        assert!(err.to_string().contains("missing.gguf"), "{err}");
    }
}

/// Turning a service off deletes its downloaded models, and only those.
#[cfg(all(feature = "llm", feature = "transcription"))]
#[tokio::test]
async fn turned_off_services_delete_their_models() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let sense_voice = models.join("sense-voice-2024-07-17");
    std::fs::create_dir_all(&sense_voice).unwrap();
    let llm_files = ["a.gguf", "B.GGUF", "c.gguf.0123abcd.part"];
    for name in llm_files {
        std::fs::write(models.join(name), b"x").unwrap();
    }
    std::fs::write(sense_voice.join("model.int8.onnx"), b"x").unwrap();
    std::fs::write(sense_voice.join("tokens.txt.99.part"), b"x").unwrap();
    std::fs::write(models.join("keep.txt"), b"x").unwrap();

    LocalDBManager::open(dir.path().join("app.db"))
        .await
        .unwrap()
        .update_settings(json!({"llm": {"enabled": false}}))
        .await
        .unwrap();
    let mut config = ManagerConfig::new(dir.path());
    // Point the transcriber's download at nothing, in case it starts.
    config.transcription.as_mut().unwrap().model.url = common::DEAD_URL.into();
    config.transcription.as_mut().unwrap().tokens.url = common::DEAD_URL.into();
    let manager = LocalManager::start(config).await.unwrap();

    let gone = |path: std::path::PathBuf| async move {
        for _ in 0..50 {
            if !path.exists() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        false
    };
    // The LLM was off from the start: its files go.
    for name in llm_files {
        assert!(gone(models.join(name)).await, "{name}");
    }
    assert!(sense_voice.join("model.int8.onnx").exists());

    manager
        .db()
        .update_settings(json!({"transcription": {"enabled": false}}))
        .await
        .unwrap();
    manager.apply_settings().await.unwrap();
    assert!(gone(sense_voice.clone()).await);
    assert!(models.join("keep.txt").exists());
    assert!(matches!(
        manager.transcription().wait_ready().await,
        Err(Error::ModelUnavailable(_))
    ));
}

/// Switching models deletes the other downloaded models, keeping the one in
/// use and its unfinished download.
#[cfg(feature = "llm")]
#[tokio::test]
async fn switching_models_deletes_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    let preset = |id: &str| {
        app_core::MODEL_PRESETS
            .iter()
            .find(|p| p.id == id)
            .unwrap()
            .file_name
    };
    let (first, second) = (preset("qwen2.5-0.5b"), preset("gemma-3-1b"));
    let first_part = format!("{first}.0123abcd.part");
    for name in [first, first_part.as_str(), second, "old.gguf", "keep.txt"] {
        std::fs::write(models.join(name), b"x").unwrap();
    }

    LocalDBManager::open(dir.path().join("app.db"))
        .await
        .unwrap()
        .update_settings(json!({"llm": {"model": "qwen2.5-0.5b"}}))
        .await
        .unwrap();
    // The kept files are not real models: loading them just fails.
    let mut config = without_models(dir.path());
    config.llm = ManagerConfig::new(dir.path()).llm;
    let manager = LocalManager::start(config).await.unwrap();

    let gone = |path: std::path::PathBuf| async move {
        for _ in 0..50 {
            if !path.exists() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        false
    };
    assert!(gone(models.join("old.gguf")).await);
    assert!(gone(models.join(second)).await);
    assert!(models.join(first).exists());
    // Left over: the model is complete.
    assert!(gone(models.join(&first_part)).await);

    let second_part = format!("{second}.0123abcd.part");
    std::fs::write(models.join(&second_part), b"x").unwrap();
    manager
        .db()
        .update_settings(json!({"llm": {"model": "gemma-3-1b"}}))
        .await
        .unwrap();
    manager.apply_settings().await.unwrap();
    assert!(gone(models.join(first)).await);
    assert!(models.join(&second_part).exists());
    assert!(models.join("keep.txt").exists());
}

#[tokio::test]
async fn parts_can_be_swapped() {
    // Any implementation of the traits plugs in, e.g. a future remote client.
    let manager = LocalManager::from_parts(
        Arc::new(LocalDBManager::open_in_memory().await.unwrap()),
        Arc::new(UnavailableLLM("remote LLM offline".into())),
        Arc::new(UnavailableTranscriber("remote ASR offline".into())),
    );
    assert_eq!(manager.db().get_note(1).await.unwrap(), None);
    manager.apply_settings().await.unwrap(); // fixed parts: no effect
    match manager.llm().wait_ready().await {
        Err(Error::ModelUnavailable(msg)) => assert_eq!(msg, "remote LLM offline"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn errors_serialize_for_the_frontend() {
    let err = Error::NotFound("note 7".into());
    let value = serde_json::to_value(&err).unwrap();
    assert_eq!(
        value,
        json!({"kind": "not_found", "message": "not found: note 7"})
    );
}

/// Everything at once, with real models: the app's happy path.
#[cfg(all(feature = "llm", feature = "transcription"))]
#[test]
#[ignore = "downloads ~730 MB of models"]
fn all_services_start_and_answer() {
    common::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ManagerConfig::new(dir.path());
        // Reuse the models the other tests downloaded.
        config.llm.as_mut().unwrap().model_dir = common::model_dir();
        config.transcription.as_mut().unwrap().model_dir = common::model_dir();
        let manager = LocalManager::start(config).await.unwrap();

        let (llm, asr) = (manager.llm(), manager.transcription());
        let (llm_ready, asr_ready) = tokio::join!(llm.wait_ready(), asr.wait_ready());
        llm_ready.unwrap();
        asr_ready.unwrap();

        let answer = manager
            .llm()
            .prompt(
                "Reply with the word yes.",
                GenerateOptions::deterministic().max_tokens(4),
            )
            .await
            .unwrap();
        assert!(answer.to_lowercase().contains("yes"), "{answer:?}");

        let transcript = manager
            .transcription()
            .transcribe(AudioClip::new(vec![0.0; 8000], 16_000))
            .await
            .unwrap();
        assert!(transcript.text.len() < 10);

        // Store the LLM's answer and find it again.
        let db = manager.db();
        db.create_note(&answer).await.unwrap();
        assert_eq!(
            db.search_notes("yes", &NoteQuery::new())
                .await
                .unwrap()
                .total,
            1
        );
    })
}
