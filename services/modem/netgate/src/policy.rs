use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub data_saver: bool,
    #[serde(default)]
    pub notified: BTreeSet<String>,
    pub unrestricted: BTreeSet<String>,
}

#[derive(Default)]
pub struct Apps {
    pub registered: HashMap<u64, String>,
    pub foreground: String,
}

impl Policy {
    pub fn blocked(&self, apps: &Apps) -> BTreeSet<u64> {
        apps.registered
            .iter()
            .filter_map(|(&id, app)| {
                (self.data_saver && app != &apps.foreground && !self.unrestricted.contains(app))
                    .then_some(id)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn focus_and_exceptions_cover_all_instances() {
        let apps = Apps {
            registered: HashMap::from([
                (5, "mail".into()),
                (6, "mail".into()),
                (7, "chat".into()),
                (8, "news".into()),
            ]),
            foreground: "mail".into(),
        };
        let mut policy = Policy::default();
        assert!(policy.blocked(&apps).is_empty());
        policy.data_saver = true;
        assert_eq!(policy.blocked(&apps), BTreeSet::from([7, 8]));
        policy.unrestricted.insert("chat".into());
        assert_eq!(policy.blocked(&apps), BTreeSet::from([8]));
        assert_eq!(
            policy.blocked(&Apps {
                foreground: String::new(),
                ..apps
            }),
            BTreeSet::from([5, 6, 8])
        );
        assert!(policy.blocked(&Apps::default()).is_empty());
    }
}
