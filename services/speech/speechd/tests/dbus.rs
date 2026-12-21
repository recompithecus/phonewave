//! speechd on a private session bus: the interface answers, and the error
//! paths reach the caller as D-Bus errors and signals. No mic, no model:
//! the stack is one Moonshine entry pointed at a missing model.
//! Skipped when `dbus-daemon` is not on PATH.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use zbus::MatchRule;

#[path = "support/mock_openai.rs"]
mod mock;
use zbus::blocking::{Connection, MessageIterator, connection};
use zbus::message::Type;
use zbus::zvariant::OwnedValue;

const NAME: &str = "org.denialwm.Speech";
const PATH: &str = "/org/denialwm/Speech";
const IFACE: &str = "org.denialwm.Speech1";

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn bus() -> Option<(Kill, String)> {
    // Our own config: a build sandbox has no /etc/dbus-1/session.conf.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("speechd-test-bus-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let conf = dir.join("bus.conf");
    std::fs::write(
        &conf,
        format!(
            "<busconfig><type>session</type><listen>unix:path={}</listen>\
             <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
            dir.join("socket").display()
        ),
    )
    .ok()?;
    let config = format!("--config-file={}", conf.display());
    let mut daemon = Command::new("dbus-daemon")
        .args([&config, "--nofork", "--print-address=1", "--nopidfile"])
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut address = String::new();
    BufReader::new(daemon.stdout.take()?)
        .read_line(&mut address)
        .ok()?;
    Some((Kill(daemon), address.trim().to_owned()))
}

fn wait_for_name(conn: &Connection) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let dbus = zbus::blocking::fdo::DBusProxy::new(conn).unwrap();
    while Instant::now() < deadline {
        if dbus
            .name_has_owner(NAME.try_into().unwrap())
            .unwrap_or(false)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("speechd did not take {NAME}");
}

fn start(conn: &Connection, options: HashMap<String, OwnedValue>) -> zbus::Result<u32> {
    let reply = conn.call_method(Some(NAME), PATH, Some(IFACE), "Start", &(options,))?;
    reply.body().deserialize()
}

#[test]
fn start_without_a_model_reports_no_model_then_stops() {
    let Some((_daemon, address)) = bus() else {
        eprintln!("skipped: no dbus-daemon");
        return;
    };
    let config = std::env::temp_dir().join(format!("speechd-test-{}", std::process::id()));
    let _speechd = Kill(
        Command::new(env!("CARGO_BIN_EXE_speechd"))
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .env("XDG_CONFIG_HOME", &config)
            .env("SPEECHD_MOONSHINE_LIB", "/nonexistent/libmoonshine.so")
            .env("SPEECHD_MODELS", "/nonexistent")
            .spawn()
            .unwrap(),
    );
    let conn = connection::Builder::address(address.as_str())
        .unwrap()
        .build()
        .unwrap();
    wait_for_name(&conn);

    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface(IFACE)
        .unwrap()
        .build();
    let mut signals = MessageIterator::for_match_rule(rule, &conn, Some(64)).unwrap();

    // Not running yet: Stop is a NotRunning error.
    let err = conn
        .call_method(Some(NAME), PATH, Some(IFACE), "Stop", &())
        .unwrap_err();
    assert!(err.to_string().contains("NotRunning"), "{err}");

    // A bad option is refused before anything starts.
    let mut bad = HashMap::new();
    bad.insert("engine".to_owned(), OwnedValue::from(1u32));
    let err = start(&conn, bad).unwrap_err();
    assert!(err.to_string().contains("InvalidArgs"), "{err}");

    let session = start(&conn, HashMap::new()).unwrap();
    assert_eq!(session, 1);
    let mut seen = Vec::new();
    for msg in &mut signals {
        let msg = msg.unwrap();
        let member = msg.header().member().unwrap().to_string();
        if member == "Error" {
            let (s, code, message): (u32, String, String) = msg.body().deserialize().unwrap();
            assert_eq!(s, session);
            assert_eq!(code, "no-model");
            assert!(message.contains("moonshine-medium"), "{message}");
        }
        let done = member == "Stopped";
        if done {
            let (_, reason): (u32, String) = msg.body().deserialize().unwrap();
            assert_eq!(reason, "error");
        }
        seen.push(member);
        if done {
            break;
        }
    }
    assert_eq!(seen, ["Error", "Stopped"]);
    let _ = std::fs::remove_dir_all(&config);
}

/// A scripted mic: `pw-record`'s place, printing one second of a steady
/// tone-loud signal as raw 16 kHz f32, then holding the stream open.
fn scripted_mic(dir: &std::path::Path) -> std::path::PathBuf {
    let raw = dir.join("mic.f32");
    let bytes: Vec<u8> = (0..16_000)
        .flat_map(|i| (if i % 2 == 0 { 0.05f32 } else { -0.05 }).to_le_bytes())
        .collect();
    std::fs::write(&raw, bytes).unwrap();
    let script = dir.join("pw-record");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ncat '{}'\nexec sleep 60\n", raw.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[test]
fn a_failing_remote_hands_the_same_audio_to_the_next_remote_over_dbus() {
    let Some((_daemon, address)) = bus() else {
        eprintln!("skipped: no dbus-daemon");
        return;
    };
    let broken = mock::Mock::start(mock::Behaviour::Status(503));
    let good = mock::Mock::start(mock::Behaviour::Text(" hello\n world\n".into()));
    let config = std::env::temp_dir().join(format!("speechd-test-remote-{}", std::process::id()));
    std::fs::create_dir_all(config.join("speechd")).unwrap();
    std::fs::write(
        config.join("speechd/engines.toml"),
        format!(
            "[[engine]]\nname = \"gpu\"\ntype = \"remote\"\nurl = \"{}\"\n\n\
             [[engine]]\nname = \"second\"\ntype = \"remote\"\nurl = \"{}\"\nmodel = \"whisper-1\"\n",
            broken.url, good.url
        ),
    )
    .unwrap();
    let mic = scripted_mic(&config);
    let _speechd = Kill(
        Command::new(env!("CARGO_BIN_EXE_speechd"))
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .env("XDG_CONFIG_HOME", &config)
            .env("SPEECHD_PW_RECORD", &mic)
            .spawn()
            .unwrap(),
    );
    let conn = connection::Builder::address(address.as_str())
        .unwrap()
        .build()
        .unwrap();
    wait_for_name(&conn);
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface(IFACE)
        .unwrap()
        .build();
    let mut signals = MessageIterator::for_match_rule(rule, &conn, Some(256)).unwrap();

    let session = start(&conn, HashMap::new()).unwrap();
    let stopper = conn.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(800));
        let _ = stopper.call_method(Some(NAME), PATH, Some(IFACE), "Stop", &());
    });
    let mut seen = Vec::new();
    for msg in &mut signals {
        let msg = msg.unwrap();
        let member = msg.header().member().unwrap().to_string();
        match member.as_str() {
            "EngineChanged" => {
                let (s, from, to, code, _): (u32, String, String, String, String) =
                    msg.body().deserialize().unwrap();
                assert_eq!(s, session);
                seen.push(format!("EngineChanged {from}->{to} {code}"));
            }
            "Final" => {
                let (_, phrase, text, engine): (u32, u32, String, String) =
                    msg.body().deserialize().unwrap();
                seen.push(format!("Final {phrase} {text} by {engine}"));
            }
            "Stopped" => {
                let (_, reason): (u32, String) = msg.body().deserialize().unwrap();
                seen.push(format!("Stopped {reason}"));
                break;
            }
            "Error" => panic!("unexpected Error signal"),
            _ => {}
        }
    }
    assert_eq!(
        seen,
        [
            "EngineChanged gpu->second engine-server-error",
            "Final 0 hello world by second",
            "Stopped stopped"
        ]
    );
    // Both servers got the same audio: the whole second the mic sent.
    let (a, b) = (broken.requests(), good.requests());
    assert_eq!((a.len(), b.len()), (1, 1));
    let wav = |body: &[u8]| {
        let at = body.windows(4).position(|w| w == b"RIFF").unwrap();
        let len = u32::from_le_bytes(body[at + 40..at + 44].try_into().unwrap());
        body[at + 44..at + 44 + len as usize].to_vec()
    };
    assert_eq!(wav(&a[0].body), wav(&b[0].body));
    assert_eq!(wav(&b[0].body).len(), 16_000 * 2);
    let _ = std::fs::remove_dir_all(&config);
}
