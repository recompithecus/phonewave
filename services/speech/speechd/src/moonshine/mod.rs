//! The on-device engine: Moonshine streaming models on the CPU.
//!
//! The library and model load on the first `begin` and stay loaded while
//! speechd runs; speechd exits when idle, which frees them.

pub mod ffi;

use std::path::{Path, PathBuf};

use crate::engine::{Engine, EngineError, Update};
use ffi::{Api, Line};

/// A Moonshine model size speechd knows how to load.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Size {
    Medium,
    Small,
}

impl Size {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "medium" => Some(Self::Medium),
            "small" => Some(Self::Small),
            _ => None,
        }
    }

    pub fn arch(self) -> u32 {
        match self {
            Self::Medium => ffi::ARCH_MEDIUM_STREAMING,
            Self::Small => ffi::ARCH_SMALL_STREAMING,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Medium => "medium",
            Self::Small => "small",
        }
    }
}

struct Loaded {
    api: Api,
    transcriber: i32,
}

impl Drop for Loaded {
    fn drop(&mut self) {
        self.api.free_transcriber(self.transcriber);
    }
}

pub struct Moonshine {
    library: PathBuf,
    model_dir: PathBuf,
    size: Size,
    name: String,
    loaded: Option<Loaded>,
    stream: Option<i32>,
    tracker: LineTracker,
}

impl Moonshine {
    pub fn new(library: PathBuf, model_dir: PathBuf, size: Size) -> Self {
        Self {
            name: format!("moonshine-{}", size.as_str()),
            library,
            model_dir,
            size,
            loaded: None,
            stream: None,
            tracker: LineTracker::default(),
        }
    }

    /// Opens the library and loads the model, if not yet done.
    pub fn load(&mut self) -> Result<(), EngineError> {
        if self.loaded.is_some() {
            return Ok(());
        }
        if !self.model_dir.join("tokenizer.bin").is_file() {
            return Err(EngineError::NoModel(format!(
                "no Moonshine model in {}",
                self.model_dir.display()
            )));
        }
        let api = Api::open(&self.library).map_err(EngineError::NoModel)?;
        let transcriber = api
            .load_transcriber(&self.model_dir, self.size.arch())
            .map_err(EngineError::Failed)?;
        self.loaded = Some(Loaded { api, transcriber });
        Ok(())
    }

    fn handles(&self) -> Result<(&Api, i32, i32), EngineError> {
        let loaded = self.loaded.as_ref();
        match (loaded, self.stream) {
            (Some(l), Some(s)) => Ok((&l.api, l.transcriber, s)),
            _ => Err(EngineError::Failed("no stream started".into())),
        }
    }

    /// Runs the model; `lines` returns the raw lines for the benchmark.
    pub fn lines(&mut self, flags: u32) -> Result<Vec<Line>, EngineError> {
        let (api, t, s) = self.handles()?;
        api.transcribe(t, s, flags).map_err(EngineError::Failed)
    }

    /// Stops the stream and returns its final raw lines (benchmark).
    pub fn drain_lines(&mut self) -> Result<Vec<Line>, EngineError> {
        let (api, t, s) = self.handles()?;
        api.stop_stream(t, s).map_err(EngineError::Failed)?;
        let lines = api.transcribe(t, s, 0).map_err(EngineError::Failed)?;
        self.close_stream();
        Ok(lines)
    }

    fn close_stream(&mut self) {
        if let (Some(l), Some(s)) = (self.loaded.as_ref(), self.stream.take()) {
            l.api.free_stream(l.transcriber, s);
        }
    }

    pub fn model_dir(&self) -> &Path {
        &self.model_dir
    }
}

impl Engine for Moonshine {
    fn name(&self) -> &str {
        &self.name
    }

    fn streaming(&self) -> bool {
        true
    }

    fn begin(&mut self) -> Result<(), EngineError> {
        self.load()?;
        self.close_stream();
        let l = self.loaded.as_ref().expect("loaded above");
        let stream = l
            .api
            .create_stream(l.transcriber)
            .map_err(EngineError::Failed)?;
        self.stream = Some(stream);
        l.api
            .start_stream(l.transcriber, stream)
            .map_err(EngineError::Failed)?;
        self.tracker = LineTracker::default();
        Ok(())
    }

    fn push_audio(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        let (api, t, s) = self.handles()?;
        api.add_audio(t, s, samples).map_err(EngineError::Failed)
    }

    fn poll(&mut self) -> Result<Vec<Update>, EngineError> {
        let lines = self.lines(0)?;
        Ok(self.tracker.updates(&lines))
    }

    fn finish(&mut self) -> Result<Vec<Update>, EngineError> {
        let (api, t, s) = self.handles()?;
        api.stop_stream(t, s).map_err(EngineError::Failed)?;
        let lines = api.transcribe(t, s, 0).map_err(EngineError::Failed)?;
        let mut updates = self.tracker.updates(&lines);
        updates.extend(self.tracker.close_open());
        self.close_stream();
        Ok(updates)
    }

    fn cancel(&mut self) {
        if let Ok((api, t, s)) = self.handles() {
            let _ = api.stop_stream(t, s);
        }
        self.close_stream();
    }
}

/// Turns Moonshine's growing list of lines into partial and final updates.
/// Line `i` is phrase `i`. Empty lines (speech the model could not read) are
/// never sent; a phrase is sent `Final` once.
#[derive(Debug, Default)]
pub struct LineTracker {
    finalised: usize,
    last_partial: Option<(usize, String)>,
}

impl LineTracker {
    pub fn updates(&mut self, lines: &[Line]) -> Vec<Update> {
        let mut out = Vec::new();
        for (index, line) in lines.iter().enumerate().skip(self.finalised) {
            let phrase = index as u32;
            let text = line.text.trim();
            if line.complete {
                if !text.is_empty() {
                    let end = ((line.start_time + line.duration).max(0.0)
                        * crate::engine::SAMPLE_RATE as f32) as u64;
                    out.push(Update::Final {
                        phrase,
                        text: text.to_owned(),
                        end: Some(end),
                    });
                }
                self.finalised = index + 1;
                self.last_partial = None;
                continue;
            }
            let same = matches!(&self.last_partial, Some((i, t)) if *i == index && t == text);
            if !text.is_empty() && !same {
                out.push(Update::Partial {
                    phrase,
                    text: text.to_owned(),
                });
                self.last_partial = Some((index, text.to_owned()));
            }
        }
        out
    }

    /// Sends the last partial as final, for a stream that ended mid-phrase.
    pub fn close_open(&mut self) -> Vec<Update> {
        match self.last_partial.take() {
            Some((index, text)) if index >= self.finalised => {
                self.finalised = index + 1;
                vec![Update::Final {
                    phrase: index as u32,
                    text,
                    end: None,
                }]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, complete: bool) -> Line {
        Line {
            text: text.into(),
            start_time: 0.0,
            duration: 0.0,
            complete,
            text_changed: true,
            latency_ms: 0,
        }
    }

    #[test]
    fn partials_then_one_final_per_phrase() {
        let mut t = LineTracker::default();
        assert_eq!(
            t.updates(&[line("hello", false)]),
            vec![Update::Partial {
                phrase: 0,
                text: "hello".into()
            }]
        );
        assert_eq!(t.updates(&[line("hello", false)]), vec![]);
        assert_eq!(
            t.updates(&[line("Hello world.", true), line(" next", false)]),
            vec![
                Update::Final {
                    phrase: 0,
                    text: "Hello world.".into(),
                    end: Some(0),
                },
                Update::Partial {
                    phrase: 1,
                    text: "next".into()
                },
            ]
        );
        assert_eq!(
            t.updates(&[line("Hello world.", true), line("next", false)]),
            vec![]
        );
    }

    #[test]
    fn empty_lines_are_skipped() {
        let mut t = LineTracker::default();
        assert_eq!(t.updates(&[line("", true), line("", false)]), vec![]);
        assert_eq!(
            t.updates(&[line("", true), line("ok", true)]),
            vec![Update::Final {
                phrase: 1,
                text: "ok".into(),
                end: Some(0),
            }]
        );
    }

    #[test]
    fn close_open_finalises_the_last_partial_once() {
        let mut t = LineTracker::default();
        t.updates(&[line("half a", false)]);
        assert_eq!(
            t.close_open(),
            vec![Update::Final {
                phrase: 0,
                text: "half a".into(),
                end: None,
            }]
        );
        assert_eq!(t.close_open(), vec![]);
    }

    #[test]
    fn a_missing_model_reports_no_model() {
        let mut m = Moonshine::new(
            "/nonexistent.so".into(),
            "/nonexistent".into(),
            Size::Medium,
        );
        assert_eq!(m.begin().unwrap_err().code(), "no-model");
    }
}
