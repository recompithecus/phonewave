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

/// Why an engine failed. `code` is the stable word the D-Bus API sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    /// No model files, or no runtime library, where the engine looks.
    NoModel(String),
    /// The engine cannot be reached or is not configured (remote engine).
    Unavailable(String),
    /// The engine ran and failed.
    Failed(String),
}

impl EngineError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoModel(_) => "no-model",
            Self::Unavailable(_) => "engine-unavailable",
            Self::Failed(_) => "engine-failed",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::NoModel(m) | Self::Unavailable(m) | Self::Failed(m) => m,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(EngineError::NoModel(String::new()).code(), "no-model");
        assert_eq!(
            EngineError::Unavailable(String::new()).code(),
            "engine-unavailable"
        );
        assert_eq!(EngineError::Failed(String::new()).code(), "engine-failed");
    }
}
