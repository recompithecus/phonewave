//! MMS on a QMI modem: the carrier's picture server is reached over the internet
//! session, whose access point it belongs to. What to do and when is
//! `mms::queue`'s; here are the session, the server's address and the thread.

use super::*;
use crate::mms::queue::{self, Change, Work};
use crate::mms::{self, fetch};
use crate::sms::store::{FETCHED, MmsNotice};

/// Without a server for the access point there is nothing to ask.
const NO_SERVER: Duration = Duration::from_secs(60 * 60);

/// How the thread's work went.
pub(super) enum Done {
    Fetched(MmsNotice, Result<fetch::Fetched, fetch::Failure>),
    Answered(String, u32, Result<(), String>),
}

/// The MMS work of one life of the modem. One piece at a time.
pub(super) struct Fetching {
    /// When to look for work.
    pub at: Option<Instant>,
    busy: bool,
}

impl Fetching {
    /// Notices can wait from before.
    pub fn new() -> Self {
        Self {
            at: Some(Instant::now()),
            busy: false,
        }
    }
    pub fn look_now(&mut self) {
        self.at = Some(Instant::now());
    }
}

fn tell(d: &Daemon<'_>, changes: impl IntoIterator<Item = Change>) {
    for (id, peer, state) in changes {
        d.bus.mms_notice_changed(&id, &peer, state);
    }
}

/// The store failed: said, and nothing else changes.
fn kept<T: Default>(result: rusqlite::Result<T>) -> T {
    result.unwrap_or_else(|e| {
        log(format!("MMS notices: {e}"));
        T::default()
    })
}

impl Life {
    pub(super) async fn next_mms(&mut self, d: &Daemon<'_>) {
        self.mms.at = None;
        if self.mms.busy {
            return;
        }
        let time = now();
        let (changes, work) = {
            let store = d.store.lock().unwrap();
            let changes = kept(queue::expire(&store, time));
            let work = self.connected().then(|| kept(queue::work(&store, time)));
            (changes, work.flatten())
        };
        tell(d, changes);
        let Some(work) = work else {
            let next = kept(queue::wake(&d.store.lock().unwrap(), self.connected()));
            let wait = |at: i64| Duration::from_secs((at - now()).max(1) as u64);
            self.mms.at = next.map(|at| Instant::now() + wait(at));
            return;
        };
        let Some((mmsc, proxy)) = self.picture_server().await else {
            log("MMS: no picture server is known for this access point; notices wait");
            self.mms.at = Some(Instant::now() + NO_SERVER);
            return;
        };
        let job = |id: &str, location: &str| fetch::Job {
            transaction_id: id.to_owned(),
            location: location.to_owned(),
            notify_url: Some(mmsc.clone()),
            append_transaction_id: false,
            proxy: proxy.clone(),
            headers: vec![],
            link: LINK,
            dns: self.dns.clone(),
            dir: fetch::dir_for(&mms::dir(), id),
        };
        let events = self.events.clone();
        match work {
            Work::Fetch(notice) => {
                // Anybody can send an SMS that looks like a notice. It must not
                // make the phone call on a place of the sender's choice.
                if !fetch::same_house(&notice.location, &mmsc) {
                    let id = &notice.transaction_id;
                    let why = "its address is not the phone company's";
                    let store = d.store.lock().unwrap();
                    tell(d, kept(queue::give_up(&store, id, why, time)));
                    self.mms.look_now();
                    return;
                }
                log("MMS: fetching over the data session");
                let job = job(&notice.transaction_id, &notice.location);
                std::thread::spawn(move || {
                    let result = fetch::get_message(&job);
                    let _ = events.send_blocking(Event::Mms(Done::Fetched(notice, result)));
                });
            }
            Work::Answer(id, attempts) => {
                let job = job(&id, "");
                std::thread::spawn(move || {
                    let result = fetch::answer(&job);
                    let _ = events.send_blocking(Event::Mms(Done::Answered(id, attempts, result)));
                });
            }
        }
        self.mms.busy = true;
    }

    pub(super) fn on_mms(&mut self, d: &Daemon<'_>, done: Done) {
        self.mms.busy = false;
        self.mms.look_now();
        let mut store = d.store.lock().unwrap();
        match done {
            Done::Fetched(notice, Ok(f)) => {
                let size: u64 = f.parts.iter().map(|p| p.3).sum();
                log(format!(
                    "MMS fetched: {} part(s), {size} octets, {} characters of text",
                    f.parts.len(),
                    f.text.chars().count()
                ));
                if let Some((id, peer)) = kept(queue::fetched(&mut store, &notice, &f, now())) {
                    d.bus.message_received(id, &peer);
                    tell(d, [(notice.transaction_id, peer, FETCHED)]);
                }
            }
            Done::Fetched(notice, Err(failure)) => {
                log(format!("MMS fetch: {failure}"));
                tell(d, kept(queue::failed(&store, &notice, &failure, now())));
            }
            Done::Answered(id, attempts, result) => {
                if let Err(e) = &result {
                    log(format!("MMS answer: {e}"));
                }
                kept(queue::answered(
                    &store,
                    &id,
                    attempts,
                    result.is_ok(),
                    now(),
                ));
            }
        }
    }

    /// The MMSC of the session's access point, and its proxy.
    async fn picture_server(&self) -> Option<(String, Option<String>)> {
        let (mcc, mnc) = network::home_network(&self.m.nas).await.ok().flatten()?;
        let xml = std::fs::read_to_string(apn::PROVIDERS).ok()?;
        apn::mmsc_of(&xml, mcc, mnc, self.apn.as_deref()?)
    }
}
