//! Sending one MMS: an m-send.req to the MMSC over the data session, and what
//! became of it. It is tried once. A second try could reach the person twice,
//! and nobody but the MMSC can tell whether the first one did.

use std::fs;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use super::fetch::{Job, safe_name, write_private};
use super::{http, pdu};
use crate::sms::store::{MmsPart, Store};

const MMS_TYPE: &str = "application/vnd.wap.mms-message";
const USER_AGENT: &str = "User-Agent: Android-Mms/2.0";
/// What carriers take in one message, all parts together.
pub const LARGEST: usize = 1_000_000;

/// What to send: the number, the words, and each file with its type and name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub to: String,
    pub text: String,
    pub files: Vec<File>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub kind: String,
    pub name: String,
    pub data: Vec<u8>,
}

/// Why it is not surely sent.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// Nothing left the phone: no connection. It can go later.
    Unsent(String),
    /// It surely reached nobody: the MMSC said no.
    Refused(String),
    /// The MMSC may have it.
    Unknown(String),
}

impl Failure {
    /// The message's state.
    pub fn state(&self) -> &'static str {
        match self {
            Failure::Unsent(_) => "unsent",
            Failure::Refused(_) => "refused",
            Failure::Unknown(_) => "failed",
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Unsent(e) | Failure::Refused(e) => write!(f, "not sent: {e}"),
            Failure::Unknown(e) => write!(f, "nobody knows whether it was sent: {e}"),
        }
    }
}

/// Reads a file that an app handed over, as far as `most` octets. Only a file on
/// a disk: anything else could keep the reader waiting for ever.
pub fn read(file: OwnedFd, most: u64) -> Result<Vec<u8>, String> {
    let file = fs::File::from(file);
    let failed = |e: io::Error| format!("a file: {e}");
    if !file.metadata().map_err(failed)?.is_file() {
        return Err("not a file on a disk".into());
    }
    let mut data = vec![];
    file.take(most).read_to_end(&mut data).map_err(failed)?;
    Ok(data)
}

/// A name for the transaction that no other one has.
pub fn transaction_id() -> io::Result<String> {
    let mut random = [0; 12];
    fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}

/// Keeps `message` as `sending`, its files in `dir`. Returns its id, and the
/// number of the conversation, which is where it goes. The caller holds the store
/// all the time: `sweep` removes folders that no message names.
pub fn store(
    store: &mut Store,
    message: &Outgoing,
    dir: &Path,
    now: i64,
) -> Result<(u64, String), String> {
    let kept = keep(message, dir)
        .map_err(|e| e.to_string())
        .and_then(|parts| {
            store
                .add_outgoing_mms(&message.to, &message.text, &parts, now)
                .map_err(|e| e.to_string())
        });
    if kept.is_err() {
        let _ = fs::remove_dir_all(dir);
    }
    kept
}

/// Writes the files of `message` into `dir`, for the store.
fn keep(message: &Outgoing, dir: &Path) -> io::Result<Vec<MmsPart>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let mut parts = vec![];
    for (n, file) in message.files.iter().enumerate() {
        let name = safe_name(&file.name);
        let path = dir.join(format!("{n}-{name}"));
        write_private(&path, &file.data)?;
        let path = path.display().to_string();
        parts.push((file.kind.clone(), name, path, file.data.len() as u64));
    }
    Ok(parts)
}

/// Whether this can go out as one message. Says why not.
pub fn check(message: &Outgoing) -> Result<(), String> {
    let digits = message.to.strip_prefix('+').unwrap_or(&message.to);
    // A picture to a short number costs, and to a name it cannot go.
    if digits.len() < 7 || digits.len() > 15 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("not a whole phone number".into());
    }
    if message.files.is_empty() {
        return Err("no file".into());
    }
    let size: usize = message.files.iter().map(|f| f.data.len()).sum();
    if size + message.text.len() > LARGEST {
        return Err(format!("larger than {LARGEST} octets"));
    }
    Ok(())
}

/// Sends `message` as the transaction `job.transaction_id`, to `job.notify_url`.
pub fn run(job: &Job, message: &Outgoing, now: i64) -> Result<(), Failure> {
    let to = job.notify_url.as_deref().unwrap_or_default();
    let body = pdu::send_req(&job.transaction_id, message, now);
    http::parse_url(to).map_err(|e| Failure::Refused(e.to_string()))?;
    let unsent = |e: io::Error| Failure::Unsent(e.to_string());
    let line = http::open(to, job.link, &job.dns, job.proxy.as_deref()).map_err(unsent)?;
    let mut headers = vec![USER_AGENT.to_owned()];
    headers.extend(job.headers.iter().cloned());
    let answer = line
        .talk("POST", &headers, Some((MMS_TYPE, &body)))
        .map_err(|e| Failure::Unknown(e.to_string()))?;
    match answer.status {
        200..=299 => {}
        // A gateway in between answers so too when the server has it already.
        s @ 500.. => return Err(Failure::Unknown(format!("HTTP {s}"))),
        s => return Err(Failure::Refused(format!("HTTP {s}"))),
    }
    match pdu::send_conf(&answer.body) {
        Ok(None) => Ok(()),
        Ok(Some(status)) => Err(Failure::Refused(format!("the MMSC says {status:#04x}"))),
        Err(e) => Err(Failure::Unknown(format!("its answer: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::mpsc;

    fn message() -> Outgoing {
        let file = File {
            kind: "image/jpeg".into(),
            name: "../a b.jpg".into(),
            data: vec![0xff, 0xd8, 0xff, 9],
        };
        Outgoing {
            to: "+15550001111".into(),
            text: "Look".into(),
            files: vec![file],
        }
    }

    /// Sends to a server that reads the request and then answers with these bytes.
    /// Gives how it went, and what the server read after the headers.
    fn sent_to(answer: &'static [u8]) -> (Result<(), Failure>, Vec<u8>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/wapenc", listener.local_addr().unwrap());
        let (tell, heard) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut all = vec![];
            let end = |all: &[u8]| {
                let head = all.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
                let words = String::from_utf8_lossy(&all[..head]).into_owned();
                let length = words.split("Content-Length: ").nth(1)?;
                let length: usize = length.split_whitespace().next()?.parse().ok()?;
                Some((head, head + length))
            };
            let mut some = [0; 4096];
            while end(&all).is_none_or(|(_, end)| all.len() < end) {
                let n = stream.read(&mut some).unwrap();
                all.extend_from_slice(&some[..n]);
            }
            tell.send(all[end(&all).unwrap().0..].to_vec()).unwrap();
            let _ = stream.write_all(answer);
        });
        let went = run(&job(&url), &message(), 1_700_000_000);
        (went, heard.recv().unwrap())
    }
    fn job(url: &str) -> Job {
        Job {
            transaction_id: "T1".into(),
            location: String::new(),
            notify_url: Some(url.into()),
            append_transaction_id: false,
            proxy: None,
            headers: vec![],
            link: "lo",
            dns: vec![],
            dir: "/nowhere".into(),
        }
    }

    #[test]
    fn sent_is_only_what_the_mmsc_took() {
        let (went, body) =
            sent_to(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n\x8c\x81\x98T1\0\x8d\x92\x92");
        // Cut short before the status: nobody knows.
        assert!(matches!(went, Err(Failure::Unknown(_))));
        assert_eq!(body, pdu::send_req("T1", &message(), 1_700_000_000));
        let (went, _) = sent_to(
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n\x8c\x81\x98T1\0\x8d\x92\x92\x80",
        );
        assert_eq!(went, Ok(()));
        let (went, _) = sent_to(
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n\x8c\x81\x98T1\0\x8d\x92\x92\xe1",
        );
        assert_eq!(went.unwrap_err().state(), "refused");
    }

    #[test]
    fn a_failure_is_only_sure_when_the_server_cannot_have_it() {
        let state = |answer| sent_to(answer).0.unwrap_err().state();
        assert_eq!(state(b"HTTP/1.1 403 No\r\n\r\n"), "refused");
        assert_eq!(state(b"HTTP/1.1 502 Gateway\r\n\r\n"), "failed");
        assert_eq!(state(b"HTTP/1.1 200 OK\r\n\r\n<html>"), "failed");
        // The line breaks after it has everything.
        assert_eq!(state(b""), "failed");
        // Nobody listens there.
        let port = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", port.local_addr().unwrap());
        drop(port);
        let went = run(&job(&url), &message(), 0);
        assert_eq!(went.unwrap_err().state(), "unsent");
        let went = run(&job("https://m/"), &message(), 0);
        assert_eq!(went.unwrap_err().state(), "refused");
    }

    #[test]
    fn it_is_kept_as_he_sent_it_and_a_restart_does_not_send_it_again() {
        let dir = std::env::temp_dir().join(format!("dmail-send-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut kept = Store::in_memory().unwrap();
        let theirs = "5550001111";
        kept.add_outgoing(theirs, "Hi", 1).unwrap();
        let (id, to) = store(&mut kept, &message(), &dir.join("t1"), 9).unwrap();
        // It goes to the number that the conversation has.
        assert_eq!(to, theirs);
        let parts = kept.conversation_parts(theirs).unwrap();
        assert_eq!((parts[0].0, parts[0].3.as_str()), (id, "_a_b.jpg"));
        let path = &kept.parts(id).unwrap()[0].2;
        assert_eq!(fs::read(path).unwrap(), message().files[0].data);
        crate::mms::sweep(&kept, &dir);
        assert!(Path::new(path).exists());
        assert!(kept.fail_unsent().unwrap().contains(&id));
        let last = &kept.messages(theirs, i64::MAX, 1).unwrap()[0];
        assert_eq!((last.0, last.1, last.4.as_str()), (id, true, "failed"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_cannot_go_is_not_tried() {
        assert_eq!(check(&message()), Ok(()));
        let with = |change: fn(&mut Outgoing)| {
            let mut message = message();
            change(&mut message);
            check(&message)
        };
        assert!(with(|m| m.to = "48210".into()).is_err());
        assert!(with(|m| m.to = "MyBank".into()).is_err());
        assert!(with(|m| m.to = "+1555000111\r\n2".into()).is_err());
        assert!(with(|m| m.files.clear()).is_err());
        assert!(with(|m| m.files[0].data = vec![0; LARGEST]).is_err());
        // A pipe has no end.
        let (pipe, _held) = std::io::pipe().unwrap();
        assert!(read(pipe.into(), 9).is_err());
        assert_ne!(transaction_id().unwrap(), transaction_id().unwrap());
    }
}
