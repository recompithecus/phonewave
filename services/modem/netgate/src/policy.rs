use crate::clock::History;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub data_saver: bool,
    #[serde(default)]
    pub apps: BTreeMap<String, App>,
}
#[derive(Default)]
pub struct Apps {
    pub registered: HashMap<u64, String>,
    pub visible: HashSet<String>,
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct App {
    pub settings: Settings,
    pub history: History,
    pub notified: Option<i64>,
    #[serde(default)]
    override_cycle: Option<i64>,
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub mobile: bool,
    pub background: u8,
    pub limit: u64,
}
impl Policy {
    pub fn prune(&mut self, apps: &Apps, cycle: (i64, i64)) -> bool {
        let registered: HashSet<_> = apps.registered.values().collect();
        let before = self.apps.len();
        self.apps.retain(|id, app| {
            registered.contains(id)
                || app.settings != Settings::default()
                || app.override_cycle == Some(cycle.0)
                || app.history.counts(cycle) != [0, 0]
        });
        self.apps.len() != before
    }
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            mobile: true,
            background: 0,
            limit: 0,
        }
    }
}
impl Settings {
    pub fn exhausted(&self, bytes: u64) -> bool {
        self.limit != 0 && bytes >= self.limit
    }
    #[cfg(test)]
    pub fn stopped(&self, front: bool, saver: bool, bytes: u64) -> bool {
        self.state(front, saver, bytes, false).blocked()
    }
    fn state(&self, front: bool, saver: bool, bytes: u64, overridden: bool) -> State {
        if !self.mobile {
            State::Setting
        } else if self.exhausted(bytes) && !overridden {
            State::Limit
        } else if !front && self.background == 2 {
            State::Setting
        } else if !front && self.background == 0 && saver {
            State::Saver
        } else if overridden {
            State::Overridden
        } else {
            State::Running
        }
    }
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
#[repr(u8)]
pub enum State {
    Running = 0,
    Saver = 1,
    Setting = 2,
    Limit = 3,
    Overridden = 4,
}
impl State {
    pub fn blocked(self) -> bool {
        matches!(self, Self::Saver | Self::Setting | Self::Limit)
    }
}
impl App {
    pub fn set(&mut self, settings: Settings) {
        if self.settings.limit != settings.limit {
            self.override_cycle = None;
        }
        self.settings = settings;
    }
    pub fn lift(&mut self, start: i64, total: u64) -> bool {
        if !self.settings.exhausted(total) {
            return false;
        }
        self.override_cycle = Some(start);
        true
    }
    pub fn effective_limit(&self, start: i64) -> u64 {
        if self.override_cycle == Some(start) {
            0
        } else {
            self.settings.limit
        }
    }
    pub fn state(&self, start: i64, front: bool, saver: bool, total: u64) -> State {
        self.settings
            .state(front, saver, total, self.override_cycle == Some(start))
    }
    pub fn reached(&mut self, start: i64, total: u64) -> bool {
        if self.override_cycle != Some(start)
            && self.settings.exhausted(total)
            && self.notified != Some(start)
        {
            self.notified = Some(start);
            true
        } else {
            false
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rules() {
        let mut s = Settings::default();
        assert!(!s.stopped(false, false, 0));
        assert!(s.stopped(false, true, 0));
        assert!(!s.stopped(true, true, 0));
        s.background = 1;
        assert!(!s.stopped(false, true, 0));
        s.background = 2;
        assert!(s.stopped(false, false, 0));
        assert!(!s.stopped(true, true, 0));
        s.mobile = false;
        assert!(s.stopped(true, false, 0));
    }
    #[test]
    fn limit() {
        let mut a = App::default();
        a.settings.limit = 80;
        assert!(!a.settings.stopped(true, false, 79));
        assert!(a.settings.stopped(true, false, 80));
        assert!(a.reached(1, 80));
        assert!(!a.reached(1, 80));
        a.settings.limit = 81;
        assert!(!a.settings.stopped(true, false, 80));
        assert!(!a.settings.stopped(true, false, 0));
        assert!(a.reached(2, 81));
        a.settings.limit = 0;
        assert!(!a.settings.stopped(true, false, 81));
    }

    #[test]
    fn override_survives_restart_but_not_new_cycle_or_limit() {
        let mut app = App::default();
        app.settings.limit = 100;
        assert!(!app.lift(1, 99));
        assert!(app.lift(1, 100));
        let mut app: App = serde_json::from_slice(&serde_json::to_vec(&app).unwrap()).unwrap();
        assert_eq!(app.settings.limit, 100);
        assert_eq!(app.effective_limit(1), 0);
        assert_eq!(app.state(1, true, true, 120), State::Overridden);
        assert_eq!(app.state(1, false, true, 120), State::Saver);
        assert!(!app.reached(1, 120));
        assert_eq!(app.effective_limit(2), 100);
        assert_eq!(app.state(2, true, false, 100), State::Limit);
        app.set(Settings {
            limit: 110,
            ..Settings::default()
        });
        assert_eq!(app.state(1, true, false, 120), State::Limit);
    }

    #[test]
    fn forgets_empty_defaults_only_after_unregistering() {
        let mut p = Policy::default();
        p.apps.entry("proof".into()).or_default();
        let mut apps = Apps::default();
        apps.registered.insert(1, "proof".into());
        assert!(!p.prune(&apps, (1, 2)));
        apps.registered.clear();
        assert!(p.prune(&apps, (1, 2)));
        assert!(p.apps.is_empty());
    }
    #[test]
    fn keeps_custom_settings_without_traffic() {
        let mut p = Policy::default();
        p.apps.entry("off".into()).or_default().settings.mobile = false;
        p.apps
            .entry("always".into())
            .or_default()
            .settings
            .background = 1;
        p.apps.entry("limited".into()).or_default().settings.limit = 100;
        p.apps.entry("override".into()).or_default().override_cycle = Some(1);
        assert!(!p.prune(&Apps::default(), (1, 2)));
    }
    #[test]
    fn keeps_current_cycle_bytes() {
        let now = crate::clock::now();
        let mut p = Policy::default();
        p.apps
            .entry("mail".into())
            .or_default()
            .history
            .record(&now, 0, [0, 1]);
        assert!(!p.prune(&Apps::default(), now.cycle(None)));
    }
}
