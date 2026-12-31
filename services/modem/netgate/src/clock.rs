//! Local day accounting, using divergence's boot clock and sync rules.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};
const TIMESYNC: &str = "/run/systemd/timesync/synchronized";
pub struct Now {
    pub wall: i64,
    pub uptime: u64,
    boot: String,
    synced: bool,
}
impl Now {
    fn trusted(&self) -> bool {
        self.synced || self.uptime >= 21600
    }
    pub fn cycle(&self, hint: Option<(i64, i64)>) -> (i64, i64) {
        if let Some((a, b)) = hint
            && a <= self.wall
            && self.wall < b
        {
            return (a, b);
        }
        (midnight(self.wall, 0, 1), midnight(self.wall, 1, 1))
    }
}
// libc normalizes month and day overflows, including DST transitions.
fn midnight(t: i64, months: i32, day: i32) -> i64 {
    // SAFETY: localtime_r and mktime operate on this local tm only.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let stamp = t as libc::time_t;
        libc::localtime_r(&stamp, &mut tm);
        tm.tm_mon += months;
        tm.tm_mday = if day == 0 {
            tm.tm_mday
        } else if day < 0 {
            tm.tm_mday + 1
        } else {
            day
        };
        tm.tm_hour = 0;
        tm.tm_min = 0;
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        libc::mktime(&mut tm) as i64
    }
}
/// This moment, on both clocks.
pub fn now() -> Now {
    Now {
        wall: wall_clock(),
        uptime: boot_clock(),
        boot: fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map(|s| s.trim().to_owned())
            .unwrap_or_default(),
        synced: clock_synced(),
    }
}

pub fn wall_clock() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Seconds since boot, suspend included.
fn boot_clock() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: one valid timespec.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) } != 0 {
        return 0;
    }
    ts.tv_sec as u64
}

/// NTP has set the clock: timesyncd says so, or the kernel's clock is in
/// sync (chrony and others).
fn clock_synced() -> bool {
    if Path::new(TIMESYNC).exists() {
        return true;
    }
    // SAFETY: a zeroed timex with modes 0 only reads.
    unsafe {
        let mut tx: libc::timex = std::mem::zeroed();
        let state = libc::adjtimex(&mut tx);
        state >= 0 && state != libc::TIME_ERROR && tx.status & libc::STA_UNSYNC == 0
    }
}

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct History {
    days: BTreeMap<i64, [u64; 2]>,
    pending: Vec<(String, u64, [u64; 2])>,
}
fn add(dst: &mut [u64; 2], bytes: [u64; 2]) {
    for i in 0..2 {
        dst[i] = dst[i].saturating_add(bytes[i]);
    }
}
impl History {
    fn span(&mut self, mut start: i64, end: i64, mut bytes: [u64; 2]) {
        start = start.max(end - 400 * 86400);
        loop {
            let next = midnight(start, 0, -1);
            let row = self.days.entry(midnight(start, 0, 0)).or_default();
            if next >= end || next <= start {
                add(row, bytes);
                break;
            }
            let part =
                bytes.map(|v| (v as u128 * (next - start) as u128 / (end - start) as u128) as u64);
            add(row, part);
            for i in 0..2 {
                bytes[i] -= part[i];
            }
            start = next;
        }
    }
    pub fn record(&mut self, now: &Now, elapsed: u64, bytes: [u64; 2]) -> bool {
        let changed = bytes != [0; 2];
        if !now.trusted() {
            if changed {
                let bucket = now.uptime / 900 * 900;
                let full = self.pending.len() >= 2000;
                if let Some((boot, t, b)) = self.pending.last_mut()
                    && (full || (*boot == now.boot && *t == bucket))
                {
                    add(b, bytes)
                } else {
                    self.pending.push((now.boot.clone(), bucket, bytes));
                }
            }
            return changed;
        }
        let settled = !self.pending.is_empty();
        for (boot, t, b) in std::mem::take(&mut self.pending) {
            let start = if boot == now.boot {
                now.wall - now.uptime.saturating_sub(t) as i64
            } else {
                now.wall
            };
            self.span(start, (start + 900).min(now.wall), b);
        }
        if changed {
            self.span(now.wall - elapsed as i64, now.wall, bytes);
        }
        if changed || settled {
            let cutoff = midnight(now.wall, -13, 1);
            self.days.retain(|d, _| *d >= cutoff);
        }
        changed || settled
    }
    pub fn counts(&self, (start, end): (i64, i64)) -> [u64; 2] {
        let mut result = [0; 2];
        for (_, bytes) in self.days.range(start..end) {
            add(&mut result, *bytes);
        }
        for (_, _, bytes) in &self.pending {
            add(&mut result, *bytes);
        }
        result
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_moves_across_cycle_boundary() {
        let mut now = Now {
            wall: 1700000000,
            uptime: 900,
            boot: "boot".into(),
            synced: false,
        };
        let cycle = now.cycle(None);
        now.wall = cycle.1 - 60;
        let mut h = History::default();
        h.record(&now, 0, [100, 200]);
        assert_eq!(h.counts(cycle), [100, 200]);
        now.synced = true;
        now.uptime += 120;
        now.wall += 120;
        h.record(&now, 0, [0, 0]);
        assert_eq!(h.counts(cycle), [50, 100]);
        assert_eq!(h.counts(now.cycle(None)), [50, 100]);
    }
}
