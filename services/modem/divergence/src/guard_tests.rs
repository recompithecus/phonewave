//! The guard's rules. The cap cases are ported from mu300-traffic's
//! tests/test_traffic.py class Cap (MIT, Copyright (c) 2026 dikeckaan);
//! the rest follow the Data Saver design and the picked UI's states.

use super::*;

const GB: u64 = 1 << 30;
const ON: Option<Data> = Some(Data {
    enabled: true,
    up: true,
});
const OFF: Option<Data> = Some(Data {
    enabled: false,
    up: false,
});
/// Switched off, the session not yet down.
const STOPPING: Option<Data> = Some(Data {
    enabled: false,
    up: true,
});

fn dec() -> Day {
    Day::from_ymd(2026, 12, 1)
}

fn jan() -> Day {
    Day::from_ymd(2027, 1, 1)
}

fn limits(warning: u64, limit: u64) -> Limits {
    Limits { warning, limit }
}

#[test]
fn warning_once_then_cut_once() {
    let l = limits(8 * GB, 10 * GB);
    let mut g = Guard::default();
    assert_eq!(g.check(l, dec(), 3 * GB, ON), vec![]);
    assert_eq!(g.state(l, dec(), 3 * GB), State::Ok);
    assert_eq!(g.check(l, dec(), 8 * GB, ON), vec![Action::Warn(8 * GB)]);
    assert_eq!(g.check(l, dec(), 9 * GB, ON), vec![]);
    assert_eq!(g.state(l, dec(), 9 * GB), State::Warning);
    assert_eq!(g.check(l, dec(), 10 * GB, ON), vec![Action::Cut(10 * GB)]);
    // Until dmail has taken the link down, it is reached, not cut.
    assert_eq!(g.state(l, dec(), 10 * GB), State::Reached);
    assert_eq!(g.check(l, dec(), 10 * GB, STOPPING), vec![]);
    assert_eq!(g.state(l, dec(), 10 * GB), State::Reached);
    assert_eq!(g.check(l, dec(), 10 * GB, OFF), vec![]);
    assert_eq!(g.state(l, dec(), 10 * GB), State::Cut);
    assert_eq!(g.check(l, dec(), 10 * GB, OFF), vec![]);
}

#[test]
fn turned_back_on_by_hand_it_stays_on_for_the_cycle() {
    let l = limits(0, 10 * GB);
    let mut g = Guard::default();
    g.check(l, dec(), 10 * GB, ON);
    g.check(l, dec(), 10 * GB, OFF);
    // The tile, or Data1.SetEnabled(true) from anyone.
    assert_eq!(g.check(l, dec(), 10 * GB, ON), vec![Action::Overridden]);
    assert_eq!(g.state(l, dec(), 10 * GB), State::Overridden);
    assert_eq!(g.check(l, dec(), 15 * GB, ON), vec![]);
    assert_eq!(g.state(l, dec(), 15 * GB), State::Overridden);
}

#[test]
fn the_next_cycle_turns_data_back_on_only_if_the_limit_cut_it() {
    let l = limits(0, 10 * GB);
    let mut g = Guard::default();
    g.check(l, dec(), 10 * GB, ON);
    g.check(l, dec(), 10 * GB, OFF);
    assert_eq!(
        g.check(l, jan(), 0, OFF),
        vec![Action::NewCycle, Action::Restore]
    );
    assert_eq!(g.state(l, jan(), 0), State::Ok);
    assert_eq!(g.check(l, jan(), 0, ON), vec![]);
    // Data the user turned off stays off at the next cycle.
    let mut g = Guard::default();
    g.check(l, dec(), 1, OFF);
    assert_eq!(g.check(l, jan(), 0, OFF), vec![Action::NewCycle]);
}

#[test]
fn a_new_cycle_arms_again_after_an_override() {
    let l = limits(8 * GB, 10 * GB);
    let mut g = Guard::default();
    g.check(l, dec(), 10 * GB, ON);
    g.override_cycle();
    assert_eq!(g.check(l, dec(), 12 * GB, ON), vec![]);
    assert_eq!(
        g.check(l, jan(), 8 * GB, ON),
        vec![Action::NewCycle, Action::Warn(8 * GB)]
    );
    assert_eq!(g.check(l, jan(), 10 * GB, ON), vec![Action::Cut(10 * GB)]);
}

#[test]
fn raising_the_limit_or_removing_it_turns_data_back_on() {
    for new in [11 * GB, 0] {
        let mut l = limits(0, 10 * GB);
        let mut g = Guard::default();
        g.check(l, dec(), 10 * GB, ON);
        g.check(l, dec(), 10 * GB, OFF);
        g.set_limit(&mut l, new, 10 * GB);
        assert_eq!(
            g.check(l, dec(), 10 * GB, OFF),
            vec![Action::Restore],
            "{new}"
        );
        assert_eq!(g.state(l, dec(), 10 * GB), State::Ok);
    }
}

#[test]
fn a_limit_set_below_the_total_cuts_at_once() {
    let mut l = limits(0, 0);
    let mut g = Guard::default();
    g.check(l, dec(), 5 * GB, ON);
    g.set_limit(&mut l, 4 * GB, 5 * GB);
    assert_eq!(g.check(l, dec(), 5 * GB, ON), vec![Action::Cut(5 * GB)]);
}

#[test]
fn add_to_limit_rearms_and_turns_data_back_on() {
    let mut l = limits(8 * GB, 10 * GB);
    let mut g = Guard::default();
    g.check(l, dec(), 10 * GB, ON);
    g.check(l, dec(), 10 * GB, OFF);
    g.add_to_limit(&mut l, GB, 10 * GB);
    assert_eq!(l.limit, 11 * GB);
    assert_eq!(g.check(l, dec(), 10 * GB, OFF), vec![Action::Restore]);
    // dmail brings the session back: no override, the guard is armed.
    assert_eq!(g.check(l, dec(), 10 * GB, ON), vec![]);
    assert_eq!(g.state(l, dec(), 10 * GB), State::Warning);
    assert_eq!(g.check(l, dec(), 11 * GB, ON), vec![Action::Cut(11 * GB)]);
}

#[test]
fn add_to_limit_adds_to_the_total_when_it_is_past_the_limit() {
    // The count ran past the limit before the cut took effect.
    let mut l = limits(0, 10 * GB);
    let mut g = Guard::default();
    g.check(l, dec(), 10 * GB + 300, ON);
    g.add_to_limit(&mut l, GB, 10 * GB + 300);
    assert_eq!(l.limit, 11 * GB + 300);
    // Without a limit: from the total.
    let mut l = limits(0, 0);
    g.add_to_limit(&mut l, GB, 3 * GB);
    assert_eq!(l.limit, 4 * GB);
}

#[test]
fn turn_on_anyway_turns_data_on_and_holds_no_limit_until_the_cycle_ends() {
    let l = limits(0, 10 * GB);
    let mut g = Guard::default();
    g.check(l, dec(), 10 * GB, ON);
    g.check(l, dec(), 10 * GB, OFF);
    g.override_cycle();
    assert_eq!(g.check(l, dec(), 10 * GB, OFF), vec![Action::Restore]);
    assert_eq!(g.check(l, dec(), 10 * GB, ON), vec![]);
    assert_eq!(g.state(l, dec(), 20 * GB), State::Overridden);
    assert_eq!(g.check(l, dec(), 20 * GB, ON), vec![]);
}

#[test]
fn a_cut_that_did_not_take_the_link_down_stays_reached() {
    // dmail refused, or the session stayed up.
    let l = limits(0, 10 * GB);
    let mut g = Guard::default();
    g.check(l, dec(), 10 * GB, ON);
    assert_eq!(g.check(l, dec(), 11 * GB, ON), vec![]);
    assert_eq!(g.state(l, dec(), 11 * GB), State::Reached);
    // "Turn off" from the notification, then on again: an override.
    assert_eq!(g.check(l, dec(), 11 * GB, OFF), vec![]);
    assert_eq!(g.state(l, dec(), 11 * GB), State::Cut);
    assert_eq!(g.check(l, dec(), 11 * GB, ON), vec![Action::Overridden]);
}

#[test]
fn without_dmail_on_the_bus_nothing_is_concluded() {
    let l = limits(0, 10 * GB);
    let mut g = Guard::default();
    assert_eq!(g.check(l, dec(), 10 * GB, None), vec![Action::Cut(10 * GB)]);
    assert_eq!(g.check(l, dec(), 10 * GB, None), vec![]);
    assert_eq!(g.state(l, dec(), 10 * GB), State::Reached);
}

#[test]
fn a_new_warning_above_the_total_warns_again() {
    let mut l = limits(GB, 0);
    let mut g = Guard::default();
    assert_eq!(g.check(l, dec(), 2 * GB, ON), vec![Action::Warn(2 * GB)]);
    g.set_warning(&mut l, 3 * GB, 2 * GB);
    assert_eq!(g.state(l, dec(), 2 * GB), State::Ok);
    assert_eq!(g.check(l, dec(), 3 * GB, ON), vec![Action::Warn(3 * GB)]);
    // One below the total does not warn twice.
    g.set_warning(&mut l, GB, 3 * GB);
    assert_eq!(g.check(l, dec(), 3 * GB, ON), vec![]);
}

#[test]
fn the_state_of_a_cycle_not_yet_checked_comes_from_the_total() {
    let l = limits(8 * GB, 10 * GB);
    let mut g = Guard::default();
    g.check(l, dec(), 10 * GB, ON);
    g.check(l, dec(), 10 * GB, OFF);
    assert_eq!(g.state(l, jan(), 0), State::Ok);
    assert_eq!(g.state(l, jan(), 9 * GB), State::Warning);
    assert!(g.armed(jan()));
    assert!(!g.armed(dec()));
}

#[test]
fn the_guard_reads_back_from_json() {
    let l = limits(0, 10 * GB);
    let mut g = Guard::default();
    g.check(l, dec(), 10 * GB, ON);
    g.check(l, dec(), 10 * GB, OFF);
    let back: Guard = serde_json::from_str(&serde_json::to_string(&g).unwrap()).unwrap();
    assert_eq!(back, g);
    assert_eq!(
        serde_json::from_str::<Guard>("{}").unwrap(),
        Guard::default()
    );
}
