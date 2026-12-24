//! The warning and the limit of one SIM, per cycle. A pure state machine:
//! `check` takes what dmail says and the cycle's total, and returns what
//! the daemon must do. The setters only change the state; the next `check`
//! acts on it.
//!
//! - At the warning, one warning per cycle.
//! - At the limit, one cut-off: mobile data goes off through dmail.
//! - Whoever turns mobile data back on after the cut-off wins: no limit
//!   until the cycle ends (`overridden`), as "Turn on anyway" does.
//! - Data comes back on by itself only if the limit took it down: at a new
//!   cycle, when the limit is raised above the total or removed, and with
//!   `add_to_limit` or `override_cycle`.
//!
//! Rules and cases from mu300-traffic (MIT, Copyright (c) 2026 dikeckaan).

use serde::{Deserialize, Serialize};

use crate::calendar::Day;

/// A SIM's thresholds in bytes; 0 for none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    #[serde(default)]
    pub warning: u64,
    #[serde(default)]
    pub limit: u64,
}

/// What dmail's data switch and session say now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Data {
    /// `Data1.Enabled`.
    pub enabled: bool,
    /// A session link is up.
    pub up: bool,
}

impl Data {
    fn down(self) -> bool {
        !self.enabled && !self.up
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    /// The limit cuts off when reached.
    #[default]
    Armed,
    /// The limit was reached this cycle.
    Limited,
    /// No limit until the cycle ends.
    Overridden,
}

/// One SIM's guard: where it stands in its cycle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guard {
    /// The start of the cycle the rest is about.
    #[serde(default)]
    cycle: Option<Day>,
    #[serde(default)]
    warned: bool,
    #[serde(default)]
    phase: Phase,
    /// Mobile data is off because the limit took it down.
    #[serde(default)]
    down: bool,
}

/// What a client sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ok,
    /// At or past the warning, below the limit.
    Warning,
    /// The limit took mobile data down.
    Cut,
    /// The limit was reached and mobile data is still on: dmail did not
    /// turn it off, or not yet.
    Reached,
    /// Turned on after the limit, or "Turn on anyway": no limit until the
    /// cycle ends.
    Overridden,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Cut => "cut",
            Self::Reached => "reached",
            Self::Overridden => "overridden",
        }
    }
}

/// What the daemon must do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// The warning was reached at this total.
    Warn(u64),
    /// The limit was reached at this total: turn mobile data off.
    Cut(u64),
    /// Turn mobile data on: the limit took it down and holds it no more.
    Restore,
    /// Mobile data was turned on after the cut-off.
    Overridden,
    /// A new cycle started.
    NewCycle,
}

impl Guard {
    /// Moves to `cycle` if it is a new one.
    fn roll(&mut self, cycle: Day, out: &mut Vec<Action>) {
        if self.cycle == Some(cycle) {
            return;
        }
        if self.cycle.is_some() {
            out.push(Action::NewCycle);
        }
        // `down` stays: the next step turns data back on.
        *self = Self {
            cycle: Some(cycle),
            down: self.down,
            ..Self::default()
        };
    }

    /// What to do in cycle `cycle` with `total` used, given dmail's `data`
    /// (None while dmail is not on the bus).
    pub fn check(
        &mut self,
        limits: Limits,
        cycle: Day,
        total: u64,
        data: Option<Data>,
    ) -> Vec<Action> {
        let mut out = Vec::new();
        self.roll(cycle, &mut out);
        match self.phase {
            Phase::Limited => match data {
                Some(d) if !self.down && d.down() => self.down = true,
                Some(d) if self.down && d.enabled => {
                    self.down = false;
                    self.phase = Phase::Overridden;
                    out.push(Action::Overridden);
                }
                _ => {}
            },
            Phase::Armed if limits.limit > 0 && total >= limits.limit => {
                self.phase = Phase::Limited;
                self.warned = true;
                self.down = data.is_some_and(Data::down);
                out.push(Action::Cut(total));
            }
            Phase::Armed if limits.warning > 0 && total >= limits.warning && !self.warned => {
                self.warned = true;
                out.push(Action::Warn(total));
            }
            Phase::Armed | Phase::Overridden => {}
        }
        if self.down && self.phase != Phase::Limited {
            self.down = false;
            out.push(Action::Restore);
        }
        out
    }

    /// What a client sees in cycle `cycle` with `total` used.
    pub fn state(&self, limits: Limits, cycle: Day, total: u64) -> State {
        if self.cycle != Some(cycle) {
            return State::Ok.fresh(limits, total);
        }
        match self.phase {
            Phase::Overridden => State::Overridden,
            Phase::Limited if self.down => State::Cut,
            Phase::Limited => State::Reached,
            Phase::Armed => State::Ok.fresh(limits, total),
        }
    }

    /// Sets the warning; a new one above the total warns again.
    pub fn set_warning(&mut self, limits: &mut Limits, bytes: u64, total: u64) {
        limits.warning = bytes;
        if bytes == 0 || bytes > total {
            self.warned = false;
        }
    }

    /// Sets the limit. One above the total, or none, re-arms the cut-off
    /// and lets data back on if the limit took it down.
    pub fn set_limit(&mut self, limits: &mut Limits, bytes: u64, total: u64) {
        limits.limit = bytes;
        if bytes == 0 || bytes > total {
            self.rearm();
        }
    }

    /// "Add 1 GB": the limit is `bytes` above the total, or above the old
    /// limit if that is higher. Re-arms the cut-off.
    pub fn add_to_limit(&mut self, limits: &mut Limits, bytes: u64, total: u64) {
        limits.limit = limits.limit.max(total).saturating_add(bytes);
        self.rearm();
    }

    /// "Turn on anyway": no limit until the cycle ends.
    pub fn override_cycle(&mut self) {
        self.phase = Phase::Overridden;
    }

    /// Moves to `cycle` if it is a new one, before a setter.
    pub fn enter(&mut self, cycle: Day) {
        self.roll(cycle, &mut Vec::new());
    }

    fn rearm(&mut self) {
        self.phase = Phase::Armed;
    }

    /// The cut-off is armed: the daemon reads the link often near it.
    pub fn armed(&self, cycle: Day) -> bool {
        self.cycle != Some(cycle) || self.phase == Phase::Armed
    }
}

impl State {
    /// An armed guard's state from the total alone.
    fn fresh(self, limits: Limits, total: u64) -> Self {
        match self {
            Self::Ok | Self::Warning if limits.warning > 0 && total >= limits.warning => {
                Self::Warning
            }
            Self::Ok | Self::Warning => Self::Ok,
            other => other,
        }
    }
}

#[cfg(test)]
#[path = "guard_tests.rs"]
mod tests;
