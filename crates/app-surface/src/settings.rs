//! The app's settings, stored by [`DBManager`](crate::DBManager).
//!
//! Every field has a default, so stored settings only need the fields that
//! were changed, and settings written by an older version still load.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Error, Result};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: AppearanceSettings,
    pub llm: LlmSettings,
    pub transcription: TranscriptionSettings,
    pub nudge: NudgeSettings,
    pub reminders: ReminderSettings,
    pub suggest: SuggestSettings,
}

impl Settings {
    /// Names of the top-level sections, as stored.
    pub const SECTIONS: [&'static str; 6] = [
        "appearance",
        "llm",
        "transcription",
        "nudge",
        "reminders",
        "suggest",
    ];

    /// The sections that are the same on paired devices. The models are not:
    /// what suits a desktop may be too much for a phone.
    pub const SYNCED: [&'static str; 4] = ["appearance", "nudge", "reminders", "suggest"];

    /// Check every value, and put the nudge times in order without
    /// duplicates. Fails with `InvalidArgument` naming the first bad field.
    pub fn validate(&mut self) -> Result<()> {
        self.llm.validate()?;
        self.transcription.validate()?;
        self.nudge.validate()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub theme: Theme,
}

/// Light or dark colors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Follow the operating system.
    #[default]
    System,
    Light,
    Dark,
}

/// The language model behind Suggest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmSettings {
    pub enabled: bool,
    /// The id of one of [`MODEL_PRESETS`], or [`LlmSettings::CUSTOM`] for
    /// `custom_model`.
    pub model: String,
    /// With `model` set to `custom`: a GGUF file to use, as an http(s) URL
    /// (downloaded once) or an absolute path on this device.
    pub custom_model: Option<String>,
    /// 0 is deterministic; higher is more varied. 0 to 2.
    pub temperature: f32,
    /// Longest suggestion, in tokens. 1 to 4096.
    pub max_tokens: u32,
    /// Sample only from this many of the likeliest tokens. 1 to 1000.
    pub top_k: u32,
    /// Sample only from the likeliest tokens that together have this
    /// probability. Above 0, at most 1.
    pub top_p: f32,
    /// Fixed sampling seed, for repeatable suggestions; `None` is random.
    pub seed: Option<u32>,
    /// Context window in tokens (prompt + response), 256 to 32768. Capped
    /// at what the model was trained for.
    pub context_size: u32,
    /// CPU threads, 1 to 64; `None` uses half the logical CPUs (1 to 8).
    pub threads: Option<u32>,
    /// How many notes to show the model, 1 to 100...
    pub sample_size: u32,
    /// ...picked from this many of the most recent ones (at least
    /// `sample_size`, at most 1000).
    pub sample_window: u32,
}

/// The highest `LlmSettings::temperature`.
pub const MAX_TEMPERATURE: f32 = 2.0;

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            model: DEFAULT_MODEL.into(),
            custom_model: None,
            temperature: 1.0,
            max_tokens: 160,
            top_k: 40,
            top_p: 0.95,
            seed: None,
            context_size: 4096,
            threads: None,
            sample_size: 8,
            sample_window: 50,
        }
    }
}

impl LlmSettings {
    fn validate(&self) -> Result<()> {
        if !(0.0..=MAX_TEMPERATURE).contains(&self.temperature) {
            return invalid("llm.temperature must be between 0 and 2");
        }
        if !(1..=4096).contains(&self.max_tokens) {
            return invalid("llm.max_tokens must be between 1 and 4096");
        }
        if !(1..=1000).contains(&self.top_k) {
            return invalid("llm.top_k must be between 1 and 1000");
        }
        if !(self.top_p > 0.0 && self.top_p <= 1.0) {
            return invalid("llm.top_p must be above 0 and at most 1");
        }
        if !(256..=32768).contains(&self.context_size) {
            return invalid("llm.context_size must be between 256 and 32768");
        }
        if self.threads.is_some_and(|t| !(1..=64).contains(&t)) {
            return invalid("llm.threads must be between 1 and 64");
        }
        if !(1..=100).contains(&self.sample_size) {
            return invalid("llm.sample_size must be between 1 and 100");
        }
        if !(self.sample_size..=1000).contains(&self.sample_window) {
            return invalid("llm.sample_window must be between sample_size and 1000");
        }
        self.model_source().map(|_| ())
    }

    /// Where the chosen model comes from. Fails with `InvalidArgument` if the
    /// choice is not valid.
    pub fn model_source(&self) -> Result<ModelSource> {
        if self.model != Self::CUSTOM {
            let preset = MODEL_PRESETS
                .iter()
                .find(|p| p.id == self.model)
                .ok_or_else(|| {
                    Error::InvalidArgument(format!("llm.model: no model `{}`", self.model))
                })?;
            return Ok(ModelSource::Download {
                url: preset.url.into(),
                file_name: preset.file_name.into(),
            });
        }
        let custom = self.custom_model.as_deref().map(str::trim).unwrap_or("");
        if custom.is_empty() {
            return invalid("llm.custom_model: give a GGUF URL or file");
        }
        if custom.starts_with("https://") || custom.starts_with("http://") {
            let path = custom.split(['?', '#']).next().unwrap_or(custom);
            let file_name = path.rsplit('/').next().unwrap_or("");
            if !is_gguf(file_name) || file_name.contains(['\\', ':']) {
                return invalid("llm.custom_model: the URL must end in a .gguf file name");
            }
            return Ok(ModelSource::Download {
                url: custom.into(),
                file_name: file_name.into(),
            });
        }
        let is_absolute = custom.starts_with('/')
            || custom.starts_with("\\\\")
            || custom.as_bytes().get(1..3) == Some(b":\\")
            || custom.as_bytes().get(1..3) == Some(b":/");
        if !is_absolute || !is_gguf(custom) {
            return invalid(
                "llm.custom_model: give an http(s) URL or an absolute path to a .gguf file",
            );
        }
        Ok(ModelSource::File {
            path: custom.into(),
        })
    }
}

impl LlmSettings {
    /// The `model` value for [`LlmSettings::custom_model`].
    pub const CUSTOM: &'static str = "custom";
}

fn is_gguf(name: &str) -> bool {
    name.len() > 5 && name.to_ascii_lowercase().ends_with(".gguf")
}

/// Where a model comes from, as [`LlmSettings::model_source`] resolves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelSource {
    /// Downloaded once into the models directory as `file_name`.
    Download { url: String, file_name: String },
    /// A file already on this device.
    File { path: String },
}

/// A model offered in the settings, by `id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ModelPreset {
    pub id: &'static str,
    pub name: &'static str,
    /// Download size in MB.
    pub size_mb: u32,
    /// Who it suits, in a few words.
    pub note: &'static str,
    pub url: &'static str,
    pub file_name: &'static str,
}

pub const DEFAULT_MODEL: &str = "gemma-3-1b";

/// Small instruction-tuned models (GGUF, Q4_K_M) that run on device with
/// llama.cpp, smallest first.
pub const MODEL_PRESETS: &[ModelPreset] = &[
    ModelPreset {
        id: "qwen2.5-0.5b",
        name: "Qwen2.5 0.5B",
        size_mb: 490,
        note: "Fastest; any phone",
        url: "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/qwen2.5-0.5b-instruct-q4_k_m.gguf",
        file_name: "qwen2.5-0.5b-instruct-q4_k_m.gguf",
    },
    ModelPreset {
        id: "gemma-3-1b",
        name: "Gemma 3 1B",
        size_mb: 806,
        note: "Best for phones",
        url: "https://huggingface.co/bartowski/google_gemma-3-1b-it-GGUF/resolve/main/google_gemma-3-1b-it-Q4_K_M.gguf",
        file_name: "google_gemma-3-1b-it-Q4_K_M.gguf",
    },
    ModelPreset {
        id: "llama-3.2-1b",
        name: "Llama 3.2 1B",
        size_mb: 808,
        note: "Phones",
        url: "https://huggingface.co/bartowski/Llama-3.2-1B-Instruct-GGUF/resolve/main/Llama-3.2-1B-Instruct-Q4_K_M.gguf",
        file_name: "Llama-3.2-1B-Instruct-Q4_K_M.gguf",
    },
    ModelPreset {
        id: "llama-3.2-3b",
        name: "Llama 3.2 3B",
        size_mb: 2020,
        note: "Recent phones and laptops",
        url: "https://huggingface.co/bartowski/Llama-3.2-3B-Instruct-GGUF/resolve/main/Llama-3.2-3B-Instruct-Q4_K_M.gguf",
        file_name: "Llama-3.2-3B-Instruct-Q4_K_M.gguf",
    },
    ModelPreset {
        id: "qwen3-4b-2507",
        name: "Qwen3 4B Instruct",
        size_mb: 2500,
        note: "Best for laptops and desktops",
        url: "https://huggingface.co/lmstudio-community/Qwen3-4B-Instruct-2507-GGUF/resolve/main/Qwen3-4B-Instruct-2507-Q4_K_M.gguf",
        file_name: "Qwen3-4B-Instruct-2507-Q4_K_M.gguf",
    },
];

/// What to ask of the language model for Suggest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SuggestSettings {
    /// The system prompt.
    pub prompt: String,
}

impl Default for SuggestSettings {
    fn default() -> Self {
        Self {
            prompt: "You help the user keep notes. Given some of their recent notes, \
                write one new short note they would find useful: a follow-up, a next step, \
                or a connection between notes. Reply with the note text only."
                .into(),
        }
    }
}

/// Speech to text behind Transcribe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscriptionSettings {
    pub enabled: bool,
    /// One of [`TranscriptionSettings::LANGUAGES`].
    pub language: String,
    /// Inverse text normalization: punctuation, and "twenty" as "20".
    pub use_itn: bool,
}

impl TranscriptionSettings {
    /// The languages the default model (SenseVoice) knows; `auto` detects.
    pub const LANGUAGES: [&'static str; 6] = ["auto", "en", "zh", "ja", "ko", "yue"];

    fn validate(&self) -> Result<()> {
        if !Self::LANGUAGES.contains(&self.language.as_str()) {
            return invalid(format!(
                "transcription.language must be one of {}",
                Self::LANGUAGES.join(", ")
            ));
        }
        Ok(())
    }
}

impl Default for TranscriptionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            language: "auto".into(),
            use_itn: true,
        }
    }
}

/// Nudges: at each of `times`, a notification about a note that has not
/// been notified about for `quiet_hours`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NudgeSettings {
    pub enabled: bool,
    /// Local times of day.
    pub times: Vec<TimeOfDay>,
    /// Only nudge with notes not notified about for this many hours
    /// (at most a year).
    pub quiet_hours: u32,
}

impl Default for NudgeSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            times: vec![TimeOfDay::new(10, 0).unwrap()],
            quiet_hours: 72,
        }
    }
}

impl NudgeSettings {
    fn validate(&mut self) -> Result<()> {
        self.times.sort();
        self.times.dedup();
        if self.quiet_hours > 24 * 366 {
            return invalid("nudge.quiet_hours must be at most a year");
        }
        Ok(())
    }
}

/// Reminders found in a note's text ("call Sam tomorrow at 3pm").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReminderSettings {
    /// Add a reminder for each date or time written in a note when it is
    /// saved.
    pub from_text: bool,
    /// The time for a date written without one ("Friday").
    pub default_time: TimeOfDay,
}

impl Default for ReminderSettings {
    fn default() -> Self {
        Self {
            from_text: true,
            default_time: TimeOfDay::new(9, 0).unwrap(),
        }
    }
}

/// A local time of day, written `HH:MM` (24-hour).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimeOfDay {
    hour: u8,
    minute: u8,
}

impl TimeOfDay {
    pub fn new(hour: u8, minute: u8) -> Result<Self> {
        if hour > 23 || minute > 59 {
            return invalid(format!("time out of range: {hour}:{minute:02}"));
        }
        Ok(Self { hour, minute })
    }

    pub fn hour(&self) -> u8 {
        self.hour
    }

    pub fn minute(&self) -> u8 {
        self.minute
    }

    /// Minutes since midnight.
    pub fn minutes(&self) -> u32 {
        self.hour as u32 * 60 + self.minute as u32
    }
}

impl fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

impl FromStr for TimeOfDay {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let bad = || Error::InvalidArgument(format!("`{s}` is not a time (HH:MM)"));
        let (h, m) = s.split_once(':').ok_or_else(bad)?;
        if h.is_empty() || h.len() > 2 || m.len() != 2 {
            return Err(bad());
        }
        let hour = h.parse().map_err(|_| bad())?;
        let minute = m.parse().map_err(|_| bad())?;
        Self::new(hour, minute).map_err(|_| bad())
    }
}

impl Serialize for TimeOfDay {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for TimeOfDay {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::InvalidArgument(message.into()))
}
