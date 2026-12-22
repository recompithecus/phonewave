//! sherpa-onnx engines, through `shim/sherpa-shim.c`.
//!
//! - `SherpaOffline`: whole-window transducers (Parakeet TDT). The
//!   `Phraser` cuts phrases at pauses, like Whisper.
//! - `SherpaOnline`: streaming transducers (Zipformer). The
//!   model finds phrase ends itself; between them its text is the live
//!   words.

pub mod ffi;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::engine::{Engine, EngineError, Update, cpu_threads};
use crate::phraser::{Phraser, Step, partial_gap};
use ffi::{Files, Offline, Online, Shim, Stream};

/// What a sherpa-onnx model folder holds and how to run it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Model {
    pub dir: PathBuf,
    pub streaming: bool,
    /// sherpa-onnx's `model_type` ("nemo_transducer"; empty: from metadata).
    pub model_type: String,
    /// encoder, decoder, joiner, tokens: file names in `dir`.
    pub files: [String; 4],
}

impl Model {
    fn files(&self) -> Result<Files, EngineError> {
        let names = [
            &*self.files[0],
            &*self.files[1],
            &*self.files[2],
            &*self.files[3],
        ];
        Files::new(&self.dir, names, &self.model_type).map_err(EngineError::NoModel)
    }

    pub fn is_installed(&self) -> bool {
        self.files.iter().all(|f| self.dir.join(f).is_file())
    }
}

fn shim(library: &std::path::Path) -> Result<Arc<Shim>, EngineError> {
    Shim::open(library)
        .map(Arc::new)
        .map_err(EngineError::NoModel)
}

pub struct SherpaOffline {
    name: String,
    library: PathBuf,
    model: Model,
    recognizer: Option<Offline>,
    phraser: Phraser,
    phrase: u32,
    last_decode: Duration,
    pub partials: bool,
}

impl SherpaOffline {
    pub fn new(name: String, library: PathBuf, model: Model) -> Self {
        Self {
            name,
            library,
            model,
            recognizer: None,
            phraser: Phraser::default(),
            phrase: 0,
            last_decode: Duration::ZERO,
            partials: true,
        }
    }

    fn decode(&mut self) -> Result<String, EngineError> {
        let rec = self
            .recognizer
            .as_ref()
            .ok_or_else(|| EngineError::Failed("model not loaded".into()))?;
        let started = Instant::now();
        let text = rec
            .decode(self.phraser.audio())
            .map_err(EngineError::Failed)?;
        self.last_decode = started.elapsed();
        Ok(text.trim().to_owned())
    }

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

impl Engine for SherpaOffline {
    fn name(&self) -> &str {
        &self.name
    }

    fn streaming(&self) -> bool {
        self.partials
    }

    fn begin(&mut self) -> Result<(), EngineError> {
        if self.recognizer.is_none() {
            let files = self.model.files()?;
            let rec = Offline::new(shim(&self.library)?, &files, cpu_threads())
                .map_err(EngineError::Failed)?;
            self.recognizer = Some(rec);
        }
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

pub struct SherpaOnline {
    name: String,
    library: PathBuf,
    model: Model,
    // Field order: the stream drops before its recognizer.
    stream: Option<Stream>,
    recognizer: Option<Online>,
    phrase: u32,
    pushed: u64,
    pending: Vec<Update>,
    last_partial: String,
}

impl SherpaOnline {
    pub fn new(name: String, library: PathBuf, model: Model) -> Self {
        Self {
            name,
            library,
            model,
            stream: None,
            recognizer: None,
            phrase: 0,
            pushed: 0,
            pending: Vec::new(),
            last_partial: String::new(),
        }
    }

    fn stream(&mut self) -> Result<&mut Stream, EngineError> {
        self.stream
            .as_mut()
            .ok_or_else(|| EngineError::Failed("no stream started".into()))
    }

    /// The utterance ended: its text is a Final; the stream starts over.
    fn close_phrase(&mut self) -> Result<(), EngineError> {
        // Some models end an utterance with the next one's first mark
        // (". Fail again"); a phrase never starts with punctuation.
        let text = self.stream()?.text();
        let text = text
            .trim_start_matches(|c: char| c.is_ascii_punctuation() || c.is_whitespace())
            .trim_end()
            .to_owned();
        self.stream()?.reset();
        self.last_partial.clear();
        if !text.is_empty() {
            self.pending.push(Update::Final {
                phrase: self.phrase,
                text,
                end: Some(self.pushed),
            });
            self.phrase += 1;
        }
        Ok(())
    }
}

impl Engine for SherpaOnline {
    fn name(&self) -> &str {
        &self.name
    }

    fn streaming(&self) -> bool {
        true
    }

    fn begin(&mut self) -> Result<(), EngineError> {
        self.stream = None;
        if self.recognizer.is_none() {
            let files = self.model.files()?;
            let rec = Online::new(shim(&self.library)?, &files, cpu_threads())
                .map_err(EngineError::Failed)?;
            self.recognizer = Some(rec);
        }
        let rec = self.recognizer.as_ref().expect("loaded above");
        self.stream = Some(rec.stream().map_err(EngineError::Failed)?);
        self.phrase = 0;
        self.pushed = 0;
        self.pending.clear();
        self.last_partial.clear();
        Ok(())
    }

    fn push_audio(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        self.pushed += samples.len() as u64;
        if self.stream()?.feed(samples) {
            self.close_phrase()?;
        }
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<Update>, EngineError> {
        let mut out = std::mem::take(&mut self.pending);
        let text = self.stream()?.text().trim().to_owned();
        if !text.is_empty() && text != self.last_partial {
            out.push(Update::Partial {
                phrase: self.phrase,
                text: text.clone(),
            });
            self.last_partial = text;
        }
        Ok(out)
    }

    fn finish(&mut self) -> Result<Vec<Update>, EngineError> {
        self.stream()?.finish();
        self.close_phrase()?;
        self.stream = None;
        Ok(std::mem::take(&mut self.pending))
    }

    fn cancel(&mut self) {
        self.stream = None;
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(streaming: bool) -> Model {
        Model {
            dir: "/nonexistent".into(),
            streaming,
            model_type: String::new(),
            files: ["e.onnx", "d.onnx", "j.onnx", "tokens.txt"].map(String::from),
        }
    }

    #[test]
    fn missing_files_are_no_model() {
        assert!(!model(false).is_installed());
        let mut off = SherpaOffline::new("p".into(), "/x.so".into(), model(false));
        assert_eq!(off.begin().unwrap_err().code(), "no-model");
        let mut on = SherpaOnline::new("z".into(), "/x.so".into(), model(true));
        assert_eq!(on.begin().unwrap_err().code(), "no-model");
    }
}
