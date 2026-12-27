//! MMS PDUs (OMA-TS-MMS_ENC): the notice of a new message
//! (m-notification-ind), the message fetched (m-retrieve.conf), the answer to
//! the notice (m-notifyresp-ind), and a message sent (m-send.req, m-send.conf).

use super::send::Outgoing;
use super::wsp::{self, ContentType, Error, Part, Reader, Result, put_uintvar};

/// X-Mms-Message-Type values.
pub const SEND_REQ: u8 = 0x80;
pub const SEND_CONF: u8 = 0x81;
pub const NOTIFICATION_IND: u8 = 0x82;
pub const NOTIFYRESP_IND: u8 = 0x83;
pub const RETRIEVE_CONF: u8 = 0x84;
pub const DELIVERY_IND: u8 = 0x86;

/// Header field codes, without the high bit.
const BCC: u8 = 0x01;
const CC: u8 = 0x02;
const CONTENT_LOCATION: u8 = 0x03;
const CONTENT_TYPE: u8 = 0x04;
const DATE: u8 = 0x05;
const EXPIRY: u8 = 0x08;
const FROM: u8 = 0x09;
const MESSAGE_ID: u8 = 0x0b;
const MESSAGE_TYPE: u8 = 0x0c;
const DELIVERY_REPORT: u8 = 0x06;
const MMS_VERSION: u8 = 0x0d;
const MESSAGE_SIZE: u8 = 0x0e;
const READ_REPORT: u8 = 0x10;
const RESPONSE_STATUS: u8 = 0x12;
const STATUS: u8 = 0x15;
const SUBJECT: u8 = 0x16;
const TO: u8 = 0x17;
const TRANSACTION_ID: u8 = 0x18;
const RETRIEVE_STATUS: u8 = 0x19;

/// X-Mms-Status of a notifyresp.
pub const STATUS_RETRIEVED: u8 = 0x81;
pub const STATUS_DEFERRED: u8 = 0x83;

/// MMS 1.2, what the answer claims.
const VERSION_1_2: u8 = 0x92;

/// The headers dmail reads, of any MMS PDU.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers {
    pub message_type: u8,
    pub transaction_id: Option<String>,
    pub content_location: Option<String>,
    pub from: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: Option<String>,
    pub message_id: Option<String>,
    /// Unix seconds.
    pub date: Option<i64>,
    pub size: Option<u64>,
    /// Absolute (Unix seconds) or relative (seconds from receipt).
    pub expiry: Option<Expiry>,
    pub retrieve_status: Option<u8>,
    pub response_status: Option<u8>,
    pub content_type: Option<ContentType>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expiry {
    At(i64),
    After(u64),
}

/// An address as MMS writes it, `+15551234567/TYPE=PLMN`: the number or
/// e-mail address alone.
pub fn address(raw: &str) -> String {
    raw.split_once("/TYPE=")
        .map_or(raw, |(a, _)| a)
        .trim()
        .to_owned()
}

/// Reads the headers, up to and with the content type, which ends them.
/// Returns them and what follows (the body).
pub fn headers(pdu: &[u8]) -> Result<(Headers, &[u8])> {
    let mut r = Reader(pdu);
    let mut h = Headers::default();
    while let Some(code) = r.peek() {
        if code & 0x80 == 0 {
            // Application header: name and value as text
            r.text()?;
            r.text()?;
            continue;
        }
        r.u8()?;
        match code & 0x7f {
            MESSAGE_TYPE => h.message_type = r.u8()?,
            TRANSACTION_ID => h.transaction_id = Some(text(&mut r)?),
            CONTENT_LOCATION => h.content_location = Some(text(&mut r)?),
            MESSAGE_ID => h.message_id = Some(text(&mut r)?),
            SUBJECT => h.subject = Some(r.encoded_string()?),
            TO => h.to.push(address(&r.encoded_string()?)),
            CC => h.cc.push(address(&r.encoded_string()?)),
            BCC => {
                r.encoded_string()?;
            }
            FROM => {
                let n = r.value_length()?;
                let mut inner = Reader(r.take(n)?);
                // 0x80 address present, 0x81 insert address (none here)
                if inner.u8()? == 0x80 {
                    h.from = Some(address(&inner.encoded_string()?));
                }
            }
            DATE => h.date = Some(r.long_integer()? as i64),
            MESSAGE_SIZE => h.size = Some(r.long_integer()?),
            EXPIRY => {
                let n = r.value_length()?;
                let mut inner = Reader(r.take(n)?);
                h.expiry = Some(match inner.u8()? {
                    0x80 => Expiry::At(inner.long_integer()? as i64),
                    _ => Expiry::After(inner.integer()?),
                });
            }
            RETRIEVE_STATUS => h.retrieve_status = Some(r.u8()?),
            RESPONSE_STATUS => h.response_status = Some(r.u8()?),
            MMS_VERSION | STATUS => {
                r.u8()?;
            }
            CONTENT_TYPE => {
                h.content_type = Some(wsp::content_type(&mut r)?);
                return Ok((h, r.0));
            }
            _ => r.skip_value()?,
        }
    }
    Ok((h, r.0))
}

fn text(r: &mut Reader) -> Result<String> {
    Ok(wsp::decode_charset(wsp::CHARSET_UTF8, r.text()?))
}

/// A notice of a new message to fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub transaction_id: String,
    pub location: String,
    pub from: Option<String>,
    pub subject: Option<String>,
    pub size: Option<u64>,
    pub expiry: Option<Expiry>,
}

/// An m-notification-ind; Ok(None) for another MMS PDU (a delivery report).
pub fn notification(pdu: &[u8]) -> Result<Option<Notification>> {
    let (h, _) = headers(pdu)?;
    if h.message_type != NOTIFICATION_IND {
        return Ok(None);
    }
    Ok(Some(Notification {
        transaction_id: h
            .transaction_id
            .ok_or(Error::Malformed("notice without a transaction id"))?,
        location: h
            .content_location
            .ok_or(Error::Malformed("notice without a location"))?,
        from: h.from,
        subject: h.subject,
        size: h.size,
        expiry: h.expiry,
    }))
}

/// A fetched message: its headers and parts. A body that is not multipart
/// is one part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub headers: Headers,
    pub parts: Vec<Part>,
}

/// X-Mms-Retrieve-Status Ok, and what an absent one means.
const RETRIEVE_OK: u8 = 0x80;

pub fn retrieve_conf(pdu: &[u8]) -> Result<Message> {
    let (headers, body) = headers(pdu)?;
    if headers.message_type != RETRIEVE_CONF {
        return Err(Error::Malformed("message type, not m-retrieve.conf"));
    }
    if headers.retrieve_status.is_some_and(|s| s != RETRIEVE_OK) {
        return Err(Error::Malformed("retrieve status, not Ok"));
    }
    let content_type = headers.content_type.clone().unwrap_or_default();
    let parts = if content_type.is_multipart() {
        wsp::multipart(body)?
    } else {
        vec![Part {
            content_type,
            content_id: None,
            content_location: None,
            data: body.to_vec(),
        }]
    };
    Ok(Message { headers, parts })
}

/// m-notifyresp-ind: the message was fetched (`STATUS_RETRIEVED`) or will be
/// later (`STATUS_DEFERRED`).
pub fn notifyresp(transaction_id: &str, status: u8) -> Vec<u8> {
    let mut p = vec![0x80 | MESSAGE_TYPE, NOTIFYRESP_IND, 0x80 | TRANSACTION_ID];
    p.extend_from_slice(transaction_id.as_bytes());
    p.push(0);
    p.extend_from_slice(&[0x80 | MMS_VERSION, VERSION_1_2, 0x80 | STATUS, status]);
    p
}

/// `n` octets follow.
fn put_length(out: &mut Vec<u8>, n: usize) {
    if n <= 30 {
        out.push(n as u8);
    } else {
        out.push(31);
        put_uintvar(out, n as u32);
    }
}

/// A text with its end. What would end it early, or start another header, is
/// left out.
fn put_text(out: &mut Vec<u8>, text: &str) {
    out.extend(text.bytes().filter(|b| (0x20..0x7f).contains(b)));
    out.push(0);
}

/// One part of a multipart body, with the headers after its content type.
fn put_part(out: &mut Vec<u8>, content_type: &[u8], name: &str, data: &[u8]) {
    let mut headers = content_type.to_vec();
    headers.push(0xc0); // Content-ID, a quoted string
    headers.push(b'"');
    put_text(&mut headers, &format!("<{name}>"));
    headers.push(0x8e); // Content-Location
    put_text(&mut headers, name);
    put_uintvar(out, headers.len() as u32);
    put_uintvar(out, data.len() as u32);
    out.extend_from_slice(&headers);
    out.extend_from_slice(data);
}

/// m-send.req: `message` to one number. The MMSC puts in whom it is from.
pub fn send_req(transaction_id: &str, message: &Outgoing, now: i64) -> Vec<u8> {
    let mut p = vec![0x80 | MESSAGE_TYPE, SEND_REQ, 0x80 | TRANSACTION_ID];
    put_text(&mut p, transaction_id);
    p.extend_from_slice(&[0x80 | MMS_VERSION, VERSION_1_2, 0x80 | DATE, 4]);
    p.extend_from_slice(&(now.clamp(0, u32::MAX.into()) as u32).to_be_bytes());
    // From: the insert-address token.
    p.extend_from_slice(&[0x80 | FROM, 1, 0x81]);
    p.push(0x80 | TO);
    put_text(&mut p, &format!("{}/TYPE=PLMN", message.to));
    // No reports: nobody reads them yet.
    p.extend_from_slice(&[0x80 | DELIVERY_REPORT, 0x81, 0x80 | READ_REPORT, 0x81]);
    // multipart.mixed: a layout (SMIL) would only say "one below the other".
    p.extend_from_slice(&[0x80 | CONTENT_TYPE, 0xa3]);
    let words = !message.text.is_empty();
    put_uintvar(&mut p, (message.files.len() + usize::from(words)) as u32);
    if words {
        // text/plain; charset=utf-8
        put_part(
            &mut p,
            &[3, 0x83, 0x81, 0xea],
            "text.txt",
            message.text.as_bytes(),
        );
    }
    for (n, file) in message.files.iter().enumerate() {
        let name = format!("{n}-{}", file.name);
        let mut inner = vec![];
        put_text(&mut inner, &file.kind);
        inner.push(0x85); // Name
        put_text(&mut inner, &name);
        let mut content_type = vec![];
        put_length(&mut content_type, inner.len());
        content_type.extend(inner);
        put_part(&mut p, &content_type, &name, &file.data);
    }
    p
}

/// m-send.conf: None when the MMSC took it, else its X-Mms-Response-Status.
pub fn send_conf(pdu: &[u8]) -> Result<Option<u8>> {
    let (h, _) = headers(pdu)?;
    if h.message_type != SEND_CONF {
        return Err(Error::Malformed("message type, not m-send.conf"));
    }
    match h.response_status {
        Some(RETRIEVE_OK) => Ok(None),
        Some(status) => Ok(Some(status)),
        None => Err(Error::Malformed("no response status")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A notice laid out as Verizon's (its addresses replaced).
    fn verizon_notice() -> Vec<u8> {
        let mut p = vec![0x8c, 0x82, 0x98];
        p.extend_from_slice(b"0D0000000000000000000000AB\0");
        p.extend_from_slice(&[0x8d, 0x90, 0x8a, 0x80, 0x8e, 0x02, 0x3a, 0x6f]);
        p.extend_from_slice(&[0x88, 0x05, 0x81, 0x03, 0x06, 0x97, 0x7f]);
        p.push(0x83);
        p.extend_from_slice(b"http://192.0.2.1/servlets/mms?message-id=\0");
        let from = b"5550001111/TYPE=PLMN\0";
        p.extend_from_slice(&[0x89, from.len() as u8 + 1, 0x80]);
        p.extend_from_slice(from);
        p
    }

    #[test]
    fn reads_a_verizon_notice() {
        let n = notification(&verizon_notice()).unwrap().unwrap();
        assert_eq!(n.transaction_id, "0D0000000000000000000000AB");
        assert_eq!(n.location, "http://192.0.2.1/servlets/mms?message-id=");
        assert_eq!(n.from.as_deref(), Some("5550001111"));
        assert_eq!(n.size, Some(0x3a6f));
        assert_eq!(n.expiry, Some(Expiry::After(0x06977f)));
    }

    #[test]
    fn passes_over_other_pdus() {
        assert_eq!(notification(&[0x8c, DELIVERY_IND, 0x8d, 0x90]), Ok(None));
        assert!(notification(&[0x8c, 0x82, 0x8d, 0x90]).is_err());
    }

    #[test]
    fn reads_a_fetched_message() {
        let mut p = vec![0x8c, 0x84, 0x8d, 0x92, 0x85, 0x04, 0x65, 0x00, 0x00, 0x00];
        // Subject: length 5, UTF-8, "Pic"
        p.extend_from_slice(&[0x96, 0x05, 0xea]);
        p.extend_from_slice(b"Pic\0");
        p.push(0x97);
        p.extend_from_slice(b"+15550002222/TYPE=PLMN\0");
        // Content-Type: multipart.mixed, one part image/jpeg of 2 octets
        p.extend_from_slice(&[0x84, 0xa3]);
        p.extend_from_slice(&[0x01, 0x01, 0x02, 0x9e, 0xff, 0xd8]);
        let m = retrieve_conf(&p).unwrap();
        assert_eq!(m.headers.date, Some(0x6500_0000));
        assert_eq!(m.headers.subject.as_deref(), Some("Pic"));
        assert_eq!(m.headers.to, ["+15550002222"]);
        assert_eq!(m.parts.len(), 1);
        assert_eq!(m.parts[0].content_type.media, "image/jpeg");
        assert_eq!(m.parts[0].data, [0xff, 0xd8]);
    }

    #[test]
    fn refuses_a_failed_fetch() {
        // Retrieve-Status 0xc0, permanent failure
        assert!(retrieve_conf(&[0x8c, 0x84, 0x99, 0xc0, 0x83, 0x00]).is_err());
    }

    #[test]
    fn a_sent_message_reads_as_it_was_meant() {
        use super::super::send::File;
        let file = |kind: &str, name: &str, data: &[u8]| File {
            kind: kind.into(),
            name: name.into(),
            data: data.to_vec(),
        };
        let long = vec![7; 70_000];
        let message = Outgoing {
            to: "+15550001111".into(),
            text: "Schau, ein Drache 🪁".into(),
            files: vec![
                file("image/jpeg", "a.jpg", &long),
                // Neither a line end nor a NUL starts a header of its own.
                file("image/png\0\u{8d}", "b\0\r\n\u{17}c.png", &[0x89, 0]),
            ],
        };
        let p = send_req("T-1", &message, 1_700_000_000);
        assert_eq!(p[..3], [0x8c, SEND_REQ, 0x98]);
        let (h, body) = headers(&p).unwrap();
        assert_eq!(h.transaction_id.as_deref(), Some("T-1"));
        assert_eq!((h.to, h.from), (vec!["+15550001111".to_owned()], None));
        assert_eq!(h.date, Some(1_700_000_000));
        let parts = wsp::multipart(body).unwrap();
        assert_eq!(parts.len(), 3);
        let text = &parts[0];
        assert_eq!(text.content_type.media, "text/plain");
        let charset = text.content_type.charset.unwrap();
        assert_eq!(wsp::decode_charset(charset, &text.data), message.text);
        assert_eq!(parts[1].content_type.media, "image/jpeg");
        assert_eq!(parts[1].data, long);
        assert_eq!(parts[1].content_type.name.as_deref(), Some("0-a.jpg"));
        assert_eq!(parts[2].content_type.media, "image/png");
        assert_eq!(parts[2].content_location.as_deref(), Some("1-bc.png"));
        assert_eq!(parts[2].data, [0x89, 0]);
    }

    #[test]
    fn reads_what_the_mmsc_says_to_a_sent_message() {
        let conf = |status: u8| [0x8c, SEND_CONF, 0x98, b'T', 0, 0x8d, 0x92, 0x92, status];
        assert_eq!(send_conf(&conf(0x80)), Ok(None));
        assert_eq!(send_conf(&conf(0xe1)), Ok(Some(0xe1)));
        assert!(send_conf(&conf(0x80)[..7]).is_err());
        assert!(send_conf(b"<html>").is_err());
        assert!(send_conf(&[]).is_err());
    }

    #[test]
    fn writes_the_answer() {
        assert_eq!(
            notifyresp("T1", STATUS_RETRIEVED),
            [0x8c, 0x83, 0x98, b'T', b'1', 0, 0x8d, 0x92, 0x95, 0x81]
        );
    }
}
