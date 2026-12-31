//! API keys for remote entries, behind one trait. The engine list holds only
//! a reference (`secret-service:<service>/<account>`); a `KeyResolver`
//! turns it into the key when a request goes out. Which secret store a
//! phone runs is not speechd's choice: `SecretService` speaks the standard
//! `org.freedesktop.secrets` API to whatever provider owns that name.

use std::collections::HashMap;

use serde::Serialize;
use zbus::blocking::Connection;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value};

use crate::config::SecretRef;

pub trait KeyResolver: Send + Sync {
    /// The key, or why it cannot be had (no provider, locked, no item).
    fn resolve(&self, key: &SecretRef) -> Result<String, String>;
}

/// The Secret Service on the session bus (`org.freedesktop.secrets`).
/// Never prompts: a locked collection is an error the user fixes by
/// unlocking it.
pub struct SecretService;

const SECRETS: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE_IFACE: &str = "org.freedesktop.Secret.Service";

/// `(session, parameters, value, content_type)`, the Secret struct.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

fn call<B: Serialize + DynamicType>(
    conn: &Connection,
    method: &str,
    body: &B,
) -> Result<zbus::Message, String> {
    conn.call_method(
        Some(SECRETS),
        SERVICE_PATH,
        Some(SERVICE_IFACE),
        method,
        body,
    )
    .map_err(|e| describe(&e))
}

fn describe(error: &zbus::Error) -> String {
    let text = error.to_string();
    if text.contains("ServiceUnknown") || text.contains("NameHasNoOwner") {
        "no Secret Service provider (org.freedesktop.secrets) on the session bus".into()
    } else {
        format!("Secret Service: {text}")
    }
}

impl SecretService {
    fn lookup(conn: &Connection, service: &str, account: &str) -> Result<String, String> {
        let (_, session): (OwnedValue, OwnedObjectPath) =
            call(conn, "OpenSession", &("plain", Value::from("")))?
                .body()
                .deserialize()
                .map_err(|e| e.to_string())?;
        let result = Self::read(conn, &session, service, account);
        let _ = conn.call_method(
            Some(SECRETS),
            session.as_str(),
            Some("org.freedesktop.Secret.Session"),
            "Close",
            &(),
        );
        result
    }

    fn read(
        conn: &Connection,
        session: &OwnedObjectPath,
        service: &str,
        account: &str,
    ) -> Result<String, String> {
        let attrs: HashMap<&str, &str> = [("service", service), ("account", account)].into();
        let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
            call(conn, "SearchItems", &(attrs,))?
                .body()
                .deserialize()
                .map_err(|e| e.to_string())?;
        let Some(item) = unlocked.first() else {
            return Err(if locked.is_empty() {
                format!("no keyring item {service}/{account}")
            } else {
                format!("the keyring item {service}/{account} is locked")
            });
        };
        let secrets: HashMap<OwnedObjectPath, Secret> =
            call(conn, "GetSecrets", &(vec![item.clone()], session))?
                .body()
                .deserialize()
                .map_err(|e| e.to_string())?;
        let (_, _, value, _) = secrets
            .into_values()
            .next()
            .ok_or("the item has no secret")?;
        let key = String::from_utf8(value).map_err(|_| "the key is not UTF-8".to_owned())?;
        Ok(key.trim().to_owned())
    }
}

impl KeyResolver for SecretService {
    fn resolve(&self, key: &SecretRef) -> Result<String, String> {
        let SecretRef::SecretService { service, account } = key;
        let conn = Connection::session().map_err(|e| format!("session bus: {e}"))?;
        Self::lookup(&conn, service, account)
    }
}

/// Fixed keys, for tests and for callers that already hold the key.
#[derive(Default)]
pub struct StaticKeys(pub HashMap<SecretRef, String>);

impl KeyResolver for StaticKeys {
    fn resolve(&self, key: &SecretRef) -> Result<String, String> {
        self.0
            .get(key)
            .cloned()
            .ok_or_else(|| format!("no key for {key:?}"))
    }
}
