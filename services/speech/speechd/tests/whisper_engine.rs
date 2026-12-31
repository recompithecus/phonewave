//! The whisper.cpp engine against a real model. Skipped unless set:
//! `SPEECHD_TEST_WHISPER_LIB` (libspeechd-whisper.so),
//! `SPEECHD_TEST_WHISPER_MODEL` (a ggml model), `SPEECHD_TEST_WAV` (the
//! "Ever tried. Ever failed." clip from Moonshine's test assets).

use std::path::PathBuf;

use speechd::engine::{Engine, Update};
use speechd::whisper::Whisper;

#[test]
fn whisper_hears_the_clip_in_phrases_with_partials() {
    let var = |n: &str| std::env::var_os(n).map(PathBuf::from);
    let (Some(lib), Some(model), Some(wav)) = (
        var("SPEECHD_TEST_WHISPER_LIB"),
        var("SPEECHD_TEST_WHISPER_MODEL"),
        var("SPEECHD_TEST_WAV"),
    ) else {
        eprintln!("skipped: no whisper test setup");
        return;
    };
    let audio = speechd::wav::read(&std::fs::read(wav).unwrap()).unwrap();
    let mut w = Whisper::new("whisper".into(), lib, model);
    w.set_language("en");
    w.begin().unwrap();
    let mut partials = 0;
    let mut finals = Vec::new();
    for (i, chunk) in audio.chunks(320).enumerate() {
        w.push_audio(chunk).unwrap();
        if i % 10 == 9 {
            for u in w.poll().unwrap() {
                match u {
                    Update::Partial { .. } => partials += 1,
                    Update::Final { text, .. } => finals.push(text),
                }
            }
        }
    }
    for u in w.finish().unwrap() {
        if let Update::Final { text, .. } = u {
            finals.push(text);
        }
    }
    let all = finals.join(" ").to_lowercase();
    eprintln!("finals: {finals:?}, partials: {partials}");
    assert!(
        all.contains("ever tried") && all.contains("fail better"),
        "{all}"
    );
    assert!(
        finals.len() >= 2,
        "the clip has pauses, so more than one phrase"
    );
}
