//! `speechd-try [SECONDS]`: one dictation from the terminal. Calls Start on
//! the session bus, prints every signal as one line, and calls Stop after
//! SECONDS (default 8) unless the session ends first. A keyboard does the
//! same; speechd cancels a session whose caller leaves the bus, so a
//! one-shot `busctl call Start` cannot hold one open.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::OwnedValue;
use zbus::{MatchRule, Message};

const NAME: &str = "org.denialwm.Speech";
const PATH: &str = "/org/denialwm/Speech";
const IFACE: &str = "org.denialwm.Speech1";

fn main() {
    if let Err(e) = run() {
        eprintln!("speechd-try: {e}");
        std::process::exit(1);
    }
}

fn line(msg: &Message) -> Option<(String, bool)> {
    let member = msg.header().member()?.to_string();
    let body = msg.body();
    let text = match member.as_str() {
        "Partial" | "Final" => {
            let (s, p, t, details): (u32, u32, String, HashMap<String, OwnedValue>) =
                body.deserialize().ok()?;
            let e = details
                .get("engine")
                .and_then(|v| String::try_from(v.clone()).ok())
                .unwrap_or_default();
            format!("{member} session={s} phrase={p} engine={e} {t:?}")
        }
        "Level" => {
            let (s, l): (u32, f64) = body.deserialize().ok()?;
            format!("Level session={s} {l:.4}")
        }
        "EngineChanged" => {
            let (s, f, t, c, m): (u32, String, String, String, String) = body.deserialize().ok()?;
            format!("EngineChanged session={s} {f} -> {t} {c}: {m}")
        }
        "Error" => {
            let (s, c, m): (u32, String, String) = body.deserialize().ok()?;
            format!("Error session={s} {c}: {m}")
        }
        "Stopped" => {
            let (s, r): (u32, String) = body.deserialize().ok()?;
            return Some((format!("Stopped session={s} {r}"), true));
        }
        _ => return None,
    };
    Some((text, false))
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let seconds: u64 = std::env::args().nth(1).map_or(Ok(8), |s| s.parse())?;
    let conn = Connection::session()?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface(IFACE)?
        .path(PATH)?
        .build();
    let mut signals = MessageIterator::for_match_rule(rule, &conn, Some(256))?;
    let options: HashMap<String, OwnedValue> = HashMap::new();
    let reply = conn.call_method(Some(NAME), PATH, Some(IFACE), "Start", &(options,))?;
    let session: u32 = reply.body().deserialize()?;
    println!("Start -> session {session}");
    let started = Instant::now();
    let mut levels = 0u32;
    // The iterator blocks; a helper thread calls Stop on time.
    let stopper = conn.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(seconds));
        let _ = stopper.call_method(Some(NAME), PATH, Some(IFACE), "Stop", &());
    });
    for msg in &mut signals {
        let Some((text, done)) = line(&msg?) else {
            continue;
        };
        if text.starts_with("Level") {
            levels += 1;
            if levels % 16 != 1 {
                continue; // about one level line per second
            }
        }
        println!("{:6.2}s {text}", started.elapsed().as_secs_f64());
        if done {
            break;
        }
    }
    println!("levels received: {levels}");
    Ok(())
}
