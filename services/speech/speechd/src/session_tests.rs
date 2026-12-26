use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::capture::{AudioSource, Captured, Guard};
use crate::chain::{Chain, Entry};
use crate::engine::{Engine, EngineError};
use crate::fake::{FailAt, Fake};

/// A mic that sends scripted chunks, then stays open (or ends).
struct Script {
    chunks: Vec<Vec<f32>>,
    end_with: Option<String>,
    refuse: bool,
    open: Arc<AtomicUsize>,
    keep: Mutex<Vec<Sender<Captured>>>,
}

struct Open(Arc<AtomicUsize>);
impl Guard for Open {}
impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Script {
    fn new(chunks: Vec<Vec<f32>>) -> Self {
        Self {
            chunks,
            end_with: None,
            refuse: false,
            open: Arc::default(),
            keep: Mutex::default(),
        }
    }
}

impl AudioSource for Script {
    fn open(&self, tx: Sender<Captured>) -> Result<Box<dyn Guard>, String> {
        if self.refuse {
            return Err("Microphone access is off".into());
        }
        for chunk in &self.chunks {
            tx.send(Captured::Audio(chunk.clone())).unwrap();
        }
        if let Some(why) = &self.end_with {
            tx.send(Captured::Ended(why.clone())).unwrap();
        }
        self.keep.lock().unwrap().push(tx);
        self.open.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Open(Arc::clone(&self.open))))
    }
}

fn chain(fakes: Vec<Fake>) -> Chain {
    Chain::new(
        fakes
            .into_iter()
            .map(|f| Entry {
                label: f.name().to_owned(),
                engine: Box::new(f) as Box<dyn Engine>,
            })
            .collect(),
    )
}

fn quick() -> Options {
    Options {
        silence: Duration::from_secs(5),
        interval: Duration::from_millis(5),
        ..Options::default()
    }
}

/// Runs a session; `act` gets the control sender once the session runs.
fn drive(
    fakes: Vec<Fake>,
    source: &Script,
    options: Options,
    act: impl FnOnce(&Sender<Control>) + Send,
) -> Vec<Out> {
    let (control_tx, control_rx) = mpsc::channel();
    let mut outs = Vec::new();
    std::thread::scope(|s| {
        s.spawn(|| act(&control_tx));
        run(chain(fakes), source, control_rx, options, &mut |o| {
            outs.push(o)
        });
    });
    outs
}

fn words(outs: &[Out]) -> Vec<String> {
    outs.iter()
        .filter_map(|o| match o {
            Out::Final {
                phrase,
                text,
                engine,
            } => Some(format!("final {phrase} {text} by {engine}")),
            _ => None,
        })
        .collect()
}

fn stopped(outs: &[Out]) -> Option<&'static str> {
    outs.iter().find_map(|o| match o {
        Out::Stopped(r) => Some(*r),
        _ => None,
    })
}

fn after(ms: u64, control: Control) -> impl FnOnce(&Sender<Control>) + Send {
    move |tx| {
        std::thread::sleep(Duration::from_millis(ms));
        let _ = tx.send(control);
    }
}

#[test]
fn stop_lands_every_phrase_and_closes_the_mic() {
    let source = Script::new(vec![vec![0.1, 0.1, 1.0], vec![0.2]]);
    let outs = drive(
        vec![Fake::new("a", FailAt::Never)],
        &source,
        quick(),
        after(100, Control::Stop),
    );
    assert_eq!(
        words(&outs),
        ["final 0 2 samples by a", "final 1 1 samples by a"]
    );
    assert_eq!(stopped(&outs), Some("stopped"));
    assert_eq!(source.open.load(Ordering::SeqCst), 0);
    assert_eq!(outs.first(), Some(&Out::State("starting")));
    assert_eq!(outs.last(), Some(&Out::State("idle")));
    assert!(outs.contains(&Out::Serving("a".into())));
    assert!(outs.contains(&Out::State("listening")));
}

#[test]
fn cancel_drops_only_the_open_phrase() {
    let source = Script::new(vec![vec![0.1, 1.0], vec![0.3, 0.3]]);
    let outs = drive(
        vec![Fake::new("a", FailAt::Never)],
        &source,
        quick(),
        after(100, Control::Cancel),
    );
    assert_eq!(words(&outs), ["final 0 1 samples by a"]);
    assert!(
        outs.iter()
            .any(|o| matches!(o, Out::Partial { phrase: 1, .. }))
    );
    assert_eq!(stopped(&outs), Some("cancelled"));
    assert_eq!(source.open.load(Ordering::SeqCst), 0);
}

#[test]
fn silence_ends_the_session() {
    let source = Script::new(vec![]);
    let options = Options {
        silence: Duration::from_millis(150),
        ..quick()
    };
    let outs = drive(
        vec![Fake::new("a", FailAt::Never)],
        &source,
        options,
        |_| {},
    );
    assert_eq!(stopped(&outs), Some("silence"));
    assert_eq!(source.open.load(Ordering::SeqCst), 0);
}

#[test]
fn a_refused_mic_reports_mic_unavailable() {
    let mut source = Script::new(vec![]);
    source.refuse = true;
    let outs = drive(
        vec![Fake::new("a", FailAt::Never)],
        &source,
        quick(),
        |_| {},
    );
    assert!(outs.contains(&Out::Error {
        code: "mic-unavailable".into(),
        message: "Microphone access is off".into()
    }));
    assert_eq!(stopped(&outs), Some("error"));
}

#[test]
fn a_lost_mic_still_lands_what_was_heard() {
    let mut source = Script::new(vec![vec![0.4, 0.4]]);
    source.end_with = Some("node gone".into());
    let outs = drive(
        vec![Fake::new("a", FailAt::Never)],
        &source,
        quick(),
        |_| {},
    );
    assert_eq!(words(&outs), ["final 0 2 samples by a"]);
    assert_eq!(stopped(&outs), Some("error"));
}

#[test]
fn a_failing_engine_hands_over_mid_dictation() {
    let source = Script::new(vec![vec![0.1, 1.0], vec![0.2, 0.2]]);
    let fakes = vec![
        Fake::new("gpu", FailAt::Poll(2)),
        Fake::new("phone", FailAt::Never),
    ];
    let outs = drive(fakes, &source, quick(), after(150, Control::Stop));
    let changed: Vec<_> = outs
        .iter()
        .filter_map(|o| match o {
            Out::EngineChanged { from, to, code, .. } => {
                Some((from.clone(), to.clone(), code.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        changed,
        [("gpu".into(), "phone".into(), "engine-unreachable".into())]
    );
    assert!(outs.contains(&Out::Serving("phone".into())));
    // Both chunks were pushed before poll 1, which landed phrase 0 on gpu;
    // poll 2 failed, so the phone re-heard only the open phrase.
    assert_eq!(
        words(&outs),
        ["final 0 1 samples by gpu", "final 1 2 samples by phone"]
    );
    assert_eq!(stopped(&outs), Some("stopped"));
}

#[test]
fn every_engine_failing_is_one_error_and_the_mic_closes_again() {
    let source = Script::new(vec![vec![0.1]]);
    let fakes = vec![
        Fake::new("gpu", FailAt::Begin),
        Fake::new("phone", FailAt::Begin).with_error(EngineError::NoModel("none".into())),
    ];
    let outs = drive(fakes, &source, quick(), |_| {});
    let errors: Vec<_> = outs
        .iter()
        .filter(|o| matches!(o, Out::Error { .. }))
        .collect();
    assert_eq!(errors.len(), 1);
    assert!(matches!(errors[0], Out::Error { code, .. } if code == "no-model"));
    assert_eq!(
        source.open.load(Ordering::SeqCst),
        0,
        "the mic is closed again"
    );
    assert_eq!(stopped(&outs), Some("error"));
}

#[test]
fn a_whole_phrase_engine_counts_a_loud_mic_as_speech() {
    assert!(heard_voice(false, &[0.05; 320]));
    assert!(!heard_voice(false, &[0.002; 320]));
    // A streaming engine's words decide instead.
    assert!(!heard_voice(true, &[0.05; 320]));
}

fn with_mode(mode: Mode) -> Options {
    Options { mode, ..quick() }
}

#[test]
fn manual_mode_sends_one_final_after_stop_and_no_silence_stop() {
    let source = Script::new(vec![vec![0.1, 0.1, 1.0], vec![0.2, 1.0], vec![0.3]]);
    let options = Options {
        silence: Duration::from_millis(50),
        ..with_mode(Mode::Manual)
    };
    let outs = drive(
        vec![Fake::new("a", FailAt::Never)],
        &source,
        options,
        after(200, Control::Stop),
    );
    assert_eq!(words(&outs), ["final 0 2 samples 1 samples 1 samples by a"]);
    assert_eq!(stopped(&outs), Some("stopped"));
    assert!(outs.iter().any(|o| matches!(o, Out::Partial { .. })));
}

#[test]
fn one_sentence_mode_ends_after_the_first_final_and_drops_the_rest() {
    let source = Script::new(vec![vec![0.1, 1.0], vec![0.3, 0.3]]);
    let outs = drive(
        vec![Fake::new("a", FailAt::Never)],
        &source,
        with_mode(Mode::OneSentence),
        |_| {},
    );
    assert_eq!(words(&outs), ["final 0 1 samples by a"]);
    assert_eq!(stopped(&outs), Some("complete"));
    assert_eq!(source.open.load(Ordering::SeqCst), 0);
}

#[test]
fn partials_can_be_turned_off() {
    let source = Script::new(vec![vec![0.1, 1.0], vec![0.3, 0.3]]);
    let options = Options {
        partials: false,
        ..quick()
    };
    let outs = drive(
        vec![Fake::new("a", FailAt::Never)],
        &source,
        options,
        after(100, Control::Stop),
    );
    assert!(!outs.iter().any(|o| matches!(o, Out::Partial { .. })));
    assert_eq!(
        words(&outs),
        ["final 0 1 samples by a", "final 1 2 samples by a"]
    );
}

#[test]
fn modes_parse_as_the_contract_names_them() {
    assert_eq!(Mode::parse("automatic"), Some(Mode::Automatic));
    assert_eq!(Mode::parse("manual"), Some(Mode::Manual));
    assert_eq!(Mode::parse("one-sentence"), Some(Mode::OneSentence));
    assert_eq!(Mode::parse("press"), None);
}

/// An engine whose `begin` takes a while, like Parakeet's first load.
struct SlowStart(Fake, Duration);

impl Engine for SlowStart {
    fn name(&self) -> &str {
        self.0.name()
    }
    fn streaming(&self) -> bool {
        true
    }
    fn begin(&mut self) -> Result<(), EngineError> {
        std::thread::sleep(self.1);
        self.0.begin()
    }
    fn push_audio(&mut self, s: &[f32]) -> Result<(), EngineError> {
        self.0.push_audio(s)
    }
    fn poll(&mut self) -> Result<Vec<crate::engine::Update>, EngineError> {
        self.0.poll()
    }
    fn finish(&mut self) -> Result<Vec<crate::engine::Update>, EngineError> {
        self.0.finish()
    }
    fn cancel(&mut self) {
        self.0.cancel()
    }
}

#[test]
fn words_spoken_while_the_model_loads_are_kept() {
    // The mic delivers its audio at once, during a 200 ms load; a Stop sent
    // while loading still lands everything.
    let source = Script::new(vec![vec![0.1, 0.1, 1.0], vec![0.2, 0.2, 0.2]]);
    let fake = Fake::new("slow", FailAt::Never);
    let seen = Arc::clone(&fake.seen);
    let chain = Chain::new(vec![Entry {
        label: "slow".into(),
        engine: Box::new(SlowStart(fake, Duration::from_millis(200))),
    }]);
    let (tx, rx) = mpsc::channel();
    tx.send(Control::Stop).unwrap();
    let mut outs = Vec::new();
    run(chain, &source, rx, quick(), &mut |o| outs.push(o));
    assert_eq!(
        seen.lock().unwrap().audio.len(),
        6,
        "every sample reached the engine"
    );
    assert_eq!(
        words(&outs),
        ["final 0 2 samples by slow", "final 1 3 samples by slow"]
    );
    assert_eq!(stopped(&outs), Some("stopped"));
}

#[test]
fn the_waveform_moves_while_the_model_loads() {
    let source = Script::new(vec![vec![0.1; 960], vec![0.1; 960]]);
    let fake = Fake::new("slow", FailAt::Never);
    let chain = Chain::new(vec![Entry {
        label: "slow".into(),
        engine: Box::new(SlowStart(fake, Duration::from_millis(200))),
    }]);
    let (tx, rx) = mpsc::channel();
    let mut outs = Vec::new();
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(400));
            let _ = tx.send(Control::Stop);
        });
        run(chain, &source, rx, quick(), &mut |o| outs.push(o));
    });
    let first_level = outs
        .iter()
        .position(|o| matches!(o, Out::Level(_)))
        .unwrap();
    let listening = outs
        .iter()
        .position(|o| *o == Out::State("listening"))
        .unwrap();
    assert!(
        first_level < listening,
        "levels flow during the load: {outs:?}"
    );
}
