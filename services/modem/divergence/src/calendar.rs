//! Local days. A `Day` is a date of the civil calendar, counted from
//! 1970-01-01; a `Zone` says which day a moment falls on and when a day
//! starts. Days and cycles are local: a billing cycle starts at local
//! midnight.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

const DAY: i64 = 86_400;

/// A civil date, as days since 1970-01-01.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Day(pub i32);

impl Day {
    /// The date `year-month-day`. `day` may be past the month's end; the
    /// caller clamps it.
    pub fn from_ymd(year: i32, month: u32, day: u32) -> Self {
        // Howard Hinnant's days_from_civil.
        let y = i64::from(year) - i64::from(month <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = i64::from(month);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Self((era * 146_097 + doe - 719_468) as i32)
    }

    /// Year, month (1-12) and day of the month (1-31).
    pub fn ymd(self) -> (i32, u32, u32) {
        // Howard Hinnant's civil_from_days.
        let z = i64::from(self.0) + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let y = (yoe + era * 400 + i64::from(m <= 2)) as i32;
        (y, m, d)
    }

    pub fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// Days in `month` of `year`.
pub fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (y, m, d) = self.ymd();
        write!(f, "{y:04}-{m:02}-{d:02}")
    }
}

impl FromStr for Day {
    type Err = String;

    /// `YYYY-MM-DD`, a day the calendar has.
    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("not a date: {s:?}");
        let mut parts = s.splitn(3, '-');
        let mut next = || parts.next().ok_or_else(bad);
        let y: i32 = next()?.parse().map_err(|_| bad())?;
        let m: u32 = next()?.parse().map_err(|_| bad())?;
        let d: u32 = next()?.parse().map_err(|_| bad())?;
        if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
            return Err(bad());
        }
        Ok(Self::from_ymd(y, m, d))
    }
}

impl Serialize for Day {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Day {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// The local time of a place: its offset from UTC at each moment.
pub trait Zone {
    /// Seconds east of UTC in force at Unix time `t`.
    fn offset_at(&self, t: i64) -> i64;

    /// The local day Unix time `t` falls on.
    fn day_of(&self, t: i64) -> Day {
        Day((t + self.offset_at(t)).div_euclid(DAY) as i32)
    }

    /// The Unix time of local midnight at the start of `day`.
    fn start_of(&self, day: Day) -> i64 {
        let local = i64::from(day.0) * DAY;
        // The offset at midnight, found from the offset a guess has: twice,
        // in case the guess is on the other side of a change.
        let guess = local - self.offset_at(local);
        local - self.offset_at(guess)
    }
}

/// A place whose offset never changes: UTC, or a test's.
#[derive(Clone, Copy, Debug)]
pub struct FixedZone(pub i64);

impl Zone for FixedZone {
    fn offset_at(&self, _: i64) -> i64 {
        self.0
    }
}

// The libc crate leaves tzset out.
unsafe extern "C" {
    fn tzset();
}

/// The system's time zone, `/etc/localtime` or `TZ`, read again when it
/// changes (the phone moves its zone with the network).
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemZone;

impl Zone for SystemZone {
    fn offset_at(&self, t: i64) -> i64 {
        // SAFETY: tzset and localtime_r on a local, zeroed tm. tzset reads
        // the zone file again only when it changed.
        unsafe {
            tzset();
            let mut tm: libc::tm = std::mem::zeroed();
            let t: libc::time_t = t as libc::time_t;
            if libc::localtime_r(&t, &mut tm).is_null() {
                return 0;
            }
            tm.tm_gmtoff as i64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip_through_day_numbers() {
        assert_eq!(Day::from_ymd(1970, 1, 1), Day(0));
        assert_eq!(Day::from_ymd(2000, 3, 1), Day(11_017));
        for n in [-800_000, -1, 0, 59, 60, 11_016, 20_809, 2_932_896] {
            let (y, m, d) = Day(n).ymd();
            assert_eq!(Day::from_ymd(y, m, d), Day(n), "{n}");
        }
        assert_eq!(Day::from_ymd(2028, 2, 29).to_string(), "2028-02-29");
    }

    #[test]
    fn only_real_dates_parse() {
        assert_eq!("2026-12-22".parse::<Day>(), Ok(Day::from_ymd(2026, 12, 22)));
        for bad in ["2027-02-29", "2026-13-01", "2026-04-31", "2026-1", "x", ""] {
            assert!(bad.parse::<Day>().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_day_starts_at_local_midnight() {
        let denver = FixedZone(-7 * 3600);
        let day = Day::from_ymd(2026, 12, 22);
        // 2026-12-22T00:00-07:00
        assert_eq!(denver.start_of(day), 1_797_922_800);
        assert_eq!(denver.day_of(1_797_922_800), day);
        assert_eq!(denver.day_of(1_797_922_799), Day(day.0 - 1));
    }

    #[test]
    fn the_system_zone_answers() {
        // Whatever the zone, its offset is within a day and midnight maps back.
        let z = SystemZone;
        let now = 1_797_922_800;
        assert!(z.offset_at(now).abs() < DAY);
        let day = z.day_of(now);
        assert_eq!(z.day_of(z.start_of(day)), day);
    }
}
