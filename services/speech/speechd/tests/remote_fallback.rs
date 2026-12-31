//! A remote entry that fails hands the whole utterance to on-device
//! Moonshine, and the text is the same as Moonshine alone: no words lost.
//! Needs the real runtime and a model; skipped unless these are set:
//! `SPEECHD_TEST_MOONSHINE_LIB` (libmoonshine.so), `SPEECHD_TEST_MODELS`
//! (folder with small-streaming-en/), `SPEECHD_TEST_WAV` (a speech clip).

#[path = "support/mock_openai.rs"]
mod mock;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mock::{Behaviour, Mock, dead_url};
use speechd::chain::{Chain, Entry, Event};
use speechd::config::SecretRef;
use speechd::engine::Update;
use speechd::keys::StaticKeys;
use speechd::moonshine::{Moonshine, Size};
use speechd::remote::Remote;

struct Setup {
    lib: PathBuf,
    models: PathBuf,
    audio: Vec<f32>,
}

fn setup() -> Option<Setup> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let (lib, models, wav) = (
        var("SPEECHD_TEST_MOONSHINE_LIB")?,
        var("SPEECHD_TEST_MODELS")?,
        var("SPEECHD_TEST_WAV")?,
    );
    let audio = speechd::wav::read(&std::fs::read(wav).ok()?).ok()?;
    Some(Setup { lib, models, audio })
}

fn moonshine(s: &Setup) -> Entry {
    let engine = Moonshine::new(
        s.lib.clone(),
        s.models.join("small-streaming-en"),
        Size::Small,
    );
    Entry {
        label: "phone".into(),
        engine: Box::new(engine),
    }
}

fn remote(url: &str) -> Entry {
    let key = SecretRef::SecretService {
        service: "speechd".into(),
        account: "gpu".into(),
    };
    let keys = Arc::new(StaticKeys(HashMap::from([(
        key.clone(),
        "sk-test".to_owned(),
    )])));
    let engine = Remote::new(
        "gpu".into(),
        url.into(),
        Some("whisper-1".into()),
        Some(key),
        500,
        keys,
    );
    Entry {
        label: "gpu".into(),
        engine: Box::new(engine),
    }
}

/// Feeds the clip in 20 ms chunks with a poll every 200 ms, then finishes.
fn dictate(entries: Vec<Entry>, audio: &[f32]) -> (Vec<(String, String)>, Vec<String>) {
    let mut chain = Chain::new(entries);
    let mut events = chain.begin().expect("an entry begins");
    for (i, chunk) in audio.chunks(320).enumerate() {
        events.extend(chain.push(chunk).expect("push"));
        if i % 10 == 9 {
            events.extend(chain.poll().expect("poll"));
        }
    }
    events.extend(chain.finish().expect("finish"));
    let mut finals = Vec::new();
    let mut failovers = Vec::new();
    for event in events {
        match event {
            Event::Text {
                update: Update::Final { text, .. },
                engine,
            } => finals.push((engine, text)),
            Event::Text { .. } => {}
            Event::Failover { from, to, error } => {
                failovers.push(format!("{from}->{to} {}", error.code()))
            }
        }
    }
    (finals, failovers)
}

#[test]
fn every_remote_failure_falls_back_to_moonshine_with_the_same_words() {
    let Some(s) = setup() else {
        eprintln!("skipped: set SPEECHD_TEST_MOONSHINE_LIB, SPEECHD_TEST_MODELS, SPEECHD_TEST_WAV");
        return;
    };
    // The reference: Moonshine given the whole clip at once, which is what
    // a remote entry failing at the end hands it. (Live, it hears 20 ms
    // chunks; that text is printed too.)
    let (streamed, _) = dictate(vec![moonshine(&s)], &s.audio);
    eprintln!("moonshine streamed: {streamed:?}");
    let mut chain = Chain::new(vec![moonshine(&s)]);
    let none = chain.begin().unwrap();
    chain.push(&s.audio).unwrap();
    let alone: Vec<(String, String)> = chain
        .finish()
        .unwrap()
        .into_iter()
        .filter_map(|e| match e {
            Event::Text {
                update: Update::Final { text, .. },
                engine,
            } => Some((engine, text)),
            _ => None,
        })
        .collect();
    assert!(none.is_empty());
    assert!(!alone.is_empty(), "Moonshine heard nothing in the clip");
    let words: Vec<&str> = alone.iter().map(|(_, t)| t.as_str()).collect();
    eprintln!("moonshine alone: {words:?}");

    let unauthorised = Mock::start(Behaviour::Status(401));
    let broken = Mock::start(Behaviour::Status(502));
    let slow = Mock::start(Behaviour::Slow(Duration::from_secs(3), "late".into()));
    let cases = [
        (unauthorised.url.clone(), "engine-auth"),
        (broken.url.clone(), "engine-server-error"),
        (slow.url.clone(), "engine-timeout"),
        (dead_url(), "engine-unreachable"),
    ];
    for (url, code) in cases {
        let (finals, failovers) = dictate(vec![remote(&url), moonshine(&s)], &s.audio);
        assert_eq!(failovers, [format!("gpu->phone {code}")], "{url}");
        assert!(finals.iter().all(|(engine, _)| engine == "phone"));
        let got: Vec<&str> = finals.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(got, words, "{code}: words lost or changed");
    }
    // The remote servers each got the whole clip once.
    for server in [&unauthorised, &broken, &slow] {
        let reqs = server.requests();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].body.len() > s.audio.len() * 2);
    }
}

#[test]
fn a_working_remote_serves_and_moonshine_is_not_started() {
    let Some(s) = setup() else {
        eprintln!("skipped: no Moonshine test setup");
        return;
    };
    let server = Mock::start(Behaviour::Text("Ever tried. Ever failed.".into()));
    let (finals, failovers) = dictate(vec![remote(&server.url), moonshine(&s)], &s.audio);
    assert!(failovers.is_empty());
    assert_eq!(
        finals,
        [("gpu".to_owned(), "Ever tried. Ever failed.".to_owned())]
    );
    assert_eq!(
        server.requests()[0].authorization.as_deref(),
        Some("Bearer sk-test")
    );
}
