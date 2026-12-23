//! Billing cycles. A cycle starts on the cycle day of each month (1-31) at
//! local midnight; in a month too short for that day, on its last day. It
//! ends where the next one starts.

use serde::{Deserialize, Serialize};

use crate::calendar::{Day, days_in_month};

/// The day of the month a billing cycle starts on, 1-31.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct CycleDay(u8);

impl CycleDay {
    pub const FIRST: Self = Self(1);

    pub fn new(day: u8) -> Option<Self> {
        (1..=31).contains(&day).then_some(Self(day))
    }

    pub fn get(self) -> u8 {
        self.0
    }

    /// The day the cycle starts in `month` of `year`.
    fn in_month(self, year: i32, month: u32) -> Day {
        let day = u32::from(self.0).min(days_in_month(year, month));
        Day::from_ymd(year, month, day)
    }
}

impl Default for CycleDay {
    fn default() -> Self {
        Self::FIRST
    }
}

impl TryFrom<u8> for CycleDay {
    type Error = String;

    fn try_from(day: u8) -> Result<Self, String> {
        Self::new(day).ok_or_else(|| format!("a cycle day is 1 to 31, not {day}"))
    }
}

impl From<CycleDay> for u8 {
    fn from(day: CycleDay) -> u8 {
        day.0
    }
}

/// One billing cycle: from `start` up to, not including, `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cycle {
    pub start: Day,
    pub end: Day,
}

impl Cycle {
    /// The cycle `day` falls in.
    pub fn of(day: Day, cycle_day: CycleDay) -> Self {
        let (y, m, _) = day.ymd();
        let this_month = cycle_day.in_month(y, m);
        let (sy, sm) = if day >= this_month {
            (y, m)
        } else {
            previous_month(y, m)
        };
        let (ny, nm) = next_month(sy, sm);
        Self {
            start: cycle_day.in_month(sy, sm),
            end: cycle_day.in_month(ny, nm),
        }
    }

    /// The cycle before this one.
    pub fn before(self, cycle_day: CycleDay) -> Self {
        Self::of(Day(self.start.0 - 1), cycle_day)
    }

    pub fn contains(self, day: Day) -> bool {
        self.start <= day && day < self.end
    }
}

fn previous_month(y: i32, m: u32) -> (i32, u32) {
    if m == 1 { (y - 1, 12) } else { (y, m - 1) }
}

fn next_month(y: i32, m: u32) -> (i32, u32) {
    if m == 12 { (y + 1, 1) } else { (y, m + 1) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cycle(y: i32, m: u32, d: u32, cycle_day: u8) -> (String, String) {
        let c = Cycle::of(Day::from_ymd(y, m, d), CycleDay::new(cycle_day).unwrap());
        (c.start.to_string(), Day(c.end.0 - 1).to_string())
    }

    fn pair(a: &str, b: &str) -> (String, String) {
        (a.into(), b.into())
    }

    // mu300-traffic's test_reset_day: the first and the last day of a cycle.
    #[test]
    fn a_cycle_runs_from_its_day_to_the_day_before_the_next() {
        assert_eq!(cycle(2026, 10, 10, 1), pair("2026-10-01", "2026-10-31"));
        assert_eq!(cycle(2026, 10, 10, 15), pair("2026-09-15", "2026-10-14"));
        assert_eq!(cycle(2026, 10, 15, 15), pair("2026-10-15", "2026-11-14"));
        assert_eq!(cycle(2026, 12, 31, 1), pair("2026-12-01", "2026-12-31"));
        assert_eq!(cycle(2027, 1, 5, 10), pair("2026-12-10", "2027-01-09"));
    }

    #[test]
    fn a_day_past_the_months_end_is_its_last_day() {
        assert_eq!(cycle(2027, 2, 28, 31), pair("2027-02-28", "2027-03-30"));
        assert_eq!(cycle(2027, 2, 27, 31), pair("2027-01-31", "2027-02-27"));
        assert_eq!(cycle(2028, 2, 29, 30), pair("2028-02-29", "2028-03-29"));
        assert_eq!(cycle(2026, 4, 30, 31), pair("2026-04-30", "2026-05-30"));
        assert_eq!(cycle(2026, 5, 31, 31), pair("2026-05-31", "2026-06-29"));
    }

    #[test]
    fn cycles_follow_each_other() {
        let day = CycleDay::new(31).unwrap();
        let mut c = Cycle::of(Day::from_ymd(2026, 12, 22), day);
        for _ in 0..30 {
            let before = c.before(day);
            assert_eq!(before.end, c.start);
            assert!(before.contains(before.start) && !before.contains(before.end));
            c = before;
        }
    }

    #[test]
    fn only_days_1_to_31_are_cycle_days() {
        assert_eq!(CycleDay::new(0), None);
        assert_eq!(CycleDay::new(32), None);
        assert_eq!(CycleDay::new(31).map(CycleDay::get), Some(31));
        assert!(serde_json::from_str::<CycleDay>("0").is_err());
        assert_eq!(serde_json::from_str::<CycleDay>("15").unwrap().get(), 15);
    }
}
