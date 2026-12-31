//! `speechd-bench`: measures an engine the way speechd drives it. Feeds a
//! WAV clip in 20 ms chunks at real-time pace (or as fast as it can with
//! `--fast`), polls every `--interval-ms`, and prints one JSON object: load
//! time, real-time factor (engine compute / audio length), first words
//! after speech onset, end-of-phrase → Final latency, peak RSS.
//!
//! `--engine moonshine --size medium|small` or `--engine whisper --model
//! FILE.bin [--language de]`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use speechd::engine::{Engine, SAMPLE_RATE, Update};
use speechd::moonshine::{Moonshine, Size};
use speechd::pool::Paths;
use speechd::sherpa::{SherpaOffline, SherpaOnline};
use speechd::vosk::Vosk;
use speechd::whisper::Whisper;

struct Args {
    engine: String,
    size: Size,
    model: Option<PathBuf>,
    language: String,
    wav: PathBuf,
    interval: Duration,
    fast: bool,
    partials: bool,
}

fn args() -> Result<Args, String> {
    let mut out = Args {
        engine: "moonshine".into(),
        size: Size::Medium,
        model: None,
        language: String::new(),
        wav: PathBuf::new(),
        interval: Duration::from_millis(200),
        fast: false,
        partials: true,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--engine" => out.engine = value()?,
            "--size" => out.size = Size::parse(&value()?).ok_or("--size medium|small")?,
            "--model" | "--model-dir" => out.model = Some(value()?.into()),
            "--language" => out.language = value()?,
            "--wav" => out.wav = value()?.into(),
            "--interval-ms" => {
                out.interval =
                    Duration::from_millis(value()?.parse().map_err(|_| "--interval-ms N")?)
            }
            "--fast" => out.fast = true,
            "--no-partials" => out.partials = false,
            _ => {
                return Err(format!(
                    "unknown argument {a}; see the source header for usage"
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

/// Seconds into the clip where the first 20 ms frame is louder than 0.012 RMS.
fn onset(audio: &[f32]) -> f64 {
    let frame = SAMPLE_RATE as usize / 50;
    audio
        .chunks(frame)
        .position(|f| (f.iter().map(|s| s * s).sum::<f32>() / f.len() as f32).sqrt() >= 0.012)
        .map_or(0.0, |i| (i * frame) as f64 / f64::from(SAMPLE_RATE))
}

#[derive(Default)]
struct Stats {
    compute: Duration,
    polls: u32,
    first_words_ms: Option<f64>,
    final_latencies: Vec<f64>,
    texts: Vec<String>,
}

impl Stats {
    fn look(&mut self, updates: Vec<Update>, wall_ms: f64) {
        for u in updates {
            if self.first_words_ms.is_none() {
                self.first_words_ms = Some(wall_ms);
            }
            if let Update::Final { text, end, .. } = u {
                if let Some(end) = end {
                    self.final_latencies
                        .push(wall_ms - end as f64 * 1000.0 / f64::from(SAMPLE_RATE));
                }
                self.texts.push(text);
            }
        }
    }
}

fn engine(args: &Args, paths: &Paths) -> Box<dyn Engine> {
    match args.engine.as_str() {
        "whisper" => {
            let model = args.model.clone().unwrap_or_default();
            let mut w = Whisper::new("whisper".into(), paths.whisper.clone(), model);
            w.partials = args.partials;
            Box::new(w)
        }
        "vosk" => {
            let dir = args.model.clone().unwrap_or_default();
            Box::new(Vosk::new("vosk".into(), paths.vosk.clone(), dir))
        }
        "sherpa" => {
            // An installed sherpa-onnx folder: its model.toml says how to run it.
            let dir = args.model.clone().unwrap_or_default();
            let spec = speechd::installed::read(&dir).map(|m| m.entry.spec);
            match spec {
                Ok(speechd::config::EngineSpec::Sherpa { model, .. }) if model.streaming => {
                    Box::new(SherpaOnline::new(
                        "sherpa".into(),
                        paths.sherpa.clone(),
                        model,
                    ))
                }
                Ok(speechd::config::EngineSpec::Sherpa { model, .. }) => {
                    let mut e = SherpaOffline::new("sherpa".into(), paths.sherpa.clone(), model);
                    e.partials = args.partials;
                    Box::new(e)
                }
                other => panic!(
                    "{}: not a sherpa-onnx model folder: {other:?}",
                    dir.display()
                ),
            }
        }
        _ => {
            let dir = args
                .model
                .clone()
                .unwrap_or_else(|| paths.model_dir(args.size));
            Box::new(Moonshine::new(paths.library.clone(), dir, args.size))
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
    let rss_before = peak_rss_mb();
    let mut engine = engine(&args, &Paths::from_env());
    engine.set_language(&args.language);
    let t = Instant::now();
    engine.begin().map_err(|e| e.to_string())?;
    let load_ms = t.elapsed().as_secs_f64() * 1000.0;

    let chunk = SAMPLE_RATE as usize / 50;
    let start = Instant::now();
    let mut stats = Stats::default();
    let mut last_poll = Duration::ZERO;
    for (k, samples) in audio.chunks(chunk).enumerate() {
        let audio_time = Duration::from_millis(20) * (k as u32 + 1);
        if !args.fast
            && let Some(wait) = (start + audio_time).checked_duration_since(Instant::now())
        {
            std::thread::sleep(wait);
        }
        let t = Instant::now();
        engine.push_audio(samples).map_err(|e| e.to_string())?;
        if audio_time - last_poll >= args.interval {
            last_poll = audio_time;
            let updates = engine.poll().map_err(|e| e.to_string())?;
            stats.compute += t.elapsed();
            stats.polls += 1;
            let wall = if args.fast {
                audio_time
            } else {
                start.elapsed()
            };
            stats.look(updates, wall.as_secs_f64() * 1000.0);
        } else {
            stats.compute += t.elapsed();
        }
    }
    let audio_ms = audio.len() as f64 * 1000.0 / f64::from(SAMPLE_RATE);
    let t = Instant::now();
    let updates = engine.finish().map_err(|e| e.to_string())?;
    let drain = t.elapsed();
    stats.compute += drain;
    let wall_end = if args.fast {
        audio_ms + drain.as_secs_f64() * 1000.0
    } else {
        start.elapsed().as_secs_f64() * 1000.0
    };
    stats.look(updates, wall_end);
    report(
        &args,
        load_ms,
        audio_ms,
        onset(&audio),
        &stats,
        drain,
        rss_before,
    );
    Ok(())
}

fn report(
    args: &Args,
    load_ms: f64,
    audio_ms: f64,
    onset_s: f64,
    s: &Stats,
    drain: Duration,
    rss_before: f64,
) {
    let mean = |v: &[f64]| {
        if v.is_empty() {
            f64::NAN
        } else {
            v.iter().sum::<f64>() / v.len() as f64
        }
    };
    let max = |v: &[f64]| v.iter().copied().fold(f64::NAN, f64::max);
    let first = s.first_words_ms.unwrap_or(f64::NAN);
    let esc = |t: &str| t.replace('\\', "\\\\").replace('"', "\\\"");
    let label = match args.engine.as_str() {
        "whisper" => format!(
            "whisper:{}",
            args.model
                .as_ref()
                .and_then(|m| m.file_name())
                .map_or("?".into(), |n| n.to_string_lossy().into_owned())
        ),
        "vosk" | "sherpa" => format!(
            "{}:{}",
            args.engine,
            args.model
                .as_ref()
                .and_then(|m| m.file_name())
                .map_or("?".into(), |n| n.to_string_lossy().into_owned())
        ),
        _ => format!("moonshine:{}", args.size.as_str()),
    };
    let label = if args.partials {
        label
    } else {
        format!("{label}:no-partials")
    };
    println!(
        "{{\"engine\":\"{label}\",\"mode\":\"{}\",\"interval_ms\":{},\"audio_s\":{:.2},\"load_ms\":{:.0},\
\"rtf\":{:.3},\"polls\":{},\"first_words_after_onset_ms\":{:.0},\
\"final_after_phrase_end_ms_mean\":{:.0},\"final_after_phrase_end_ms_max\":{:.0},\"drain_ms\":{:.0},\
\"phrases\":{},\"peak_rss_mb\":{:.0},\"rss_before_load_mb\":{:.0},\"text\":\"{}\"}}",
        if args.fast { "fast" } else { "realtime" },
        args.interval.as_millis(),
        audio_ms / 1000.0,
        load_ms,
        s.compute.as_secs_f64() * 1000.0 / audio_ms,
        s.polls,
        first - onset_s * 1000.0,
        mean(&s.final_latencies),
        max(&s.final_latencies),
        drain.as_secs_f64() * 1000.0,
        s.texts.len(),
        peak_rss_mb(),
        rss_before,
        esc(&s.texts.join(" ")),
    );
}
