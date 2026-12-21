//! One dictation: mic → fallback stack → phrase events, on its own thread.
//!
//! The session opens the mic after an engine is ready and closes it before
//! the last phrase is finished, so the mic is open only while the user can
//! speak. It ends on Stop, Cancel, silence, a lost mic, or when every engine
//! failed.

use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::time::{Duration, Instant};

use crate::capture::{AudioSource, Captured, level};
use crate::chain::{AllFailed, Chain, Event};
use crate::engine::{SAMPLE_RATE, Update};

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// End by itself after this long without new words (decision 9: 8 s).
    pub silence: Duration,
    /// How often the engine runs over new audio.
    pub interval: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            silence: Duration::from_secs(8),
            interval: Duration::from_millis(200),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Stop,
    Cancel,
}

/// What the session tells the D-Bus side.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    State(&'static str),
    Serving(String),
    Partial {
        phrase: u32,
        text: String,
        engine: String,
    },
    Final {
        phrase: u32,
        text: String,
        engine: String,
    },
    Level(f64),
    EngineChanged {
        from: String,
        to: String,
        code: String,
        message: String,
    },
    Error {
        code: String,
        message: String,
    },
    Stopped(&'static str),
}

/// Samples per waveform bar: one bar per 60 ms.
const LEVEL_WINDOW: usize = SAMPLE_RATE as usize * 60 / 1000;
const TICK: Duration = Duration::from_millis(20);

/// RMS above which a whole-phrase engine's session counts the mic as
/// hearing a voice. A streaming engine's words say that better; a remote
/// engine sends no words until the end, so without this its session would
/// hit the silence stop while the user talks. Opinion: room noise on asama
/// measured 0.000-0.006, speech nearby 0.01-0.06 (2026-12-21).
const VOICE_LEVEL: f64 = 0.015;

/// True when the silence timer should restart for this chunk.
pub fn heard_voice(streaming: bool, samples: &[f32]) -> bool {
    !streaming && level(samples) >= VOICE_LEVEL
}

enum End {
    Finish(&'static str),
    Cancel,
    /// Ends without finishing: nothing was heard (the mic did not open).
    Abort(&'static str),
    Failed(AllFailed),
}

struct Run<'a> {
    chain: Chain,
    emit: &'a mut dyn FnMut(Out),
    serving: Option<String>,
    last_words: Instant,
}

impl Run<'_> {
    /// Sends chain events; returns true when any words came.
    fn send(&mut self, events: Vec<Event>) -> bool {
        let mut words = false;
        for event in events {
            match event {
                Event::Failover { from, to, error } => (self.emit)(Out::EngineChanged {
                    from,
                    to,
                    code: error.code().into(),
                    message: error.message().into(),
                }),
                Event::Text { update, engine } => {
                    words = true;
                    (self.emit)(match update {
                        Update::Partial { phrase, text } => Out::Partial {
                            phrase,
                            text,
                            engine,
                        },
                        Update::Final { phrase, text, .. } => Out::Final {
                            phrase,
                            text,
                            engine,
                        },
                    });
                }
            }
        }
        if words {
            self.last_words = Instant::now();
        }
        let now = self.chain.serving().map(str::to_owned);
        if now != self.serving {
            self.serving = now.clone();
            (self.emit)(Out::Serving(now.unwrap_or_default()));
        }
        words
    }

    fn step(&mut self, result: Result<Vec<Event>, AllFailed>) -> Option<End> {
        match result {
            Ok(events) => {
                self.send(events);
                None
            }
            Err(all) => Some(End::Failed(all)),
        }
    }
}

/// Runs one session to its end and gives the chain back.
pub fn run(
    chain: Chain,
    source: &dyn AudioSource,
    control: Receiver<Control>,
    options: Options,
    emit: &mut dyn FnMut(Out),
) -> Chain {
    emit(Out::State("starting"));
    let mut run = Run {
        chain,
        emit,
        serving: None,
        last_words: Instant::now(),
    };
    let end = match run.chain.begin() {
        Err(all) => End::Failed(all),
        Ok(events) => {
            run.send(events);
            listen(&mut run, source, &control, options)
        }
    };
    close(&mut run, end);
    run.chain
}

fn listen(
    run: &mut Run,
    source: &dyn AudioSource,
    control: &Receiver<Control>,
    options: Options,
) -> End {
    let (tx, rx) = channel();
    let guard = match source.open(tx) {
        Ok(guard) => guard,
        Err(why) => {
            (run.emit)(Out::Error {
                code: "mic-unavailable".into(),
                message: why,
            });
            return End::Abort("error");
        }
    };
    (run.emit)(Out::State("listening"));
    run.last_words = Instant::now();
    let mut last_poll = Instant::now();
    let mut window: Vec<f32> = Vec::with_capacity(LEVEL_WINDOW);
    let end = loop {
        match control.try_recv() {
            Ok(Control::Stop) | Err(TryRecvError::Disconnected) => break End::Finish("stopped"),
            Ok(Control::Cancel) => break End::Cancel,
            Err(TryRecvError::Empty) => {}
        }
        match rx.recv_timeout(TICK) {
            Ok(Captured::Audio(samples)) => {
                for chunk in samples.chunks(LEVEL_WINDOW) {
                    window.extend_from_slice(chunk);
                    if window.len() >= LEVEL_WINDOW {
                        (run.emit)(Out::Level(level(&window)));
                        window.clear();
                    }
                }
                if heard_voice(run.chain.streaming(), &samples) {
                    run.last_words = Instant::now();
                }
                let pushed = run.chain.push(&samples);
                if let Some(end) = run.step(pushed) {
                    break end;
                }
            }
            Ok(Captured::Ended(why)) => {
                (run.emit)(Out::Error {
                    code: "mic-unavailable".into(),
                    message: why,
                });
                break End::Finish("error");
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break End::Finish("error"),
        }
        if last_poll.elapsed() >= options.interval {
            last_poll = Instant::now();
            let polled = run.chain.poll();
            if let Some(end) = run.step(polled) {
                break end;
            }
        }
        if run.last_words.elapsed() >= options.silence {
            break End::Finish("silence");
        }
    };
    // The mic closes before the last phrase is finished.
    drop(guard);
    end
}

fn close(run: &mut Run, end: End) {
    let reason = match end {
        End::Cancel => {
            run.chain.cancel();
            "cancelled"
        }
        End::Abort(reason) => {
            run.chain.cancel();
            reason
        }
        End::Finish(reason) => {
            (run.emit)(Out::State("finishing"));
            let finished = run.chain.finish();
            match run.step(finished) {
                None => reason,
                Some(End::Failed(all)) => fail(run, all),
                Some(_) => reason,
            }
        }
        End::Failed(all) => fail(run, all),
    };
    (run.emit)(Out::Stopped(reason));
    (run.emit)(Out::State("idle"));
}

fn fail(run: &mut Run, all: AllFailed) -> &'static str {
    (run.emit)(Out::Error {
        code: all.code().into(),
        message: all.message(),
    });
    "error"
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
