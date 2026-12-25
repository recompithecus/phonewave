//! The daemon's loop. While dmail's data session is up it reads the link
//! every 10 seconds, and more often near the limit (`enforce.rs`); while it
//! is down nothing wakes it but dmail, a change of setting and the end of
//! the cycle. After each change it asks the guard. The book is saved every
//! 5 minutes while it changes, when the session ends, before a cut-off,
//! after a change of setting and on stop.

use std::path::Path;
use std::time::{Duration, Instant};

use async_channel::Receiver;
use async_io::Timer;
use async_signal::{Signal, Signals};
use futures_lite::{StreamExt, future};
use zbus::Connection;

use crate::bus::{self, Handle, lock};
use crate::calendar::SystemZone;
use crate::dmail::{self, Link};
use crate::enforce::{self, PendingCut};
use crate::guard::State;
use crate::names::DAEMON;
use crate::sysfs;

const SAVE_EVERY: Duration = Duration::from_secs(300);

enum Event {
    Dmail(Link),
    DmailGone,
    Tick,
    /// A setting changed, or a cut-off is late, or the cycle ended.
    Check,
    Stop,
}

/// Runs until SIGTERM or SIGINT, or until the bus goes. `wake` comes from
/// the bus when a setting changes.
pub async fn run(
    conn: Connection,
    shared: Handle,
    net: &Path,
    wake: Receiver<()>,
) -> Result<(), String> {
    let mut signals =
        Signals::new([Signal::Term, Signal::Int]).map_err(|e| format!("signals: {e}"))?;
    let (tx, links) = async_channel::bounded(8);
    let follower = {
        let conn = conn.clone();
        async move {
            if let Err(e) = dmail::follow(&conn, tx).await {
                eprintln!("{DAEMON}: following dmail: {e}");
            }
            // The channel closed with `tx`: the loop ends.
            future::pending::<Result<(), String>>().await
        }
    };
    let main = async {
        let mut saved = Instant::now();
        let mut pending: Option<PendingCut> = None;
        // The state is known once dmail has named the SIM.
        let mut state: Option<State> = None;
        loop {
            let live = !lock(&shared).link.interface.is_empty();
            let wait = enforce::tick(&shared);
            let event = future::or(
                future::or(
                    async { links.recv().await.map_or(Event::DmailGone, Event::Dmail) },
                    async {
                        signals.next().await;
                        Event::Stop
                    },
                ),
                future::or(
                    future::or(tick(live, wait), cycle_end(&shared)),
                    future::or(
                        async {
                            let _ = wake.recv().await;
                            Event::Check
                        },
                        cut_late(pending),
                    ),
                ),
            )
            .await;
            match event {
                Event::Dmail(link) => follow(&shared, net, link),
                Event::Tick => count(&shared, net),
                Event::Check => {}
                Event::DmailGone | Event::Stop => {
                    count(&shared, net);
                    break;
                }
            }
            enforce::check(&conn, &shared, &mut pending).await;
            let (sim, now) = {
                let s = lock(&shared);
                (s.link.sim.clone(), s.state())
            };
            match state {
                _ if sim.is_empty() => {}
                None => eprintln!("{DAEMON}: state {}", now.as_str()),
                Some(old) if old != now => {
                    eprintln!("{DAEMON}: state {} -> {}", old.as_str(), now.as_str())
                }
                Some(_) => {}
            }
            if !sim.is_empty() {
                state = Some(now);
            }
            if let Err(e) = bus::publish(&conn, &shared).await {
                eprintln!("{DAEMON}: publishing: {e}");
            }
            let mut s = lock(&shared);
            let session_ended = s.link.interface.is_empty();
            if s.dirty && (session_ended || saved.elapsed() >= SAVE_EVERY) {
                save(&mut s);
                saved = Instant::now();
            }
        }
        save(&mut lock(&shared));
        Ok(())
    };
    future::or(main, follower).await
}

async fn tick(live: bool, wait: Duration) -> Event {
    if live {
        Timer::after(wait).await;
    } else {
        future::pending::<()>().await;
    }
    Event::Tick
}

/// Wakes when a cut-off asked of dmail is late.
async fn cut_late(pending: Option<PendingCut>) -> Event {
    match pending {
        Some(cut) => {
            Timer::at(cut.until).await;
        }
        None => future::pending::<()>().await,
    }
    Event::Check
}
/// Wakes at the start of the next cycle, to announce it. The timer runs on
/// the monotonic clock: after a suspend it comes late, but the properties
/// are read live and right at once.
async fn cycle_end(shared: &Handle) -> Event {
    let wait = {
        let s = lock(shared);
        let end = s.usage().cycle.end;
        let end = crate::calendar::Zone::start_of(&SystemZone, end);
        (end - sysfs::wall_clock()).max(1) as u64
    };
    Timer::after(Duration::from_secs(wait)).await;
    Event::Check
}

/// dmail changed: what the old link carried goes to the old SIM, then the
/// new link's first reading.
fn follow(shared: &Handle, net: &Path, link: Link) {
    count(shared, net);
    {
        let mut s = lock(shared);
        if s.link.interface != link.interface {
            let what = if link.interface.is_empty() {
                "none"
            } else {
                &link.interface
            };
            eprintln!("{DAEMON}: counting {what}");
        }
        s.link = link;
    }
    count(shared, net);
}

/// Reads the link and books its growth to the SIM.
fn count(shared: &Handle, net: &Path) {
    let mut s = lock(shared);
    let now = sysfs::now();
    let link = s.link.clone();
    let before = s.book.pending();
    let reading = sysfs::read_link(net, &link.interface, &now);
    let Some(reading) = reading else {
        s.book.settle(&now, &link.sim, &SystemZone);
        s.dirty |= s.book.pending() != before;
        return;
    };
    let new_link = s.book.base().is_none_or(|b| {
        (&b.boot, b.ifindex, &b.name) != (&reading.boot, reading.ifindex, &reading.name)
    });
    let since = s
        .book
        .base()
        .map_or(0, |b| now.uptime.saturating_sub(b.uptime));
    let counted = s.book.record(reading, &now, &link.sim, &SystemZone);
    if !new_link {
        s.peak = s.peak.max(counted / since.max(1));
    }
    s.dirty |= counted > 0 || new_link || s.book.pending() != before;
}

fn save(s: &mut bus::Shared) {
    if let Err(e) = s.save() {
        eprintln!("{DAEMON}: saving: {e}");
    }
}
