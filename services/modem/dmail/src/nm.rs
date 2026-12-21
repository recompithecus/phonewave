//! NetworkManager sets the data link up when it runs: dmail hands it the
//! session's addresses, routes and DNS in an in-memory profile, so apps
//! learn the link is metered. See DESIGN.md, Mobile data.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use async_io::Timer;
use zbus::Connection;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use crate::data;

pub const NAME: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
/// NM_SETTINGS_ADD_CONNECTION2_FLAG_IN_MEMORY and
/// NM_SETTINGS_UPDATE2_FLAG_IN_MEMORY: the profile lives in /run, never in
/// /etc. A plain Update writes it to disk.
const IN_MEMORY: u32 = 0x2;
/// The same calls' BLOCK_AUTOCONNECT: NetworkManager waits for dmail's activation,
/// which follows the device check, instead of starting one of its own that
/// dmail's would interrupt. The block is lost on a NetworkManager restart,
/// so the profile then comes up by itself.
const BLOCK_AUTOCONNECT: u32 = 0x20;
/// How long NetworkManager may take to make a device of a new link.
const DEVICE_WAIT: Duration = Duration::from_secs(5);
const DEVICE_POLL: Duration = Duration::from_millis(100);

/// One profile as NetworkManager takes it over D-Bus: settings by name,
/// each a map of keys to values (`a{sa{sv}}`).
pub type Settings = HashMap<&'static str, HashMap<&'static str, Value<'static>>>;

/// The profile's fixed UUID: one data session, one profile.
pub const UUID: &str = "8f132f46-a0f4-49d7-9c3c-0af365210ff4";
/// Wi-Fi's default route is 600: Wi-Fi wins while it is up.
pub const ROUTE_METRIC: i64 = 10000;
/// Above Wi-Fi's (100 by default): resolved sends lookups to the carrier only
/// while Wi-Fi is gone. NetworkManager picks the DNS default by this, not by
/// the route metric.
const DNS_PRIORITY: i32 = 200;

/// Who sets the data link's addresses, routes and DNS for a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    /// NetworkManager, from dmail's profile.
    NetworkManager,
    /// dmail, over rtnetlink and resolved.
    Dmail,
}

impl Setup {
    /// NetworkManager once it took the link; dmail when NetworkManager does
    /// not run (`None`) or did not take it, so mobile data works either way.
    pub fn choose(handed_over: Option<&Result<(), String>>) -> Setup {
        match handed_over {
            Some(Ok(())) => Setup::NetworkManager,
            Some(Err(_)) | None => Setup::Dmail,
        }
    }

    /// dmail sets the addresses and routes itself, gives resolved the
    /// carrier's DNS and follows the routes to mark it the DNS default.
    pub fn by_dmail(self) -> bool {
        self == Setup::Dmail
    }

    /// Whether NetworkManager coming on the bus gets the running session:
    /// one dmail set up, so the link turns metered now rather than at the
    /// next session; and one it had before it restarted, in case it did not
    /// take the link up again by itself. Without a session, nothing.
    pub fn hand_over_when_started(setup: Option<Setup>) -> bool {
        setup.is_some()
    }
}

/// Whether the device must be activated on the profile `ours`: not when it
/// already is, which a restarted NetworkManager may have done by itself.
pub fn needs_activation(active: Option<&str>, ours: &str) -> bool {
    active != Some(ours)
}

/// The profile for the session `s` on `link`: the session's addresses, a
/// default route per family and the carrier's DNS, metered, without LLMNR
/// or mDNS (no one to ask on a carrier link, and each query wakes the
/// modem). A family the network refused is disabled. The link's MTU stays
/// dmail's: a generic profile has none, only `ipv6.mtu`.
pub fn profile(link: &str, s: &data::Session) -> Settings {
    let connection = HashMap::from([
        ("id", Value::from("Mobile data")),
        ("uuid", Value::from(UUID)),
        ("type", Value::from("generic")),
        ("interface-name", Value::from(link.to_string())),
        ("autoconnect", Value::from(true)),
        // NM_METERED_YES; NM_SETTING_CONNECTION_MDNS_NO and LLMNR_NO.
        ("metered", Value::from(1i32)),
        ("mdns", Value::from(0i32)),
        ("llmnr", Value::from(0i32)),
    ]);
    // The "dns" properties rather than "dns-data", which older
    // NetworkManager does not know: IPv4 as network-order numbers.
    let ipv4 = match &s.v4 {
        Some(v4) => family(
            v4.address.to_string(),
            v4.prefix,
            "0.0.0.0",
            Value::from(
                v4.dns
                    .iter()
                    .map(|a| u32::from_ne_bytes(a.octets()))
                    .collect::<Vec<_>>(),
            ),
        ),
        None => disabled(),
    };
    let mut ipv6 = match &s.v6 {
        Some(v6) => family(
            v6.address.to_string(),
            v6.prefix,
            "::",
            Value::from(
                v6.dns
                    .iter()
                    .map(|a| a.octets().to_vec())
                    .collect::<Vec<_>>(),
            ),
        ),
        None => disabled(),
    };
    if let Some(mtu) = s.v6.as_ref().and_then(|v6| v6.mtu) {
        ipv6.insert("mtu", Value::from(mtu));
    }
    HashMap::from([
        ("connection", connection),
        ("generic", HashMap::new()),
        ("ipv4", ipv4),
        ("ipv6", ipv6),
    ])
}

/// One family's settings: the address, a default route on the link and the
/// carrier's servers.
fn family(
    address: String,
    prefix: u8,
    any: &str,
    dns: Value<'static>,
) -> HashMap<&'static str, Value<'static>> {
    let entry = |key: &'static str, address: String, prefix: u8| {
        Value::from(vec![HashMap::from([
            (key, Value::from(address)),
            ("prefix", Value::from(u32::from(prefix))),
        ])])
    };
    HashMap::from([
        ("method", Value::from("manual")),
        ("address-data", entry("address", address, prefix)),
        ("route-data", entry("dest", any.to_string(), 0)),
        ("route-metric", Value::from(ROUTE_METRIC)),
        ("dns", dns),
        ("dns-priority", Value::from(DNS_PRIORITY)),
    ])
}

fn disabled() -> HashMap<&'static str, Value<'static>> {
    HashMap::from([("method", Value::from("disabled"))])
}

/// NetworkManager is on the bus.
pub async fn running(bus: &Connection) -> bool {
    let reply = bus
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &NAME,
        )
        .await;
    reply.is_ok_and(|m| m.body().deserialize::<bool>().unwrap_or(false))
}

/// Hands `link` to NetworkManager: writes `profile` in memory, waits for
/// the link's device and activates the profile on it. Fails when
/// NetworkManager does not manage the link (no `cell*` drop-in).
pub async fn hand_over(bus: &Connection, link: &str, profile: &Settings) -> Result<(), String> {
    let connection = write(bus, profile).await?;
    let device = managed_device(bus, link).await?;
    let active = active_profile(bus, &device).await;
    if !needs_activation(active.as_deref().map(|p| p.as_str()), connection.as_str()) {
        return Ok(());
    }
    let root = ObjectPath::from_static_str_unchecked("/");
    bus.call_method(
        Some(NAME),
        PATH,
        Some(NAME),
        "ActivateConnection",
        &(&connection, &device, &root),
    )
    .await
    .map_err(|e| format!("activating the profile: {e}"))?;
    Ok(())
}

/// Removes the profile, if there is one: NetworkManager takes the link's
/// addresses, routes and DNS down with it.
pub async fn take_back(bus: &Connection) -> Result<(), String> {
    let Some(connection) = find(bus).await else {
        return Ok(());
    };
    bus.call_method(Some(NAME), &connection, Some(CONNECTION), "Delete", &())
        .await
        .map(drop)
        .map_err(|e| format!("removing the profile: {e}"))
}

/// The profile's path, if NetworkManager has it.
async fn find(bus: &Connection) -> Option<OwnedObjectPath> {
    let reply = bus
        .call_method(
            Some(NAME),
            SETTINGS_PATH,
            Some(SETTINGS),
            "GetConnectionByUuid",
            &UUID,
        )
        .await
        .ok()?;
    reply.body().deserialize().ok()
}

/// Updates the profile in memory, or adds it; returns its path.
async fn write(bus: &Connection, profile: &Settings) -> Result<OwnedObjectPath, String> {
    let none: HashMap<&str, Value> = HashMap::new();
    if let Some(connection) = find(bus).await {
        bus.call_method(
            Some(NAME),
            &connection,
            Some(CONNECTION),
            "Update2",
            &(profile, IN_MEMORY | BLOCK_AUTOCONNECT, &none),
        )
        .await
        .map_err(|e| format!("updating the profile: {e}"))?;
        return Ok(connection);
    }
    let reply = bus
        .call_method(
            Some(NAME),
            SETTINGS_PATH,
            Some(SETTINGS),
            "AddConnection2",
            &(profile, IN_MEMORY | BLOCK_AUTOCONNECT, &none),
        )
        .await
        .map_err(|e| format!("adding the profile: {e}"))?;
    let (path, _): (OwnedObjectPath, HashMap<String, OwnedValue>) = reply
        .body()
        .deserialize()
        .map_err(|e| format!("adding the profile: {e}"))?;
    Ok(path)
}

/// The link's device once NetworkManager has made it and manages it.
async fn managed_device(bus: &Connection, link: &str) -> Result<OwnedObjectPath, String> {
    let until = Instant::now() + DEVICE_WAIT;
    let mut seen = false;
    loop {
        if let Some(device) = device(bus, link).await {
            seen = true;
            if managed(bus, &device).await {
                return Ok(device);
            }
        }
        if Instant::now() >= until {
            return Err(if seen {
                format!("NetworkManager does not manage {link}")
            } else {
                format!("NetworkManager has no device for {link}")
            });
        }
        Timer::after(DEVICE_POLL).await;
    }
}

async fn device(bus: &Connection, link: &str) -> Option<OwnedObjectPath> {
    let reply = bus
        .call_method(Some(NAME), PATH, Some(NAME), "GetDeviceByIpIface", &link)
        .await
        .ok()?;
    reply.body().deserialize().ok()
}

async fn managed(bus: &Connection, device: &ObjectPath<'_>) -> bool {
    property(bus, device, DEVICE, "Managed")
        .await
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

/// The profile the device is active (or activating) on, if any.
async fn active_profile(bus: &Connection, device: &ObjectPath<'_>) -> Option<OwnedObjectPath> {
    let active = property(bus, device, DEVICE, "ActiveConnection").await?;
    let active = OwnedObjectPath::try_from(active).ok()?;
    if active.as_str() == "/" {
        return None;
    }
    let profile = property(bus, &active, ACTIVE, "Connection").await?;
    OwnedObjectPath::try_from(profile).ok()
}

async fn property(
    bus: &Connection,
    path: &ObjectPath<'_>,
    interface: &str,
    name: &str,
) -> Option<OwnedValue> {
    let reply = bus
        .call_method(
            Some(NAME),
            path,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(interface, name),
        )
        .await
        .ok()?;
    reply.body().deserialize::<OwnedValue>().ok()
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    fn session() -> data::Session {
        data::Session {
            v4: Some(data::Settings {
                address: Ipv4Addr::new(192, 0, 0, 2),
                prefix: 27,
                gateway: None,
                dns: vec![Ipv4Addr::new(192, 0, 0, 30)],
                mtu: Some(1472),
            }),
            v6: Some(data::Settings6 {
                address: "2607:fb91::2a".parse().unwrap(),
                prefix: 64,
                gateway: None,
                dns: vec!["fd00:976a::9".parse().unwrap()],
                mtu: Some(1472),
            }),
        }
    }

    fn get<'a>(p: &'a Settings, setting: &str, key: &str) -> &'a Value<'static> {
        p.get(setting)
            .and_then(|s| s.get(key))
            .unwrap_or_else(|| panic!("no {setting}.{key}"))
    }

    fn entry(key: &'static str, address: &str, prefix: u32) -> Value<'static> {
        Value::from(vec![HashMap::from([
            (key, Value::from(address.to_string())),
            ("prefix", Value::from(prefix)),
        ])])
    }

    #[test]
    fn networkmanager_sets_the_link_up_once_it_took_it() {
        assert_eq!(Setup::choose(Some(&Ok(()))), Setup::NetworkManager);
        assert!(!Setup::NetworkManager.by_dmail());
    }

    #[test]
    fn dmail_sets_the_link_up_without_networkmanager() {
        assert_eq!(Setup::choose(None), Setup::Dmail);
        assert!(Setup::Dmail.by_dmail());
    }

    #[test]
    fn dmail_sets_the_link_up_when_networkmanager_does_not_take_it() {
        let refused = Err("NetworkManager does not manage cell0".to_string());
        assert_eq!(Setup::choose(Some(&refused)), Setup::Dmail);
    }

    #[test]
    fn networkmanager_starting_takes_over_a_session_dmail_set_up() {
        assert!(Setup::hand_over_when_started(Some(Setup::Dmail)));
    }

    #[test]
    fn networkmanager_restarting_is_handed_its_session_again() {
        assert!(Setup::hand_over_when_started(Some(Setup::NetworkManager)));
    }

    #[test]
    fn networkmanager_starting_without_a_session_changes_nothing() {
        assert!(!Setup::hand_over_when_started(None));
    }

    #[test]
    fn a_device_already_on_the_profile_is_not_activated_again() {
        let ours = "/org/freedesktop/NetworkManager/Settings/7";
        assert!(!needs_activation(Some(ours), ours));
        assert!(needs_activation(
            Some("/org/freedesktop/NetworkManager/Settings/3"),
            ours
        ));
        assert!(needs_activation(None, ours));
    }

    #[test]
    fn a_metered_generic_profile_on_the_link() {
        let p = profile("cell0", &session());
        assert_eq!(get(&p, "connection", "type"), &Value::from("generic"));
        assert_eq!(
            get(&p, "connection", "interface-name"),
            &Value::from("cell0")
        );
        assert_eq!(get(&p, "connection", "uuid"), &Value::from(UUID));
        assert_eq!(get(&p, "connection", "autoconnect"), &Value::from(true));
        // NM_METERED_YES, NM_SETTING_CONNECTION_{MDNS,LLMNR}_NO.
        assert_eq!(get(&p, "connection", "metered"), &Value::from(1i32));
        assert_eq!(get(&p, "connection", "mdns"), &Value::from(0i32));
        assert_eq!(get(&p, "connection", "llmnr"), &Value::from(0i32));
    }

    #[test]
    fn both_families_with_default_routes_and_carrier_dns() {
        let p = profile("cell0", &session());
        assert_eq!(get(&p, "ipv4", "method"), &Value::from("manual"));
        assert_eq!(
            get(&p, "ipv4", "address-data"),
            &entry("address", "192.0.0.2", 27)
        );
        assert_eq!(get(&p, "ipv4", "route-data"), &entry("dest", "0.0.0.0", 0));
        assert_eq!(get(&p, "ipv4", "route-metric"), &Value::from(10000i64));
        // Network byte order, as the "dns" property takes it.
        let dns4 = u32::from_ne_bytes([192, 0, 0, 30]);
        assert_eq!(get(&p, "ipv4", "dns"), &Value::from(vec![dns4]));
        assert_eq!(get(&p, "ipv4", "dns-priority"), &Value::from(200i32));

        assert_eq!(get(&p, "ipv6", "method"), &Value::from("manual"));
        assert_eq!(
            get(&p, "ipv6", "address-data"),
            &entry("address", "2607:fb91::2a", 64)
        );
        assert_eq!(get(&p, "ipv6", "route-data"), &entry("dest", "::", 0));
        assert_eq!(get(&p, "ipv6", "route-metric"), &Value::from(10000i64));
        let dns6 = "fd00:976a::9"
            .parse::<Ipv6Addr>()
            .unwrap()
            .octets()
            .to_vec();
        assert_eq!(get(&p, "ipv6", "dns"), &Value::from(vec![dns6]));
        assert_eq!(get(&p, "ipv6", "dns-priority"), &Value::from(200i32));
        assert_eq!(get(&p, "ipv6", "mtu"), &Value::from(1472u32));
    }

    #[test]
    fn a_family_the_network_refused_is_disabled() {
        let only6 = data::Session {
            v4: None,
            ..session()
        };
        let p = profile("cell0", &only6);
        assert_eq!(get(&p, "ipv4", "method"), &Value::from("disabled"));
        assert!(!p["ipv4"].contains_key("address-data"));
        assert!(!p["ipv4"].contains_key("dns"));
        assert_eq!(get(&p, "ipv6", "method"), &Value::from("manual"));

        let only4 = data::Session {
            v6: None,
            ..session()
        };
        let p = profile("cell0", &only4);
        assert_eq!(get(&p, "ipv6", "method"), &Value::from("disabled"));
        assert!(!p["ipv6"].contains_key("mtu"));
        assert_eq!(get(&p, "ipv4", "method"), &Value::from("manual"));
    }
}
