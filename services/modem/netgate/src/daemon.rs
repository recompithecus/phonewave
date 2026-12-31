use crate::bus::Source;
use crate::{bus::Service, clock, filter::Filter, links, names::*};
use anyhow::{Result, bail};
use async_signal::{Signal, Signals};
use futures_lite::{StreamExt, future};
use std::{
    env, fs,
    os::fd::{AsRawFd, BorrowedFd},
    path::PathBuf,
    time::{Duration, Instant},
};
use zbus::{Connection, MatchRule, MessageStream, fdo::DBusProxy, message::Type};

async fn changes(conn: &Connection, path: &'static str) -> Result<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .path_namespace(path)?
        .build();
    Ok(MessageStream::for_match_rule(rule, conn, Some(128)).await?)
}
async fn changed(stream: &mut MessageStream) -> Result<Event> {
    while let Some(msg) = stream.next().await {
        let msg = msg?;
        let h = msg.header();
        match h.member().map(|s| s.as_str()) {
            Some("DeviceAdded" | "DeviceRemoved") => return Ok(Event::Links),
            Some("PropertiesChanged") => {
                let Ok((iface, values, invalid)) = msg.body().deserialize::<(
                    String,
                    std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
                    Vec<String>,
                )>() else {
                    continue;
                };
                if matches!(
                    iface.as_str(),
                    "org.dmail.Data1"
                        | "org.freedesktop.NetworkManager.Device"
                        | "org.divergence.Usage1"
                ) && values.keys().chain(invalid.iter()).any(|k| {
                    matches!(
                        k.as_str(),
                        "Interface"
                            | "IpInterface"
                            | "Metered"
                            | "State"
                            | "CycleStart"
                            | "CycleEnd"
                    )
                }) {
                    return Ok(Event::Links);
                }
            }
            _ => (),
        }
    }
    bail!("bus disconnected")
}
enum Event {
    Links,
    Tick,
    Limit,
    Stop,
    Gone(String),
}
async fn wait(until: Option<Instant>) -> Result<Event> {
    if let Some(t) = until {
        async_io::Timer::at(t).await;
        Ok(Event::Tick)
    } else {
        future::pending().await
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
    // SAFETY: ring owns the descriptor until after duplication.
    let fd = unsafe { BorrowedFd::borrow_raw(ring.as_raw_fd()) }.try_clone_to_owned()?;
    let drops = async_io::Async::new(fd)?;
    let mut stop = Signals::new([Signal::Term, Signal::Int])?;
    let dbus = DBusProxy::new(&conn).await?;
    let mut owners = dbus.receive_name_owner_changed().await?;
    let mut nm = changes(&network, "/org/freedesktop/NetworkManager").await?;
    let mut dmail = changes(&network, "/org/dmail").await?;
    let mut usage = changes(&network, "/org/divergence").await?;
    let indices = links::read(&network).await;
    filter.set_links(&indices)?;
    let hint = links::cycle(&network).await;
    let now = clock::now();
    conn.object_server()
        .at(
            PATH,
            Service {
                published: Default::default(),
                filter,
                reporter: None,
                policy,
                file,
                hint,
                cycle: now.cycle(hint),
                last: now.uptime,
                saved: Instant::now(),
                dirty: false,
                online: !indices.is_empty(),
            },
        )
        .await?;
    let interface = conn.object_server().interface::<_, Service>(PATH).await?;
    let emitter = interface.signal_emitter();
    // Clean the saved list before the first client can read it, even offline.
    interface
        .get_mut()
        .await
        .refresh(emitter, Source::Event, false)
        .await?;
    conn.request_name(BUS_NAME).await?;
    let mut next = Instant::now();
    loop {
        let until = interface.get().await.online.then_some(next);
        let owner = async {
            while let Some(signal) = owners.next().await {
                let args = signal.args()?;
                let name = args.name().as_str();
                if matches!(name, links::NM | links::DMAIL | links::USAGE) {
                    return Ok(Event::Links);
                }
                if args.new_owner().is_none()
                    && interface.get().await.reporter.as_deref() == Some(name)
                {
                    return Ok(Event::Gone(name.into()));
                }
            }
            bail!("bus disconnected")
        };
        let shutdown = async {
            stop.next().await;
            Ok(Event::Stop)
        };
        let limit = async {
            drops.readable().await?;
            while ring.next().is_some() {}
            Ok(Event::Limit)
        };
        let event = future::or(
            future::or(shutdown, owner),
            future::or(
                future::or(wait(until), limit),
                future::or(
                    changed(&mut nm),
                    future::or(changed(&mut dmail), changed(&mut usage)),
                ),
            ),
        )
        .await?;
        match event {
            Event::Gone(name) => interface.get_mut().await.disconnect(&name, emitter).await?,
            Event::Links => {
                let indices = links::read(&network).await;
                let hint = links::cycle(&network).await;
                let mut s = interface.get_mut().await;
                let ended = s.online && indices.is_empty();
                s.filter.set_links(&indices)?;
                s.hint = hint;
                s.online = !indices.is_empty();
                s.refresh(emitter, Source::Event, ended).await?;
            }
            Event::Stop => {
                let mut s = interface.get_mut().await;
                s.filter.release();
                s.refresh(emitter, Source::Event, true).await?;
                return Ok(());
            }
            Event::Limit => {
                interface
                    .get_mut()
                    .await
                    .refresh(emitter, Source::Event, false)
                    .await?
            }
            Event::Tick => {
                let mut s = interface.get_mut().await;
                s.refresh(emitter, Source::Tick, false).await?;
                let secs = (s.cycle.1 - clock::wall_clock()).clamp(1, 10);
                next = Instant::now() + Duration::from_secs(secs as u64);
            }
        }
    }
}
