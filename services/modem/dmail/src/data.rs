//! Mobile data on the modem side: the data port and its framing (DPM, WDA),
//! the session (WDS) and the settings it hands out.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use crate::config::Qmap;
use crate::qmi::{Client, Error, Message};

const DPM_OPEN_PORT: u16 = 0x20;
const WDA_SET_DATA_FORMAT: u16 = 0x20;
const WDS_START_NETWORK: u16 = 0x20;
const WDS_STOP_NETWORK: u16 = 0x21;
pub const WDS_PACKET_SERVICE_STATUS: u16 = 0x22;
const WDS_GET_PACKET_STATISTICS: u16 = 0x24;
const WDS_GET_CURRENT_SETTINGS: u16 = 0x2d;
const WDS_SET_IP_FAMILY: u16 = 0x4d;
const WDS_BIND_MUX_DATA_PORT: u16 = 0xa2;
const WDS_BIND_SUBSCRIPTION: u16 = 0xaf;

/// The QMI error for a request that changes nothing.
const NO_EFFECT: u16 = 0x1a;
const LINK_LAYER_RAW_IP: u32 = 2;
/// QMAP with the MAPv4 checksum header and trailer.
const AGGREGATION_QMAP_V4: u32 = 8;
const AGGREGATION_QMAP_V5: u32 = 9;
pub const IPV4: u8 = 4;
pub const IPV6: u8 = 6;
const TIMEOUT: Duration = Duration::from_secs(10);
/// Starting a session waits for the network to accept it.
const START_TIMEOUT: Duration = Duration::from_secs(30);

pub const ENDPOINT_EMBEDDED: u32 = 4;
/// The subscription the primary SIM session serves, whichever slot it is on.
pub const SUBSCRIPTION_PRIMARY: u32 = 1;

/// The hardware data endpoint between the modem and the SoC's IPA.
#[derive(Clone, Copy, Debug)]
pub struct Endpoint {
    pub kind: u32,
    pub iface: u32,
}

impl Endpoint {
    pub fn bytes(self) -> Vec<u8> {
        let mut v = self.kind.to_le_bytes().to_vec();
        v.extend_from_slice(&self.iface.to_le_bytes());
        v
    }
}

/// Opens the data port on `endpoint`, with the IPA's rx and tx endpoint
/// numbers. Opening an open port succeeds.
pub async fn open_port(dpm: &Client, endpoint: Endpoint, rx: u32, tx: u32) -> Result<(), Error> {
    let mut ports = vec![1];
    ports.extend(endpoint.bytes());
    ports.extend_from_slice(&rx.to_le_bytes());
    ports.extend_from_slice(&tx.to_le_bytes());
    let msg = Message::request(DPM_OPEN_PORT).with(0x11, ports);
    dpm.call(msg, TIMEOUT).await.map(drop)
}

/// Raw IP in QMAPv4 or QMAPv5 both ways, as the kernel's rmnet is set to. Returns what
/// the modem took instead of what was asked, as far as it says so: it may choose.
pub async fn set_format(
    wda: &Client,
    endpoint: Endpoint,
    qmap: Qmap,
    dl_datagrams: u32,
    dl_size: u32,
) -> Result<Vec<String>, Error> {
    let aggregation = match qmap {
        Qmap::V4 => AGGREGATION_QMAP_V4,
        Qmap::V5 => AGGREGATION_QMAP_V5,
    };
    let msg = Message::request(WDA_SET_DATA_FORMAT)
        .with(0x11, LINK_LAYER_RAW_IP.to_le_bytes())
        .with(0x12, aggregation.to_le_bytes())
        .with(0x13, aggregation.to_le_bytes())
        .with(0x15, dl_datagrams.to_le_bytes())
        .with(0x16, dl_size.to_le_bytes())
        .with(0x17, endpoint.bytes());
    let reply = wda.call(msg, TIMEOUT).await?;
    Ok(other_format(&reply, aggregation, dl_datagrams, dl_size))
}

/// Each value of the modem's answer that is not the one asked for.
fn other_format(
    reply: &Message,
    aggregation: u32,
    dl_datagrams: u32,
    dl_size: u32,
) -> Vec<String> {
    [
        (0x11, "link layer", LINK_LAYER_RAW_IP),
        (0x12, "protocol up", aggregation),
        (0x13, "protocol down", aggregation),
        (0x15, "packets in a bundle down", dl_datagrams),
        (0x16, "size of a bundle down", dl_size),
    ]
    .into_iter()
    .filter_map(|(t, what, asked)| {
        let took = word(reply, t)?;
        (took != asked).then(|| format!("{what} {took}, not {asked}"))
    })
    .collect()
}

fn word(msg: &Message, t: u8) -> Option<u32> {
    match msg.tlv(t) {
        Some(&[a, b, c, d]) => Some(u32::from_le_bytes([a, b, c, d])),
        _ => None,
    }
}

/// What the modem itself counted on this client's session: packets that it took from
/// here and gave to here, and those it lost. Beside the link's own counters they tell
/// whether packets get lost in the air or on the way to the modem. Only the client
/// that started the session gets an answer.
pub async fn counts(wds: &Client) -> Result<BTreeMap<&'static str, u64>, Error> {
    let every = 0x3ffu32;
    let msg = Message::request(WDS_GET_PACKET_STATISTICS).with(0x01, every.to_le_bytes());
    Ok(parse_counts(&wds.call(msg, TIMEOUT).await?))
}

fn parse_counts(msg: &Message) -> BTreeMap<&'static str, u64> {
    /// The modem does not count this one.
    const UNKNOWN: u32 = u32::MAX;
    [
        (0x10, "sent"),
        (0x11, "received"),
        (0x12, "send-errors"),
        (0x13, "receive-errors"),
        (0x14, "send-overflows"),
        (0x15, "receive-overflows"),
        (0x1d, "send-dropped"),
        (0x1e, "receive-dropped"),
    ]
    .into_iter()
    .filter_map(|(t, name)| Some((name, word(msg, t).filter(|&n| n != UNKNOWN)?.into())))
    .collect()
}

/// Ties this WDS client's session to `mux_id` on `endpoint`.
pub async fn bind_mux(wds: &Client, endpoint: Endpoint, mux_id: u8) -> Result<(), Error> {
    let msg = Message::request(WDS_BIND_MUX_DATA_PORT)
        .with(0x10, endpoint.bytes())
        .with(0x11, [mux_id]);
    wds.call(msg, TIMEOUT).await.map(drop)
}

/// Ties this WDS client to `subscription`. A modem with two SIMs refuses
/// to start a session for a client that names none.
pub async fn bind_subscription(wds: &Client, subscription: u32) -> Result<(), Error> {
    let msg = Message::request(WDS_BIND_SUBSCRIPTION).with(0x01, subscription.to_le_bytes());
    wds.call(msg, TIMEOUT).await.map(drop)
}

/// The IP family of this WDS client's sessions, `IPV4` or `IPV6`. QMI runs
/// one family per client: a dual-stack session is two clients on one mux.
pub async fn set_family(wds: &Client, family: u8) -> Result<(), Error> {
    let msg = Message::request(WDS_SET_IP_FAMILY).with(0x01, [family]);
    wds.call(msg, TIMEOUT).await.map(drop)
}

/// Why the network ended or refused a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EndReason {
    pub reason: Option<u16>,
    /// Verbose type and reason.
    pub verbose: Option<(u16, u16)>,
}

impl EndReason {
    /// The session ended because this client stopped it.
    pub fn client_end(&self) -> bool {
        self.verbose == Some((3, 2000))
    }
}

impl std::fmt::Display for EndReason {
    /// The verbose reason in words where dmail knows it, with its numbers;
    /// libqmi's `qmi-enums-wds.h` names them all.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some((kind, reason)) = self.verbose else {
            return match self.reason {
                Some(reason) => write!(f, "reason {reason}"),
                None => f.write_str("no reason given"),
            };
        };
        let words = match (kind, reason) {
            // Internal.
            (2, 202) => "the call ended",
            (2, 206) => "the network ended it",
            (2, 212) => "the modem restarted",
            (2, 214) => "the radio type is not preferred",
            (2, 219) => "the radio went off",
            (2, 227) => "the network's inactivity timer ran out",
            // Call manager.
            (3, 1007) => "packet service not allowed",
            (3, 1008) => "the network cannot derive the phone's identity",
            (3, 1009) => "implicitly detached",
            (3, 1014) => "the radio type changed",
            (3, 1015) => "congestion",
            (3, 1019) => "the radio bearer failed",
            (3, 1022) => "roaming not allowed in this tracking area",
            (3, 1026) => "the radio released the data bearer",
            (3, 1027) => "the network released the signalling connection",
            (3, 1028) => "detached from packet service",
            (3, 1029) => "attaching failed",
            (3, 1031) => "the LTE service request failed",
            (3, 1062) => "radio link failure",
            (3, 1067) => "the network detached the phone and asked it to attach again",
            (3, 1068) => "the network detached the phone",
            (3, 1083) => "detached from packet service",
            (3, 1084) => "no radio available",
            (3, 2000) => "dmail stopped it",
            (3, 2001) => "no service",
            // 3GPP, TS 24.008 and 24.301.
            (6, 8) => "operator-determined barring",
            (6, 26) => "insufficient resources",
            (6, 27) => "unknown or missing APN",
            (6, 29) => "authentication failed",
            (6, 30) => "rejected by the gateway",
            (6, 31) => "activation rejected",
            (6, 33) => "service not subscribed",
            (6, 36) => "regular deactivation",
            (6, 38) => "network failure",
            (6, 39) => "the network asked to attach again",
            _ => "",
        };
        let kind_name = match kind {
            2 => "internal",
            3 => "call manager",
            6 => "3GPP",
            _ => "type",
        };
        match words {
            "" => write!(f, "{kind_name} {reason}"),
            words => write!(f, "{words} ({kind_name} {reason})"),
        }
    }
}

pub fn end_reason(msg: &Message) -> EndReason {
    EndReason {
        reason: match msg.tlv(0x10) {
            Some(&[a, b]) => Some(u16::from_le_bytes([a, b])),
            _ => None,
        },
        verbose: match msg.tlv(0x11) {
            Some(&[a, b, c, d]) => Some((u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]))),
            _ => None,
        },
    }
}

/// Starts a session of `family` (`IPV4` or `IPV6`) on `apn`. Returns the
/// outcome, the session handle on success, and the network's reasons on
/// failure.
pub async fn start(
    wds: &Client,
    apn: &str,
    family: u8,
) -> Result<(Result<u32, Error>, EndReason), Error> {
    let msg = Message::request(WDS_START_NETWORK)
        .with(0x14, apn.as_bytes())
        .with(0x19, [family]);
    let reply = wds.request(msg, START_TIMEOUT).await?;
    let outcome = reply.result().and_then(|()| match reply.tlv(0x01) {
        Some(&[a, b, c, d]) => Ok(u32::from_le_bytes([a, b, c, d])),
        _ => Err(Error::Malformed("no session handle")),
    });
    Ok((outcome, end_reason(&reply)))
}

/// Stops the session. One the network already ended counts as stopped.
pub async fn stop(wds: &Client, handle: u32) -> Result<(), Error> {
    let msg = Message::request(WDS_STOP_NETWORK).with(0x01, handle.to_le_bytes());
    match wds.call(msg, TIMEOUT).await {
        Err(Error::Qmi(NO_EFFECT)) => Ok(()),
        other => other.map(drop),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub address: Ipv4Addr,
    pub prefix: u8,
    pub gateway: Option<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
    pub mtu: Option<u32>,
}

/// The modem sends IPv4 addresses as little-endian numbers.
fn ipv4(msg: &Message, t: u8) -> Option<Ipv4Addr> {
    match msg.tlv(t) {
        Some(&[a, b, c, d]) => Some(Ipv4Addr::from(u32::from_le_bytes([a, b, c, d]))),
        _ => None,
    }
}

pub fn parse_settings(msg: &Message) -> Result<Settings, Error> {
    let address = ipv4(msg, 0x1e).ok_or(Error::Malformed("no address"))?;
    let prefix = ipv4(msg, 0x21).map_or(32, |mask| u32::from(mask).leading_ones() as u8);
    Ok(Settings {
        address,
        prefix,
        gateway: ipv4(msg, 0x20),
        dns: [0x15, 0x16].iter().filter_map(|&t| ipv4(msg, t)).collect(),
        mtu: match msg.tlv(0x29) {
            Some(&[a, b, c, d]) => Some(u32::from_le_bytes([a, b, c, d])),
            _ => None,
        },
    })
}

pub async fn settings(wds: &Client) -> Result<Settings, Error> {
    parse_settings(&current_settings(wds).await?)
}

async fn current_settings(wds: &Client) -> Result<Message, Error> {
    let msg = Message::request(WDS_GET_CURRENT_SETTINGS).with(0x10, 0xffffu32.to_le_bytes());
    wds.call(msg, TIMEOUT).await
}

/// What the network gave an IPv6 session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings6 {
    pub address: Ipv6Addr,
    pub prefix: u8,
    pub gateway: Option<Ipv6Addr>,
    pub dns: Vec<Ipv6Addr>,
    pub mtu: Option<u32>,
}

/// An IPv6 address in network order, 16 bytes, and the prefix length after
/// it where the TLV has one.
fn ipv6(msg: &Message, t: u8) -> Option<(Ipv6Addr, Option<u8>)> {
    let v = msg.tlv(t)?;
    let octets: [u8; 16] = v.get(..16)?.try_into().ok()?;
    Some((Ipv6Addr::from(octets), v.get(16).copied()))
}

pub fn parse_settings6(msg: &Message) -> Result<Settings6, Error> {
    let (address, prefix) = ipv6(msg, 0x25).ok_or(Error::Malformed("no IPv6 address"))?;
    Ok(Settings6 {
        address,
        prefix: prefix.unwrap_or(64),
        gateway: ipv6(msg, 0x26).map(|(a, _)| a),
        dns: [0x27, 0x28]
            .iter()
            .filter_map(|&t| ipv6(msg, t).map(|(a, _)| a))
            .collect(),
        mtu: match msg.tlv(0x29) {
            Some(&[a, b, c, d]) => Some(u32::from_le_bytes([a, b, c, d])),
            _ => None,
        },
    })
}

pub async fn settings6(wds: &Client) -> Result<Settings6, Error> {
    parse_settings6(&current_settings(wds).await?)
}

/// A running session: what each family got. At least one is there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    pub v4: Option<Settings>,
    pub v6: Option<Settings6>,
}

impl Session {
    /// The address Data1 shows: IPv4 where there is one, else IPv6.
    pub fn address(&self) -> String {
        match (&self.v4, &self.v6) {
            (Some(s), _) => format!("{}/{}", s.address, s.prefix),
            (None, Some(s)) => format!("{}/{}", s.address, s.prefix),
            (None, None) => String::new(),
        }
    }

    /// The IPv6 address with its prefix length, empty without IPv6: Data1's
    /// Address6.
    pub fn address6(&self) -> String {
        self.v6
            .as_ref()
            .map_or_else(String::new, |s| format!("{}/{}", s.address, s.prefix))
    }

    /// Both families' DNS servers, IPv4 first.
    pub fn dns(&self) -> Vec<IpAddr> {
        let v4 = self.v4.iter().flat_map(|s| s.dns.iter().map(|&a| a.into()));
        let v6 = self.v6.iter().flat_map(|s| s.dns.iter().map(|&a| a.into()));
        v4.chain(v6).collect()
    }

    /// The smaller MTU the network gave, if it gave one.
    pub fn mtu(&self) -> Option<u32> {
        let v4 = self.v4.as_ref().and_then(|s| s.mtu);
        let v6 = self.v6.as_ref().and_then(|s| s.mtu);
        v4.into_iter().chain(v6).min()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Disconnected,
    Connected,
    Suspended,
    Authenticating,
    Unknown(u8),
}

/// A packet service status indication: the session's status and, when it
/// ended, why.
pub fn parse_status(msg: &Message) -> Option<(Status, EndReason)> {
    let status = match msg.tlv(0x01)?.first()? {
        1 => Status::Disconnected,
        2 => Status::Connected,
        3 => Status::Suspended,
        4 => Status::Authenticating,
        &other => Status::Unknown(other),
    };
    Some((status, end_reason(msg)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_the_modem_took_instead() {
        let took = |t, n: u32| Message::request(WDA_SET_DATA_FORMAT).with(t, n.to_le_bytes());
        let other = |msg: &Message| other_format(msg, AGGREGATION_QMAP_V5, 16, 8192);
        assert_eq!(other(&took(0x16, 8192)), [""; 0]);
        assert_eq!(
            other(&took(0x16, 63)),
            ["size of a bundle down 63, not 8192"]
        );
        // A modem that says nothing took what was asked.
        let silent = Message::request(WDA_SET_DATA_FORMAT);
        assert_eq!(other(&silent), [""; 0]);
    }

    #[test]
    fn reads_what_the_modem_counted() {
        let msg = Message::request(WDS_GET_PACKET_STATISTICS)
            .with(0x10, 165_487u32.to_le_bytes())
            .with(0x1d, 0u32.to_le_bytes())
            .with(0x12, u32::MAX.to_le_bytes())
            .with(0x19, 9u64.to_le_bytes());
        let counts: Vec<_> = parse_counts(&msg).into_iter().collect();
        assert_eq!(counts, [("send-dropped", 0), ("sent", 165_487)]);
    }

    #[test]
    fn parses_settings() {
        let msg = Message::request(WDS_GET_CURRENT_SETTINGS)
            .with(0x1e, [0x05, 0x00, 0x40, 0x0a])
            .with(0x21, [0xf8, 0xff, 0xff, 0xff])
            .with(0x15, [0x01, 0x01, 0x01, 0x01])
            .with(0x29, 1500u32.to_le_bytes());
        let s = parse_settings(&msg).unwrap();
        assert_eq!(s.address, Ipv4Addr::new(10, 64, 0, 5));
        assert_eq!(s.prefix, 29);
        assert_eq!(s.dns, [Ipv4Addr::new(1, 1, 1, 1)]);
        assert_eq!((s.gateway, s.mtu), (None, Some(1500)));
    }

    #[test]
    fn parses_ipv6_settings() {
        let mut address = vec![
            0x26, 0x07, 0xfb, 0x91, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x2a,
        ];
        address.push(64);
        let dns = vec![0xfd, 0, 0x97, 0x6a, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x09];
        let msg = Message::request(WDS_GET_CURRENT_SETTINGS)
            .with(0x25, address)
            .with(0x27, dns.clone())
            .with(0x29, 1500u32.to_le_bytes());
        let s = parse_settings6(&msg).unwrap();
        assert_eq!(s.address, "2607:fb91::2a".parse::<Ipv6Addr>().unwrap());
        assert_eq!(s.prefix, 64);
        assert_eq!(s.dns, ["fd00:976a::9".parse::<Ipv6Addr>().unwrap()]);
        assert_eq!((s.gateway, s.mtu), (None, Some(1500)));
        // No address: no IPv6 session.
        let msg = Message::request(WDS_GET_CURRENT_SETTINGS).with(0x27, dns);
        assert!(parse_settings6(&msg).is_err());
    }

    #[test]
    fn a_session_shows_ipv4_first() {
        let v4 = Settings {
            address: Ipv4Addr::new(192, 0, 0, 2),
            prefix: 27,
            gateway: None,
            dns: vec![Ipv4Addr::new(192, 0, 0, 30)],
            mtu: Some(1472),
        };
        let v6 = Settings6 {
            address: "2607:fb91::2a".parse().unwrap(),
            prefix: 64,
            gateway: None,
            dns: vec!["fd00:976a::9".parse().unwrap()],
            mtu: Some(1500),
        };
        let both = Session {
            v4: Some(v4),
            v6: Some(v6.clone()),
        };
        assert_eq!(both.address(), "192.0.0.2/27");
        assert_eq!(both.address6(), "2607:fb91::2a/64");
        assert_eq!(both.dns().len(), 2);
        assert_eq!(both.mtu(), Some(1472));
        let only6 = Session {
            v4: None,
            v6: Some(v6),
        };
        assert_eq!(only6.address(), "2607:fb91::2a/64");
        assert_eq!(Session::default().address6(), "");
        assert_eq!(only6.mtu(), Some(1500));
    }

    #[test]
    fn parses_a_disconnect() {
        let msg = Message::request(WDS_PACKET_SERVICE_STATUS)
            .with(0x01, [1, 0])
            .with(0x10, 2u16.to_le_bytes())
            .with(0x11, [3, 0, 0x21, 0]);
        let (status, why) = parse_status(&msg).unwrap();
        assert_eq!(status, Status::Disconnected);
        assert_eq!((why.reason, why.verbose), (Some(2), Some((3, 0x21))));
    }
}
