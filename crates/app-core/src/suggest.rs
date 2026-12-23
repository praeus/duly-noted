//! Suggest: ask the LLM for a new note based on a sample of recent ones.

use crate::{
    DBManager, Error, GenerateOptions, LLMManager, LlmSettings, Note, Result, Settings,
    SuggestSettings, TokenStream,
};

/// Longest excerpt of one note put in the prompt, in characters, so a few
/// long notes cannot fill the model's context.
const MAX_NOTE_CHARS: usize = 400;

/// Stream a suggested note, using the LLM settings stored in `db`.
pub async fn suggest(db: &dyn DBManager, llm: &dyn LLMManager) -> Result<TokenStream> {
    let Settings {
        llm: model,
        suggest,
        ..
    } = db.get_settings().await?;
    if !model.enabled {
        return Err(Error::ModelUnavailable(
            "Suggest is turned off in settings".into(),
        ));
    }
    let notes = db
        .sample_notes(model.sample_size, model.sample_window)
        .await?;
    llm.prompt_stream(&prompt(&notes), options(&model, &suggest))
        .await
}

/// The user prompt: the sampled notes, oldest first, then the request. With no
/// notes yet, it asks for a first one.
pub fn prompt(notes: &[Note]) -> String {
    if notes.is_empty() {
        return "I have no notes yet. Write one short, everyday note for me to start with.".into();
    }
    let mut out = String::from("My recent notes:\n");
    for note in notes.iter().rev() {
        let text = note.text.trim();
        let excerpt: String = text.chars().take(MAX_NOTE_CHARS).collect();
        let ellipsis = if excerpt.len() < text.len() {
            "…"
        } else {
            ""
        };
        out.push_str("- ");
        out.push_str(&excerpt.replace('\n', " "));
        out.push_str(ellipsis);
        out.push('\n');
    }
    out.push_str("\nWrite one new note for me.");
    out
}

pub fn options(settings: &LlmSettings, suggest: &SuggestSettings) -> GenerateOptions {
    GenerateOptions {
        system: Some(suggest.prompt.clone()),
        max_tokens: settings.max_tokens,
        temperature: settings.temperature,
        top_k: settings.top_k as i32,
        top_p: settings.top_p,
        seed: settings.seed,
        raw: false,
    }
}

/// Tidy a finished suggestion: trim it and drop a wrapping pair of quotes or
/// a leading "Note:" that small models like to add.
pub fn clean(text: &str) -> String {
    let mut text = text.trim();
    for prefix in ["Note:", "New note:", "note:", "New Note:"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.trim_start();
        }
    }
    for (open, close) in [('"', '"'), ('“', '”'), ('\'', '\'')] {
        if text.len() >= 2 && text.starts_with(open) && text.ends_with(close) {
            text = text[open.len_utf8()..text.len() - close.len_utf8()].trim();
        }
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: i64, text: &str) -> Note {
        Note {
            id,
            text: text.into(),
            created_at: 0,
            modified_at: 0,
            note_changed_at: 0,
            notified_at: None,
            deleted_at: None,
            done: false,
        }
    }

    #[test]
    fn prompt_lists_notes_oldest_first_and_trims_long_ones() {
        let long = "x".repeat(1000);
        let p = prompt(&[note(2, "newer\nline"), note(1, &long)]);
        let lines: Vec<&str> = p.lines().collect();
        assert_eq!(lines[0], "My recent notes:");
        assert_eq!(lines[1], format!("- {}…", "x".repeat(MAX_NOTE_CHARS)));
        assert_eq!(lines[2], "- newer line");
        assert!(p.ends_with("Write one new note for me."));
    }

    #[test]
    fn prompt_without_notes_asks_for_a_first_one() {
        let p = prompt(&[]);
        assert!(p.contains("no notes yet"));
        assert!(!p.contains("My recent notes"));
    }

    #[test]
    fn options_follow_settings() {
        let settings = LlmSettings {
            top_k: 12,
            top_p: 0.5,
            seed: Some(3),
            ..LlmSettings::default()
        };
        let suggest = SuggestSettings {
            prompt: "Be brief.".into(),
        };
        let o = options(&settings, &suggest);
        assert_eq!((o.top_k, o.top_p, o.seed), (12, 0.5, Some(3)));
        assert_eq!(o.system.as_deref(), Some("Be brief."));
    }

    #[test]
    fn clean_strips_wrappers() {
        assert_eq!(clean("  \"Call Sam back\"\n"), "Call Sam back");
        assert_eq!(clean("Note: “Water the plants”"), "Water the plants");
        assert_eq!(clean("It's fine"), "It's fine");
    }
}
