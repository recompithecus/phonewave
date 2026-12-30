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
}

pub fn slice(uid: u32) -> PathBuf {
    format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice").into()
}

pub fn resolve(uid: u32, paths: HashMap<String, String>, foreground: String) -> Result<Apps> {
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
        foreground,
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
            },
            ring,
        ))
    }

    pub fn release(&mut self) {
        self.attachment = None;
        self.apps = Apps::default();
    }

    pub fn report(&mut self, uid: u32, apps: Apps, policy: &Policy) -> Result<()> {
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
        self.replace("gated", &policy.blocked(&apps))?;
        self.apps = apps;
        Ok(())
    }

    pub fn set_links(&mut self, links: &BTreeSet<u32>) -> Result<()> {
        self.replace("metered", links)
    }
    pub fn set_policy(&mut self, policy: &Policy) -> Result<()> {
        self.replace("gated", &policy.blocked(&self.apps))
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
