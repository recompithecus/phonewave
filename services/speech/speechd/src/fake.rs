//! A scripted engine for tests: it "hears" sample values and can fail at a
//! chosen step, to test the fallback stack and the session loop.

use std::sync::{Arc, Mutex};

use crate::engine::{Engine, EngineError, Update};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailAt {
    Never,
    Begin,
    /// The push that takes the total past this many samples.
    PushAfter(usize),
    /// The nth poll (from 1).
    Poll(usize),
    Finish,
}

/// What the engine saw, readable after it moved into a chain.
#[derive(Debug, Default)]
pub struct Seen {
    pub audio: Vec<f32>,
    pub begins: usize,
    pub cancels: usize,
}

pub struct Fake {
    name: String,
    fail: FailAt,
    error: EngineError,
    polls: usize,
    /// A phrase ends at every sample equal to this value (`1.0` by default).
    pub marker: f32,
    stream: Vec<f32>,
    finalised: usize,
    pub seen: Arc<Mutex<Seen>>,
}

impl Fake {
    pub fn new(name: &str, fail: FailAt) -> Self {
        Self {
            name: name.into(),
            fail,
            error: EngineError::Unavailable(format!("{name} is down")),
            polls: 0,
            marker: 1.0,
            stream: Vec::new(),
            finalised: 0,
            seen: Arc::default(),
        }
    }

    pub fn with_error(mut self, error: EngineError) -> Self {
        self.error = error;
        self
    }

    /// Phrases: runs of samples between markers. A finished phrase's text
    /// is its sample count, like `"3 samples"`.
    fn phrases(&self, closing: bool) -> Vec<Update> {
        let mut out = Vec::new();
        let mut start = 0;
        let mut phrase = 0u32;
        for (i, s) in self.stream.iter().enumerate() {
            if *s == self.marker {
                if phrase as usize >= self.finalised {
                    out.push(Update::Final {
                        phrase,
                        text: format!("{} samples", i - start),
                        end: Some(i as u64 + 1),
                    });
                }
                phrase += 1;
                start = i + 1;
            }
        }
        let open = self.stream.len() - start;
        if open > 0 && phrase as usize >= self.finalised {
            let text = format!("{open} samples");
            out.push(if closing {
                Update::Final {
                    phrase,
                    text,
                    end: None,
                }
            } else {
                Update::Partial { phrase, text }
            });
        }
        out
    }

    fn note_finals(&mut self, updates: &[Update]) {
        for u in updates {
            if let Update::Final { phrase, .. } = u {
                self.finalised = self.finalised.max(*phrase as usize + 1);
            }
        }
    }
}

impl Engine for Fake {
    fn name(&self) -> &str {
        &self.name
    }

    fn streaming(&self) -> bool {
        true
    }

    fn begin(&mut self) -> Result<(), EngineError> {
        self.seen.lock().unwrap().begins += 1;
        self.stream.clear();
        self.finalised = 0;
        if self.fail == FailAt::Begin {
            return Err(self.error.clone());
        }
        Ok(())
    }

    fn push_audio(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        if let FailAt::PushAfter(n) = self.fail
            && self.stream.len() + samples.len() > n
        {
            return Err(self.error.clone());
        }
        self.stream.extend_from_slice(samples);
        self.seen.lock().unwrap().audio.extend_from_slice(samples);
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<Update>, EngineError> {
        self.polls += 1;
        if self.fail == FailAt::Poll(self.polls) {
            return Err(self.error.clone());
        }
        let out = self.phrases(false);
        self.note_finals(&out);
        Ok(out)
    }

    fn finish(&mut self) -> Result<Vec<Update>, EngineError> {
        if self.fail == FailAt::Finish {
            return Err(self.error.clone());
        }
        let out = self.phrases(true);
        self.note_finals(&out);
        Ok(out)
    }

    fn cancel(&mut self) {
        self.seen.lock().unwrap().cancels += 1;
    }
}
