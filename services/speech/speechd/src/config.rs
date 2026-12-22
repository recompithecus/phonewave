//! The engine list: an ordered stack of engine entries speechd tries in turn.
//!
//! Read from `$XDG_CONFIG_HOME/speechd/engines.toml` at every `Start`, so a
//! change applies to the next dictation. Without the file the list is one
//! on-device Moonshine Medium entry. Keys never sit in this file: a remote
//! entry names its key in the secret store (`key = "secret-service:..."`).
//!
//! ```toml
//! [[engine]]
//! name = "gpu-host"
//! type = "remote"
//! url = "http://speech.example:8000/v1/audio/transcriptions"
//! model = "whisper-large-v3-turbo"
//! key = "secret-service:speechd/gpu-host"
//! timeout_ms = 8000
//!
//! [[engine]]
//! name = "phone"
//! type = "moonshine"
//! size = "medium"
//! ```

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::moonshine::Size;

/// Where a remote entry's API key lives. Only the reference is stored.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SecretRef {
    /// A Secret Service item with attributes `service` and `account`,
    /// written `secret-service:<service>/<account>`.
    SecretService { service: String, account: String },
}

impl SecretRef {
    pub fn parse(value: &str) -> Result<Self, String> {
        let rest = value.strip_prefix("secret-service:").ok_or_else(|| {
            format!("key {value:?}: only secret-service:<service>/<account> refs are allowed")
        })?;
        match rest.split_once('/') {
            Some((service, account)) if !service.is_empty() && !account.is_empty() => {
                Ok(Self::SecretService {
                    service: service.into(),
                    account: account.into(),
                })
            }
            _ => Err(format!(
                "key {value:?}: expected secret-service:<service>/<account>"
            )),
        }
    }
}

/// One entry of the stack, as configured.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum EngineSpec {
    Moonshine {
        size: Size,
        model_dir: Option<PathBuf>,
    },
    Remote {
        url: String,
        model: Option<String>,
        key: Option<SecretRef>,
        timeout_ms: u64,
    },
    /// A whisper.cpp ggml model. `languages` empty means all of Whisper's.
    Whisper {
        model_path: PathBuf,
        languages: Vec<String>,
    },
    /// A Vosk model folder, for the languages it was trained on.
    Vosk {
        model_dir: PathBuf,
        languages: Vec<String>,
    },
    /// A model folder with its own `model.toml` (as `installed.rs` reads):
    /// the system ships its default models this way. The stack resolves it
    /// into the folder's engine.
    Folder { dir: PathBuf },
    /// A sherpa-onnx transducer (Parakeet, Zipformer, Nemotron); from an
    /// installed model's manifest.
    Sherpa {
        model: crate::sherpa::Model,
        languages: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EngineEntry {
    /// Unique label, sent on D-Bus as the engine that served the text.
    pub name: String,
    pub spec: EngineSpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    engine: Vec<RawEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
struct RawEntry {
    name: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    size: Option<String>,
    model_dir: Option<PathBuf>,
    url: Option<String>,
    model: Option<String>,
    key: Option<String>,
    timeout_ms: Option<u64>,
    model_path: Option<PathBuf>,
    languages: Option<Vec<String>>,
}

pub const DEFAULT_REMOTE_TIMEOUT_MS: u64 = 8000;

/// Where the speech engine list comes from: the one seam to change when
/// the list moves (to the shared AI provider registry, ~/ai-providers-alignment.md).
/// The rest of speechd only calls `Source::engines`.
#[derive(Clone, Debug)]
pub enum Source {
    /// The first `engines.toml` that exists, in order (the user's, then the
    /// system's); none gives `default_list`.
    EnginesToml(Vec<PathBuf>),
}

impl Source {
    /// The source speechd uses when nothing else is configured.
    pub fn from_env() -> Self {
        Self::EnginesToml(search_path())
    }

    /// The engine stack in fallback order, read fresh at every Start.
    pub fn engines(&self) -> Result<Vec<EngineEntry>, String> {
        match self {
            Self::EnginesToml(paths) => match paths.iter().find(|p| p.exists()) {
                Some(path) => load(path),
                None => Ok(default_list()),
            },
        }
    }
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("speechd/engines.toml")
}

/// The user's `engines.toml`, then one in each `XDG_CONFIG_DIRS` folder
/// (`/etc/xdg` when unset), where the system can set the stack.
pub fn search_path() -> Vec<PathBuf> {
    let dirs = std::env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|d| !d.is_empty());
    let dirs = dirs.unwrap_or_else(|| "/etc/xdg".into());
    let mut out = vec![default_path()];
    out.extend(
        dirs.split(':')
            .filter(|d| !d.is_empty())
            .map(|d| PathBuf::from(d).join("speechd/engines.toml")),
    );
    out
}

pub fn default_list() -> Vec<EngineEntry> {
    vec![EngineEntry {
        name: "moonshine-medium".into(),
        spec: EngineSpec::Moonshine {
            size: Size::Medium,
            model_dir: None,
        },
    }]
}

/// Reads the list; a missing file gives the default list.
pub fn load(path: &Path) -> Result<Vec<EngineEntry>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default_list()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn parse(text: &str) -> Result<Vec<EngineEntry>, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    if file.engine.is_empty() {
        return Err("no [[engine]] entries".into());
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(file.engine.len());
    for (index, raw) in file.engine.into_iter().enumerate() {
        let entry = entry(index, raw)?;
        if !seen.insert(entry.name.clone()) {
            return Err(format!("engine name {:?} is used twice", entry.name));
        }
        out.push(entry);
    }
    Ok(out)
}

fn entry(index: usize, raw: RawEntry) -> Result<EngineEntry, String> {
    let at = |field: &str| format!("engine {}: {field}", index + 1);
    let spec = match raw.kind.as_str() {
        "moonshine" => {
            let size = raw.size.as_deref().unwrap_or("medium");
            let size = Size::parse(size).ok_or_else(|| at("size must be medium or small"))?;
            if raw.url.is_some() || raw.key.is_some() || raw.model.is_some() {
                return Err(at("url, model and key are for remote entries"));
            }
            EngineSpec::Moonshine {
                size,
                model_dir: raw.model_dir,
            }
        }
        "remote" => {
            let url = raw.url.ok_or_else(|| at("remote needs url"))?;
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(at("url must be http:// or https://"));
            }
            let key = raw.key.as_deref().map(SecretRef::parse).transpose()?;
            let timeout_ms = raw.timeout_ms.unwrap_or(DEFAULT_REMOTE_TIMEOUT_MS);
            EngineSpec::Remote {
                url,
                model: raw.model,
                key,
                timeout_ms,
            }
        }
        "whisper" => {
            let model_path = raw
                .model_path
                .ok_or_else(|| at("whisper needs model_path"))?;
            if raw.url.is_some() || raw.key.is_some() {
                return Err(at("url and key are for remote entries"));
            }
            EngineSpec::Whisper {
                model_path,
                languages: raw.languages.unwrap_or_default(),
            }
        }
        "model" => EngineSpec::Folder {
            dir: raw
                .model_dir
                .ok_or_else(|| at("model needs model_dir (a folder with model.toml)"))?,
        },
        "vosk" => {
            let model_dir = raw.model_dir.ok_or_else(|| at("vosk needs model_dir"))?;
            let languages = raw.languages.ok_or_else(|| at("vosk needs languages"))?;
            EngineSpec::Vosk {
                model_dir,
                languages,
            }
        }
        other => {
            return Err(at(&format!(
                "unknown type {other:?} (moonshine, remote, whisper, vosk, model)"
            )));
        }
    };
    let name = raw.name.unwrap_or_else(|| match &spec {
        EngineSpec::Moonshine { size, .. } => format!("moonshine-{}", size.as_str()),
        EngineSpec::Remote { .. } => format!("remote-{}", index + 1),
        EngineSpec::Whisper { model_path, .. } => format!(
            "whisper-{}",
            model_path.file_stem().map_or("model".into(), |s| s
                .to_string_lossy()
                .trim_start_matches("ggml-")
                .to_owned())
        ),
        EngineSpec::Vosk { languages, .. } => format!("vosk-{}", languages.join("-")),
        EngineSpec::Sherpa { .. } => format!("sherpa-{}", index + 1),
        EngineSpec::Folder { dir } => dir.file_name().map_or(format!("model-{}", index + 1), |n| {
            n.to_string_lossy().into_owned()
        }),
    });
    Ok(EngineEntry { name, spec })
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
