use std::sync::{Arc, Mutex};

use super::*;
use crate::fake::{FailAt, Fake, Seen};

fn entry(fake: Fake) -> (Entry, Arc<Mutex<Seen>>) {
    let seen = Arc::clone(&fake.seen);
    let label = fake.name().to_owned();
    (
        Entry {
            label,
            engine: Box::new(fake),
        },
        seen,
    )
}

fn texts(events: &[Event]) -> Vec<(Update, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Text { update, engine } => Some((update.clone(), engine.clone())),
            Event::Failover { .. } => None,
        })
        .collect()
}

fn fin(phrase: u32, n: usize, end: Option<u64>) -> Update {
    Update::Final {
        phrase,
        text: format!("{n} samples"),
        end,
    }
}

#[test]
fn the_first_working_entry_serves() {
    let (a, _) = entry(Fake::new("a", FailAt::Never));
    let (b, b_seen) = entry(Fake::new("b", FailAt::Never));
    let mut chain = Chain::new(vec![a, b]);
    assert_eq!(chain.begin().unwrap(), vec![]);
    chain.push(&[0.1, 0.1, 1.0]).unwrap();
    let events = chain.finish().unwrap();
    assert_eq!(texts(&events), vec![(fin(0, 2, Some(3)), "a".into())]);
    assert_eq!(b_seen.lock().unwrap().begins, 0);
}

#[test]
fn a_failing_begin_moves_to_the_next_entry() {
    let (a, _) = entry(Fake::new("gpu", FailAt::Begin));
    let (b, _) = entry(Fake::new("phone", FailAt::Never));
    let mut chain = Chain::new(vec![a, b]);
    let events = chain.begin().unwrap();
    assert!(
        matches!(&events[..], [Event::Failover { from, to, .. }] if from == "gpu" && to == "phone")
    );
    assert_eq!(chain.serving(), Some("phone"));
}

#[test]
fn a_mid_dictation_failure_resends_the_open_phrase_and_keeps_landed_ones() {
    // "gpu" lands phrase 0, then fails while phrase 1 is open.
    let (a, _) = entry(Fake::new("gpu", FailAt::PushAfter(5)));
    let (b, b_seen) = entry(Fake::new("phone", FailAt::Never));
    let mut chain = Chain::new(vec![a, b]);
    chain.begin().unwrap();
    chain.push(&[0.1, 0.1, 1.0]).unwrap(); // phrase 0
    let landed = chain.poll().unwrap();
    assert_eq!(texts(&landed), vec![(fin(0, 2, Some(3)), "gpu".into())]);
    chain.push(&[0.2, 0.3]).unwrap(); // phrase 1, open
    let partial = chain.poll().unwrap();
    assert_eq!(
        texts(&partial),
        vec![(
            Update::Partial {
                phrase: 1,
                text: "2 samples".into()
            },
            "gpu".into()
        )]
    );
    let failover = chain.push(&[0.4]).unwrap(); // gpu fails here
    assert!(matches!(&failover[..], [Event::Failover { from, .. }] if from == "gpu"));
    // The phone got exactly the open phrase's audio, including the sample
    // gpu refused: nothing lost, nothing landed twice.
    assert_eq!(b_seen.lock().unwrap().audio, vec![0.2, 0.3, 0.4]);
    let rest = chain.finish().unwrap();
    assert_eq!(texts(&rest), vec![(fin(1, 3, None), "phone".into())]);
}

#[test]
fn a_whole_phrase_engine_failing_at_finish_hands_over_all_audio() {
    let (a, _) = entry(Fake::new("remote", FailAt::Finish));
    let (b, b_seen) = entry(Fake::new("phone", FailAt::Never));
    let mut chain = Chain::new(vec![a, b]);
    chain.begin().unwrap();
    chain.push(&[0.1; 4]).unwrap();
    chain.push(&[0.2; 4]).unwrap();
    let events = chain.finish().unwrap();
    assert!(matches!(events[0], Event::Failover { .. }));
    assert_eq!(texts(&events), vec![(fin(0, 8, None), "phone".into())]);
    assert_eq!(b_seen.lock().unwrap().audio.len(), 8);
}

#[test]
fn a_stack_of_three_falls_twice() {
    let (a, _) = entry(Fake::new("r1", FailAt::Poll(1)));
    let (b, _) = entry(Fake::new("r2", FailAt::Begin));
    let (c, _) = entry(Fake::new("phone", FailAt::Never));
    let mut chain = Chain::new(vec![a, b, c]);
    chain.begin().unwrap();
    chain.push(&[0.5, 1.0]).unwrap();
    let events = chain.poll().unwrap();
    let hops: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Failover { from, to, .. } => Some((from.as_str(), to.as_str())),
            Event::Text { .. } => None,
        })
        .collect();
    assert_eq!(hops, [("r1", "r2"), ("r2", "phone")]);
    let done = chain.poll().unwrap();
    assert_eq!(texts(&done), vec![(fin(0, 1, Some(2)), "phone".into())]);
}

#[test]
fn every_entry_failing_reports_each_and_the_last_code() {
    let (a, _) = entry(Fake::new("gpu", FailAt::Begin));
    let (b, _) = entry(
        Fake::new("phone", FailAt::Begin).with_error(EngineError::NoModel("no model".into())),
    );
    let mut chain = Chain::new(vec![a, b]);
    let all = chain.begin().unwrap_err();
    assert_eq!(all.0.len(), 2);
    assert_eq!(all.code(), "no-model");
    let message = all.message();
    assert!(
        message.contains("gpu: engine-unreachable") && message.contains("phone: no-model"),
        "{message}"
    );
}

#[test]
fn an_empty_stack_fails() {
    let mut chain = Chain::new(Vec::new());
    assert_eq!(chain.begin().unwrap_err().code(), "no-engine");
}

/// Says one fixed text with line breaks, as whisper.cpp's server does.
struct Multiline;

impl Engine for Multiline {
    fn name(&self) -> &str {
        "multiline"
    }
    fn streaming(&self) -> bool {
        true
    }
    fn begin(&mut self) -> Result<(), EngineError> {
        Ok(())
    }
    fn push_audio(&mut self, _: &[f32]) -> Result<(), EngineError> {
        Ok(())
    }
    fn poll(&mut self) -> Result<Vec<Update>, EngineError> {
        Ok(vec![Update::Partial {
            phrase: 0,
            text: " It was\n the best".into(),
        }])
    }
    fn finish(&mut self) -> Result<Vec<Update>, EngineError> {
        Ok(vec![Update::Final {
            phrase: 0,
            text: " It was the best of times,\n it was the worst\n.\n".into(),
            end: None,
        }])
    }
    fn cancel(&mut self) {}
}

#[test]
fn every_engine_text_leaves_the_chain_on_one_line() {
    let mut chain = Chain::new(vec![Entry {
        label: "m".into(),
        engine: Box::new(Multiline),
    }]);
    chain.begin().unwrap();
    chain.push(&[0.1]).unwrap();
    let mut events = chain.poll().unwrap();
    events.extend(chain.finish().unwrap());
    let texts: Vec<String> = texts(&events)
        .into_iter()
        .map(|(u, _)| match u {
            Update::Partial { text, .. } | Update::Final { text, .. } => text,
        })
        .collect();
    assert_eq!(
        texts,
        [
            "It was the best",
            "It was the best of times, it was the worst ."
        ]
    );
}
