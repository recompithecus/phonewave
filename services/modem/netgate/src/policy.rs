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
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    pub mobile: bool,
    pub background: u8,
    pub limit: u64,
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
    pub fn stopped(&self, front: bool, saver: bool, bytes: u64) -> bool {
        !self.mobile
            || self.exhausted(bytes)
            || (!front
                && match self.background {
                    1 => false,
                    2 => true,
                    _ => saver,
                })
    }
}
impl App {
    pub fn reached(&mut self, start: i64, total: u64) -> bool {
        if self.settings.exhausted(total) && self.notified != Some(start) {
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
}
