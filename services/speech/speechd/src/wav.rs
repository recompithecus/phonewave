//! Reads a WAV file into 16 kHz mono `f32`, for the benchmark and tests.

use crate::engine::SAMPLE_RATE;

pub fn read(bytes: &[u8]) -> Result<Vec<f32>, String> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut format: Option<(u16, u16, u32, u16)> = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &bytes[at + 8..(at + 8 + len).min(bytes.len())];
        match id {
            b"fmt " if body.len() >= 16 => {
                let u16_at = |i: usize| u16::from_le_bytes([body[i], body[i + 1]]);
                let rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
                format = Some((u16_at(0), u16_at(2), rate, u16_at(14)));
            }
            b"data" => {
                let (tag, channels, rate, bits) = format.ok_or("data before fmt")?;
                let mono = decode(body, tag, channels, bits)?;
                return Ok(resample(&mono, rate));
            }
            _ => {}
        }
        at += 8 + len + (len & 1);
    }
    Err("no data chunk".into())
}

fn decode(body: &[u8], tag: u16, channels: u16, bits: u16) -> Result<Vec<f32>, String> {
    let channels = usize::from(channels.max(1));
    let samples: Vec<f32> = match (tag, bits) {
        (1, 16) => body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
            .collect(),
        (3, 32) | (0xFFFE, 32) => body
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect(),
        _ => return Err(format!("unsupported WAV format {tag} with {bits} bits")),
    };
    Ok(samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect())
}

/// Linear resampling to 16 kHz; good enough for a benchmark clip.
pub fn resample(input: &[f32], rate: u32) -> Vec<f32> {
    if rate == SAMPLE_RATE || input.is_empty() {
        return input.to_vec();
    }
    let ratio = f64::from(rate) / f64::from(SAMPLE_RATE);
    let len = (input.len() as f64 / ratio) as usize;
    (0..len)
        .map(|i| {
            let pos = i as f64 * ratio;
            let j = pos as usize;
            let frac = (pos - j as f64) as f32;
            let a = input[j];
            let b = *input.get(j + 1).unwrap_or(&a);
            a + (b - a) * frac
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::wav_pcm16;

    #[test]
    fn reads_back_what_the_remote_engine_writes() {
        let samples = [0.0, 0.5, -0.5];
        let back = read(&wav_pcm16(&samples)).unwrap();
        for (a, b) in samples.iter().zip(&back) {
            assert!((a - b).abs() < 1e-3);
        }
    }

    #[test]
    fn halves_48k_to_16k_length() {
        assert_eq!(resample(&[0.0; 48], 48_000).len(), 16);
    }
}
