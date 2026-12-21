//! The fallback stack: one dictation runs on the first entry that works.
//!
//! The chain keeps every sample since the last finished phrase. When the
//! serving engine fails (unreachable, auth, timeout, engine error) at any
//! point, the chain moves to the next entry and sends it that same audio, so
//! the user loses no words. Phrase numbers are the chain's own: a phrase
//! interrupted by a failure keeps its number on the next engine.

use std::collections::HashMap;

use crate::engine::{Engine, EngineError, Update, tidy};

/// One configured engine, ready to run.
pub struct Entry {
    pub label: String,
    pub engine: Box<dyn Engine>,
}

/// Something the chain reports while it runs.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A phrase update, with the label of the entry that produced it.
    Text { update: Update, engine: String },
    /// The serving entry failed and `to` took over.
    Failover {
        from: String,
        to: String,
        error: EngineError,
    },
}

/// Every entry failed; one error per entry tried, in order.
#[derive(Clone, Debug, PartialEq)]
pub struct AllFailed(pub Vec<(String, EngineError)>);

impl AllFailed {
    /// The code of the last entry's failure: the one closest to the phone.
    pub fn code(&self) -> &'static str {
        self.0.last().map_or("no-model", |(_, e)| e.code())
    }

    pub fn message(&self) -> String {
        if self.0.is_empty() {
            return "no engine is configured".into();
        }
        let parts: Vec<String> = self.0.iter().map(|(l, e)| format!("{l}: {e}")).collect();
        parts.join("; ")
    }
}

pub struct Chain {
    entries: Vec<Entry>,
    index: usize,
    /// Samples from the last committed phrase end to now.
    audio: Vec<f32>,
    /// Absolute sample number of `audio[0]`.
    base: u64,
    /// Absolute sample number where the serving engine's stream began.
    origin: u64,
    /// Engine phrase number to chain phrase number, for the serving engine.
    phrases: HashMap<u32, u32>,
    next_phrase: u32,
    committed_phrases: u32,
    failures: Vec<(String, EngineError)>,
}

impl Chain {
    pub fn new(entries: Vec<Entry>) -> Self {
        Self {
            entries,
            index: 0,
            audio: Vec::new(),
            base: 0,
            origin: 0,
            phrases: HashMap::new(),
            next_phrase: 0,
            committed_phrases: 0,
            failures: Vec::new(),
        }
    }

    /// Gives the entries back, to keep loaded models for the next session.
    pub fn into_entries(self) -> Vec<Entry> {
        self.entries
    }

    /// Tells every entry the session's language.
    pub fn set_language(&mut self, language: &str) {
        for entry in &mut self.entries {
            entry.engine.set_language(language);
        }
    }

    /// The label of the entry serving now.
    pub fn serving(&self) -> Option<&str> {
        self.entries.get(self.index).map(|e| e.label.as_str())
    }

    pub fn streaming(&self) -> bool {
        self.entries
            .get(self.index)
            .is_some_and(|e| e.engine.streaming())
    }

    /// Starts the first entry that begins; failures before it come back as
    /// events.
    pub fn begin(&mut self) -> Result<Vec<Event>, AllFailed> {
        self.index = 0;
        let Some(first) = self.entries.first_mut() else {
            return Err(AllFailed(Vec::new()));
        };
        match first.engine.begin() {
            Ok(()) => Ok(Vec::new()),
            Err(error) => self.advance(error),
        }
    }

    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<Event>, AllFailed> {
        self.audio.extend_from_slice(samples);
        match self.current()?.push_audio(samples) {
            Ok(()) => Ok(Vec::new()),
            Err(error) => self.fail(error),
        }
    }

    pub fn poll(&mut self) -> Result<Vec<Event>, AllFailed> {
        match self.current()?.poll() {
            Ok(updates) => Ok(self.text(updates)),
            Err(error) => self.fail(error),
        }
    }

    /// Ends the dictation: every open phrase comes back final. A failure
    /// here also falls through to the next entry with the same audio.
    pub fn finish(&mut self) -> Result<Vec<Event>, AllFailed> {
        let mut events = Vec::new();
        loop {
            match self.current()?.finish() {
                Ok(updates) => {
                    events.extend(self.text(updates));
                    return Ok(events);
                }
                Err(error) => events.extend(self.fail(error)?),
            }
        }
    }

    pub fn cancel(&mut self) {
        if let Some(entry) = self.entries.get_mut(self.index) {
            entry.engine.cancel();
        }
    }

    fn current(&mut self) -> Result<&mut Box<dyn Engine>, AllFailed> {
        match self.entries.get_mut(self.index) {
            Some(entry) => Ok(&mut entry.engine),
            None => Err(AllFailed(std::mem::take(&mut self.failures))),
        }
    }

    fn text(&mut self, updates: Vec<Update>) -> Vec<Event> {
        let label = self.entries[self.index].label.clone();
        let mut out = Vec::with_capacity(updates.len());
        for update in updates {
            let update = match update {
                Update::Partial { phrase, text } => Update::Partial {
                    phrase: self.map(phrase),
                    text: tidy(&text),
                },
                Update::Final { phrase, text, end } => {
                    let phrase = self.map(phrase);
                    self.commit(end);
                    self.committed_phrases = self.committed_phrases.max(phrase + 1);
                    Update::Final {
                        phrase,
                        text: tidy(&text),
                        end,
                    }
                }
            };
            out.push(Event::Text {
                update,
                engine: label.clone(),
            });
        }
        out
    }

    fn map(&mut self, engine_phrase: u32) -> u32 {
        *self.phrases.entry(engine_phrase).or_insert_with(|| {
            let id = self.next_phrase;
            self.next_phrase += 1;
            id
        })
    }

    /// Drops audio up to a finished phrase's end; it never needs re-sending.
    fn commit(&mut self, end: Option<u64>) {
        let now = self.base + self.audio.len() as u64;
        let end = end.map_or(now, |e| (self.origin + e).clamp(self.base, now));
        self.audio.drain(..(end - self.base) as usize);
        self.base = end;
    }

    /// The serving entry failed mid-stream: cancel it and move on.
    fn fail(&mut self, error: EngineError) -> Result<Vec<Event>, AllFailed> {
        if let Some(entry) = self.entries.get_mut(self.index) {
            entry.engine.cancel();
        }
        self.advance(error)
    }

    /// Records `error` for the serving entry and starts the next entry that
    /// begins and takes the kept audio.
    fn advance(&mut self, mut error: EngineError) -> Result<Vec<Event>, AllFailed> {
        let mut events = Vec::new();
        loop {
            let from = self.entries[self.index].label.clone();
            self.failures.push((from.clone(), error.clone()));
            self.index += 1;
            let Some(next) = self.entries.get_mut(self.index) else {
                return Err(AllFailed(std::mem::take(&mut self.failures)));
            };
            events.push(Event::Failover {
                from,
                to: next.label.clone(),
                error,
            });
            let started = next.engine.begin().and_then(|()| {
                if self.audio.is_empty() {
                    Ok(())
                } else {
                    next.engine.push_audio(&self.audio)
                }
            });
            match started {
                Ok(()) => {
                    self.origin = self.base;
                    self.phrases.clear();
                    self.next_phrase = self.committed_phrases;
                    return Ok(events);
                }
                Err(e) => {
                    next.engine.cancel();
                    error = e;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "chain_tests.rs"]
mod tests;
