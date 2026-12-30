//! The book's rules, through its public calls. Most cases are ported from
//! mu300-traffic's tests/test_traffic.py (MIT, Copyright (c) 2026
//! dikeckaan): the same readings, times and expected days.

use super::*;
use crate::calendar::FixedZone;

const SIM: &str = "msisdn:15550100";
const ZONE: FixedZone = FixedZone(3 * 3600);

/// Unix time of a local time at UTC+3, as mu300-traffic's `at`.
fn at(y: i32, m: u32, d: u32, hh: i64, mm: i64, ss: i64) -> i64 {
    at_off(y, m, d, hh, mm, ss, 3)
}

fn at_off(y: i32, m: u32, d: u32, hh: i64, mm: i64, ss: i64, off: i64) -> i64 {
    i64::from(Day::from_ymd(y, m, d).0) * 86_400 + hh * 3600 + mm * 60 + ss - off * 3600
}

fn day(s: &str) -> Day {
    s.parse().unwrap()
}

/// A phone's link and clocks, read into a book.
struct Phone {
    book: Book,
    boot: String,
    ifindex: u32,
    name: String,
    synced: bool,
}

impl Phone {
    fn new() -> Self {
        Self {
            book: Book::default(),
            boot: "aaaa-1".into(),
            ifindex: 7,
            name: "cell0".into(),
            synced: true,
        }
    }

    fn now(&self, uptime: u64, wall: i64) -> Now {
        Now {
            wall,
            uptime,
            boot: self.boot.clone(),
            synced: self.synced,
        }
    }

    /// The counters are rx/tx at `uptime` and `wall`; one reading booked.
    fn sample_in(&mut self, zone: &dyn Zone, rx: u64, tx: u64, uptime: u64, wall: i64) -> u64 {
        let reading = Reading {
            boot: self.boot.clone(),
            name: self.name.clone(),
            ifindex: self.ifindex,
            rx,
            tx,
            uptime,
        };
        let now = self.now(uptime, wall);
        self.book.record(reading, &now, SIM, zone)
    }

    fn sample(&mut self, rx: u64, tx: u64, uptime: u64, wall: i64) -> u64 {
        self.sample_in(&ZONE, rx, tx, uptime, wall)
    }

    fn days(&self, wall: i64) -> Vec<(String, u64, u64)> {
        self.days_in(&ZONE, wall)
    }

    fn days_in(&self, zone: &dyn Zone, wall: i64) -> Vec<(String, u64, u64)> {
        self.book
            .days(SIM, wall, zone)
            .into_iter()
            .map(|(d, b)| (d.to_string(), b.rx, b.tx))
            .collect()
    }
}

fn row(d: &str, rx: u64, tx: u64) -> (String, u64, u64) {
    (d.into(), rx, tx)
}

#[test]
fn the_first_reading_is_a_base_and_later_ones_count() {
    let mut p = Phone::new();
    let now = at(2026, 10, 10, 12, 0, 0);
    // 5 GB through the link before counting started: on no day.
    assert_eq!(p.sample(5_000_000_000, 1_000_000, 100, now), 0);
    assert_eq!(p.days(now), vec![]);
    assert_eq!(p.sample(5_000_300_000, 1_000_020, 160, now + 60), 300_020);
    assert_eq!(p.days(now + 60), vec![row("2026-10-10", 300_000, 20)]);
    let u = p.book.usage(SIM, now + 60, &ZONE);
    assert_eq!(
        (u.counted, u.total),
        (
            Bytes {
                rx: 300_000,
                tx: 20
            },
            300_020
        )
    );
}

#[test]
fn a_reboot_counts_the_new_counters_once() {
    let mut p = Phone::new();
    let now = at(2026, 10, 10, 12, 0, 0);
    p.sample(1000, 100, 100, now);
    p.sample(9000, 900, 160, now + 60);
    p.boot = "bbbb-2".into();
    p.ifindex = 9;
    p.sample(500, 50, 40, now + 600);
    p.sample(700, 70, 100, now + 660);
    assert_eq!(
        p.days(now + 660),
        vec![row("2026-10-10", 8000 + 700, 800 + 70)]
    );
}

#[test]
fn a_recreated_link_or_a_lower_counter_starts_over() {
    // dmail makes a new cell0 at each Reconnect.
    let mut p = Phone::new();
    let now = at(2026, 10, 10, 12, 0, 0);
    p.sample(10_000, 1000, 100, now);
    p.ifindex = 12;
    p.sample(300, 30, 160, now + 60);
    p.sample(50, 40, 220, now + 120);
    assert_eq!(p.days(now + 120), vec![row("2026-10-10", 350, 40)]);
}

#[test]
fn another_link_is_only_a_base() {
    let mut p = Phone::new();
    let now = at(2026, 10, 10, 12, 0, 0);
    p.sample(100, 10, 100, now);
    p.sample(200, 20, 160, now + 60);
    p.name = "rmnet_data0".into();
    p.sample(7_000_000, 7_000, 220, now + 120);
    p.sample(7_000_100, 7_010, 280, now + 180);
    assert_eq!(p.days(now + 180), vec![row("2026-10-10", 200, 20)]);
}

#[test]
fn a_link_gone_for_a_while_keeps_its_base() {
    // While data is off nothing is read; the next reading counts from the last.
    let mut p = Phone::new();
    let now = at(2026, 10, 10, 12, 0, 0);
    p.sample(100, 10, 100, now);
    p.sample(160, 20, 4000, now + 3900);
    assert_eq!(p.days(now + 3900), vec![row("2026-10-10", 60, 10)]);
}

#[test]
fn an_interval_over_midnight_is_split_by_time() {
    let mut p = Phone::new();
    let mid = at(2026, 10, 11, 0, 0, 0);
    p.sample(0, 0, 1000, mid - 30);
    // 90 s: 30 before midnight, 60 after.
    p.sample(6001, 3001, 1090, mid + 60);
    let all = p.book.cycles(SIM, 2, mid + 60, &ZONE);
    assert_eq!(all[0].counted, Bytes { rx: 6001, tx: 3001 });
    assert_eq!(
        p.days(mid + 60),
        vec![row("2026-10-10", 2000, 1000), row("2026-10-11", 4001, 2001)]
    );
}

#[test]
fn midnight_is_local() {
    // 01:00 at +3 is 22:00 UTC the day before.
    let t = at(2026, 10, 11, 1, 0, 0);
    let mut p = Phone::new();
    p.sample(0, 0, 100, t - 60);
    p.sample(100, 0, 160, t);
    assert_eq!(p.days(t), vec![row("2026-10-11", 100, 0)]);
    let utc = FixedZone(0);
    let mut p = Phone::new();
    p.sample_in(&utc, 0, 0, 100, t - 60);
    p.sample_in(&utc, 100, 0, 160, t);
    assert_eq!(p.days_in(&utc, t), vec![row("2026-10-10", 100, 0)]);
}

#[test]
fn a_clock_jump_does_not_stretch_the_interval() {
    // NTP steps the clock two days forward between two readings 60 s of
    // uptime apart: the 60 s end now.
    let mut p = Phone::new();
    let t = at(2026, 10, 10, 23, 0, 0);
    p.sample(0, 0, 1000, t);
    p.sample(6000, 0, 1060, t + 2 * 86_400);
    // And back by a day: still the last 60 s, on the day the clock says now.
    p.sample(6600, 0, 1120, t + 86_400 + 60);
    let cycle = p.book.usage(SIM, t, &ZONE);
    assert_eq!(cycle.counted.rx, 6600);
    assert_eq!(
        p.days(t + 2 * 86_400),
        vec![row("2026-10-11", 600, 0), row("2026-10-12", 6000, 0)]
    );
}

/// UTC+3 until `change`, then UTC+2: a European-style end of summer time.
struct Shifting {
    change: i64,
}

impl Zone for Shifting {
    fn offset_at(&self, t: i64) -> i64 {
        if t < self.change { 3 * 3600 } else { 2 * 3600 }
    }
}

#[test]
fn a_dst_change_keeps_every_byte_on_its_local_day() {
    let zone = Shifting {
        change: at_off(2026, 10, 25, 3, 0, 0, 3),
    };
    let mut p = Phone::new();
    let t = at_off(2026, 10, 25, 2, 59, 0, 3);
    p.sample_in(&zone, 0, 0, 1000, t);
    p.sample_in(&zone, 1000, 0, 1120, t + 120);
    let mid = at_off(2026, 10, 26, 0, 0, 0, 2);
    p.sample_in(&zone, 1500, 0, 1120 + (mid - t - 120) as u64 + 60, mid + 60);
    let days = p.days_in(&zone, mid + 60);
    assert_eq!(days.iter().map(|d| d.1).sum::<u64>(), 1500);
    assert_eq!(
        days.iter().map(|d| d.0.as_str()).collect::<Vec<_>>(),
        ["2026-10-25", "2026-10-26"]
    );
}

#[test]
fn pending_bytes_wait_for_the_clock_and_are_dated_by_uptime() {
    let mut p = Phone::new();
    p.synced = false;
    // The clock says 2025 after the boot; real time is 23:50 on 2026-10-10.
    let wrong = at(2025, 1, 1, 0, 0, 0);
    p.sample(0, 0, 30, wrong);
    p.sample(4000, 400, 90, wrong + 60);
    assert_eq!(p.days(wrong + 60), vec![]);
    assert_eq!(p.book.pending(), Bytes { rx: 4000, tx: 400 });
    // Counted at once towards the cycle.
    assert_eq!(p.book.usage(SIM, wrong + 60, &ZONE).total, 4400);
    // NTP at uptime 1290, 20 minutes later: 00:10:30 real.
    p.synced = true;
    let real = at(2026, 10, 10, 23, 50, 0) + 1260;
    p.sample(4500, 450, 1290, real);
    let all = p.days(real);
    assert_eq!(p.book.pending(), Bytes::default());
    assert_eq!(all.iter().map(|d| d.1).sum::<u64>(), 4500);
    assert!(
        all.iter()
            .all(|d| d.0 == "2026-10-10" || d.0 == "2026-10-11"),
        "{all:?}"
    );
}

#[test]
fn pending_bytes_of_an_earlier_boot_go_to_the_day_the_clock_comes() {
    let mut p = Phone::new();
    p.synced = false;
    p.sample(0, 0, 30, at(2025, 1, 1, 0, 0, 0));
    p.sample(900, 0, 90, at(2025, 1, 1, 0, 0, 0) + 60);
    p.synced = true;
    p.boot = "bbbb-2".into();
    p.ifindex = 8;
    let now = at(2026, 10, 10, 12, 0, 0);
    p.sample(100, 0, 50, now);
    assert_eq!(p.days(now), vec![row("2026-10-10", 1000, 0)]);
}

#[test]
fn six_hours_without_ntp_trusts_the_clock() {
    let mut p = Phone::new();
    p.synced = false;
    let now = at(2026, 10, 10, 12, 0, 0);
    p.sample(0, 0, 21_000, now);
    p.sample(10, 0, 21_700, now + 700);
    assert_eq!(p.days(now + 700), vec![row("2026-10-10", 10, 0)]);
}

#[test]
fn bytes_before_the_sim_is_known_wait_for_it() {
    let mut p = Phone::new();
    let now = at(2026, 10, 10, 12, 0, 0);
    let reading = |rx, uptime| Reading {
        boot: "aaaa-1".into(),
        name: "cell0".into(),
        ifindex: 7,
        rx,
        tx: 0,
        uptime,
    };
    p.book.record(reading(0, 100), &now_at(100, now), "", &ZONE);
    p.book
        .record(reading(500, 110), &now_at(110, now + 10), "", &ZONE);
    assert_eq!(p.book.pending(), Bytes { rx: 500, tx: 0 });
    p.book.settle(&now_at(120, now + 20), SIM, &ZONE);
    assert_eq!(p.book.pending(), Bytes::default());
    assert_eq!(p.days(now + 20), vec![row("2026-10-10", 500, 0)]);
}

#[test]
fn each_sim_has_its_own_count_and_cycle_day() {
    let mut p = Phone::new();
    let now = at(2026, 10, 10, 12, 0, 0);
    let reading = |rx, uptime| Reading {
        boot: "aaaa-1".into(),
        name: "cell0".into(),
        ifindex: 7,
        rx,
        tx: 0,
        uptime,
    };
    p.book
        .record(reading(0, 100), &now_at(100, now), "a", &ZONE);
    p.book
        .record(reading(100, 110), &now_at(110, now + 10), "a", &ZONE);
    p.book
        .record(reading(350, 120), &now_at(120, now + 20), "b", &ZONE);
    p.book.set_cycle_day("b", CycleDay::new(15).unwrap());
    assert_eq!(p.book.usage("a", now + 20, &ZONE).total, 100);
    assert_eq!(p.book.usage("b", now + 20, &ZONE).total, 250);
    assert_eq!(p.book.cycle("a", now, &ZONE).start, day("2026-10-01"));
    assert_eq!(p.book.cycle("b", now, &ZONE).start, day("2026-09-15"));
    assert_eq!(p.book.usage("none", now, &ZONE).total, 0);
}

#[test]
fn cycles_sum_their_days_and_follow_a_new_cycle_day() {
    let mut p = Phone::new();
    let base = at(2026, 8, 20, 12, 0, 0);
    let mut up = 100;
    p.sample(0, 0, up, base);
    // 1 byte on 08-20, 2 on 09-14, 4 on 09-15, 8 on 10-09: 10 s each.
    let mut rx = 0;
    for (d, n) in [
        ("2026-08-20", 1),
        ("2026-09-14", 2),
        ("2026-09-15", 4),
        ("2026-10-09", 8),
    ] {
        let t = ZONE.start_of(day(d)) + 12 * 3600;
        up += 10;
        rx += n;
        p.sample(rx, 0, up, t);
        p.sample(rx, 0, up + 1, t + 1);
        up += 1;
    }
    let now = at(2026, 10, 10, 12, 0, 0);
    let rows = |p: &Phone| {
        p.book
            .cycles(SIM, 12, now, &ZONE)
            .iter()
            .map(|c| (c.cycle.start.to_string(), c.counted.rx))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rows(&p),
        vec![
            ("2026-10-01".into(), 8),
            ("2026-09-01".into(), 6),
            ("2026-08-01".into(), 1)
        ]
    );
    p.book.set_cycle_day(SIM, CycleDay::new(15).unwrap());
    assert_eq!(
        rows(&p),
        vec![("2026-09-15".into(), 12), ("2026-08-15".into(), 3)]
    );
    assert_eq!(p.book.cycles(SIM, 1, now, &ZONE).len(), 1);
}

#[test]
fn used_corrects_this_cycle_only() {
    let mut p = Phone::new();
    let now = at(2026, 10, 10, 12, 0, 0);
    p.sample(0, 0, 100, now);
    p.sample(1 << 30, 0, 160, now + 60);
    p.book.correct(SIM, 10 << 30, now + 60, &ZONE);
    let u = p.book.usage(SIM, now + 60, &ZONE);
    assert_eq!((u.counted.rx, u.total), (1 << 30, 10 << 30));
    p.sample((1 << 30) + 100, 0, 220, now + 120);
    assert_eq!(p.book.usage(SIM, now + 120, &ZONE).total, (10 << 30) + 100);
    // The next cycle starts from the count.
    assert_eq!(p.book.usage(SIM, at(2026, 11, 1, 12, 0, 0), &ZONE).total, 0);
    // A correction below the count lowers the total, never below 0.
    p.book.correct(SIM, 0, now + 120, &ZONE);
    assert_eq!(p.book.usage(SIM, now + 120, &ZONE).total, 0);
    p.sample((1 << 30) + 150, 0, 230, now + 130);
    assert_eq!(p.book.usage(SIM, now + 130, &ZONE).total, 50);
}

#[test]
fn days_are_kept_for_13_cycles() {
    let mut p = Phone::new();
    let start = at(2025, 1, 15, 12, 0, 0);
    let mut up = 100;
    p.sample(0, 0, up, start);
    let mut rx = 0;
    // One reading on the 15th of each month for 20 months.
    for i in 0..20 {
        let (y, m) = (2025 + (i / 12), (i % 12) as u32 + 1);
        let t = ZONE.start_of(Day::from_ymd(y, m, 15)) + 12 * 3600;
        up += 10;
        rx += 1;
        p.sample(rx, 0, up, t);
    }
    let now = ZONE.start_of(Day::from_ymd(2026, 8, 15)) + 12 * 3600;
    let cycles = p.book.cycles(SIM, 50, now, &ZONE);
    assert_eq!(cycles.len(), KEEP_CYCLES);
    assert_eq!(cycles.last().unwrap().cycle.start, day("2025-08-01"));
    assert_eq!(p.days(at(2025, 7, 15, 12, 0, 0)), vec![]);
}

/// A moment of the first boot, with a synchronized clock.
fn now_at(uptime: u64, wall: i64) -> Now {
    Now {
        wall,
        uptime,
        boot: "aaaa-1".into(),
        synced: true,
    }
}

#[test]
fn each_sim_has_its_own_limit_and_guard() {
    use crate::guard::{Action, Data, State};
    let on = Some(Data {
        enabled: true,
        up: true,
    });
    let mut p = Phone::new();
    let now = at(2026, 10, 10, 12, 0, 0);
    p.sample(0, 0, 100, now);
    p.sample(1000, 0, 110, now + 10);
    p.book
        .guard(SIM, now, &ZONE, |g, l, total| g.set_limit(l, 1500, total));
    assert_eq!(p.book.left_before_cut(SIM, now + 10, &ZONE), Some(500));
    assert_eq!(p.book.left_before_cut("other", now + 10, &ZONE), None);
    assert_eq!(p.book.check(SIM, now + 10, &ZONE, on), vec![]);
    p.sample(1600, 0, 120, now + 20);
    assert_eq!(
        p.book.check(SIM, now + 20, &ZONE, on),
        vec![Action::Cut(1600)]
    );
    assert_eq!(p.book.state(SIM, now + 20, &ZONE), State::Reached);
    assert_eq!(p.book.left_before_cut(SIM, now + 20, &ZONE), None);
    assert_eq!(p.book.state("other", now + 20, &ZONE), State::Ok);
    assert_eq!(p.book.check("", now + 20, &ZONE, on), vec![]);
    // A correction counts against the limit.
    p.book.guard(SIM, now, &ZONE, |g, l, total| {
        g.add_to_limit(l, 1000, total)
    });
    p.book.correct(SIM, 3000, now + 20, &ZONE);
    assert_eq!(
        p.book.check(SIM, now + 20, &ZONE, on),
        vec![Action::Cut(3000)]
    );
    assert_eq!(p.book.limits(SIM).limit, 2600);
}

#[path = "daily_tests.rs"]
mod daily;
