//! The Vosk engine: Kaldi models that stream, small (about 40-50 MB per
//! language), on the CPU. Vosk finds phrase ends itself; between them its
//! partial result is the live words. Its text is lower case without
//! punctuation.

pub mod ffi;

use std::path::PathBuf;
use std::sync::Arc;

use crate::engine::{Engine, EngineError, SAMPLE_RATE, Update};
use ffi::{Api, Model, Recognizer};

pub struct Vosk {
    name: String,
    library: PathBuf,
    model_dir: PathBuf,
    model: Option<Arc<Model>>,
    recognizer: Option<Recognizer>,
    phrase: u32,
    pushed: u64,
    pending: Vec<Update>,
    last_partial: String,
    scaled: Vec<f32>,
}

/// True for a Vosk model folder: the current layout (`am/final.mdl`,
/// `conf/`) or the old flat one (`final.mdl` at the top, as in the small
/// Portuguese model).
pub fn is_model_dir(dir: &std::path::Path) -> bool {
    dir.join("am/final.mdl").is_file() || dir.join("final.mdl").is_file()
}

/// The `text` (or `partial`) field of a Vosk JSON result.
pub fn field(json: &str, key: &str) -> String {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .and_then(|v| v.get(key).and_then(|t| t.as_str()).map(str::to_owned))
        .unwrap_or_default()
        .trim()
        .to_owned()
}

impl Vosk {
    pub fn new(name: String, library: PathBuf, model_dir: PathBuf) -> Self {
        Self {
            name,
            library,
            model_dir,
            model: None,
            recognizer: None,
            phrase: 0,
            pushed: 0,
            pending: Vec::new(),
            last_partial: String::new(),
            scaled: Vec::new(),
        }
    }

    fn load(&mut self) -> Result<Arc<Model>, EngineError> {
        if let Some(model) = &self.model {
            return Ok(Arc::clone(model));
        }
        if !is_model_dir(&self.model_dir) {
            return Err(EngineError::NoModel(format!(
                "no Vosk model in {}",
                self.model_dir.display()
            )));
        }
        let api = Arc::new(Api::open(&self.library).map_err(EngineError::NoModel)?);
        let model = Arc::new(Model::load(api, &self.model_dir).map_err(EngineError::Failed)?);
        self.model = Some(Arc::clone(&model));
        Ok(model)
    }

    fn final_text(&mut self, json: String) {
        let text = field(&json, "text");
        self.last_partial.clear();
        if !text.is_empty() {
            self.pending.push(Update::Final {
                phrase: self.phrase,
                text,
                end: Some(self.pushed),
            });
            self.phrase += 1;
        }
    }

    fn recognizer(&mut self) -> Result<&mut Recognizer, EngineError> {
        self.recognizer
            .as_mut()
            .ok_or_else(|| EngineError::Failed("no stream started".into()))
    }
}

impl Engine for Vosk {
    fn name(&self) -> &str {
        &self.name
    }

    fn streaming(&self) -> bool {
        true
    }

    fn begin(&mut self) -> Result<(), EngineError> {
        let model = self.load()?;
        self.recognizer =
            Some(Recognizer::new(model, SAMPLE_RATE as f32).map_err(EngineError::Failed)?);
        self.phrase = 0;
        self.pushed = 0;
        self.pending.clear();
        self.last_partial.clear();
        Ok(())
    }

    fn push_audio(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        // Vosk's float input is on the 16-bit scale.
        let mut scaled = std::mem::take(&mut self.scaled);
        scaled.clear();
        scaled.extend(samples.iter().map(|s| s * 32768.0));
        self.pushed += samples.len() as u64;
        let ended = self.recognizer()?.accept(&scaled);
        self.scaled = scaled;
        if ended {
            let json = self.recognizer()?.result();
            self.final_text(json);
        }
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<Update>, EngineError> {
        let mut out = std::mem::take(&mut self.pending);
        let partial = field(&self.recognizer()?.partial(), "partial");
        if !partial.is_empty() && partial != self.last_partial {
            out.push(Update::Partial {
                phrase: self.phrase,
                text: partial.clone(),
            });
            self.last_partial = partial;
        }
        Ok(out)
    }

    fn finish(&mut self) -> Result<Vec<Update>, EngineError> {
        let json = self.recognizer()?.final_result();
        self.final_text(json);
        self.recognizer = None;
        Ok(std::mem::take(&mut self.pending))
    }

    fn cancel(&mut self) {
        self.recognizer = None;
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_model_layouts_count() {
        let dir = std::env::temp_dir().join(format!("speechd-vosk-layout-{}", std::process::id()));
        for (sub, file) in [("new", "am/final.mdl"), ("flat", "final.mdl")] {
            let p = dir.join(sub).join(file);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"m").unwrap();
            assert!(is_model_dir(&dir.join(sub)), "{sub}");
        }
        assert!(!is_model_dir(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_fields_are_read_and_trimmed() {
        assert_eq!(
            field("{\"text\" : \" hello there \"}", "text"),
            "hello there"
        );
        assert_eq!(field("{\"partial\" : \"\"}", "partial"), "");
        assert_eq!(field("not json", "text"), "");
    }

    #[test]
    fn a_missing_model_is_no_model() {
        let mut v = Vosk::new("vosk".into(), "/x.so".into(), "/nonexistent".into());
        assert_eq!(v.begin().unwrap_err().code(), "no-model");
    }
}
