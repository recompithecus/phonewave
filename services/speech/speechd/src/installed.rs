//! Models the user installed: `<data dir>/models/<id>/model.toml` plus the
//! model's files. speechd appends each one to the engine stack after the
//! configured entries, so a German Whisper model serves German without any
//! engines.toml. `DownloadModel` writes these folders; a folder can also be
//! made by hand.
//!
//! ```toml
//! engine = "whisper"                     # whisper, moonshine, vosk or sherpa
//! name = "Whisper Base (multilingual)"
//! file = "ggml-base.bin"                 # whisper: the model file in the folder
//! # size = "small"                      # moonshine: the folder is the model
//! languages = []                         # empty: all the engine's languages
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::config::{EngineEntry, EngineSpec};
use crate::moonshine::Size;

pub const MANIFEST: &str = "model.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    engine: String,
    name: String,
    file: Option<String>,
    size: Option<String>,
    #[serde(default)]
    languages: Vec<String>,
    // sherpa-onnx transducers
    #[serde(default)]
    streaming: bool,
    #[serde(default)]
    model_type: String,
    encoder: Option<String>,
    decoder: Option<String>,
    joiner: Option<String>,
    tokens: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub entry: EngineEntry,
    pub folder: PathBuf,
}

/// `$XDG_DATA_HOME/speechd/models`, or `SPEECHD_DATA_DIR/models`.
pub fn default_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SPEECHD_DATA_DIR") {
        return PathBuf::from(dir).join("models");
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("speechd/models")
}

/// Reads one model folder (its manifest and files).
pub fn read(folder: &Path) -> Result<Installed, String> {
    let id = folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("no folder name")?;
    let text = std::fs::read_to_string(folder.join(MANIFEST)).map_err(|e| e.to_string())?;
    let m: Manifest = toml::from_str(&text).map_err(|e| e.to_string())?;
    let spec = match m.engine.as_str() {
        "whisper" => {
            let file = folder.join(m.file.as_deref().ok_or("whisper needs file")?);
            if !file.is_file() {
                return Err(format!("{} is missing", file.display()));
            }
            EngineSpec::Whisper {
                model_path: file,
                languages: m.languages,
            }
        }
        "moonshine" => {
            let size = m
                .size
                .as_deref()
                .and_then(Size::parse)
                .ok_or("moonshine needs size small or medium")?;
            if !folder.join("tokenizer.bin").is_file() {
                return Err(format!("{} has no tokenizer.bin", folder.display()));
            }
            EngineSpec::Moonshine {
                size,
                model_dir: Some(folder.to_owned()),
            }
        }
        "sherpa" => {
            let need =
                |f: &Option<String>, what: &str| f.clone().ok_or(format!("sherpa needs {what}"));
            let model = crate::sherpa::Model {
                dir: folder.to_owned(),
                streaming: m.streaming,
                model_type: m.model_type.clone(),
                files: [
                    need(&m.encoder, "encoder")?,
                    need(&m.decoder, "decoder")?,
                    need(&m.joiner, "joiner")?,
                    need(&m.tokens, "tokens")?,
                ],
            };
            if !model.is_installed() {
                return Err(format!("{} is missing a model file", folder.display()));
            }
            if m.languages.is_empty() {
                return Err("sherpa needs languages".into());
            }
            EngineSpec::Sherpa {
                model,
                languages: m.languages,
            }
        }
        "vosk" => {
            if !crate::vosk::is_model_dir(folder) {
                return Err(format!("{} has no final.mdl", folder.display()));
            }
            if m.languages.is_empty() {
                return Err("vosk needs languages".into());
            }
            EngineSpec::Vosk {
                model_dir: folder.to_owned(),
                languages: m.languages,
            }
        }
        other => return Err(format!("unknown engine {other:?}")),
    };
    Ok(Installed {
        entry: EngineEntry {
            name: id.clone(),
            spec,
        },
        id,
        name: m.name,
        folder: folder.to_owned(),
    })
}

/// Every complete model folder, sorted by id. Broken folders are skipped.
pub fn scan(dir: &Path) -> Vec<Installed> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<Installed> = entries
        .flatten()
        .filter(|e| e.path().join(MANIFEST).is_file())
        .filter_map(|e| match read(&e.path()) {
            Ok(m) => Some(m),
            Err(why) => {
                eprintln!("speechd: skipping model {}: {why}", e.path().display());
                None
            }
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_folders_are_found_and_broken_ones_skipped() {
        let dir = std::env::temp_dir().join(format!("speechd-installed-{}", std::process::id()));
        let good = dir.join("whisper-base");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(good.join("ggml-base.bin"), b"x").unwrap();
        std::fs::write(
            good.join(MANIFEST),
            "engine = \"whisper\"\nname = \"Whisper Base\"\nfile = \"ggml-base.bin\"\n",
        )
        .unwrap();
        let missing = dir.join("whisper-small");
        std::fs::create_dir_all(&missing).unwrap();
        std::fs::write(
            missing.join(MANIFEST),
            "engine = \"whisper\"\nname = \"S\"\nfile = \"gone.bin\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("half-downloaded")).unwrap();

        let found = scan(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "whisper-base");
        assert_eq!(found[0].entry.name, "whisper-base");
        assert!(
            matches!(&found[0].entry.spec, EngineSpec::Whisper { languages, .. } if languages.is_empty())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_folder_is_no_models() {
        assert!(scan(Path::new("/nonexistent/speechd")).is_empty());
    }
}
