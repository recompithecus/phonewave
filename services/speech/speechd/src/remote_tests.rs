use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;
use crate::keys::StaticKeys;

#[path = "../tests/support/mock_openai.rs"]
mod mock;
use mock::{Behaviour, Mock, dead_url};

fn key() -> SecretRef {
    SecretRef::SecretService {
        service: "speechd".into(),
        account: "gpu".into(),
    }
}

fn keys() -> Arc<dyn KeyResolver> {
    Arc::new(StaticKeys(HashMap::from([(key(), "sk-test".to_owned())])))
}

fn remote(url: &str, timeout_ms: u64) -> Remote {
    Remote::new(
        "gpu".into(),
        url.into(),
        Some("whisper-1".into()),
        Some(key()),
        timeout_ms,
        keys(),
    )
}

fn run(r: &mut Remote) -> Result<Vec<Update>, EngineError> {
    r.begin().unwrap();
    r.push_audio(&[0.1; 1600]).unwrap();
    assert_eq!(r.poll().unwrap(), vec![]);
    r.finish()
}

#[test]
fn a_reply_lands_as_one_final_and_the_request_is_openai_shaped() {
    let server = Mock::start(Behaviour::Text(" Hello there. ".into()));
    let mut r = remote(&server.url, 2000);
    assert_eq!(
        run(&mut r).unwrap(),
        vec![Update::Final {
            phrase: 0,
            text: "Hello there.".into(),
            end: None
        }]
    );
    let reqs = server.requests();
    assert_eq!(reqs.len(), 1);
    let req = &reqs[0];
    assert_eq!(req.path, "/v1/audio/transcriptions");
    assert_eq!(req.authorization.as_deref(), Some("Bearer sk-test"));
    let boundary = req
        .content_type
        .strip_prefix("multipart/form-data; boundary=")
        .expect("multipart");
    let body = req.body_text();
    assert!(
        body.contains("name=\"model\"\r\n\r\nwhisper-1\r\n"),
        "{body}"
    );
    assert!(body.contains("name=\"response_format\"\r\n\r\njson\r\n"));
    assert!(
        body.contains(
            "name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF"
        )
    );
    assert!(body.ends_with(&format!("\r\n--{boundary}--\r\n")));
    // 1600 samples of 16-bit PCM plus the 44-byte header.
    assert!(req.body.len() > 3200 + 44);
}

#[test]
fn no_key_ref_sends_no_authorization() {
    let server = Mock::start(Behaviour::Text("ok".into()));
    let mut r = Remote::new("open".into(), server.url.clone(), None, None, 2000, keys());
    run(&mut r).unwrap();
    let req = &server.requests()[0];
    assert_eq!(req.authorization, None);
    assert!(!req.body_text().contains("name=\"model\""));
}

#[test]
fn http_failures_map_to_codes() {
    for (status, code) in [
        (401, "engine-auth"),
        (403, "engine-auth"),
        (429, "engine-rate-limited"),
        (500, "engine-server-error"),
        (503, "engine-server-error"),
        (404, "engine-failed"),
    ] {
        let server = Mock::start(Behaviour::Status(status));
        let err = run(&mut remote(&server.url, 2000)).unwrap_err();
        assert_eq!(err.code(), code, "HTTP {status}: {err}");
        assert!(err.message().contains(&status.to_string()), "{err}");
    }
}

#[test]
fn a_slow_server_times_out_within_timeout_ms() {
    let server = Mock::start(Behaviour::Slow(Duration::from_secs(3), "late".into()));
    let started = Instant::now();
    let err = run(&mut remote(&server.url, 300)).unwrap_err();
    assert_eq!(err.code(), "engine-timeout", "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn nothing_listening_is_unreachable() {
    let err = run(&mut remote(&dead_url(), 2000)).unwrap_err();
    assert_eq!(err.code(), "engine-unreachable", "{err}");
}

#[test]
fn a_key_that_cannot_be_read_is_auth_and_sends_nothing() {
    let server = Mock::start(Behaviour::Text("ok".into()));
    let mut r = Remote::new(
        "gpu".into(),
        server.url.clone(),
        None,
        Some(key()),
        2000,
        Arc::new(StaticKeys::default()),
    );
    let err = run(&mut r).unwrap_err();
    assert_eq!(err.code(), "engine-auth");
    assert!(server.requests().is_empty());
}

#[test]
fn no_audio_sends_nothing() {
    let server = Mock::start(Behaviour::Text("ok".into()));
    let mut r = remote(&server.url, 2000);
    r.begin().unwrap();
    assert_eq!(r.finish().unwrap(), vec![]);
    assert!(server.requests().is_empty());
}

#[test]
fn bad_replies_fail() {
    assert_eq!(
        reply("u", 200, "<html>").unwrap_err().code(),
        "engine-failed"
    );
    assert_eq!(
        reply("u", 200, "{\"txt\":1}").unwrap_err().code(),
        "engine-failed"
    );
    assert_eq!(reply("u", 200, "{\"text\":\"hi\"}").unwrap(), "hi");
}

#[test]
fn wav_header_and_samples() {
    let wav = wav_pcm16(&[0.0, 1.0, -1.0, 2.0]);
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 36 + 8);
    assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
    assert_eq!(&wav[36..40], b"data");
    let samples: Vec<i16> = wav[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    assert_eq!(samples, [0, 32767, -32767, 32767]);
}
