//! From two readings of a link's counters to the bytes between them. The
//! kernel's counters start at 0 each time a link is made: at boot, and each
//! time dmail starts a data session. Every byte counts once:
//!
//! - The first reading, and the first of a link with another name, is only
//!   a base: what the link carried before cannot be put on a day honestly.
//! - Another boot or another ifindex is a new link: all its bytes are new.
//! - A counter below the last reading started over: all of it is new.
//!
//! Rules and cases from mu300-traffic (MIT, Copyright (c) 2026 dikeckaan).

use serde::{Deserialize, Serialize};

/// The counters of one link at one moment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    /// `/proc/sys/kernel/random/boot_id`.
    pub boot: String,
    pub name: String,
    pub ifindex: u32,
    pub rx: u64,
    pub tx: u64,
    /// Seconds since boot, suspend included (`CLOCK_BOOTTIME`).
    pub uptime: u64,
}

/// Bytes counted between two readings, over `span` seconds of uptime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delta {
    pub rx: u64,
    pub tx: u64,
    pub span: u64,
}

/// The bytes since `base`; None when `now` can only be a base.
pub fn delta(base: Option<&Reading>, now: &Reading) -> Option<Delta> {
    let base = base.filter(|b| b.name == now.name)?;
    let same_boot = base.boot == now.boot;
    let span = if same_boot {
        now.uptime.saturating_sub(base.uptime)
    } else {
        now.uptime
    };
    if same_boot && base.ifindex == now.ifindex {
        let grown = |before: u64, after: u64| after.checked_sub(before).unwrap_or(after);
        Some(Delta {
            rx: grown(base.rx, now.rx),
            tx: grown(base.tx, now.tx),
            span,
        })
    } else {
        Some(Delta {
            rx: now.rx,
            tx: now.tx,
            span,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(rx: u64, tx: u64, uptime: u64) -> Reading {
        Reading {
            boot: "aaaa-1".into(),
            name: "rmnet_data0".into(),
            ifindex: 7,
            rx,
            tx,
            uptime,
        }
    }

    #[test]
    fn the_first_reading_is_only_a_base() {
        assert_eq!(delta(None, &reading(5_000_000_000, 1_000_000, 100)), None);
    }

    #[test]
    fn later_readings_count_the_growth() {
        let base = reading(5_000_000_000, 1_000_000, 100);
        let d = delta(Some(&base), &reading(5_000_300_000, 1_000_020, 160));
        assert_eq!(
            d,
            Some(Delta {
                rx: 300_000,
                tx: 20,
                span: 60
            })
        );
    }

    #[test]
    fn a_reboot_counts_the_new_counters_whole() {
        let base = reading(9000, 900, 160);
        let mut now = reading(500, 50, 40);
        now.boot = "bbbb-2".into();
        now.ifindex = 9;
        assert_eq!(
            delta(Some(&base), &now),
            Some(Delta {
                rx: 500,
                tx: 50,
                span: 40
            })
        );
    }

    #[test]
    fn a_recreated_link_or_a_lower_counter_starts_over() {
        let base = reading(10_000, 1000, 100);
        let mut recreated = reading(300, 30, 160);
        recreated.ifindex = 12;
        assert_eq!(
            delta(Some(&base), &recreated),
            Some(Delta {
                rx: 300,
                tx: 30,
                span: 60
            })
        );
        // rx went down: reset; tx went on.
        let mut lower = reading(50, 40, 220);
        lower.ifindex = 12;
        assert_eq!(
            delta(Some(&recreated), &lower),
            Some(Delta {
                rx: 50,
                tx: 10,
                span: 60
            })
        );
    }

    #[test]
    fn another_link_name_is_only_a_base() {
        let base = reading(100, 10, 100);
        let mut other = reading(7_000_000, 7_000, 160);
        other.name = "wwan0data2".into();
        assert_eq!(delta(Some(&base), &other), None);
    }
}
