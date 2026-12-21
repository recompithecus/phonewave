//! `speechd-bench`: measures a Moonshine streaming model the way speechd
//! drives it. Feeds a WAV clip in 20 ms chunks at real-time pace, runs the
//! model every `--interval-ms`, and prints one JSON object:
//! load time, real-time factor (model compute / audio length), first-partial
//! latency (after speech onset), end-of-speech → final latency, peak RSS.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use speechd::engine::{Engine, SAMPLE_RATE};
use speechd::moonshine::ffi::Line;
use speechd::moonshine::{Moonshine, Size};
use speechd::pool::Paths;

struct Args {
    size: Size,
    wav: PathBuf,
    model_dir: Option<PathBuf>,
    interval: Duration,
    fast: bool,
}

fn args() -> Result<Args, String> {
    let mut out = Args {
        size: Size::Medium,
        wav: PathBuf::new(),
        model_dir: None,
        interval: Duration::from_millis(200),
        fast: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--size" => out.size = Size::parse(&value()?).ok_or("--size medium|small")?,
            "--wav" => out.wav = value()?.into(),
            "--model-dir" => out.model_dir = Some(value()?.into()),
            "--interval-ms" => {
                out.interval =
                    Duration::from_millis(value()?.parse().map_err(|_| "--interval-ms N")?)
            }
            "--fast" => out.fast = true,
            _ => {
                return Err(format!(
                    "usage: speechd-bench --wav FILE [--size medium|small] [--model-dir DIR] [--interval-ms 200] [--fast]; unknown {a}"
                ));
            }
        }
    }
    if out.wav.as_os_str().is_empty() {
        return Err("--wav FILE is required".into());
    }
    Ok(out)
}

fn peak_rss_mb() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0)
}

#[derive(Default)]
struct Stats {
    compute: Duration,
    polls: u32,
    first_partial: Option<(f64, f64)>,
    final_latencies: Vec<f64>,
    seen_complete: usize,
}

impl Stats {
    /// `wall_ms` is the real time since feeding began; in real-time mode it
    /// equals the audio time fed.
    fn look(&mut self, lines: &[Line], wall_ms: f64) {
        if self.first_partial.is_none()
            && let Some(l) = lines.iter().find(|l| !l.text.trim().is_empty())
        {
            self.first_partial = Some((wall_ms, wall_ms - f64::from(l.start_time) * 1000.0));
        }
        for line in lines.iter().skip(self.seen_complete) {
            if !line.complete {
                break;
            }
            let end_ms = f64::from(line.start_time + line.duration) * 1000.0;
            if !line.text.trim().is_empty() {
                self.final_latencies.push(wall_ms - end_ms);
            }
            self.seen_complete += 1;
        }
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("speechd-bench: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = args()?;
    let audio = speechd::wav::read(&std::fs::read(&args.wav).map_err(|e| e.to_string())?)?;
    let paths = Paths::from_env();
    let dir = args
        .model_dir
        .clone()
        .unwrap_or_else(|| paths.model_dir(args.size));
    let rss_before = peak_rss_mb();
    let mut engine = Moonshine::new(paths.library.clone(), dir, args.size);
    let t = Instant::now();
    engine.load().map_err(|e| e.to_string())?;
    let load_ms = t.elapsed().as_secs_f64() * 1000.0;
    engine.begin().map_err(|e| e.to_string())?;

    let chunk = SAMPLE_RATE as usize / 50; // 20 ms
    let chunk_time = Duration::from_millis(20);
    let start = Instant::now();
    let mut stats = Stats::default();
    let mut last_poll_audio = Duration::ZERO;
    for (k, samples) in audio.chunks(chunk).enumerate() {
        let audio_time = chunk_time * (k as u32 + 1);
        if !args.fast {
            let target = start + audio_time;
            if let Some(wait) = target.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
        let t = Instant::now();
        engine.push_audio(samples).map_err(|e| e.to_string())?;
        if audio_time - last_poll_audio >= args.interval {
            last_poll_audio = audio_time;
            let lines = engine.lines(0).map_err(|e| e.to_string())?;
            stats.compute += t.elapsed();
            stats.polls += 1;
            let wall = if args.fast {
                audio_time
            } else {
                start.elapsed()
            };
            stats.look(&lines, wall.as_secs_f64() * 1000.0);
        } else {
            stats.compute += t.elapsed();
        }
    }
    let audio_ms = audio.len() as f64 * 1000.0 / f64::from(SAMPLE_RATE);
    let t = Instant::now();
    let lines = engine.drain_lines().map_err(|e| e.to_string())?;
    let drain = t.elapsed();
    stats.compute += drain;
    let wall_end = if args.fast {
        audio_ms + drain.as_secs_f64() * 1000.0
    } else {
        start.elapsed().as_secs_f64() * 1000.0
    };
    stats.look(&lines, wall_end);
    report(&args, load_ms, audio_ms, &stats, drain, &lines, rss_before);
    Ok(())
}

fn report(
    args: &Args,
    load_ms: f64,
    audio_ms: f64,
    s: &Stats,
    drain: Duration,
    lines: &[Line],
    rss_before: f64,
) {
    let text: Vec<&str> = lines
        .iter()
        .map(|l| l.text.trim())
        .filter(|t| !t.is_empty())
        .collect();
    let mean = |v: &[f64]| {
        if v.is_empty() {
            f64::NAN
        } else {
            v.iter().sum::<f64>() / v.len() as f64
        }
    };
    let max = |v: &[f64]| v.iter().copied().fold(f64::NAN, f64::max);
    let (first_wall, first_onset) = s.first_partial.unwrap_or((f64::NAN, f64::NAN));
    let esc = |t: &str| t.replace('\\', "\\\\").replace('"', "\\\"");
    println!(
        "{{\"size\":\"{}\",\"mode\":\"{}\",\"interval_ms\":{},\"audio_s\":{:.2},\"load_ms\":{:.0},\
\"rtf\":{:.3},\"polls\":{},\"mean_poll_ms\":{:.1},\"first_partial_wall_ms\":{:.0},\
\"first_partial_after_onset_ms\":{:.0},\"final_after_speech_end_ms_mean\":{:.0},\
\"final_after_speech_end_ms_max\":{:.0},\"drain_ms\":{:.0},\"phrases\":{},\
\"peak_rss_mb\":{:.0},\"rss_before_load_mb\":{:.0},\"text\":\"{}\"}}",
        args.size.as_str(),
        if args.fast { "fast" } else { "realtime" },
        args.interval.as_millis(),
        audio_ms / 1000.0,
        load_ms,
        s.compute.as_secs_f64() * 1000.0 / audio_ms,
        s.polls,
        s.compute.as_secs_f64() * 1000.0 / f64::from(s.polls.max(1)),
        first_wall,
        first_onset,
        mean(&s.final_latencies),
        max(&s.final_latencies),
        drain.as_secs_f64() * 1000.0,
        s.final_latencies.len(),
        peak_rss_mb(),
        rss_before,
        esc(&text.join(" ")),
    );
}
