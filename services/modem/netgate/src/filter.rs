use crate::policy::{Apps, Policy};
use anyhow::{Result, ensure};
use aya::{
    Ebpf,
    maps::HashMap as Map,
    programs::{CgroupAttachMode, CgroupSkb, CgroupSkbAttachType},
};
use aya::{
    maps::{MapData, RingBuf},
    programs::cgroup_skb::CgroupSkbLink,
};
use std::{
    collections::{BTreeSet, HashMap},
    fs::File,
    os::unix::fs::MetadataExt,
    path::PathBuf,
};

pub struct Filter {
    bpf: Ebpf,
    attachment: Option<(u64, Vec<CgroupSkbLink>)>,
    pub apps: Apps,
    slots: HashMap<String, (u64, [u64; 2])>,
}

pub fn slice(uid: u32) -> PathBuf {
    format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice").into()
}

pub fn resolve(uid: u32, paths: HashMap<String, String>, visible: Vec<String>) -> Result<Apps> {
    ensure!(paths.len() <= 4096, "too many scopes");
    let mut registered = HashMap::new();
    let root = slice(uid);
    for (path, app) in paths {
        ensure!(
            !app.is_empty()
                && path.split('/').count() <= 2
                && path.split('/').all(|p| !matches!(p, "" | "." | "..")),
            "expected a level 5 or 6 directory relative to app.slice and a nonempty app ID"
        );
        let meta = root.join(path).metadata()?;
        ensure!(meta.is_dir(), "not a cgroup");
        registered.insert(meta.ino(), app);
    }
    Ok(Apps {
        registered,
        visible: visible.into_iter().collect(),
    })
}

impl Filter {
    pub fn load() -> Result<(Self, RingBuf<MapData>)> {
        let mut bpf = Ebpf::load(aya::include_bytes_aligned!(concat!(
            env!("OUT_DIR"),
            "/filter.o"
        )))?;
        let ring = RingBuf::try_from(bpf.take_map("drops").unwrap())?;
        for name in ["incoming", "outgoing"] {
            let program: &mut CgroupSkb = bpf.program_mut(name).unwrap().try_into()?;
            program.load()?;
        }
        Ok((
            Self {
                bpf,
                apps: Apps::default(),
                attachment: None,
                slots: HashMap::new(),
            },
            ring,
        ))
    }

    pub fn release(&mut self) {
        self.attachment = None;
        self.apps = Apps::default();
    }

    pub fn report(&mut self, uid: u32, apps: Apps) -> Result<()> {
        let dir = File::open(slice(uid))?;
        let slice = dir.metadata()?.ino();
        if self
            .attachment
            .as_ref()
            .is_none_or(|(old, _)| *old != slice)
        {
            let mut links = Vec::new();
            for (name, direction) in [
                ("incoming", CgroupSkbAttachType::Ingress),
                ("outgoing", CgroupSkbAttachType::Egress),
            ] {
                let program: &mut CgroupSkb = self.bpf.program_mut(name).unwrap().try_into()?;
                let id = program.attach(&dir, direction, CgroupAttachMode::Single)?;
                links.push(program.take_link(id)?);
            }
            self.attachment = Some((slice, links));
        }
        let mut counts = Map::<_, u64, [u64; 2]>::try_from(self.bpf.map_mut("counts").unwrap())?;
        for name in apps.registered.values() {
            if !self.slots.contains_key(name) {
                let token = self.slots.len() as u64 + 1;
                counts.insert(token, [0; 2], 0)?;
                self.slots.insert(name.clone(), (token, [0; 2]));
            }
        }
        self.apps = apps;
        Ok(())
    }

    pub fn set_links(&mut self, links: &BTreeSet<u32>) -> Result<()> {
        self.replace("metered", links)
    }
    pub fn collect(
        &mut self,
        policy: &mut Policy,
        now: &crate::clock::Now,
        elapsed: u64,
    ) -> Result<bool> {
        let counts = Map::<_, u64, [u64; 2]>::try_from(self.bpf.map("counts").unwrap())?;
        let mut changed = false;
        for (id, app) in &mut policy.apps {
            let mut bytes = [0; 2];
            if let Some((token, last)) = self.slots.get_mut(id) {
                let [front, total] = counts.get(token, 0)?;
                let current = [front, total.saturating_sub(front)];
                for i in 0..2 {
                    bytes[i] = current[i].saturating_sub(last[i]);
                }
                *last = current;
            }
            changed |= app.history.record(now, elapsed, bytes);
        }
        Ok(changed)
    }
    pub fn apply(&mut self, policy: &Policy, cycle: (i64, i64)) -> Result<()> {
        let mut rules = Map::<_, u64, [u64; 4]>::try_from(self.bpf.map_mut("rules").unwrap())?;
        for key in rules.keys().collect::<Result<Vec<_>, _>>()? {
            if !self.apps.registered.contains_key(&key) {
                rules.remove(&key)?;
            }
        }
        for (&scope, id) in &self.apps.registered {
            let (token, last) = self.slots[id];
            let app = &policy.apps[id];
            let limit = app.effective_limit(cycle.0);
            let front = self.apps.visible.contains(id);
            let [f, b] = app.history.counts(cycle);
            let total = f.saturating_add(b);
            let stop = app
                .state(cycle.0, front, policy.data_saver, total)
                .blocked();
            // Absolute threshold in the live counter, including all scopes of this app.
            let ceiling = if limit == 0 {
                u64::MAX
            } else {
                last[0]
                    .saturating_add(last[1])
                    .saturating_add(limit.saturating_sub(total))
            };
            let rule = [token, front as u64, stop as u64, ceiling];
            if rules.get(&scope, 0).ok() != Some(rule) {
                rules.insert(scope, rule, 0)?;
            }
        }
        Ok(())
    }
    fn replace<K: aya::Pod + Ord>(&mut self, name: &str, wanted: &BTreeSet<K>) -> Result<()> {
        let mut map = Map::<_, K, u8>::try_from(self.bpf.map_mut(name).unwrap())?;
        let old = map.keys().collect::<Result<BTreeSet<_>, _>>()?;
        for key in old.difference(wanted) {
            map.remove(key)?;
        }
        for key in wanted.difference(&old) {
            map.insert(*key, 0, 0)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Settings;

    #[test]
    fn split_view_keeps_both_apps_in_front_with_limits() {
        let apps = resolve(1000, HashMap::new(), vec!["mail".into(), "chat".into()]).unwrap();
        let settings = Settings {
            limit: 100,
            ..Settings::default()
        };
        for id in ["mail", "chat"] {
            let front = apps.visible.contains(id);
            assert!(!settings.stopped(front, true, 99));
            assert!(settings.stopped(front, true, 100));
        }
        assert!(settings.stopped(apps.visible.contains("news"), true, 0));
    }
}
