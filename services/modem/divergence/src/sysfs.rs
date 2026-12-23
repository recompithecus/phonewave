//! What the kernel says: a link's counters, the boot, the boot clock and
//! whether NTP has set the clock.

use std::fs;
use std::path::Path;

use crate::book::Now;
use crate::meter::Reading;

/// Where the kernel lists links; a test gives its own folder.
pub const NET: &str = "/sys/class/net";
/// systemd-timesyncd makes this once it has set the clock.
const TIMESYNC: &str = "/run/systemd/timesync/synchronized";

fn number(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The counters of link `name` under `net`, at `now`; None while there is
/// no such link.
pub fn read_link(net: &Path, name: &str, now: &Now) -> Option<Reading> {
    // A name from the bus never walks out of the folder.
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        return None;
    }
    let link = net.join(name);
    Some(Reading {
        boot: now.boot.clone(),
        name: name.to_owned(),
        ifindex: u32::try_from(number(&link.join("ifindex"))?).ok()?,
        rx: number(&link.join("statistics/rx_bytes"))?,
        tx: number(&link.join("statistics/tx_bytes"))?,
        uptime: now.uptime,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn link(net: &Path, name: &str, ifindex: u32, rx: u64, tx: u64) {
        let dir = net.join(name).join("statistics");
        fs::create_dir_all(&dir).unwrap();
        fs::write(net.join(name).join("ifindex"), format!("{ifindex}\n")).unwrap();
        fs::write(dir.join("rx_bytes"), format!("{rx}\n")).unwrap();
        fs::write(dir.join("tx_bytes"), format!("{tx}\n")).unwrap();
    }

    #[test]
    fn a_link_reads_as_its_counters() {
        let net = tempfile::tempdir().unwrap();
        link(net.path(), "rmnet_data0", 6, 849_665, 564_428);
        let now = Now {
            wall: 1,
            uptime: 2,
            boot: "b".into(),
            synced: true,
        };
        let r = read_link(net.path(), "rmnet_data0", &now).unwrap();
        assert_eq!(
            (r.ifindex, r.rx, r.tx, r.uptime, r.name.as_str()),
            (6, 849_665, 564_428, 2, "rmnet_data0")
        );
        assert_eq!(read_link(net.path(), "wwan0data2", &now), None);
        assert_eq!(read_link(net.path(), "", &now), None);
        assert_eq!(read_link(net.path(), "../rmnet_data0", &now), None);
    }

    #[test]
    fn this_moment_has_a_boot() {
        let n = now();
        assert!(!n.boot.is_empty());
        assert!(n.wall > 0);
    }
}
