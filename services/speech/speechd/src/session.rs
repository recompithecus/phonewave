//! One dictation: mic → fallback stack → phrase events, on its own thread.
//!
//! The session opens the mic after an engine is ready and closes it before
//! the last phrase is finished, so the mic is open only while the user can
//! speak. It ends on Stop, Cancel, silence, a lost mic, the first sentence
//! (one-sentence mode), or when every engine failed.

use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::time::{Duration, Instant};

use crate::capture::{AudioSource, Captured, level};
use crate::chain::{AllFailed, Chain, Event};
use crate::engine::{SAMPLE_RATE, Update};

/// speech-v1's listen modes (`mode` Start option).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// A Final at every pause, until Stop, Cancel or silence.
    #[default]
    Automatic,
    /// Press and hold: Partials while held, one Final after Stop, no
    /// silence stop.
    Manual,
    /// Ends by itself after the first Final.
    OneSentence,
}

impl Mode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "automatic" => Some(Self::Automatic),
            "manual" => Some(Self::Manual),
            "one-sentence" => Some(Self::OneSentence),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub mode: Mode,
    /// Send Partials (speech-v1 `partials`).
    pub partials: bool,
    /// End by itself after this long without new words (decision 9: 8 s).
    pub silence: Duration,
    /// How often the engine runs over new audio.
    pub interval: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: Mode::Automatic,
            partials: true,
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
    /// Not a session event: the model list changed (a download moved).
    ModelsChanged,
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
    /// One-sentence mode heard its sentence: drop the rest.
    Complete,
    /// Ends without finishing: nothing was heard (the mic did not open).
    Abort(&'static str),
    Failed(AllFailed),
}

struct Run<'a> {
    chain: Chain,
    emit: &'a mut dyn FnMut(Out),
    options: Options,
    serving: Option<String>,
    last_words: Instant,
    /// Finals sent (or held, in manual mode).
    finals: u32,
    /// Manual mode: the phrases heard, sent as one Final at the end.
    held: Vec<String>,
    held_engine: String,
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
                    self.text(update, engine);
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

    fn text(&mut self, update: Update, engine: String) {
        match update {
            Update::Partial { phrase, text } if self.options.partials => {
                (self.emit)(Out::Partial {
                    phrase,
                    text,
                    engine,
                });
            }
            Update::Partial { .. } => {}
            Update::Final { text, .. } if self.options.mode == Mode::Manual => {
                self.finals += 1;
                self.held.push(text);
                self.held_engine = engine;
            }
            Update::Final { phrase, text, .. } => {
                self.finals += 1;
                (self.emit)(Out::Final {
                    phrase,
                    text,
                    engine,
                });
            }
        }
    }

    /// Manual mode: everything heard, as the one Final.
    fn flush_held(&mut self) {
        if self.held.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.held).join(" ");
        let engine = std::mem::take(&mut self.held_engine);
        (self.emit)(Out::Final {
            phrase: 0,
            text,
            engine,
        });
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
        options,
        serving: None,
        last_words: Instant::now(),
        finals: 0,
        held: Vec::new(),
        held_engine: String::new(),
    };
    // The mic opens first and runs while the engine loads (Parakeet takes
    // 1.3-1.5 s): the waveform moves at once, the words said right after
    // the tap are kept, and a Stop or Cancel during the load is honoured.
    let (tx, rx) = channel();
    let guard = match source.open(tx) {
        Ok(guard) => guard,
        Err(why) => {
            // Say what blocks most: no engine at all, else the mic.
            let end = match run.chain.begin() {
                Err(all) => End::Failed(all),
                Ok(_) => {
                    (run.emit)(Out::Error {
                        code: "mic-unavailable".into(),
                        message: why,
                    });
                    End::Abort("error")
                }
            };
            close(&mut run, end);
            return run.chain;
        }
    };
    let mut levels = Levels::default();
    let loaded = load(&mut run, &rx, &control, &mut levels);
    let end = match loaded.begun {
        Err(all) => {
            drop(guard);
            End::Failed(all)
        }
        Ok(events) => {
            run.send(events);
            let pushed = run.chain.push(&loaded.audio);
            match (run.step(pushed), loaded.ended) {
                (Some(end), _) => end,
                (None, Some(why)) => {
                    drop(guard);
                    (run.emit)(Out::Error {
                        code: "mic-unavailable".into(),
                        message: why,
                    });
                    End::Finish("error")
                }
                (None, None) => {
                    listen(&mut run, rx, guard, &control, options, levels, loaded.asked)
                }
            }
        }
    };
    close(&mut run, end);
    run.chain
}

/// Waveform bars: one Level per 60 ms of audio.
#[derive(Default)]
struct Levels {
    window: Vec<f32>,
}

impl Levels {
    fn feed(&mut self, samples: &[f32], emit: &mut dyn FnMut(Out)) {
        for chunk in samples.chunks(LEVEL_WINDOW) {
            self.window.extend_from_slice(chunk);
            if self.window.len() >= LEVEL_WINDOW {
                emit(Out::Level(level(&self.window)));
                self.window.clear();
            }
        }
    }
}

struct Loaded {
    begun: Result<Vec<Event>, AllFailed>,
    /// The audio heard while the engine loaded.
    audio: Vec<f32>,
    /// A Stop or Cancel that came during the load.
    asked: Option<Control>,
    /// The mic went away during the load.
    ended: Option<String>,
}

/// Loads the engine on its own thread while this one keeps the mic: levels
/// go out, audio is kept, a Stop or Cancel is noted for afterwards.
fn load(
    run: &mut Run,
    rx: &Receiver<Captured>,
    control: &Receiver<Control>,
    levels: &mut Levels,
) -> Loaded {
    let mut chain = std::mem::replace(&mut run.chain, Chain::new(Vec::new()));
    let mut audio = Vec::new();
    let mut asked = None;
    let mut ended = None;
    let (begun, chain) = std::thread::scope(|s| {
        let loader = s.spawn(move || {
            let begun = chain.begin();
            (begun, chain)
        });
        while !loader.is_finished() {
            if asked.is_none() {
                match control.try_recv() {
                    Ok(c) => asked = Some(c),
                    Err(TryRecvError::Disconnected) => asked = Some(Control::Stop),
                    Err(TryRecvError::Empty) => {}
                }
            }
            match rx.recv_timeout(TICK) {
                Ok(Captured::Audio(samples)) => {
                    levels.feed(&samples, &mut *run.emit);
                    audio.extend_from_slice(&samples);
                }
                Ok(Captured::Ended(why)) => ended = Some(why),
                Err(_) => {}
            }
        }
        loader.join().expect("the engine loader panicked")
    });
    run.chain = chain;
    Loaded {
        begun,
        audio,
        asked,
        ended,
    }
}

fn listen(
    run: &mut Run,
    rx: Receiver<Captured>,
    guard: Box<dyn crate::capture::Guard>,
    control: &Receiver<Control>,
    options: Options,
    mut levels: Levels,
    asked: Option<Control>,
) -> End {
    (run.emit)(Out::State("listening"));
    run.last_words = Instant::now();
    let mut last_poll = Instant::now();
    let mut asked = asked;
    let end = loop {
        let next = match asked.take() {
            Some(c) => Ok(c),
            None => control.try_recv(),
        };
        match next {
            Ok(Control::Stop) | Err(TryRecvError::Disconnected) => break End::Finish("stopped"),
            Ok(Control::Cancel) => break End::Cancel,
            Err(TryRecvError::Empty) => {}
        }
        match rx.recv_timeout(TICK) {
            Ok(Captured::Audio(samples)) => {
                levels.feed(&samples, &mut *run.emit);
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
        if options.mode == Mode::OneSentence && run.finals > 0 {
            break End::Complete;
        }
        if options.mode != Mode::Manual && run.last_words.elapsed() >= options.silence {
            break End::Finish("silence");
        }
    };
    // The mic closes before the last phrase is finished.
    drop(guard);
    // Audio already captured still counts on Stop or silence (a Stop sent
    // while the engine loaded finds it all waiting); a cancel drops it.
    if let End::Finish(_) = end {
        while let Ok(Captured::Audio(samples)) = rx.try_recv() {
            let pushed = run.chain.push(&samples);
            if let Some(failed) = run.step(pushed) {
                return failed;
            }
        }
    }
    end
}

fn close(run: &mut Run, end: End) {
    let reason = match end {
        End::Cancel => {
            run.chain.cancel();
            "cancelled"
        }
        End::Complete => {
            run.chain.cancel();
            "complete"
        }
        End::Abort(reason) => {
            run.chain.cancel();
            reason
        }
        End::Finish(reason) => {
            (run.emit)(Out::State("finishing"));
            let finished = run.chain.finish();
            let end = run.step(finished);
            run.flush_held();
            match end {
                Some(End::Failed(all)) => fail(run, all),
                _ => reason,
            }
        }
        End::Failed(all) => {
            run.flush_held();
            fail(run, all)
        }
    };
    (run.emit)(Out::Stopped(reason));
    (run.emit)(Out::State("idle"));
}

/// A session that cannot start (a language or model not offered): the
/// same signals as one that failed, without opening the mic.
pub fn refuse(emit: &mut dyn FnMut(Out), code: &str, message: String) {
    emit(Out::State("starting"));
    emit(Out::Error {
        code: code.into(),
        message,
    });
    emit(Out::Stopped("error"));
    emit(Out::State("idle"));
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
