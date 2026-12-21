//! speechd on a private session bus: the interface answers, and the error
//! paths reach the caller as D-Bus errors and signals. No mic, no model:
//! the stack is one Moonshine entry pointed at a missing model.
//! Skipped when `dbus-daemon` is not on PATH.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use zbus::MatchRule;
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
    let dir = std::env::temp_dir().join(format!("speechd-test-bus-{}", std::process::id()));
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
