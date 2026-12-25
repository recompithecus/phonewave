//! Sending the parts of a text: over which road each goes, and what became of
//! the whole. Without the modem's own requests, so that it can be tested.

use crate::qmi::{self, Error};

/// What the modem says to one part: its reference, or why not and the causes of
/// the network, RP and TP.
pub type Answer = Result<(Result<u16, Error>, Option<(u16, u8)>), Error>;

/// Why a text is not surely sent.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// Nothing left the phone: no network takes a text now. It can go later.
    Unsent(String),
    /// Nothing reached anybody, and trying again changes nothing.
    Refused(String),
    /// It, or some parts of it, may have arrived.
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
    pub fn why(&self) -> &str {
        match self {
            Failure::Unsent(why) | Failure::Refused(why) | Failure::Unknown(why) => why,
        }
    }
}

/// RP causes with which the network turns a text down for good (3GPP TS 24.011,
/// 8.2.5.4). The others can also mean that no answer came.
const FOR_GOOD: [u16; 8] = [1, 8, 10, 21, 28, 29, 30, 50];

/// The modem says these before it asks the network, so nothing left.
fn not_ready(answer: &Answer) -> bool {
    let ready = [qmi::NETWORK_NOT_READY, qmi::DEVICE_NOT_READY];
    matches!(answer, Ok((Err(Error::Qmi(code)), _)) if ready.contains(code))
}

/// What an answer proves about the part that it is for.
fn judge(error: &Error, cause: Option<(u16, u8)>) -> fn(String) -> Failure {
    match error {
        Error::Qmi(qmi::NETWORK_NOT_READY | qmi::DEVICE_NOT_READY) => Failure::Unsent,
        Error::Qmi(qmi::MALFORMED_MESSAGE | qmi::INVALID_ARGUMENT | qmi::WMS_ENCODING) => {
            Failure::Refused
        }
        Error::Qmi(qmi::WMS_CAUSE_CODE) if cause.is_some_and(|(rp, _)| FOR_GOOD.contains(&rp)) => {
            Failure::Refused
        }
        _ => Failure::Unknown,
    }
}

/// Sends the parts in order with `one`, whose second argument is "over IMS".
/// `ims`: the phone is registered there. The network's own road comes first. When
/// the modem says that it is not ready, the part did not leave, so it goes over IMS,
/// and those after it too. The network can lose its road between two parts, and the
/// other phone joins them by their numbers, whichever way they came. When IMS is not
/// ready either, as without reception, still nothing of that part left.
/// Returns whether IMS carried it, or the end of it.
pub async fn parts(
    parts: &[Vec<u8>],
    ims: bool,
    mut one: impl AsyncFnMut(&[u8], bool) -> Answer,
) -> Result<bool, Failure> {
    let mut over_ims = false;
    for (n, part) in parts.iter().enumerate() {
        let mut answer = one(part, over_ims).await;
        if ims && !over_ims && not_ready(&answer) {
            over_ims = true;
            answer = one(part, over_ims).await;
        }
        let (error, cause) = match answer {
            Ok((Ok(_), _)) => continue,
            Ok((Err(error), cause)) => (error, cause),
            // No answer to the request at all.
            Err(error) => (error, None),
        };
        let road = if over_ims { "over IMS" } else { "not over IMS" };
        let why = format!("{error}, cause {cause:?}, {road}, part {}", n + 1);
        // The person has the parts before it.
        let failure = if n == 0 {
            judge(&error, cause)
        } else {
            Failure::Unknown
        };
        return Err(failure(why));
    }
    Ok(over_ims)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_lite::future::block_on;

    /// Sends `count` parts to a modem that answers with `answers` in turn. Gives how
    /// it went, and which part was asked for over which road.
    fn sent(
        count: u8,
        ims: bool,
        answers: Vec<Answer>,
    ) -> (Result<bool, &'static str>, Vec<(u8, bool)>) {
        let all: Vec<_> = (0..count).map(|n| vec![n]).collect();
        let mut asked = vec![];
        let mut answers = answers.into_iter();
        let went = block_on(parts(&all, ims, async |part, over| {
            asked.push((part[0], over));
            answers.next().expect("no more is asked")
        }));
        assert!(answers.next().is_none(), "every answer was wanted");
        (went.map_err(|failure| failure.state()), asked)
    }
    fn no(code: u16) -> Answer {
        Ok((Err(Error::Qmi(code)), None))
    }
    fn yes() -> Answer {
        Ok((Ok(7), None))
    }

    #[test]
    fn a_text_goes_over_ims_where_the_network_has_no_road() {
        let (went, asked) = sent(2, true, vec![no(0x35), yes(), yes()]);
        assert_eq!(went, Ok(true));
        // The first part went once, and the second not the wrong way again.
        assert_eq!(asked, [(0, false), (0, true), (1, true)]);
        // Where there is a road, IMS is not asked.
        let (went, asked) = sent(1, true, vec![yes()]);
        assert_eq!((went, asked), (Ok(false), vec![(0, false)]));
        assert_eq!(sent(1, true, vec![no(0x34), yes()]).0, Ok(true));
    }

    #[test]
    fn a_later_part_takes_the_second_road_too() {
        // The network loses its road after the first part. Each part goes once, and
        // only the one that did not leave is asked for again.
        let (went, asked) = sent(3, true, vec![yes(), no(0x35), yes(), yes()]);
        assert_eq!(went, Ok(true));
        assert_eq!(asked, [(0, false), (1, false), (1, true), (2, true)]);
        // The person has the first part, so it is not "unsent" when both say no.
        let (went, asked) = sent(2, true, vec![yes(), no(0x35), no(0x34)]);
        assert_eq!((went, asked.len()), (Err("failed"), 3));
        // Without IMS there is no other road.
        let (went, asked) = sent(2, false, vec![yes(), no(0x35)]);
        assert_eq!((went, asked.len()), (Err("failed"), 2));
        // After an unclear answer the part may be out.
        let (went, asked) = sent(2, true, vec![yes(), no(0x38)]);
        assert_eq!((went, asked.len()), (Err("failed"), 2));
        // Over IMS there is no way back.
        let (went, asked) = sent(2, true, vec![no(0x35), yes(), no(0x35)]);
        assert_eq!((went, asked.len()), (Err("failed"), 3));
    }

    #[test]
    fn it_can_go_later_only_when_nothing_left() {
        assert_eq!(sent(1, false, vec![no(0x35)]).0, Err("unsent"));
        // Without reception neither road takes it, and there is no third try.
        for (network, ims) in [(0x35, 0x35), (0x35, 0x34), (0x34, 0x35)] {
            let (went, asked) = sent(2, true, vec![no(network), no(ims)]);
            assert_eq!(went, Err("unsent"));
            assert_eq!(asked, [(0, false), (0, true)]);
        }
        assert_eq!(sent(1, false, vec![no(0x34)]).0, Err("unsent"));
        // The person has the first part.
        assert_eq!(sent(2, false, vec![yes(), no(0x35)]).0, Err("failed"));
    }

    #[test]
    fn whatever_the_network_had_goes_no_second_road() {
        // Not sent, delivery failure, internal, and no answer in time.
        for code in [0x37, 0x38, 0x03] {
            let (went, asked) = sent(1, true, vec![no(code)]);
            assert_eq!((went, asked.len()), (Err("failed"), 1), "{code:#x}");
        }
        let (went, asked) = sent(1, true, vec![Err(Error::Timeout)]);
        assert_eq!((went, asked.len()), (Err("failed"), 1));
        // Over IMS an unclear answer is as unclear.
        assert_eq!(sent(1, true, vec![no(0x35), no(0x38)]).0, Err("failed"));
    }

    #[test]
    fn the_networks_own_no_is_a_no() {
        let cause = |rp| Ok((Err(Error::Qmi(0x36)), Some((rp, 0))));
        assert_eq!(sent(1, true, vec![cause(21)]).0, Err("refused"));
        assert_eq!(sent(1, true, vec![cause(50)]).0, Err("refused"));
        // A temporary failure can come after the centre has it.
        assert_eq!(sent(1, true, vec![cause(41)]).0, Err("failed"));
        assert_eq!(sent(1, true, vec![no(0x36)]).0, Err("failed"));
        assert_eq!(sent(1, true, vec![no(0x3a)]).0, Err("refused"));
    }
}
