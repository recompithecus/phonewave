//! The daemon's loop. While dmail's data session is up it reads the link
//! every 10 seconds; while it is down nothing wakes it but dmail and the
//! end of the cycle. The book is saved every 5 minutes while it changes,
//! when the session ends, after a change of setting and on stop.

use std::path::Path;
use std::time::{Duration, Instant};

use async_io::Timer;
use async_signal::{Signal, Signals};
use futures_lite::{StreamExt, future};
use zbus::Connection;

use crate::bus::{self, Handle, lock};
use crate::calendar::SystemZone;
use crate::dmail::{self, Link};
use crate::names::DAEMON;
use crate::sysfs;

const TICK: Duration = Duration::from_secs(10);
const SAVE_EVERY: Duration = Duration::from_secs(300);

enum Event {
    Dmail(Link),
    DmailGone,
    Tick,
    CycleEnd,
    Stop,
}

/// Runs until SIGTERM or SIGINT, or until the bus goes.
pub async fn run(conn: Connection, shared: Handle, net: &Path) -> Result<(), String> {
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
        loop {
            let live = !lock(&shared).link.interface.is_empty();
            let event = future::or(
                future::or(
                    async { links.recv().await.map_or(Event::DmailGone, Event::Dmail) },
                    async {
                        signals.next().await;
                        Event::Stop
                    },
                ),
                future::or(tick(live), cycle_end(&shared)),
            )
            .await;
            match event {
                Event::Dmail(link) => follow(&shared, net, link),
                Event::Tick => count(&shared, net),
                Event::CycleEnd => {}
                Event::DmailGone | Event::Stop => {
                    count(&shared, net);
                    break;
                }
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

async fn tick(live: bool) -> Event {
    if live {
        Timer::after(TICK).await;
    } else {
        future::pending::<()>().await;
    }
    Event::Tick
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
    Event::CycleEnd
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
    let counted = s.book.record(reading, &now, &link.sim, &SystemZone);
    s.dirty |= counted > 0 || new_link || s.book.pending() != before;
}

fn save(s: &mut bus::Shared) {
    if let Err(e) = s.save() {
        eprintln!("{DAEMON}: saving: {e}");
    }
}
