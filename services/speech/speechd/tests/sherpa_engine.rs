//! sherpa-onnx engines against real models. Skipped unless set:
//! `SPEECHD_TEST_SHERPA_LIB` (libspeechd-sherpa.so), `SPEECHD_TEST_SHERPA_MODELS`
//! (installed model folders with model.toml, comma-separated) and
//! `SPEECHD_TEST_WAV` (the "Ever tried. Ever failed." clip).

use std::path::PathBuf;

use speechd::config::EngineSpec;
use speechd::engine::{Engine, Update};
use speechd::sherpa::{SherpaOffline, SherpaOnline};

#[test]
fn every_sherpa_model_hears_the_clip_in_phrases_with_partials() {
    let (Ok(lib), Ok(models), Ok(wav)) = (
        std::env::var("SPEECHD_TEST_SHERPA_LIB"),
        std::env::var("SPEECHD_TEST_SHERPA_MODELS"),
        std::env::var("SPEECHD_TEST_WAV"),
    ) else {
        eprintln!("skipped: no sherpa test setup");
        return;
    };
    let audio = speechd::wav::read(&std::fs::read(wav).unwrap()).unwrap();
    for dir in models.split(',') {
        let installed = speechd::installed::read(&PathBuf::from(dir)).unwrap();
        let EngineSpec::Sherpa { model, .. } = installed.entry.spec else {
            panic!("{dir}: not sherpa")
        };
        let mut engine: Box<dyn Engine> = if model.streaming {
            Box::new(SherpaOnline::new("s".into(), lib.clone().into(), model))
        } else {
            Box::new(SherpaOffline::new("s".into(), lib.clone().into(), model))
        };
        engine.begin().unwrap();
        let mut partials = 0;
        let mut finals = Vec::new();
        for (i, chunk) in audio.chunks(320).enumerate() {
            engine.push_audio(chunk).unwrap();
            if i % 10 == 9 {
                for u in engine.poll().unwrap() {
                    match u {
                        Update::Partial { .. } => partials += 1,
                        Update::Final { text, .. } => finals.push(text),
                    }
                }
            }
        }
        for u in engine.finish().unwrap() {
            if let Update::Final { text, .. } = u {
                finals.push(text);
            }
        }
        let all = finals.join(" ").to_lowercase();
        eprintln!("{dir}: finals {finals:?}, partials {partials}");
        assert!(
            all.contains("tried") && all.contains("better"),
            "{dir}: {all}"
        );
        assert!(partials > 0, "{dir}: no live words");
    }
}

/// Moonshine ships its own libonnxruntime.so.1 and sherpa-onnx links
/// nixpkgs' one; both share a soname. One speechd process loads both when a
/// session falls back, or when sessions change language. This loads
/// Moonshine first, then decodes with sherpa-onnx in the same process.
/// Skipped unless the sherpa variables above and `SPEECHD_TEST_MOONSHINE_LIB`,
/// `SPEECHD_TEST_MODELS` are set.
#[test]
fn moonshine_then_sherpa_in_one_process() {
    let var = |n: &str| std::env::var(n).ok();
    let (Some(slib), Some(models), Some(wav), Some(mlib), Some(mdir)) = (
        var("SPEECHD_TEST_SHERPA_LIB"),
        var("SPEECHD_TEST_SHERPA_MODELS"),
        var("SPEECHD_TEST_WAV"),
        var("SPEECHD_TEST_MOONSHINE_LIB"),
        var("SPEECHD_TEST_MODELS"),
    ) else {
        eprintln!("skipped: needs both Moonshine and sherpa setups");
        return;
    };
    let audio = speechd::wav::read(&std::fs::read(wav).unwrap()).unwrap();
    let mut moon = speechd::moonshine::Moonshine::new(
        mlib.into(),
        PathBuf::from(mdir).join("medium-streaming-en"),
        speechd::moonshine::Size::Medium,
    );
    moon.begin().unwrap();
    moon.push_audio(&audio).unwrap();
    let heard: Vec<_> = moon.finish().unwrap();
    assert!(!heard.is_empty(), "moonshine heard nothing");
    let dir = models.split(',').next().unwrap();
    let EngineSpec::Sherpa { model, .. } = speechd::installed::read(&PathBuf::from(dir))
        .unwrap()
        .entry
        .spec
    else {
        panic!("{dir}: not sherpa")
    };
    let mut s: Box<dyn Engine> = if model.streaming {
        Box::new(SherpaOnline::new("s".into(), slib.into(), model))
    } else {
        Box::new(SherpaOffline::new("s".into(), slib.into(), model))
    };
    s.begin().unwrap();
    s.push_audio(&audio).unwrap();
    let finals = s.finish().unwrap();
    eprintln!("after moonshine, sherpa heard: {finals:?}");
    assert!(!finals.is_empty());
}
