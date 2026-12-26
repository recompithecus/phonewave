//! The whole way of a picture, against a server on this machine.
use super::*;
use crate::mms::fetch::{Job, answer, dir_for, get_message};
use crate::sms::store::FETCHED;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

const ANN: &str = "+15550001111";
const DAY: i64 = 24 * 60 * 60;
/// When the notice came.
const T0: i64 = 1_700_000_000;
const JPEG: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];

/// A carrier's server: answers every GET alike, and keeps what it was told.
struct Server {
    url: String,
    told: Arc<Mutex<Vec<Told>>>,
}

/// The first line of a request, and its body.
type Told = (String, Vec<u8>);

impl Server {
    fn new(status: u16, body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let told = Arc::new(Mutex::new(vec![]));
        let heard = told.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut from = BufReader::new(stream.try_clone().unwrap());
                let (mut first, mut length) = (String::new(), 0);
                from.read_line(&mut first).unwrap();
                loop {
                    let mut line = String::new();
                    from.read_line(&mut line).unwrap();
                    if let Some(n) = line.strip_prefix("Content-Length: ") {
                        length = n.trim().parse().unwrap();
                    }
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let mut said = vec![0; length];
                from.read_exact(&mut said).unwrap();
                let (status, body) = match first.starts_with("GET") {
                    true => (status, &body[..]),
                    false => (200, &b""[..]),
                };
                heard.lock().unwrap().push((first, said));
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&[head.as_bytes(), body].concat());
            }
        });
        Self { url, told }
    }
    /// The answers it got.
    fn answers(&self) -> Vec<Vec<u8>> {
        let told = self.told.lock().unwrap();
        let posts = told.iter().filter(|(first, _)| first.starts_with("POST"));
        posts.map(|(_, said)| said.clone()).collect()
    }
}

fn uintvar(mut n: usize) -> Vec<u8> {
    let mut out = vec![(n & 0x7f) as u8];
    while n > 0x7f {
        n >>= 7;
        out.insert(0, (n & 0x7f) as u8 | 0x80);
    }
    out
}

/// An m-retrieve.conf with these parts: a short code for the type, the octets.
fn message(date: u32, parts: &[(u8, &[u8])]) -> Vec<u8> {
    let mut p = vec![0x8c, 0x84, 0x8d, 0x92, 0x85, 0x04];
    p.extend(date.to_be_bytes());
    p.extend([0x84, 0xa3, parts.len() as u8]);
    for (kind, data) in parts {
        p.push(1);
        p.extend(uintvar(data.len()));
        p.push(*kind);
        p.extend_from_slice(data);
    }
    p
}

/// A folder of a test's own, gone with it.
struct Folder(std::path::PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("dmail-queue-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Phone {
    store: Store,
    dir: Folder,
}

impl Phone {
    /// A notice from Ann of a message on `server` came.
    fn told(server: &Server) -> Self {
        let mut store = Store::in_memory().unwrap();
        let place = format!("{}/m?T1", server.url);
        store
            .mms_notice("T1", &place, ANN, Some(9), T0, T0 + 3 * DAY)
            .unwrap();
        let dir = Folder::new();
        Self { store, dir }
    }
    fn job(&self, server: &Server, id: &str, location: &str) -> Job {
        Job {
            transaction_id: id.into(),
            location: location.into(),
            notify_url: Some(format!("{}/wapenc", server.url)),
            append_transaction_id: false,
            proxy: None,
            headers: vec![],
            link: "lo",
            dns: vec![],
            dir: dir_for(&self.dir.0, id),
        }
    }
    fn state(&self, now: i64) -> Vec<String> {
        let all = self.store.notices(now).unwrap();
        all.into_iter().map(|n| n.2).collect()
    }
    /// Does what is due at `now`, as a driver does. Returns what changed.
    fn step(&mut self, server: &Server, now: i64) -> Option<Change> {
        match work(&self.store, now).unwrap()? {
            Work::Fetch(notice) => {
                let job = self.job(server, "T1", &notice.location);
                match get_message(&job) {
                    Ok(f) => {
                        let (_, peer) = fetched(&mut self.store, &notice, &f, now).unwrap()?;
                        Some((notice.transaction_id, peer, FETCHED))
                    }
                    Err(e) => failed(&self.store, &notice, &e, now).unwrap(),
                }
            }
            Work::Answer(id, attempts) => {
                let arrived = answer(&self.job(server, &id, "")).is_ok();
                answered(&self.store, &id, attempts, arrived, now).unwrap();
                None
            }
        }
    }
}

fn changed(state: &'static str) -> Option<Change> {
    Some(("T1".into(), ANN.into(), state))
}

#[test]
fn a_picture_comes_and_the_network_hears_of_it_after_it_is_kept() {
    let server = Server::new(
        200,
        message(T0 as u32 - 5, &[(0x83, b"Look"), (0x9e, JPEG)]),
    );
    let mut phone = Phone::told(&server);
    assert_eq!(came(&phone.store, "T1").unwrap(), changed(WAITING));
    assert_eq!(phone.state(T0), ["waiting"]);

    assert_eq!(phone.step(&server, T0 + 1), changed(FETCHED));
    let row = &phone.store.notices(T0 + 1).unwrap()[0];
    assert_eq!((row.2.as_str(), row.6 > 0), ("fetched", true));
    let texts = phone.store.messages(ANN, i64::MAX, 9).unwrap();
    assert_eq!((texts[0].2.as_str(), texts[0].3), ("Look", T0 - 5));
    let parts = phone.store.parts(row.6).unwrap();
    assert_eq!((parts.len(), parts[0].0.as_str()), (1, "image/jpeg"));
    assert_eq!(std::fs::read(&parts[0].2).unwrap(), JPEG);
    // Only now may the network delete its copy.
    assert!(server.answers().is_empty());

    assert_eq!(phone.step(&server, T0 + 2), None);
    let said = [0x8c, 0x83, 0x98, b'T', b'1', 0, 0x8d, 0x92, 0x95, 0x81];
    assert_eq!(server.answers(), [said]);
    assert_eq!(work(&phone.store, T0 + DAY).unwrap(), None);

    // The network did not hear it, and sends the notice again: one more answer,
    // and no second message.
    came_again(&phone.store, "T1", T0 + 60).unwrap();
    phone.step(&server, T0 + 60);
    assert_eq!(server.answers().len(), 2);
    assert_eq!(phone.store.messages(ANN, i64::MAX, 9).unwrap().len(), 1);
}

#[test]
fn a_message_to_a_group_says_so() {
    for (to, people) in [(1, 2), (3, 4)] {
        let mut bytes = message(T0 as u32, &[(0x9e, JPEG)]);
        for n in 0..to {
            let address = format!("+1555000222{n}/TYPE=PLMN\0");
            bytes.splice(4..4, [&[0x97], address.as_bytes()].concat());
        }
        let server = Server::new(200, bytes);
        let mut phone = Phone::told(&server);
        assert_eq!(phone.store.notices(T0).unwrap()[0].7, 0);
        assert_eq!(phone.step(&server, T0), changed(FETCHED));
        assert_eq!(phone.store.notices(T0).unwrap()[0].7, people);
    }
}

#[test]
fn a_server_that_is_away_is_asked_until_the_message_expires() {
    let server = Server::new(503, vec![]);
    let mut phone = Phone::told(&server);
    let (mut now, mut waits) = (T0, vec![]);
    while phone.store.mms_due(now).unwrap().len() == 1 {
        assert_eq!(phone.step(&server, now), None);
        let next = wake(&phone.store, true).unwrap().unwrap();
        waits.push(next - now);
        now = next;
    }
    assert_eq!(waits[..8], [30, 60, 120, 240, 480, 960, 1920, 3600]);
    assert_eq!(now, T0 + 3 * DAY);
    assert_eq!(
        expire(&phone.store, now).unwrap(),
        [changed(GIVEN_UP).unwrap()]
    );
    assert_eq!(phone.state(now), ["given-up"]);
    assert_eq!(expire(&phone.store, now).unwrap(), []);
    assert_eq!(wake(&phone.store, true).unwrap(), None);
    assert!(server.answers().is_empty());
}

#[test]
fn a_server_that_says_no_three_times_is_believed() {
    for (status, body) in [(404, vec![]), (200, b"<html>".to_vec()), (302, vec![])] {
        let server = Server::new(status, body);
        let mut phone = Phone::told(&server);
        assert_eq!(phone.step(&server, T0), None);
        assert_eq!(phone.step(&server, T0 + 59), None);
        assert_eq!(phone.step(&server, T0 + 60), None);
        assert_eq!(phone.step(&server, T0 + 660), changed(GIVEN_UP));
        assert_eq!(phone.state(T0 + 660), ["given-up"]);
        assert_eq!(work(&phone.store, T0 + DAY).unwrap(), None);
        assert_eq!(server.told.lock().unwrap().len(), 3);
        // The same notice again changes nothing.
        came_again(&phone.store, "T1", T0 + 700).unwrap();
        assert_eq!(work(&phone.store, T0 + DAY).unwrap(), None);
    }
}

#[test]
fn without_mobile_data_it_waits_and_nothing_is_used_up() {
    let server = Server::new(200, message(T0 as u32, &[(0x9e, JPEG)]));
    let mut phone = Phone::told(&server);
    assert_eq!(wake(&phone.store, false).unwrap(), Some(T0 + 3 * DAY));
    // The data comes back a day later.
    assert_eq!(phone.step(&server, T0 + DAY), changed(FETCHED));
}

#[test]
fn an_answer_that_does_not_arrive_goes_again_and_not_for_ever() {
    let store = Store::in_memory().unwrap();
    store.mms_owe_answer("T1", T0).unwrap();
    let mut tries = 0;
    let mut now = T0;
    while let Some(Work::Answer(id, attempts)) = work(&store, now).unwrap() {
        answered(&store, &id, attempts, false, now).unwrap();
        tries += 1;
        now = wake(&store, true).unwrap().unwrap_or(now);
    }
    assert_eq!(tries, ANSWERS);
}

#[test]
fn what_he_does_not_want_is_not_fetched_and_not_told() {
    let server = Server::new(200, message(T0 as u32, &[(0x9e, JPEG)]));
    let phone = Phone::told(&server);
    assert!(phone.store.mms_dismiss("T1").unwrap());
    assert!(!phone.store.mms_dismiss("T2").unwrap());
    assert_eq!(work(&phone.store, T0).unwrap(), None);
    assert!(phone.state(T0).is_empty());

    let mut phone = Phone::told(&server);
    phone.store.block(ANN).unwrap();
    assert_eq!(came(&phone.store, "T1").unwrap(), None);
    assert_eq!(phone.step(&server, T0), None);
    assert!(phone.state(T0).is_empty());
    assert!(phone.store.conversations(false).unwrap().is_empty());
}

#[test]
fn a_date_from_nowhere_does_not_move_a_message() {
    for date in [u32::MAX, 5] {
        let server = Server::new(200, message(date, &[(0x9e, JPEG)]));
        let mut phone = Phone::told(&server);
        phone.step(&server, T0 + 9);
        assert_eq!(phone.store.messages(ANN, i64::MAX, 9).unwrap()[0].3, T0);
    }
}

#[test]
fn broken_messages_break_nothing() {
    let whole = message(
        T0 as u32,
        &[(0x83, b"Look"), (0x9e, JPEG), (0xa0, b"no png")],
    );
    let mut read = 0;
    let mut try_one = |bytes: &[u8]| {
        read += usize::from(crate::mms::pdu::retrieve_conf(bytes).is_ok());
        let _ = crate::mms::pdu::notification(bytes);
        let _ = crate::mms::wsp::push(bytes);
    };
    for end in 0..whole.len() {
        try_one(&whole[..end]);
    }
    for at in 0..whole.len() {
        for with in [0, 1, 0x1f, 0x7f, 0x80, 0xff] {
            let mut bytes = whole.clone();
            bytes[at] = with;
            try_one(&bytes);
        }
    }
    assert!(read > 0);
}

#[test]
fn a_store_from_before_keeps_its_notice() {
    let dir = Folder::new();
    let path = dir.0.join("messages.db");
    let mut store = Store::open(&path).unwrap();
    store
        .mms_notice("T1", "http://m/1", ANN, None, T0, T0 + DAY)
        .unwrap();
    drop(store);
    // As the version before left it: without the tables of this one.
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TABLE mms_fates; DROP TABLE mms_answers;")
        .unwrap();
    let steps = |db: &rusqlite::Connection| -> u32 {
        db.pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    };
    let before = steps(&db);
    drop(db);
    let store = Store::open(&path).unwrap();
    assert!(matches!(work(&store, T0).unwrap(), Some(Work::Fetch(n)) if n.arrived == T0));
    drop(store);
    // And the version before can open it again.
    assert_eq!(steps(&rusqlite::Connection::open(&path).unwrap()), before);
}
