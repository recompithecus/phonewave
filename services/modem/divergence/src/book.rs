//! The book of mobile data: for each SIM, the bytes of each local day, its
//! cycle day and the carrier's correction. Cycles are sums of their days,
//! so a new cycle day applies to the cycles already counted too.
//!
//! - The bytes between two readings go to the local days they cover, split
//!   at midnight by time. The time is measured on the boot clock, so a clock
//!   step does not stretch or squeeze it.
//! - Until the clock is known to be right, bytes wait in `pending`, by boot
//!   and uptime; once it is, they go to the days they belong to. Pending
//!   bytes count towards the cycle at once. After six hours of uptime the
//!   clock is taken as it is.
//! - Bytes that come before the SIM is known wait in `pending` too.
//! - Days older than `KEEP_CYCLES` cycles are dropped.
//!
//! Rules and cases from mu300-traffic (MIT, Copyright (c) 2026 dikeckaan).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::calendar::{Day, Zone};
use crate::cycle::{Cycle, CycleDay};
use crate::guard::{Action, Data, Guard, Limits, State};
use crate::meter::{Reading, delta};

/// Cycles kept per SIM, the open one included.
pub const KEEP_CYCLES: usize = 13;
/// Uptime after which an unsynchronized clock is trusted as it is.
pub const TRUST_AFTER: u64 = 6 * 3600;
/// Pending bytes are kept per this many seconds of uptime.
const PENDING_BUCKET: u64 = 900;
/// At most this many pending buckets; more go into the last one.
const MAX_PENDING: usize = 2000;
/// The longest span one reading is spread over, in days.
const MAX_SPAN_DAYS: i64 = 400;

/// Received and sent bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bytes {
    pub rx: u64,
    pub tx: u64,
}

impl Bytes {
    pub fn total(self) -> u64 {
        self.rx.saturating_add(self.tx)
    }

    fn add(&mut self, rx: u64, tx: u64) {
        self.rx = self.rx.saturating_add(rx);
        self.tx = self.tx.saturating_add(tx);
    }
}

/// The moment of a reading, on both clocks.
#[derive(Clone, Debug)]
pub struct Now {
    /// Unix time, as the clock says.
    pub wall: i64,
    /// Seconds since boot, suspend included.
    pub uptime: u64,
    pub boot: String,
    /// NTP has set the clock.
    pub synced: bool,
}

impl Now {
    /// The clock can date bytes.
    pub fn trusted(&self) -> bool {
        self.synced || self.uptime >= TRUST_AFTER
    }
}

/// Bytes counted while the clock or the SIM was not known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pending {
    /// Empty while the SIM is not known.
    sim: String,
    boot: String,
    /// The start of the uptime bucket they came in.
    uptime: u64,
    rx: u64,
    tx: u64,
}

/// What the carrier said this cycle used, as the difference to the count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Correction {
    /// The start of the cycle it was made in; it ends with that cycle.
    cycle: Day,
    bytes: i64,
}

/// One SIM's days and settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct SimBook {
    #[serde(default)]
    cycle_day: CycleDay,
    #[serde(default)]
    days: BTreeMap<Day, Bytes>,
    #[serde(default)]
    correction: Option<Correction>,
    #[serde(default)]
    limits: Limits,
    #[serde(default)]
    guard: Guard,
    // Keep dates, not just the last one: moving west can revisit a day.
    #[serde(default)]
    passed: BTreeSet<Day>,
}

/// Traffic since local midnight and the full day's share, if set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Daily {
    pub used: u64,
    pub allowance: Option<u64>,
}

/// One cycle's use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CycleUse {
    pub cycle: Cycle,
    /// Counted by the phone, pending bytes included.
    pub counted: Bytes,
    /// What counts against a limit: the count with the carrier's correction.
    pub total: u64,
}

/// Every SIM's book, and the last reading of the link.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    #[serde(default)]
    base: Option<Reading>,
    #[serde(default)]
    pending: Vec<Pending>,
    #[serde(default)]
    sims: BTreeMap<String, SimBook>,
}

impl Book {
    /// Books what the link carried since the last reading to `sim` ("" while
    /// not known). Returns the bytes counted.
    pub fn record(&mut self, reading: Reading, now: &Now, sim: &str, zone: &dyn Zone) -> u64 {
        let d = delta(self.base.as_ref(), &reading);
        self.base = Some(reading);
        self.settle(now, sim, zone);
        let Some(d) = d else {
            return 0;
        };
        let counted = d.rx.saturating_add(d.tx);
        if counted == 0 {
            return 0;
        }
        if now.trusted() && !sim.is_empty() {
            let book = self.sims.entry(sim.to_owned()).or_default();
            book.add_span(zone, now.wall - d.span as i64, now.wall, d.rx, d.tx);
            book.prune(zone.day_of(now.wall));
        } else {
            self.hold(sim, now, d.rx, d.tx);
        }
        counted
    }

    /// Pending bytes go to the SIM now known, and to their days once the
    /// clock can date them.
    pub fn settle(&mut self, now: &Now, sim: &str, zone: &dyn Zone) {
        if !sim.is_empty() {
            for p in self.pending.iter_mut().filter(|p| p.sim.is_empty()) {
                p.sim = sim.to_owned();
            }
        }
        if !now.trusted() {
            return;
        }
        for p in std::mem::take(&mut self.pending) {
            if p.sim.is_empty() {
                self.pending.push(p);
                continue;
            }
            let book = self.sims.entry(p.sim.clone()).or_default();
            if p.boot == now.boot && p.uptime <= now.uptime {
                let t0 = now.wall - (now.uptime - p.uptime) as i64;
                let t1 = (t0 + PENDING_BUCKET as i64).min(now.wall);
                book.add_span(zone, t0, t1, p.rx, p.tx);
            } else {
                // A boot that never had a right clock: its bytes cannot be
                // placed, and go to today.
                book.add_day(zone.day_of(now.wall), p.rx, p.tx);
            }
        }
    }

    fn hold(&mut self, sim: &str, now: &Now, rx: u64, tx: u64) {
        let bucket = now.uptime / PENDING_BUCKET * PENDING_BUCKET;
        let full = self.pending.len() >= MAX_PENDING;
        if let Some(last) = self.pending.last_mut()
            && (full || (last.sim == sim && last.boot == now.boot && last.uptime == bucket))
        {
            last.rx = last.rx.saturating_add(rx);
            last.tx = last.tx.saturating_add(tx);
            return;
        }
        self.pending.push(Pending {
            sim: sim.to_owned(),
            boot: now.boot.clone(),
            uptime: bucket,
            rx,
            tx,
        });
    }

    /// The last reading of the link.
    pub fn base(&self) -> Option<&Reading> {
        self.base.as_ref()
    }

    /// Bytes not yet on a day.
    pub fn pending(&self) -> Bytes {
        let mut b = Bytes::default();
        for p in &self.pending {
            b.add(p.rx, p.tx);
        }
        b
    }

    fn pending_of(&self, sim: &str) -> Bytes {
        let mut b = Bytes::default();
        for p in self.pending.iter().filter(|p| p.sim == sim) {
            b.add(p.rx, p.tx);
        }
        b
    }

    pub fn cycle_day(&self, sim: &str) -> CycleDay {
        self.sims.get(sim).map(|b| b.cycle_day).unwrap_or_default()
    }

    /// The cycle `wall` falls in, for `sim`.
    pub fn cycle(&self, sim: &str, wall: i64, zone: &dyn Zone) -> Cycle {
        Cycle::of(zone.day_of(wall), self.cycle_day(sim))
    }

    /// The use of `sim`'s cycle at `wall`.
    pub fn usage(&self, sim: &str, wall: i64, zone: &dyn Zone) -> CycleUse {
        let cycle = self.cycle(sim, wall, zone);
        let mut counted = Bytes::default();
        if let Some(book) = self.sims.get(sim) {
            counted = book.sum(cycle);
        }
        let pending = self.pending_of(sim);
        counted.add(pending.rx, pending.tx);
        self.cycle_use(sim, cycle, counted)
    }

    fn cycle_use(&self, sim: &str, cycle: Cycle, counted: Bytes) -> CycleUse {
        let correction = self
            .sims
            .get(sim)
            .and_then(|b| b.correction)
            .filter(|c| c.cycle == cycle.start)
            .map_or(0, |c| c.bytes);
        let total =
            (i128::from(counted.total()) + i128::from(correction)).clamp(0, u64::MAX.into());
        CycleUse {
            cycle,
            counted,
            total: total as u64,
        }
    }

    /// Reconstruct midnight from the dated bytes. No midnight snapshot is
    /// needed, even across a restart or several days without traffic.
    pub fn daily(&self, sim: &str, now: &Now, zone: &dyn Zone) -> Daily {
        let Some(book) = self.sims.get(sim).filter(|_| now.trusted()) else {
            return Daily::default();
        };
        let today = zone.day_of(now.wall);
        let used = book.days.get(&today).copied().unwrap_or_default().total();
        let limit = book.limits.limit;
        let allowance =
            (limit != 0 && self.state(sim, now.wall, zone) != State::Overridden).then(|| {
                let cycle = Cycle::of(today, book.cycle_day);
                let before = book.sum(Cycle {
                    end: today,
                    ..cycle
                });
                let midnight = self.cycle_use(sim, cycle, before).total;
                let days = (cycle.end.0 - today.0) as u64;
                limit.saturating_sub(midnight) / days
            });
        Daily { used, allowance }
    }

    /// Reserve today's notice before emitting it. This never changes the guard.
    pub fn take_day_passed(&mut self, sim: &str, now: &Now, zone: &dyn Zone) -> Option<(u64, u64)> {
        let daily = self.daily(sim, now, zone);
        let allowance = daily.allowance?;
        if daily.used <= allowance {
            return None;
        }
        let book = self.sims.get_mut(sim)?;
        book.passed
            .insert(zone.day_of(now.wall))
            .then_some((allowance, daily.used))
    }

    /// The days of `sim`'s open cycle that had traffic, oldest first.
    /// Pending bytes are on no day yet.
    pub fn days(&self, sim: &str, wall: i64, zone: &dyn Zone) -> Vec<(Day, Bytes)> {
        let cycle = self.cycle(sim, wall, zone);
        self.sims.get(sim).map_or_else(Vec::new, |b| {
            b.days
                .range(cycle.start..cycle.end)
                .map(|(d, b)| (*d, *b))
                .collect()
        })
    }

    /// `sim`'s cycles, newest first: the open one, then those back to the
    /// oldest day counted, at most `limit`.
    pub fn cycles(&self, sim: &str, limit: usize, wall: i64, zone: &dyn Zone) -> Vec<CycleUse> {
        let day = self.cycle_day(sim);
        let oldest = self
            .sims
            .get(sim)
            .and_then(|b| b.days.keys().next().copied());
        let mut cycle = self.cycle(sim, wall, zone);
        let mut out = vec![self.usage(sim, wall, zone)];
        while out.len() < limit.min(KEEP_CYCLES) {
            cycle = cycle.before(day);
            if oldest.is_none_or(|o| cycle.end <= o) {
                break;
            }
            let counted = self.sims.get(sim).map(|b| b.sum(cycle)).unwrap_or_default();
            out.push(self.cycle_use(sim, cycle, counted));
        }
        out.truncate(limit);
        out
    }

    /// Sets `sim`'s cycle day; true if it changed.
    pub fn set_cycle_day(&mut self, sim: &str, day: CycleDay) -> bool {
        let book = self.sims.entry(sim.to_owned()).or_default();
        let changed = book.cycle_day != day;
        book.cycle_day = day;
        changed
    }

    /// Sets the total of `sim`'s cycle at `wall` to `bytes`, the carrier's
    /// figure. Bytes counted from now on add to it.
    pub fn correct(&mut self, sim: &str, bytes: u64, wall: i64, zone: &dyn Zone) {
        let usage = self.usage(sim, wall, zone);
        let diff = i128::from(bytes) - i128::from(usage.counted.total());
        let book = self.sims.entry(sim.to_owned()).or_default();
        book.correction = Some(Correction {
            cycle: usage.cycle.start,
            bytes: diff.clamp(i64::MIN.into(), i64::MAX.into()) as i64,
        });
    }

    /// What `sim`'s warning and limit call for now, given dmail's `data`.
    pub fn check(
        &mut self,
        sim: &str,
        wall: i64,
        zone: &dyn Zone,
        data: Option<Data>,
    ) -> Vec<Action> {
        if sim.is_empty() {
            return Vec::new();
        }
        let usage = self.usage(sim, wall, zone);
        let book = self.sims.entry(sim.to_owned()).or_default();
        book.guard
            .check(book.limits, usage.cycle.start, usage.total, data)
    }

    /// `sim`'s state against its warning and limit.
    pub fn state(&self, sim: &str, wall: i64, zone: &dyn Zone) -> State {
        let usage = self.usage(sim, wall, zone);
        self.sims.get(sim).map_or(State::Ok, |b| {
            b.guard.state(b.limits, usage.cycle.start, usage.total)
        })
    }

    pub fn limits(&self, sim: &str) -> Limits {
        self.sims.get(sim).map(|b| b.limits).unwrap_or_default()
    }

    /// The bytes left before an armed cut-off; None without one.
    pub fn left_before_cut(&self, sim: &str, wall: i64, zone: &dyn Zone) -> Option<u64> {
        let usage = self.usage(sim, wall, zone);
        let book = self.sims.get(sim)?;
        (book.limits.limit > 0 && book.guard.armed(usage.cycle.start))
            .then(|| book.limits.limit.saturating_sub(usage.total))
    }

    /// Changes `sim`'s guard in its current cycle, with the cycle's total.
    pub fn guard(
        &mut self,
        sim: &str,
        wall: i64,
        zone: &dyn Zone,
        change: impl FnOnce(&mut Guard, &mut Limits, u64),
    ) {
        let usage = self.usage(sim, wall, zone);
        let book = self.sims.entry(sim.to_owned()).or_default();
        book.guard.enter(usage.cycle.start);
        change(&mut book.guard, &mut book.limits, usage.total);
    }
}

impl SimBook {
    fn add_day(&mut self, day: Day, rx: u64, tx: u64) {
        if rx != 0 || tx != 0 {
            self.days.entry(day).or_default().add(rx, tx);
        }
    }

    /// Bytes counted over [t0, t1], shared out over the local days the span
    /// covers by time. The rounding goes to the last day, so the sum is exact.
    fn add_span(&mut self, zone: &dyn Zone, t0: i64, t1: i64, rx: u64, tx: u64) {
        let mut a = t0.max(t1 - MAX_SPAN_DAYS * 86_400);
        let (mut rx, mut tx) = (rx, tx);
        loop {
            let midnight = zone.start_of(zone.day_of(a).next());
            if midnight <= a || midnight >= t1 {
                break;
            }
            let share = |v: u64| (u128::from(v) * (midnight - a) as u128 / (t1 - a) as u128) as u64;
            let (prx, ptx) = (share(rx), share(tx));
            self.add_day(zone.day_of(a), prx, ptx);
            rx -= prx;
            tx -= ptx;
            a = midnight;
        }
        self.add_day(zone.day_of(a), rx, tx);
    }

    fn sum(&self, cycle: Cycle) -> Bytes {
        let mut b = Bytes::default();
        for day in self.days.range(cycle.start..cycle.end).map(|(_, b)| b) {
            b.add(day.rx, day.tx);
        }
        b
    }

    /// Drops the days of cycles older than the kept ones.
    fn prune(&mut self, today: Day) {
        let mut cycle = Cycle::of(today, self.cycle_day);
        for _ in 1..KEEP_CYCLES {
            cycle = cycle.before(self.cycle_day);
        }
        self.passed = self.passed.split_off(&cycle.start);
        self.days = self.days.split_off(&cycle.start);
    }
}

#[cfg(test)]
#[path = "book_tests.rs"]
mod tests;
