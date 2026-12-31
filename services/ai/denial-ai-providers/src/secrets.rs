//! Blocking adapter for worker threads. Callers keep keys only for the request.
use crate::{Access, SecretRef};
use futures_lite::{StreamExt, future};
use std::{collections::HashMap, time::Duration};
use zbus::{
    Connection, Proxy,
    zvariant::{OwnedObjectPath as Path, OwnedValue, Value},
};

const NAME: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const AVAILABLE: &str = "org.freedesktop.Secret.Service";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    Unavailable,
    Missing,
    KeyringLocked,
    Declined,
    InvalidKey,
}
impl From<zbus::Error> for Error {
    fn from(_: zbus::Error) -> Self {
        Self::Unavailable
    }
}
impl Error {
    pub fn access(self) -> Access {
        match self {
            Self::Declined => Access::Declined,
            Self::KeyringLocked | Self::Unavailable => Access::Locked,
            _ => Access::Missing,
        }
    }
}

pub struct SecretService;
impl SecretService {
    /// Resolve exactly one item in the default collection. None never starts Unlock.
    pub fn resolve(&self, key: &SecretRef, window: Option<&str>) -> Result<String, Error> {
        async_io::block_on(async {
            let conn = Connection::session().await?;
            let service = Proxy::new(&conn, NAME, ROOT, AVAILABLE).await?;
            let collection: Path = service.call("ReadAlias", &("default",)).await?;
            if collection.as_str() == "/" {
                return Err(Error::Missing);
            }
            let collection = Proxy::new(
                &conn,
                NAME,
                collection.as_str(),
                "org.freedesktop.Secret.Collection",
            )
            .await?;
            let attrs = HashMap::from([
                ("service", key.service.as_str()),
                ("account", key.account.as_str()),
            ]);
            let items: Vec<Path> = collection.call("SearchItems", &(attrs,)).await?;
            let [item] = items.as_slice() else {
                return Err(Error::Missing);
            };
            let proxy =
                Proxy::new(&conn, NAME, item.as_str(), "org.freedesktop.Secret.Item").await?;
            if proxy.get_property::<bool>("Locked").await? {
                unlock(&conn, &service, item, window.ok_or(Error::KeyringLocked)?).await?;
            }
            read(&conn, &service, &proxy).await
        })
    }
}
async fn unlock(
    conn: &Connection,
    service: &Proxy<'_>,
    item: &Path,
    window: &str,
) -> Result<(), Error> {
    let (unlocked, path): (Vec<Path>, Path) = service.call("Unlock", &(vec![item],)).await?;
    if unlocked.contains(item) {
        return Ok(());
    }
    if path.as_str() == "/" {
        return Err(Error::KeyringLocked);
    }
    let prompt = Proxy::new(conn, NAME, path.as_str(), PROMPT).await?;
    // Subscribe before Prompt: immediate dismissal is legal.
    let mut signals = prompt.receive_signal("Completed").await?;
    prompt.call::<_, _, ()>("Prompt", &(window,)).await?;
    let message = future::race(signals.next(), async {
        async_io::Timer::after(Duration::from_secs(120)).await;
        None
    })
    .await;
    let Some(message) = message else {
        let _ = prompt.call::<_, _, ()>("Dismiss", &()).await;
        return Err(Error::KeyringLocked);
    };
    let (dismissed, _): (bool, OwnedValue) = message.body().deserialize()?;
    if dismissed {
        return Err(Error::Declined);
    }
    Ok(())
}
async fn read(conn: &Connection, service: &Proxy<'_>, item: &Proxy<'_>) -> Result<String, Error> {
    use crate::session::{ALGORITHM, Sealed, Session};
    let mut channel = Session::new().map_err(|_| Error::Unavailable)?;
    let (output, session): (OwnedValue, Path) = service
        .call(
            "OpenSession",
            &(ALGORITHM, Value::from(channel.public().to_vec())),
        )
        .await?;
    // Always close, including malformed peer replies and failed reads.
    let result = async {
        let public = Vec::<u8>::try_from(output).map_err(|_| Error::Unavailable)?;
        channel.open(&public).map_err(|_| Error::Unavailable)?;
        let (path, iv, value, _): (Path, Vec<u8>, Vec<u8>, String) = item
            .call("GetSecret", &(&session,))
            .await
            .map_err(|_| Error::KeyringLocked)?;
        if path != session {
            return Err(Error::InvalidKey);
        }
        let plain = channel
            .unseal(&Sealed { iv, value })
            .map_err(|_| Error::InvalidKey)?;
        let text = std::str::from_utf8(&plain).map_err(|_| Error::InvalidKey)?;
        if text.trim().is_empty() {
            return Err(Error::InvalidKey);
        }
        Ok(text.to_owned())
    }
    .await;
    let _ = conn
        .call_method(
            Some(NAME),
            session.as_str(),
            Some("org.freedesktop.Secret.Session"),
            "Close",
            &(),
        )
        .await;
    result
}
