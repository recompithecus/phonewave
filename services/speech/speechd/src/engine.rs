//! The engine seam: every speech-to-text backend speechd can drive.
//!
//! A session feeds an engine 16 kHz mono `f32` samples and asks it for
//! updates. A streaming engine (Moonshine) returns partial phrases while the
//! user talks; a whole-phrase engine (the remote OpenAI-compatible one)
//! returns nothing until `finish`, so the keyboard shows the waveform alone.

use std::fmt;

/// The sample rate every engine receives.
pub const SAMPLE_RATE: u32 = 16_000;

/// One change to the transcript. `phrase` counts phrases from 0 within one
/// session; a phrase's partials share its index and end in one `Final`.
#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    /// The words heard so far in a phrase the model may still change.
    Partial { phrase: u32, text: String },
    /// A phrase the model has finished (a pause, or the end of the session).
    /// `end` is the sample (counted from `begin`) where the phrase's audio
    /// ends, when the engine knows it; `None` means all audio pushed so far.
    Final {
        phrase: u32,
        text: String,
        end: Option<u64>,
    },
}

/// CPU threads for an engine that decodes on the CPU: all cores but two,
/// at least one, so the shell stays smooth while dictating.
pub fn cpu_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .saturating_sub(2)
        .max(1)
}

/// Text as the keyboard types it: one line, single spaces, no padding.
/// Engines may put line breaks between segments (whisper.cpp's server
/// does), which would land in the app's field as new lines.
pub fn tidy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Why an engine failed. `code` is the stable word the D-Bus API sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    /// No model files, or no runtime library, where the engine looks.
    NoModel(String),
    /// The server cannot be reached: DNS, refused, reset, no route.
    Unreachable(String),
    /// The request did not finish within the entry's `timeout_ms`.
    Timeout(String),
    /// The server refused the key (401, 403), or the key cannot be read.
    Auth(String),
    /// The server asked to slow down (429).
    RateLimited(String),
    /// The server failed (5xx).
    ServerError(String),
    /// The engine ran and failed: a bad reply, a model error, another 4xx.
    Failed(String),
}

impl EngineError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoModel(_) => "no-model",
            Self::Unreachable(_) => "engine-unreachable",
            Self::Timeout(_) => "engine-timeout",
            Self::Auth(_) => "engine-auth",
            Self::RateLimited(_) => "engine-rate-limited",
            Self::ServerError(_) => "engine-server-error",
            Self::Failed(_) => "engine-failed",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::NoModel(m)
            | Self::Unreachable(m)
            | Self::Timeout(m)
            | Self::Auth(m)
            | Self::RateLimited(m)
            | Self::ServerError(m)
            | Self::Failed(m) => m,
        }
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for EngineError {}

/// A speech-to-text backend. One session at a time: `begin`, then any
/// number of `push_audio` and `poll`, then `finish` or `cancel`.
pub trait Engine: Send {
    /// A short name for the `Engine` property, such as `moonshine-medium`.
    fn name(&self) -> &str;

    /// True when `poll` returns partials while the user speaks.
    fn streaming(&self) -> bool;

    /// The session's language (BCP 47; empty means the engine's choice).
    /// Engines with one language ignore it.
    fn set_language(&mut self, _language: &str) {}

    /// Starts a new utterance stream. Loads the model on first use.
    fn begin(&mut self) -> Result<(), EngineError>;

    /// Adds samples (16 kHz, mono, -1.0..1.0). Must be cheap.
    fn push_audio(&mut self, samples: &[f32]) -> Result<(), EngineError>;

    /// Runs the model over new audio and returns what changed.
    fn poll(&mut self) -> Result<Vec<Update>, EngineError>;

    /// Ends the stream: every phrase still open comes back as `Final`.
    fn finish(&mut self) -> Result<Vec<Update>, EngineError>;

    /// Ends the stream and drops whatever is still open.
    fn cancel(&mut self);
}

/// An engine that cannot run; it fails at `begin` with `no-model`.
pub struct Missing(pub String);

impl Engine for Missing {
    fn name(&self) -> &str {
        "missing"
    }
    fn streaming(&self) -> bool {
        false
    }
    fn begin(&mut self) -> Result<(), EngineError> {
        Err(EngineError::NoModel(self.0.clone()))
    }
    fn push_audio(&mut self, _: &[f32]) -> Result<(), EngineError> {
        Err(EngineError::NoModel(self.0.clone()))
    }
    fn poll(&mut self) -> Result<Vec<Update>, EngineError> {
        Err(EngineError::NoModel(self.0.clone()))
    }
    fn finish(&mut self) -> Result<Vec<Update>, EngineError> {
        Err(EngineError::NoModel(self.0.clone()))
    }
    fn cancel(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidy_makes_one_line() {
        assert_eq!(tidy(" It was.\n It was not\n.\n"), "It was. It was not .");
        assert_eq!(tidy("a\t\tb\r\nc"), "a b c");
        assert_eq!(tidy(" \n "), "");
    }

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(EngineError::NoModel(String::new()).code(), "no-model");
        let codes: Vec<_> = [
            EngineError::Unreachable(String::new()),
            EngineError::Timeout(String::new()),
            EngineError::Auth(String::new()),
            EngineError::RateLimited(String::new()),
            EngineError::ServerError(String::new()),
        ]
        .iter()
        .map(EngineError::code)
        .collect();
        assert_eq!(
            codes,
            [
                "engine-unreachable",
                "engine-timeout",
                "engine-auth",
                "engine-rate-limited",
                "engine-server-error"
            ]
        );
        assert_eq!(EngineError::Failed(String::new()).code(), "engine-failed");
    }
}
