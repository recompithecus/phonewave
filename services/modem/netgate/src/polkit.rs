//! Who may change a setting: root, and whoever polkit allows
//! `CONFIGURE_ACTION`, by default the user of the active local session.

use std::collections::HashMap;

use zbus::Connection;
use zbus::fdo::DBusProxy;
use zbus::names::{BusName, UniqueName};
use zbus::zvariant::Value;

use crate::names::CONFIGURE_ACTION;

const POLKIT: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY: &str = "org.freedesktop.PolicyKit1.Authority";

/// Whether the client `sender` may change a setting. It is never asked for
/// a password: a method call has no one to answer.
pub async fn may_configure(conn: &Connection, sender: &UniqueName<'_>) -> zbus::Result<bool> {
    let uid = DBusProxy::new(conn)
        .await?
        .get_connection_unix_user(BusName::Unique(sender.to_owned()))
        .await?;
    if uid == 0 {
        return Ok(true);
    }
    let subject = (
        "system-bus-name",
        HashMap::from([("name", Value::from(sender.as_str()))]),
    );
    let details: HashMap<&str, &str> = HashMap::new();
    let reply = conn
        .call_method(
            Some(POLKIT),
            AUTHORITY_PATH,
            Some(AUTHORITY),
            "CheckAuthorization",
            &(subject, CONFIGURE_ACTION, details, 0u32, ""),
        )
        .await?;
    let (authorized, _challenge, _details): (bool, bool, HashMap<String, String>) =
        reply.body().deserialize()?;
    Ok(authorized)
}
