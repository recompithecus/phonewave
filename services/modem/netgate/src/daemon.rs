use crate::{bus::Service, filter::Filter, links, names::*};
use anyhow::{Result, bail};
use futures_lite::{StreamExt, future};
use std::{
    env, fs,
    os::fd::{AsRawFd, BorrowedFd},
    path::PathBuf,
};
use zbus::{Connection, MatchRule, MessageStream, fdo::DBusProxy, message::Type};

async fn watch_links(api: &Connection, conn: &Connection, path: &'static str) -> Result<()> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .path_namespace(path)?
        .build();
    let mut signals = MessageStream::for_match_rule(rule, conn, Some(128)).await?;
    let interface = api.object_server().interface::<_, Service>(PATH).await?;
    loop {
        let indices = links::read(conn).await;
        interface.get_mut().await.filter.set_links(&indices)?;
        loop {
            let Some(msg) = signals.next().await else {
                bail!("system bus disconnected")
            };
            let msg = msg?;
            let header = msg.header();
            match header.member().map(|s| s.as_str()) {
                Some("DeviceAdded" | "DeviceRemoved") => break,
                Some("PropertiesChanged") => {
                    use std::collections::HashMap;
                    let (iface, values, invalid): (
                        String,
                        HashMap<String, zbus::zvariant::OwnedValue>,
                        Vec<String>,
                    ) = msg.body().deserialize()?;
                    if matches!(
                        iface.as_str(),
                        "org.dmail.Data1" | "org.freedesktop.NetworkManager.Device"
                    ) && values.keys().chain(invalid.iter()).any(|k| {
                        matches!(
                            k.as_str(),
                            "Interface" | "IpInterface" | "Metered" | "State"
                        )
                    }) {
                        break;
                    }
                }
                _ => (),
            }
        }
    }
}

pub async fn run(conn: Connection, network: Connection) -> Result<()> {
    let file = env::var_os("STATE_DIRECTORY")
        .map(PathBuf::from)
        .unwrap_or_else(|| STATE_DIR.into())
        .join("policy.json");
    let policy = match fs::read(&file) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(e) => return Err(e.into()),
    };
    let (mut filter, mut ring) = Filter::load()?;
    // SAFETY: ring owns this fd through the duplication.
    let fd = unsafe { BorrowedFd::borrow_raw(ring.as_raw_fd()) }.try_clone_to_owned()?;
    let drops = async_io::Async::new(fd)?;
    let dbus = DBusProxy::new(&conn).await?;
    let mut owners = dbus.receive_name_owner_changed().await?;
    filter.set_links(&links::read(&network).await)?;
    conn.object_server()
        .at(
            PATH,
            Service {
                filter,
                reporter: None,
                policy,
                file,
            },
        )
        .await?;
    let interface = conn.object_server().interface::<_, Service>(PATH).await?;
    conn.request_name(BUS_NAME).await?;
    let sessions = async {
        while let Some(signal) = owners.next().await {
            let args = signal.args()?;
            let name = args.name().as_str();
            if matches!(name, links::NM | links::DMAIL) {
                let indices = links::read(&network).await;
                interface.get_mut().await.filter.set_links(&indices)?;
            } else if args.new_owner().is_none() {
                interface.get_mut().await.disconnect(name);
            }
        }
        bail!("system bus disconnected")
    };
    let notifications = async {
        loop {
            drops.readable().await?;
            while let Some(item) = ring.next() {
                let id = u64::from_ne_bytes((*item).try_into()?);
                interface
                    .get_mut()
                    .await
                    .dropped(id, interface.signal_emitter())
                    .await?;
            }
        }
    };
    future::race(
        future::race(sessions, notifications),
        future::race(
            watch_links(&conn, &network, "/org/dmail"),
            watch_links(&conn, &network, "/org/freedesktop/NetworkManager"),
        ),
    )
    .await
}
