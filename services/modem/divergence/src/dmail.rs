//! Follows dmail on the system bus: the link its data session uses
//! (`Data1.Interface` while `Data1.State` is connected) and the SIM. It
//! never polls: it reads dmail's properties when dmail joins the bus and
//! when one it uses changes.

use std::collections::HashMap;

use async_channel::Sender;
use futures_lite::{StreamExt, future};
use zbus::Connection;
use zbus::fdo::{DBusProxy, PropertiesProxy};
use zbus::names::InterfaceName;
use zbus::proxy::CacheProperties;
use zbus::zvariant::OwnedValue;

use crate::guard::Data;

const DMAIL: &str = "org.dmail";
const DMAIL_PATH: &str = "/org/dmail";
const DATA: &str = "org.dmail.Data1";
const MODEM: &str = "org.dmail.Modem1";
/// The properties a change of which can change the link or the SIM.
const WATCHED: &[(&str, &str)] = &[
    (DATA, "State"),
    (DATA, "Interface"),
    (DATA, "Enabled"),
    (MODEM, "State"),
    (MODEM, "SimSlot"),
    (MODEM, "Number"),
    (MODEM, "SimId"),
];

type Properties = HashMap<String, OwnedValue>;

/// What dmail says now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Link {
    /// The link carrying mobile data; empty while no session is up.
    pub interface: String,
    /// The SIM's key; empty while not known.
    pub sim: String,
    /// The data switch and the session; None while dmail is not on the bus.
    pub data: Option<Data>,
}

impl Link {
    /// From dmail's `Data1` and `Modem1` properties.
    pub fn from_properties(data: &Properties, modem: &Properties) -> Self {
        let interface = if text(data, "State") == "connected" {
            text(data, "Interface")
        } else {
            String::new()
        };
        Self {
            data: Some(Data {
                enabled: flag(data, "Enabled"),
                up: !interface.is_empty(),
            }),
            interface,
            sim: sim_key(
                &text(modem, "SimId"),
                &text(modem, "Number"),
                &text(modem, "State"),
                byte(modem, "SimSlot"),
            ),
        }
    }
}

/// The key a SIM's count is kept under. dmail has no SIM identity yet: the
/// design asks for `Modem1.SimId` (a hash of the ICCID), taken when it is
/// there. Until then the SIM's own number, and without one the slot once
/// the modem has read the SIM.
pub fn sim_key(sim_id: &str, number: &str, state: &str, slot: u8) -> String {
    if !sim_id.is_empty() {
        sim_id.to_owned()
    } else if !number.is_empty() {
        format!("msisdn:{number}")
    } else if matches!(state, "registered" | "searching") {
        format!("slot:{slot}")
    } else {
        String::new()
    }
}

fn text(p: &Properties, key: &str) -> String {
    p.get(key)
        .and_then(|v| v.downcast_ref::<&str>().ok())
        .unwrap_or_default()
        .to_owned()
}

fn flag(p: &Properties, key: &str) -> bool {
    p.get(key)
        .and_then(|v| v.downcast_ref::<bool>().ok())
        .unwrap_or(false)
}

fn byte(p: &Properties, key: &str) -> u8 {
    p.get(key)
        .and_then(|v| v.downcast_ref::<u8>().ok())
        .unwrap_or(0)
}

/// Sends what dmail says each time it changes, the first time at once.
/// Returns when `out` closes or the bus goes.
pub async fn follow(conn: &Connection, out: Sender<Link>) -> zbus::Result<()> {
    let dbus = DBusProxy::new(conn).await?;
    let mut owners = dbus
        .receive_name_owner_changed_with_args(&[(0, DMAIL)])
        .await?;
    let props = PropertiesProxy::builder(conn)
        .destination(DMAIL)?
        .path(DMAIL_PATH)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let mut changes = props.receive_properties_changed().await?;
    let mut last = None;
    loop {
        let link = read(&dbus, &props).await;
        if last.as_ref() != Some(&link) {
            if out.send(link.clone()).await.is_err() {
                return Ok(());
            }
            last = Some(link);
        }
        loop {
            let owner = async { owners.next().await.map(|_| true) };
            let change = async {
                let signal = changes.next().await?;
                let args = signal.args().ok();
                Some(args.is_none_or(|a| {
                    let iface = a.interface_name().as_str();
                    let touched =
                        |name: &str| WATCHED.iter().any(|(i, n)| *i == iface && *n == name);
                    a.changed_properties().keys().any(|k| touched(k))
                        || a.invalidated_properties().iter().any(|k| touched(k))
                }))
            };
            match future::or(owner, change).await {
                None => return Ok(()),
                Some(true) => break,
                Some(false) => {}
            }
        }
    }
}

/// Turns mobile data on or off through dmail, as the tile does.
pub async fn set_enabled(conn: &Connection, enabled: bool) -> zbus::Result<()> {
    conn.call_method(
        Some(DMAIL),
        DMAIL_PATH,
        Some(DATA),
        "SetEnabled",
        &(enabled,),
    )
    .await
    .map(drop)
}

/// dmail's properties now; nothing while dmail is not on the bus. Asked
/// only while it is: a call would start dmail by bus activation, also when
/// someone stopped it.
async fn read(dbus: &DBusProxy<'_>, props: &PropertiesProxy<'_>) -> Link {
    let dmail = zbus::names::WellKnownName::from_static_str_unchecked(DMAIL).into();
    if !dbus.name_has_owner(dmail).await.unwrap_or(false) {
        return Link::default();
    }
    let get = |name: &'static str| props.get_all(InterfaceName::from_static_str_unchecked(name));
    match (get(DATA).await, get(MODEM).await) {
        (Ok(data), Ok(modem)) => Link::from_properties(&data, &modem),
        _ => Link::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

    fn props(pairs: &[(&str, Value<'static>)]) -> Properties {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OwnedValue::try_from(v.clone()).unwrap()))
            .collect()
    }

    #[test]
    fn the_link_is_dmails_interface_while_connected() {
        let modem = props(&[
            ("Number", Value::from("15550100")),
            ("SimSlot", Value::from(1u8)),
        ]);
        let up = props(&[
            ("State", Value::from("connected")),
            ("Interface", Value::from("cell0")),
            ("Enabled", Value::from(true)),
        ]);
        let link = Link::from_properties(&up, &modem);
        assert_eq!(link.interface, "cell0");
        assert_eq!(
            link.data,
            Some(Data {
                enabled: true,
                up: true
            })
        );
        assert_eq!(link.sim, "msisdn:15550100");
        for state in ["off", "connecting", "failed"] {
            let down = props(&[
                ("State", Value::from(state)),
                ("Interface", Value::from("cell0")),
            ]);
            assert_eq!(
                Link::from_properties(&down, &modem).interface,
                "",
                "{state}"
            );
        }
    }

    #[test]
    fn the_sim_key_prefers_an_identity_then_the_number_then_the_slot() {
        assert_eq!(sim_key("3f9a", "15550100", "registered", 1), "3f9a");
        assert_eq!(sim_key("", "15550100", "registered", 1), "msisdn:15550100");
        assert_eq!(sim_key("", "", "registered", 2), "slot:2");
        assert_eq!(sim_key("", "", "searching", 1), "slot:1");
        for state in ["off", "starting", "no-sim", "locked", "failed"] {
            assert_eq!(sim_key("", "", state, 1), "", "{state}");
        }
    }

    #[test]
    fn a_property_of_another_type_reads_as_none() {
        let modem = props(&[
            ("Number", Value::from(7u32)),
            ("SimSlot", Value::from("one")),
        ]);
        let link = Link::from_properties(&Properties::new(), &modem);
        assert_eq!((link.interface.as_str(), link.sim.as_str()), ("", ""));
        assert_eq!(
            link.data,
            Some(Data {
                enabled: false,
                up: false
            })
        );
        assert_eq!(Link::default().data, None);
    }
}
