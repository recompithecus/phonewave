//! The microphone, opened only while a dictation runs.
//!
//! `PwRecord` runs `pw-record` on PipeWire's default source at 16 kHz mono
//! `f32`. The returned guard owns the process: dropping it closes the mic.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;

use crate::engine::SAMPLE_RATE;

/// What the capture sends to the session loop.
#[derive(Debug)]
pub enum Captured {
    Audio(Vec<f32>),
    /// The source stopped by itself; the text says why.
    Ended(String),
}

/// Keeps the microphone open while alive.
pub trait Guard: Send {}

pub trait AudioSource: Send + Sync {
    /// Opens the mic and sends chunks to `tx` until the guard drops.
    fn open(&self, tx: Sender<Captured>) -> Result<Box<dyn Guard>, String>;
}

pub struct PwRecord {
    /// `pw-record`, or a full path to it.
    pub program: String,
    /// A PipeWire node name or serial; `None` is the default source.
    pub target: Option<String>,
}

impl Default for PwRecord {
    fn default() -> Self {
        Self {
            program: "pw-record".into(),
            target: None,
        }
    }
}

impl PwRecord {
    /// `SPEECHD_PW_RECORD` names another program with pw-record's output
    /// (raw 16 kHz mono f32 on stdout): tests use it as a scripted mic.
    pub fn from_env() -> Self {
        let program = std::env::var("SPEECHD_PW_RECORD").unwrap_or_else(|_| "pw-record".into());
        Self {
            program,
            target: None,
        }
    }
}

struct ChildGuard(Child);

impl Guard for ChildGuard {}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl PwRecord {
    fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = [
            "--raw",
            "--rate",
            &SAMPLE_RATE.to_string(),
            "--channels",
            "1",
            "--format",
            "f32",
            "--latency",
            "20ms",
            "-P",
            "{ media.role = Communication node.name = speechd application.name = speechd }",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        if let Some(target) = &self.target {
            args.extend(["--target".into(), target.clone()]);
        }
        args.push("-".into());
        args
    }
}

impl AudioSource for PwRecord {
    fn open(&self, tx: Sender<Captured>) -> Result<Box<dyn Guard>, String> {
        let mut child = Command::new(&self.program)
            .args(self.args())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{}: {e}", self.program))?;
        let stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        std::thread::Builder::new()
            .name("speechd-capture".into())
            .spawn(move || {
                read_f32(stdout, &tx);
                let mut why = String::new();
                let _ = stderr.read_to_string(&mut why);
                let why = why.trim();
                let why = if why.is_empty() {
                    "pw-record stopped"
                } else {
                    why
                };
                let _ = tx.send(Captured::Ended(why.to_owned()));
            })
            .map_err(|e| e.to_string())?;
        Ok(Box::new(ChildGuard(child)))
    }
}

/// Reads little-endian `f32` samples and sends them in the chunks they come.
pub fn read_f32(mut input: impl Read, tx: &Sender<Captured>) {
    let mut buf = vec![0u8; 4096];
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        carry.extend_from_slice(&buf[..n]);
        let whole = carry.len() / 4 * 4;
        let samples = carry[..whole]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        carry.drain(..whole);
        if tx.send(Captured::Audio(samples)).is_err() {
            return;
        }
    }
}

/// The root mean square of a chunk, 0.0..1.0, for the keyboard's waveform.
pub fn level(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    (sum / samples.len() as f64).sqrt().min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn samples_split_across_reads_are_joined() {
        let bytes: Vec<u8> = [0.5f32, -0.25, 1.0]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        // A reader that returns 3 bytes at a time splits every sample.
        struct Drip(Vec<u8>, usize);
        impl Read for Drip {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                let n = 3.min(self.0.len() - self.1).min(out.len());
                out[..n].copy_from_slice(&self.0[self.1..self.1 + n]);
                self.1 += n;
                Ok(n)
            }
        }
        let (tx, rx) = mpsc::channel();
        read_f32(Drip(bytes, 0), &tx);
        drop(tx);
        let got: Vec<f32> = rx
            .iter()
            .flat_map(|c| match c {
                Captured::Audio(s) => s,
                Captured::Ended(_) => vec![],
            })
            .collect();
        assert_eq!(got, vec![0.5, -0.25, 1.0]);
    }

    #[test]
    fn level_is_rms() {
        assert_eq!(level(&[]), 0.0);
        assert!((level(&[0.5, -0.5]) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn a_missing_program_fails_to_open() {
        let source = PwRecord {
            program: "/nonexistent/pw-record".into(),
            target: None,
        };
        let (tx, _rx) = mpsc::channel();
        assert!(source.open(tx).is_err());
    }

    #[test]
    fn args_ask_for_16k_mono_f32_on_stdout() {
        let args = PwRecord::default().args();
        let joined = args.join(" ");
        assert!(
            joined.contains("--rate 16000 --channels 1 --format f32"),
            "{joined}"
        );
        assert_eq!(args.last().map(String::as_str), Some("-"));
    }
}
