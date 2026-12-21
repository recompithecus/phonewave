//! The whisper.cpp engine: Whisper ggml models on the CPU, multilingual.
//!
//! Whisper decodes whole windows, not a stream. The `Phraser` cuts the
//! microphone into phrases at pauses; each phrase is decoded once as its
//! `Final`, and the open phrase is decoded again every `PARTIAL_EVERY` of
//! new audio for live words.

pub mod ffi;
pub mod phraser;

use std::path::PathBuf;
use std::sync::Arc;

use crate::engine::{Engine, EngineError, SAMPLE_RATE, Update};
use ffi::{Model, Shim};
use phraser::{Phraser, Step};

/// New audio between two partial decodes of the open phrase, at least.
const PARTIAL_EVERY: usize = SAMPLE_RATE as usize; // 1 s

/// A partial waits for at least this many times the last decode's time
/// of new audio, so a slow model spends at most half the CPU on partials
/// and never falls behind the speaker.
const PARTIAL_COST_FACTOR: u32 = 2;

/// Samples of new audio before the next partial, after a decode that took
/// `last`.
pub fn partial_gap(last: std::time::Duration) -> usize {
    let paced = (last * PARTIAL_COST_FACTOR).as_secs_f64() * f64::from(SAMPLE_RATE);
    PARTIAL_EVERY.max(paced as usize)
}

/// Whisper's languages (whisper.cpp `g_lang`), for `Languages`.
pub const LANGUAGES: &[&str] = &[
    "en", "zh", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl", "ca", "nl", "ar", "sv", "it",
    "id", "hi", "fi", "vi", "he", "uk", "el", "ms", "cs", "ro", "da", "hu", "ta", "no", "th", "ur",
    "hr", "bg", "lt", "la", "mi", "ml", "cy", "sk", "te", "fa", "lv", "bn", "sr", "az", "sl", "kn",
    "et", "mk", "br", "eu", "is", "hy", "ne", "mn", "bs", "kk", "sq", "sw", "gl", "mr", "pa", "si",
    "km", "sn", "yo", "so", "af", "oc", "ka", "be", "tg", "sd", "gu", "am", "yi", "lo", "uz", "fo",
    "ht", "ps", "tk", "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln",
    "ha", "ba", "jw", "su", "yue",
];

pub struct Whisper {
    name: String,
    library: PathBuf,
    model_path: PathBuf,
    threads: usize,
    model: Option<Model>,
    language: String,
    phraser: Phraser,
    phrase: u32,
    /// How long the last decode took.
    last_decode: std::time::Duration,
    /// Partial decodes on (off makes only Finals, at pauses).
    pub partials: bool,
}

/// CPU threads for decoding: all cores but two, at least one.
pub fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .saturating_sub(2)
        .max(1)
}

/// Whisper writes these for silence or noise; they are not words.
fn is_noise(text: &str) -> bool {
    let t = text.trim();
    t.is_empty()
        || (t.starts_with('[') && t.ends_with(']'))
        || (t.starts_with('(') && t.ends_with(')'))
        || (t.starts_with('*') && t.ends_with('*'))
}

impl Whisper {
    pub fn new(name: String, library: PathBuf, model_path: PathBuf) -> Self {
        Self {
            name,
            library,
            model_path,
            threads: default_threads(),
            model: None,
            language: "auto".into(),
            phraser: Phraser::default(),
            phrase: 0,
            last_decode: std::time::Duration::ZERO,
            partials: true,
        }
    }

    pub fn load(&mut self) -> Result<(), EngineError> {
        if self.model.is_some() {
            return Ok(());
        }
        if !self.model_path.is_file() {
            return Err(EngineError::NoModel(format!(
                "no Whisper model at {}",
                self.model_path.display()
            )));
        }
        let shim = Arc::new(Shim::open(&self.library).map_err(EngineError::NoModel)?);
        self.model = Some(shim.load(&self.model_path).map_err(EngineError::Failed)?);
        Ok(())
    }

    fn decode(&self) -> Result<String, EngineError> {
        let model = self
            .model
            .as_ref()
            .ok_or_else(|| EngineError::Failed("model not loaded".into()))?;
        let (text, _used) = model
            .transcribe(self.phraser.audio(), &self.language, self.threads)
            .map_err(EngineError::Failed)?;
        Ok(if is_noise(&text) {
            String::new()
        } else {
            text.trim().to_owned()
        })
    }

    /// Decodes the open phrase as its Final and starts the next one.
    fn final_update(&mut self) -> Result<Vec<Update>, EngineError> {
        let text = self.decode()?;
        let end = self.phraser.end();
        self.phraser.close();
        let phrase = self.phrase;
        self.phrase += 1;
        Ok(if text.is_empty() {
            Vec::new()
        } else {
            vec![Update::Final {
                phrase,
                text,
                end: Some(end),
            }]
        })
    }
}

impl Engine for Whisper {
    fn name(&self) -> &str {
        &self.name
    }

    fn streaming(&self) -> bool {
        self.partials
    }

    fn set_language(&mut self, language: &str) {
        let primary = language
            .split(['-', '_'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        self.language = if primary.is_empty() {
            "auto".into()
        } else {
            primary
        };
    }

    fn begin(&mut self) -> Result<(), EngineError> {
        self.load()?;
        self.phraser = Phraser::default();
        self.phrase = 0;
        Ok(())
    }

    fn push_audio(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        self.phraser.push(samples);
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<Update>, EngineError> {
        let every = if self.partials {
            partial_gap(self.last_decode)
        } else {
            0
        };
        match self.phraser.step(every) {
            Step::Nothing => Ok(Vec::new()),
            Step::Final => self.final_update(),
            Step::Partial => {
                let text = self.decode()?;
                self.phraser.decoded();
                Ok(if text.is_empty() {
                    Vec::new()
                } else {
                    vec![Update::Partial {
                        phrase: self.phrase,
                        text,
                    }]
                })
            }
        }
    }

    fn finish(&mut self) -> Result<Vec<Update>, EngineError> {
        if !self.phraser.has_speech() {
            return Ok(Vec::new());
        }
        self.final_update()
    }

    fn cancel(&mut self) {
        self.phraser = Phraser::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_markers_are_not_words() {
        for t in ["[BLANK_AUDIO]", " (music) ", "*cough*", "  "] {
            assert!(is_noise(t), "{t}");
        }
        assert!(!is_noise("Hello (there)"));
    }

    #[test]
    fn slow_decodes_space_out_partials() {
        use std::time::Duration;
        assert_eq!(partial_gap(Duration::ZERO), 16_000);
        assert_eq!(partial_gap(Duration::from_millis(400)), 16_000);
        assert_eq!(partial_gap(Duration::from_millis(1500)), 48_000);
    }

    #[test]
    fn a_missing_model_is_no_model() {
        let mut w = Whisper::new(
            "whisper-base".into(),
            "/x.so".into(),
            "/nonexistent.bin".into(),
        );
        assert_eq!(w.begin().unwrap_err().code(), "no-model");
    }

    #[test]
    fn languages_reduce_to_whisper_codes() {
        let mut w = Whisper::new("w".into(), "/x.so".into(), "/m".into());
        w.set_language("de-CH");
        assert_eq!(w.language, "de");
        w.set_language("");
        assert_eq!(w.language, "auto");
        assert_eq!(LANGUAGES.len(), 100);
    }
}
