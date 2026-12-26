//! One-line-per-step session logging for the journal: what ran and when,
//! never what was said. Start, listening (with the load time), engine
//! changes, errors, and one summary line at the end.

use std::time::Instant;

use crate::session::{Mode, Out};

pub struct Journal {
    id: u32,
    started: Instant,
    listening_ms: Option<u128>,
    first_partial_ms: Option<u128>,
    first_final_ms: Option<u128>,
    partials: u32,
    finals: u32,
    final_chars: usize,
    peak_level: f64,
    levels: u32,
    loud_levels: u32,
    engine: String,
    errors: Vec<String>,
    /// Where lines go: stderr (the journal) in speechd, a buffer in tests.
    sink: Box<dyn FnMut(&str) + Send>,
}

/// Level above which a 60 ms window counts as voice in the summary.
const LOUD: f64 = 0.012;

impl Journal {
    pub fn new(id: u32, mode: Mode, language: &str, stack: &[String]) -> Self {
        Self::with_sink(
            id,
            mode,
            language,
            stack,
            Box::new(|line| eprintln!("{line}")),
        )
    }

    pub fn with_sink(
        id: u32,
        mode: Mode,
        language: &str,
        stack: &[String],
        mut sink: Box<dyn FnMut(&str) + Send>,
    ) -> Self {
        sink(&format!(
            "speechd: session {id} start mode={mode:?} language={language} stack={}",
            stack.join(",")
        ));
        Self {
            id,
            started: Instant::now(),
            listening_ms: None,
            first_partial_ms: None,
            first_final_ms: None,
            partials: 0,
            finals: 0,
            final_chars: 0,
            peak_level: 0.0,
            levels: 0,
            loud_levels: 0,
            engine: String::new(),
            errors: Vec::new(),
            sink,
        }
    }

    fn ms(&self) -> u128 {
        self.started.elapsed().as_millis()
    }

    /// Notes one session event (call before it is sent on).
    pub fn note(&mut self, out: &Out) {
        let at = self.ms();
        let id = self.id;
        match out {
            Out::State("listening") if self.listening_ms.is_none() => {
                self.listening_ms = Some(at);
                let engine = if self.engine.is_empty() {
                    "?"
                } else {
                    &self.engine
                };
                let line =
                    format!("speechd: session {id} listening after {at} ms (engine {engine})");
                (self.sink)(&line);
            }
            Out::Serving(label) => self.engine = label.clone(),
            Out::Partial { .. } => {
                self.partials += 1;
                self.first_partial_ms.get_or_insert(at);
            }
            Out::Final { text, .. } => {
                self.finals += 1;
                self.final_chars += text.chars().count();
                self.first_final_ms.get_or_insert(at);
            }
            Out::Level(level) => {
                self.levels += 1;
                self.peak_level = self.peak_level.max(*level);
                if *level >= LOUD {
                    self.loud_levels += 1;
                }
            }
            Out::EngineChanged {
                from,
                to,
                code,
                message,
            } => {
                (self.sink)(&format!(
                    "speechd: session {id} engine {from} -> {to}: {code}: {message}"
                ));
            }
            Out::Error { code, message } => {
                self.errors.push(code.clone());
                (self.sink)(&format!("speechd: session {id} error {code}: {message}"));
            }
            Out::Stopped(reason) => {
                let opt = |v: Option<u128>| v.map_or("-".to_owned(), |ms| format!("{ms} ms"));
                let line = format!(
                    "speechd: session {id} stopped reason={reason} after {at} ms: engine {}, listening at {}, \
                     {} partials (first {}), {} finals (first {}, {} chars), mic peak {:.3}, \
                     {} of {} level windows above {LOUD}",
                    if self.engine.is_empty() {
                        "-"
                    } else {
                        &self.engine
                    },
                    opt(self.listening_ms),
                    self.partials,
                    opt(self.first_partial_ms),
                    self.finals,
                    opt(self.first_final_ms),
                    self.final_chars,
                    self.peak_level,
                    self.loud_levels,
                    self.levels,
                );
                (self.sink)(&line);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_session_logs_start_listening_and_a_summary_without_text() {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink_lines = Arc::clone(&lines);
        let mut j = Journal::with_sink(
            7,
            Mode::Automatic,
            "en",
            &["parakeet-v3".into(), "moonshine-medium".into()],
            Box::new(move |l| sink_lines.lock().unwrap().push(l.to_owned())),
        );
        j.note(&Out::Serving("parakeet-v3".into()));
        j.note(&Out::State("listening"));
        j.note(&Out::Level(0.05));
        j.note(&Out::Level(0.001));
        j.note(&Out::Partial {
            phrase: 0,
            text: "secret words".into(),
            engine: "parakeet-v3".into(),
        });
        j.note(&Out::Final {
            phrase: 0,
            text: "secret words.".into(),
            engine: "parakeet-v3".into(),
        });
        j.note(&Out::Stopped("silence"));
        let lines = lines.lock().unwrap();
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].contains(
            "session 7 start mode=Automatic language=en stack=parakeet-v3,moonshine-medium"
        ));
        assert!(lines[1].contains("listening after") && lines[1].contains("engine parakeet-v3"));
        assert!(
            lines[2].contains("reason=silence")
                && lines[2].contains("1 partials")
                && lines[2].contains("1 finals")
        );
        assert!(lines[2].contains("13 chars") && lines[2].contains("1 of 2 level windows"));
        assert!(
            lines.iter().all(|l| !l.contains("secret")),
            "no text content in the journal"
        );
    }
}
