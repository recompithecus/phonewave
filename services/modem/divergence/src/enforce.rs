//! What the daemon does for the warning and the limit: it asks the book's
//! guard after each change, turns mobile data off and on through dmail,
//! tells the notifier and logs each step. It never notifies itself.
//!
//! Near the limit the link is read more often: every half of the time the
//! bytes left would take at the fastest rate seen, at least 1 MiB/s, from 1
//! to 10 seconds. One more tick of traffic, plus dmail's stop time, is the
//! overshoot.

use std::time::{Duration, Instant};

use zbus::Connection;

use crate::bus::{self, Handle, lock};
use crate::calendar::SystemZone;
use crate::dmail;
use crate::guard::{Action, State};
use crate::names::DAEMON;
use crate::sysfs;

/// How long dmail has to take the session down before `LimitReached` says
/// it did not.
pub const CUT_WAIT: Duration = Duration::from_secs(10);
/// The slowest rate the tick assumes near the limit, bytes per second.
const MIN_RATE: u64 = 1 << 20;
const FAST_TICK: u64 = 1;
const TICK: u64 = 10;

/// A cut-off asked of dmail, until the session is down or `CUT_WAIT` ends.
#[derive(Clone, Copy, Debug)]
pub struct PendingCut {
    pub used: u64,
    pub until: Instant,
}

/// The time to the next reading of the link while the session is up.
pub fn tick(shared: &Handle) -> Duration {
    let s = lock(shared);
    let left = s
        .book
        .left_before_cut(&s.link.sim, sysfs::wall_clock(), &SystemZone);
    Duration::from_secs(match left {
        None => TICK,
        Some(left) => (left / (2 * s.peak.max(MIN_RATE))).clamp(FAST_TICK, TICK),
    })
}

/// Asks the guard and does what it says.
pub async fn check(conn: &Connection, shared: &Handle, pending: &mut Option<PendingCut>) {
    let (actions, passed) = {
        let mut s = lock(shared);
        let (sim, data) = (s.link.sim.clone(), s.link.data);
        let now = sysfs::now();
        let actions = s.book.check(&sim, now.wall, &SystemZone, data);
        if !actions.is_empty() {
            s.dirty = true;
        }
        // Save before sending. If the save fails, skip the notice rather
        // than sending one that a restart could repeat.
        let passed = s.book.take_day_passed(&sim, &now, &SystemZone).filter(|_| {
            s.dirty = true;
            s.save()
                .inspect_err(|e| eprintln!("{DAEMON}: saving DayPassed: {e}"))
                .is_ok()
        });
        (actions, passed)
    };
    if let Some((allowance, used)) = passed
        && let Err(e) = bus::day_passed(conn, allowance, used).await
    {
        eprintln!("{DAEMON}: DayPassed: {e}");
    }
    for action in actions {
        act(conn, shared, action, pending).await;
    }
    settle_cut(conn, shared, pending).await;
}

async fn act(conn: &Connection, shared: &Handle, action: Action, pending: &mut Option<PendingCut>) {
    let limits = {
        let s = lock(shared);
        s.book.limits(&s.link.sim)
    };
    match action {
        Action::Warn(used) => {
            eprintln!(
                "{DAEMON}: warning: {used} bytes used, warning at {}",
                limits.warning
            );
            if let Err(e) = bus::warning_reached(conn, used).await {
                eprintln!("{DAEMON}: WarningReached: {e}");
            }
        }
        Action::Cut(used) => {
            eprintln!(
                "{DAEMON}: limit reached: {used} bytes used of {}; turning mobile data off",
                limits.limit
            );
            // The count first: it is what the cut-off was for.
            if let Err(e) = lock(shared).save() {
                eprintln!("{DAEMON}: saving: {e}");
            }
            match dmail::set_enabled(conn, false).await {
                Ok(()) => {
                    *pending = Some(PendingCut {
                        used,
                        until: Instant::now() + CUT_WAIT,
                    })
                }
                Err(e) => {
                    eprintln!("{DAEMON}: dmail did not turn mobile data off: {e}");
                    reached(conn, used, false).await;
                }
            }
        }
        Action::Restore => {
            eprintln!("{DAEMON}: the limit holds mobile data off no more; turning it on");
            if let Err(e) = dmail::set_enabled(conn, true).await {
                eprintln!("{DAEMON}: dmail did not turn mobile data on: {e}");
            }
        }
        Action::Overridden => {
            eprintln!(
                "{DAEMON}: mobile data turned on after the cut-off: no limit until the cycle ends"
            );
        }
        Action::NewCycle => eprintln!("{DAEMON}: a new cycle starts"),
    }
}

/// Reports a pending cut-off once the session is down, or once it is late.
async fn settle_cut(conn: &Connection, shared: &Handle, pending: &mut Option<PendingCut>) {
    let Some(cut) = *pending else {
        return;
    };
    let state = lock(shared).state();
    if state == State::Cut {
        *pending = None;
        eprintln!("{DAEMON}: mobile data is off");
        reached(conn, cut.used, true).await;
    } else if state != State::Reached || Instant::now() >= cut.until {
        // Late, or the cut-off no longer applies (turned on, limit raised).
        *pending = None;
        eprintln!("{DAEMON}: limit reached; mobile data is still on");
        reached(conn, cut.used, false).await;
    }
}

async fn reached(conn: &Connection, used: u64, cut: bool) {
    if let Err(e) = bus::limit_reached(conn, used, cut).await {
        eprintln!("{DAEMON}: LimitReached: {e}");
    }
}
