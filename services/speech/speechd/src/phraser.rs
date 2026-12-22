//! Cuts a live audio stream into phrases for a whole-window model
//! (Whisper, Parakeet): a phrase ends at a pause, and the open phrase is decoded
//! again every so often for live words. Pure logic, no model.

use crate::engine::SAMPLE_RATE;

/// 20 ms frames.
const FRAME: usize = SAMPLE_RATE as usize / 50;
/// RMS above which a frame counts as speech. Opinion: room noise on asama
/// measured 0.000-0.006, speech nearby 0.01-0.06 (2026-12-21).
const VOICE: f32 = 0.012;
/// A pause this long ends a phrase.
const PAUSE_FRAMES: usize = 30; // 0.6 s
/// Speech shorter than this is a click, not a phrase.
const MIN_SPEECH_FRAMES: usize = 5; // 0.1 s
/// Whisper sees 30 s at most; a phrase is cut before that.
const MAX_PHRASE: usize = SAMPLE_RATE as usize * 28;
/// Silence kept before speech, so the first word is not clipped.
const LEAD: usize = SAMPLE_RATE as usize * 3 / 10;

/// New audio between two partial decodes of the open phrase, at least.
const PARTIAL_EVERY: usize = SAMPLE_RATE as usize; // 1 s

/// A partial waits for at least this many times the last decode's time
/// of new audio, so a slow model spends at most half the CPU on partials
/// and never falls behind the speaker.
const PARTIAL_COST_FACTOR: u32 = 2;

/// Samples of new audio before the next partial, after a decode that took
/// `last`.
pub fn partial_gap(last: std::time::Duration) -> usize {
    let paced = (last * PARTIAL_COST_FACTOR).as_secs_f64() * f64::from(SAMPLE_RATE);
    PARTIAL_EVERY.max(paced as usize)
}

/// What the engine should do after new audio.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Decode `audio()` and send it as the final text of the open phrase,
    /// then call `close`.
    Final,
    /// Decode `audio()` for a partial.
    Partial,
}

#[derive(Debug, Default)]
pub struct Phraser {
    audio: Vec<f32>,
    /// Absolute sample number of `audio[0]`.
    base: u64,
    pending: Vec<f32>,
    speech_frames: usize,
    silence_frames: usize,
    /// Samples in `audio` at the last partial decode.
    decoded_at: usize,
}

impl Phraser {
    pub fn audio(&self) -> &[f32] {
        &self.audio
    }

    pub fn has_speech(&self) -> bool {
        self.speech_frames >= MIN_SPEECH_FRAMES
    }

    /// Absolute sample number where the open phrase ends.
    pub fn end(&self) -> u64 {
        self.base + self.audio.len() as u64
    }

    pub fn push(&mut self, samples: &[f32]) {
        self.pending.extend_from_slice(samples);
        let whole = self.pending.len() / FRAME * FRAME;
        for frame in self.pending[..whole].as_chunks::<FRAME>().0 {
            let rms = (frame.iter().map(|s| s * s).sum::<f32>() / FRAME as f32).sqrt();
            if rms >= VOICE {
                self.speech_frames += 1;
                self.silence_frames = 0;
            } else {
                self.silence_frames += 1;
            }
        }
        let frames: Vec<f32> = self.pending.drain(..whole).collect();
        self.audio.extend_from_slice(&frames);
        if !self.has_speech() && self.silence_frames >= PAUSE_FRAMES {
            // A blip too short for speech, long gone: forget it.
            self.speech_frames = 0;
        }
        if self.speech_frames == 0 && self.audio.len() > LEAD {
            // Only silence so far: keep a short lead-in, drop the rest.
            let drop = self.audio.len() - LEAD;
            self.audio.drain(..drop);
            self.base += drop as u64;
        }
    }

    /// `every` samples of new audio between partial decodes.
    pub fn step(&self, every: usize) -> Step {
        if !self.has_speech() {
            return Step::Nothing;
        }
        if self.silence_frames >= PAUSE_FRAMES || self.audio.len() >= MAX_PHRASE {
            return Step::Final;
        }
        if every > 0 && self.audio.len() >= self.decoded_at + every {
            return Step::Partial;
        }
        Step::Nothing
    }

    pub fn decoded(&mut self) {
        self.decoded_at = self.audio.len();
    }

    /// Ends the open phrase after its Final.
    pub fn close(&mut self) {
        self.base += self.audio.len() as u64;
        self.audio.clear();
        self.speech_frames = 0;
        self.silence_frames = 0;
        self.decoded_at = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f32) -> Vec<f32> {
        (0..(seconds * SAMPLE_RATE as f32) as usize)
            .map(|i| if i % 2 == 0 { 0.1 } else { -0.1 })
            .collect()
    }

    fn quiet(seconds: f32) -> Vec<f32> {
        vec![0.0; (seconds * SAMPLE_RATE as f32) as usize]
    }

    #[test]
    fn silence_alone_is_nothing_and_stays_short() {
        let mut p = Phraser::default();
        p.push(&quiet(5.0));
        assert_eq!(p.step(SAMPLE_RATE as usize), Step::Nothing);
        assert!(p.audio().len() <= LEAD);
        assert_eq!(p.end(), 5 * SAMPLE_RATE as u64);
    }

    #[test]
    fn speech_then_a_pause_is_a_final_with_its_lead_in() {
        let mut p = Phraser::default();
        p.push(&quiet(1.0));
        p.push(&tone(1.0));
        assert_eq!(p.step(0), Step::Nothing);
        p.push(&quiet(0.7));
        assert_eq!(p.step(0), Step::Final);
        assert_eq!(p.audio().len(), LEAD + 16_000 + 11_200);
        p.close();
        assert_eq!(p.end(), (2.7 * 16_000.0) as u64);
        assert_eq!(p.step(0), Step::Nothing);
    }

    #[test]
    fn partials_come_every_so_many_samples() {
        let mut p = Phraser::default();
        p.push(&tone(1.0));
        assert_eq!(p.step(16_000), Step::Partial);
        p.decoded();
        p.push(&tone(0.5));
        assert_eq!(p.step(16_000), Step::Nothing);
        p.push(&tone(0.5));
        assert_eq!(p.step(16_000), Step::Partial);
    }

    #[test]
    fn a_long_phrase_is_cut_before_whisper_s_window() {
        let mut p = Phraser::default();
        p.push(&tone(28.0));
        assert_eq!(p.step(0), Step::Final);
    }

    #[test]
    fn speech_in_20_ms_chunks_still_counts() {
        let mut p = Phraser::default();
        for chunk in quiet(1.0).chunks(320).chain(tone(1.0).chunks(320)) {
            p.push(chunk);
        }
        assert!(p.has_speech());
        for chunk in quiet(0.7).chunks(320) {
            p.push(chunk);
        }
        assert_eq!(p.step(0), Step::Final);
        assert_eq!(p.audio().len(), LEAD + 16_000 + 11_200);
    }

    #[test]
    fn a_click_is_not_speech() {
        let mut p = Phraser::default();
        p.push(&tone(0.04));
        p.push(&quiet(1.0));
        assert_eq!(p.step(0), Step::Nothing);
    }
}
