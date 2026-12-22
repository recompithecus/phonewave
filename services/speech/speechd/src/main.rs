//! `speechd`: the session D-Bus dictation service (`org.denialwm.Speech1`).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_signal::{Signal, Signals};
use futures_lite::{FutureExt, StreamExt};
use zbus::connection::Builder;
use zbus::fdo::DBusProxy;

use speechd::config;
use speechd::dbus_api::{self, OBJECT_PATH, SERVICE_NAME, SharedRef, Speech, lock};
use speechd::keys::SecretService;
use speechd::pool::{Paths, Pool};
use speechd::session::Control;

fn main() {
    if let Err(error) = async_io::block_on(run()) {
        eprintln!("speechd: {error}");
        std::process::exit(1);
    }
}

/// Seconds idle before speechd exits and frees its models; D-Bus activation
/// starts it again. `SPEECHD_IDLE_EXIT_SECS=0` keeps it running.
fn idle_exit() -> Option<Duration> {
    let secs = std::env::var("SPEECHD_IDLE_EXIT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(600);
    (secs > 0).then(|| Duration::from_secs(secs))
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut signals = Signals::new([Signal::Term, Signal::Int])?;
    let shared = SharedRef::default();
    let (tx, rx) = async_channel::bounded(256);
    let speech = Speech {
        shared: Arc::clone(&shared),
        pool: Arc::new(Mutex::new(Pool::new(
            Paths::from_env(),
            Arc::new(SecretService),
        ))),
        engines: config::Source::from_env(),
        events: tx,
        downloads: Default::default(),
    };
    let connection = Builder::session()?
        .name(SERVICE_NAME)?
        .serve_at(OBJECT_PATH, speech)?
        .build()
        .await?;

    let forward = async {
        if let Err(e) = dbus_api::forward(connection.clone(), rx).await {
            eprintln!("speechd: signals: {e}");
        }
    };
    let owners = cancel_when_owner_leaves(&connection, &shared);
    let idle = exit_when_idle(&shared);
    let stop = async {
        let _ = signals.next().await;
    };
    forward.or(owners).or(idle).or(stop).await;
    // A session still running gets Cancel, so the mic closes on the way out.
    if let Some(tx) = lock(&shared).control.take() {
        let _ = tx.send(Control::Cancel);
    }
    Ok(())
}

/// A keyboard that crashes mid-dictation must not leave the mic open.
async fn cancel_when_owner_leaves(connection: &zbus::Connection, shared: &SharedRef) {
    let Ok(proxy) = DBusProxy::new(connection).await else {
        return;
    };
    let Ok(mut changes) = proxy.receive_name_owner_changed().await else {
        return;
    };
    while let Some(change) = changes.next().await {
        let Ok(args) = change.args() else { continue };
        if args.new_owner().is_some() {
            continue;
        }
        let s = lock(shared);
        if s.owner.as_deref() == Some(args.name().as_str())
            && let Some(tx) = &s.control
        {
            eprintln!("speechd: {} left the bus; cancelling", args.name());
            let _ = tx.send(Control::Cancel);
        }
    }
}

async fn exit_when_idle(shared: &SharedRef) {
    let Some(limit) = idle_exit() else {
        return futures_lite::future::pending().await;
    };
    loop {
        async_io::Timer::after(Duration::from_secs(15)).await;
        let s = lock(shared);
        if s.session == 0 && s.idle_since.elapsed() >= limit {
            return;
        }
    }
}
