//! Builds engines from the configured list and keeps them between
//! sessions, so a loaded model is not loaded again for the next dictation.

use std::collections::HashMap;
use std::path::PathBuf;

use std::sync::Arc;

use crate::chain::Entry;
use crate::config::{EngineEntry, EngineSpec};
use crate::engine::Engine;
use crate::keys::KeyResolver;
use crate::moonshine::{Moonshine, Size};
use crate::remote::Remote;

/// Where the on-device runtime and models are. The Nix package sets both.
#[derive(Clone, Debug)]
pub struct Paths {
    /// `libmoonshine.so`.
    pub library: PathBuf,
    /// A folder holding `medium-streaming-en/` and `small-streaming-en/`.
    pub models: PathBuf,
}

impl Paths {
    pub fn from_env() -> Self {
        let library = std::env::var_os("SPEECHD_MOONSHINE_LIB")
            .map(PathBuf::from)
            .or_else(|| option_env!("SPEECHD_MOONSHINE_LIB").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("libmoonshine.so"));
        let models = std::env::var_os("SPEECHD_MODELS")
            .map(PathBuf::from)
            .or_else(|| option_env!("SPEECHD_MODELS").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/usr/share/speechd/models"));
        Self { library, models }
    }

    pub fn model_dir(&self, size: Size) -> PathBuf {
        self.models.join(format!("{}-streaming-en", size.as_str()))
    }
}

pub struct Pool {
    paths: Paths,
    keys: Arc<dyn KeyResolver>,
    idle: HashMap<EngineEntry, Box<dyn Engine>>,
}

impl Pool {
    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn new(paths: Paths, keys: Arc<dyn KeyResolver>) -> Self {
        Self {
            paths,
            keys,
            idle: HashMap::new(),
        }
    }

    fn build(&self, entry: &EngineEntry) -> Box<dyn Engine> {
        match &entry.spec {
            EngineSpec::Moonshine { size, model_dir } => {
                let dir = model_dir
                    .clone()
                    .unwrap_or_else(|| self.paths.model_dir(*size));
                Box::new(Moonshine::new(self.paths.library.clone(), dir, *size))
            }
            EngineSpec::Remote {
                url,
                model,
                key,
                timeout_ms,
            } => Box::new(Remote::new(
                entry.name.clone(),
                url.clone(),
                model.clone(),
                key.clone(),
                *timeout_ms,
                Arc::clone(&self.keys),
            )),
        }
    }

    /// Engines for `list`, in order: kept ones where the entry is unchanged.
    /// Engines for entries no longer listed are dropped (their models freed).
    pub fn take(&mut self, list: &[EngineEntry]) -> Vec<Entry> {
        let mut out = Vec::with_capacity(list.len());
        for entry in list {
            let engine = self.idle.remove(entry).unwrap_or_else(|| self.build(entry));
            out.push(Entry {
                label: entry.name.clone(),
                engine,
            });
        }
        self.idle.clear();
        out
    }

    pub fn give_back(&mut self, list: Vec<EngineEntry>, entries: Vec<Entry>) {
        for (key, entry) in list.into_iter().zip(entries) {
            self.idle.insert(key, entry.engine);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    #[test]
    fn engines_are_kept_for_an_unchanged_entry_and_dropped_otherwise() {
        let mut pool = Pool::new(
            Paths {
                library: "/x.so".into(),
                models: "/m".into(),
            },
            Arc::new(crate::keys::StaticKeys::default()),
        );
        let list = config::default_list();
        let entries = pool.take(&list);
        assert_eq!(entries[0].label, "moonshine-medium");
        pool.give_back(list.clone(), entries);
        assert_eq!(pool.idle.len(), 1);
        let other = config::parse("[[engine]]\ntype = \"moonshine\"\nsize = \"small\"").unwrap();
        let entries = pool.take(&other);
        assert_eq!(entries[0].label, "moonshine-small");
        assert!(pool.idle.is_empty());
    }

    #[test]
    fn model_dirs_follow_the_size() {
        let paths = Paths {
            library: "/x.so".into(),
            models: "/m".into(),
        };
        assert_eq!(
            paths.model_dir(Size::Small),
            PathBuf::from("/m/small-streaming-en")
        );
    }
}
