//! The remote engine seam: an OpenAI-compatible
//! `POST /v1/audio/transcriptions` server, one request per dictation.
//!
//! Step 2 builds the part that does not talk to a network: the entry's
//! settings, the audio buffer and the WAV body. `transcribe` is the one
//! function step 3 fills in (multipart POST with `file`, `model`,
//! `response_format=json`; the key from the secret store as a bearer
//! token; `timeout_ms` as the whole-request deadline). Until then every
//! remote entry fails with `engine-unavailable`, and the stack falls
//! through to the next entry with the same audio.

use crate::config::SecretRef;
use crate::engine::{Engine, EngineError, SAMPLE_RATE, Update};

pub struct Remote {
    name: String,
    pub url: String,
    pub model: Option<String>,
    pub key: Option<SecretRef>,
    pub timeout_ms: u64,
    audio: Vec<f32>,
}

impl Remote {
    pub fn new(
        name: String,
        url: String,
        model: Option<String>,
        key: Option<SecretRef>,
        timeout_ms: u64,
    ) -> Self {
        Self {
            name,
            url,
            model,
            key,
            timeout_ms,
            audio: Vec::new(),
        }
    }

    /// Sends one utterance and returns its text. Step 3.
    fn transcribe(&self, _wav: &[u8]) -> Result<String, EngineError> {
        Err(EngineError::Unavailable(format!(
            "{}: the remote engine is not built yet",
            self.url
        )))
    }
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
mod tests {
    use super::*;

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

    #[test]
    fn until_step_3_a_remote_entry_is_unavailable_at_finish() {
        let mut r = Remote::new(
            "gpu".into(),
            "http://x/v1/audio/transcriptions".into(),
            None,
            None,
            100,
        );
        r.begin().unwrap();
        r.push_audio(&[0.1; 160]).unwrap();
        assert_eq!(r.poll().unwrap(), vec![]);
        assert_eq!(r.finish().unwrap_err().code(), "engine-unavailable");
        assert!(!r.streaming());
    }
}
