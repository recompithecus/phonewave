//! The order of the MMS work, without a modem: which notice to fetch, when to
//! try again, when to give up, and which answers the network still has to get.
//! A driver that has a data session asks `work` what to do and reports how it
//! went. Everything is in the store, so a restart changes nothing.

use super::fetch::{Failure, Fetched};
use crate::daemon::log;
use crate::sms::store::{GIVEN_UP, MmsNotice, Store, WAITING};

/// After a failure of the network or the server: 30 s, doubling, up to an hour,
/// until the notice expires.
const FIRST_RETRY: i64 = 30;
const LAST_RETRY: i64 = 60 * 60;
/// A server that says no gets asked again after a minute and after ten. Then the
/// notice is given up: it may never say anything else.
const AFTER_NO: [i64; 2] = [60, 600];
/// So often an answer is tried. The network sends its notice again if it needs
/// one, and that asks for a new answer.
const ANSWERS: u32 = 6;
/// No message is older than this when its notice comes.
const OLDEST: i64 = 7 * 24 * 60 * 60;

/// A notice whose state changed: transaction id, conversation peer, state.
pub type Change = (String, String, &'static str);

#[derive(Debug, PartialEq, Eq)]
pub enum Work {
    Fetch(MmsNotice),
    /// Tells the network that it was fetched.
    Answer(String, u32),
}

fn change(store: &Store, id: &str, state: &'static str) -> rusqlite::Result<Option<Change>> {
    let peer = store.notice_peer(id)?;
    Ok(peer.map(|peer| (id.to_owned(), peer, state)))
}

/// Keeps a notice, `arrived` when it came. Returns what apps have to hear: nothing
/// for one that was here, nor while the phone is locked, when nobody can read
/// whose it is. The unlock takes it in again.
pub fn take_in(
    store: &mut Store,
    notice: &MmsNotice,
    size: Option<u64>,
    expires: i64,
) -> Option<Change> {
    let (id, now) = (&notice.transaction_id, notice.arrived);
    let kept = store
        .mms_notice(id, &notice.location, &notice.sender, size, now, expires)
        .and_then(|new| match new {
            true => {
                log(format!("MMS notice: {} octets to fetch", size.unwrap_or(0)));
                came(store, id)
            }
            false => {
                log("MMS notice again: known");
                came_again(store, id, now).map(|()| None)
            }
        });
    kept.unwrap_or_else(|e| {
        log(format!("storing an MMS notice: {e}"));
        None
    })
}

/// A new notice, as apps hear of it.
fn came(store: &Store, id: &str) -> rusqlite::Result<Option<Change>> {
    change(store, id, WAITING)
}

/// A notice that was here already. One whose message is here means that the
/// network did not get the answer.
fn came_again(store: &Store, id: &str, now: i64) -> rusqlite::Result<()> {
    if store.mms_is_fetched(id)? {
        store.mms_owe_answer(id, now)?;
    }
    Ok(())
}

/// Gives up what the network keeps no longer.
pub fn expire(store: &Store, now: i64) -> rusqlite::Result<Vec<Change>> {
    let mut changes = vec![];
    for id in store.mms_expire(now)? {
        changes.extend(change(store, &id, GIVEN_UP)?);
    }
    Ok(changes)
}

/// What to do now, with a data session up.
pub fn work(store: &Store, now: i64) -> rusqlite::Result<Option<Work>> {
    if let Some(notice) = store.mms_due(now)?.into_iter().next() {
        return Ok(Some(Work::Fetch(notice)));
    }
    let answer = store.mms_answer_due(now)?;
    Ok(answer.map(|(id, attempts)| Work::Answer(id, attempts)))
}

/// When to look again. Without a data session only an expiry matters.
pub fn wake(store: &Store, session: bool) -> rusqlite::Result<Option<i64>> {
    let mut times = vec![store.mms_next_expiry()?];
    if session {
        times.extend([store.mms_next()?, store.mms_next_answer()?]);
    }
    Ok(times.into_iter().flatten().min())
}

/// Stores a fetched message, and owes the network its answer. Returns the
/// message's id and peer; None for a blocked sender.
pub fn fetched(
    store: &mut Store,
    notice: &MmsNotice,
    f: &Fetched,
    now: i64,
) -> rusqlite::Result<Option<(u64, String)>> {
    let sender = f.sender.as_deref().unwrap_or(&notice.sender);
    // The date is the sender's word: it may not put a message at the end of the
    // conversation for ever, nor where nobody looks.
    let oldest = notice.arrived - OLDEST;
    let time = f
        .date
        .filter(|date| (oldest..=now).contains(date))
        .unwrap_or(notice.arrived);
    let (id, peer) = store.mms_fetched(&notice.transaction_id, sender, &f.text, time, &f.parts)?;
    store.mms_shared_by(
        &notice.transaction_id,
        f.recipients.clamp(1, 999) as u32 + 1,
    )?;
    store.mms_owe_answer(&notice.transaction_id, now)?;
    Ok(peer.map(|peer| (id, peer)))
}

/// A fetch failed: it is tried again, or the notice is given up.
pub fn failed(
    store: &Store,
    notice: &MmsNotice,
    failure: &Failure,
    now: i64,
) -> rusqlite::Result<Option<Change>> {
    let id = &notice.transaction_id;
    let wait = match failure {
        Failure::Again(_) => (FIRST_RETRY << notice.attempts.min(7)).min(LAST_RETRY),
        Failure::Never(_) => {
            let refusals = store.mms_refused(id)?;
            match AFTER_NO.get(refusals.saturating_sub(1) as usize) {
                Some(wait) => *wait,
                None => return give_up(store, id, "refused", now),
            }
        }
    };
    store.mms_retry(id, now + wait)?;
    Ok(None)
}

pub fn give_up(
    store: &Store,
    id: &str,
    reason: &str,
    now: i64,
) -> rusqlite::Result<Option<Change>> {
    log(format!("MMS: a notice is given up: {reason}"));
    store.mms_give_up(id, reason, now)?;
    change(store, id, GIVEN_UP)
}

/// How an answer went that was tried `attempts` times before.
pub fn answered(
    store: &Store,
    id: &str,
    attempts: u32,
    arrived: bool,
    now: i64,
) -> rusqlite::Result<()> {
    if arrived || attempts + 1 >= ANSWERS {
        return store.mms_answered(id);
    }
    store.mms_answer_again(id, now + (FIRST_RETRY << attempts.min(7)).min(LAST_RETRY))
}

#[cfg(test)]
#[path = "queue_tests.rs"]
mod tests;
