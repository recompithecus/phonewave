//! Builds engines from the stack and keeps them between sessions, so a
//! loaded model is not loaded again for the next dictation.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::chain::Entry;
use crate::config::{EngineEntry, EngineSpec};
use crate::engine::Engine;
use crate::installed;
use crate::keys::KeyResolver;
use crate::moonshine::{Moonshine, Size};
use crate::remote::Remote;
use crate::sherpa::{SherpaOffline, SherpaOnline};
use crate::vosk::Vosk;
use crate::whisper::Whisper;

/// Where the on-device runtimes and models are. The Nix package sets the
/// libraries and the system models; user models live in `data`.
#[derive(Clone, Debug)]
pub struct Paths {
    /// `libmoonshine.so`.
    pub library: PathBuf,
    /// A folder holding `medium-streaming-en/` and `small-streaming-en/`.
    pub models: PathBuf,
    /// speechd's whisper.cpp shim, `libspeechd-whisper.so`.
    pub whisper: PathBuf,
    /// `libvosk.so`.
    pub vosk: PathBuf,
    /// speechd's sherpa-onnx shim, `libspeechd-sherpa.so`.
    pub sherpa: PathBuf,
    /// Models the user installed (`installed.rs`).
    pub data: PathBuf,
}

fn setting(name: &str, built: Option<&str>, fallback: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .or_else(|| built.map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(fallback))
}

impl Paths {
    pub fn from_env() -> Self {
        Self {
            library: setting(
                "SPEECHD_MOONSHINE_LIB",
                option_env!("SPEECHD_MOONSHINE_LIB"),
                "libmoonshine.so",
            ),
            models: setting(
                "SPEECHD_MODELS",
                option_env!("SPEECHD_MODELS"),
                "/usr/share/speechd/models",
            ),
            whisper: setting(
                "SPEECHD_WHISPER_LIB",
                option_env!("SPEECHD_WHISPER_LIB"),
                "/usr/lib/speechd/libspeechd-whisper.so",
            ),
            vosk: setting(
                "SPEECHD_VOSK_LIB",
                option_env!("SPEECHD_VOSK_LIB"),
                "libvosk.so",
            ),
            sherpa: setting(
                "SPEECHD_SHERPA_LIB",
                option_env!("SPEECHD_SHERPA_LIB"),
                "/usr/lib/speechd/libspeechd-sherpa.so",
            ),
            data: installed::default_dir(),
        }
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
    pub fn new(paths: Paths, keys: Arc<dyn KeyResolver>) -> Self {
        Self {
            paths,
            keys,
            idle: HashMap::new(),
        }
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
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
            EngineSpec::Whisper { model_path, .. } => Box::new(Whisper::new(
                entry.name.clone(),
                self.paths.whisper.clone(),
                model_path.clone(),
            )),
            EngineSpec::Vosk { model_dir, .. } => Box::new(Vosk::new(
                entry.name.clone(),
                self.paths.vosk.clone(),
                model_dir.clone(),
            )),
            // Unresolved folders never reach the pool (`stack::combined`).
            EngineSpec::Folder { dir } => Box::new(crate::engine::Missing(format!(
                "{}: not a model folder",
                dir.display()
            ))),
            EngineSpec::Sherpa { model, .. } if model.streaming => Box::new(SherpaOnline::new(
                entry.name.clone(),
                self.paths.sherpa.clone(),
                model.clone(),
            )),
            EngineSpec::Sherpa { model, .. } => Box::new(SherpaOffline::new(
                entry.name.clone(),
                self.paths.sherpa.clone(),
                model.clone(),
            )),
        }
    }

    /// Drops kept engines whose entry left the stack (frees their models).
    pub fn retain(&mut self, stack: &[EngineEntry]) {
        self.idle.retain(|entry, _| stack.contains(entry));
    }

    /// Engines for `list`, in order: kept ones where the entry is unchanged.
    pub fn take(&mut self, list: &[EngineEntry]) -> Vec<Entry> {
        list.iter()
            .map(|entry| {
                let engine = self.idle.remove(entry).unwrap_or_else(|| self.build(entry));
                Entry {
                    label: entry.name.clone(),
                    engine,
                }
            })
            .collect()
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

    fn paths() -> Paths {
        Paths {
            library: "/x.so".into(),
            models: "/m".into(),
            whisper: "/w.so".into(),
            vosk: "/v.so".into(),
            sherpa: "/s.so".into(),
            data: "/d".into(),
        }
    }

    #[test]
    fn engines_are_kept_while_their_entry_is_in_the_stack() {
        let mut pool = Pool::new(paths(), Arc::new(crate::keys::StaticKeys::default()));
        let list = config::default_list();
        let entries = pool.take(&list);
        assert_eq!(entries[0].label, "moonshine-medium");
        pool.give_back(list.clone(), entries);
        assert_eq!(pool.idle.len(), 1);
        pool.retain(&list);
        assert_eq!(pool.idle.len(), 1);
        let other = config::parse("[[engine]]\ntype = \"moonshine\"\nsize = \"small\"").unwrap();
        pool.retain(&other);
        assert!(pool.idle.is_empty());
        assert_eq!(pool.take(&other)[0].label, "moonshine-small");
    }

    #[test]
    fn model_dirs_follow_the_size() {
        assert_eq!(
            paths().model_dir(Size::Small),
            PathBuf::from("/m/small-streaming-en")
        );
    }
}
