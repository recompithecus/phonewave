//! The remote engine: an OpenAI-compatible `POST /v1/audio/transcriptions`
//! server, one request per dictation (whole phrase, not streaming).
//!
//! The audio is kept until `finish`, sent as a 16 kHz mono WAV in a
//! multipart form (`file`, `model`, `response_format=json`) with the key as
//! a bearer token, and the reply's `text` comes back as one `Final`. Every
//! failure maps to a code the stack falls through on: unreachable, timeout
//! (`timeout_ms` for the whole request), auth (401/403, or no key),
//! rate-limited (429), server error (5xx), failed (anything else).

use std::sync::Arc;
use std::time::Duration;

use crate::config::SecretRef;
use crate::engine::{Engine, EngineError, SAMPLE_RATE, Update};
use crate::keys::KeyResolver;

pub struct Remote {
    name: String,
    pub url: String,
    pub model: Option<String>,
    pub key: Option<SecretRef>,
    pub timeout_ms: u64,
    keys: Arc<dyn KeyResolver>,
    audio: Vec<f32>,
}

impl Remote {
    pub fn new(
        name: String,
        url: String,
        model: Option<String>,
        key: Option<SecretRef>,
        timeout_ms: u64,
        keys: Arc<dyn KeyResolver>,
    ) -> Self {
        Self {
            name,
            url,
            model,
            key,
            timeout_ms,
            keys,
            audio: Vec::new(),
        }
    }

    /// Sends one utterance and returns its text.
    pub fn transcribe(&self, wav: &[u8]) -> Result<String, EngineError> {
        let bearer = match &self.key {
            Some(key) => Some(
                self.keys
                    .resolve(key)
                    .map_err(|e| EngineError::Auth(format!("{}: {e}", self.name)))?,
            ),
            None => None,
        };
        let boundary = format!("speechd-{:016x}", wav.len() as u64 ^ 0x5be3_c0de_d1c7_a7e5);
        let body = multipart(&boundary, wav, self.model.as_deref());
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(self.timeout_ms)))
            .http_status_as_error(false)
            .build()
            .into();
        let mut request = agent
            .post(&self.url)
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header("Accept", "application/json");
        if let Some(key) = bearer {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let response = request.send(&body[..]).map_err(|e| self.transport(e))?;
        let status = response.status().as_u16();
        let text = response
            .into_body()
            .with_config()
            .limit(1 << 20)
            .read_to_string()
            .map_err(|e| self.transport(e))?;
        reply(&self.url, status, &text)
    }

    fn transport(&self, error: ureq::Error) -> EngineError {
        let at = &self.url;
        match error {
            ureq::Error::Timeout(_) => {
                EngineError::Timeout(format!("{at}: no reply within {} ms", self.timeout_ms))
            }
            ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                EngineError::Timeout(format!("{at}: no reply within {} ms", self.timeout_ms))
            }
            ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Io(_) => {
                EngineError::Unreachable(format!("{at}: {error}"))
            }
            other => EngineError::Failed(format!("{at}: {other}")),
        }
    }
}

/// Maps a reply to text or to the failure the stack falls through on.
pub fn reply(url: &str, status: u16, body: &str) -> Result<String, EngineError> {
    let short: String = body.chars().take(200).collect();
    let short = short.trim();
    match status {
        200..=299 => {
            let json: serde_json::Value = serde_json::from_str(body)
                .map_err(|e| EngineError::Failed(format!("{url}: reply is not JSON: {e}")))?;
            json.get("text")
                .and_then(|t| t.as_str())
                .map(str::to_owned)
                .ok_or_else(|| EngineError::Failed(format!("{url}: reply has no \"text\"")))
        }
        401 | 403 => Err(EngineError::Auth(format!("{url}: HTTP {status}: {short}"))),
        429 => Err(EngineError::RateLimited(format!(
            "{url}: HTTP 429: {short}"
        ))),
        500..=599 => Err(EngineError::ServerError(format!(
            "{url}: HTTP {status}: {short}"
        ))),
        _ => Err(EngineError::Failed(format!(
            "{url}: HTTP {status}: {short}"
        ))),
    }
}

/// The multipart form body: `file` (audio.wav), `model`, `response_format`.
pub fn multipart(boundary: &str, wav: &[u8], model: Option<&str>) -> Vec<u8> {
    let mut out = Vec::with_capacity(wav.len() + 512);
    let mut field = |name: &str, value: &str| {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    };
    if let Some(model) = model {
        field("model", model);
    }
    field("response_format", "json");
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\n\
             Content-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(wav);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

impl Engine for Remote {
    fn name(&self) -> &str {
        &self.name
    }

    fn streaming(&self) -> bool {
        false
    }

    fn begin(&mut self) -> Result<(), EngineError> {
        self.audio.clear();
        Ok(())
    }

    fn push_audio(&mut self, samples: &[f32]) -> Result<(), EngineError> {
        self.audio.extend_from_slice(samples);
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<Update>, EngineError> {
        Ok(Vec::new())
    }

    fn finish(&mut self) -> Result<Vec<Update>, EngineError> {
        if self.audio.is_empty() {
            return Ok(Vec::new());
        }
        let wav = wav_pcm16(&self.audio);
        let text = self.transcribe(&wav)?;
        self.audio.clear();
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![Update::Final {
            phrase: 0,
            text,
            end: None,
        }])
    }

    fn cancel(&mut self) {
        self.audio.clear();
    }
}

/// A 16 kHz mono 16-bit PCM WAV file, the body every server accepts.
pub fn wav_pcm16(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
