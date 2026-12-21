//! What speechd offers on speech-v1's `Languages` and `Models`: one model
//! per engine entry that can serve now. Downloads are not speechd's yet, so
//! every listed model is `ready`; an on-device entry without its files is
//! left out.

use crate::config::{EngineEntry, EngineSpec};
use crate::installed::Installed;
use crate::pool::Paths;
use crate::stack::languages;

#[derive(Clone, Debug, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub languages: Vec<String>,
    pub size: Option<u64>,
    pub on_device: bool,
}

fn folder_size(dir: &std::path::Path) -> Option<u64> {
    let entries = std::fs::read_dir(dir).ok()?;
    Some(
        entries
            .flatten()
            .filter_map(|e| std::fs::metadata(e.path()).ok())
            .map(|m| m.len())
            .sum(),
    )
}

pub fn models(paths: &Paths, list: &[EngineEntry], installed: &[Installed]) -> Vec<ModelInfo> {
    list.iter()
        .filter_map(|entry| match &entry.spec {
            EngineSpec::Moonshine { size, model_dir } => {
                let dir = model_dir.clone().unwrap_or_else(|| paths.model_dir(*size));
                dir.join("tokenizer.bin").is_file().then(|| ModelInfo {
                    id: entry.name.clone(),
                    name: format!("Moonshine {} (English, streaming)", capital(size.as_str())),
                    languages: languages(&entry.spec),
                    size: folder_size(&dir),
                    on_device: true,
                })
            }
            EngineSpec::Remote { url, model, .. } => Some(ModelInfo {
                id: entry.name.clone(),
                name: model.clone().unwrap_or_else(|| url.clone()),
                languages: languages(&entry.spec),
                size: None,
                on_device: false,
            }),
            EngineSpec::Whisper { model_path, .. } => model_path.is_file().then(|| ModelInfo {
                id: entry.name.clone(),
                name: installed
                    .iter()
                    .find(|m| m.id == entry.name)
                    .map_or_else(|| format!("Whisper {}", entry.name), |m| m.name.clone()),
                languages: languages(&entry.spec),
                size: std::fs::metadata(model_path).ok().map(|m| m.len()),
                on_device: true,
            }),
        })
        .collect()
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    #[test]
    fn lists_installed_moonshine_and_remote_entries() {
        let dir = std::env::temp_dir().join(format!("speechd-catalog-{}", std::process::id()));
        let medium = dir.join("medium-streaming-en");
        std::fs::create_dir_all(&medium).unwrap();
        std::fs::write(medium.join("tokenizer.bin"), [0u8; 10]).unwrap();
        std::fs::write(medium.join("encoder.ort"), [0u8; 90]).unwrap();
        let paths = Paths {
            library: "/x.so".into(),
            models: dir.clone(),
            whisper: "/w.so".into(),
            data: "/d".into(),
        };
        let list = config::parse(
            "[[engine]]\nname = \"aka\"\ntype = \"remote\"\nurl = \"http://aka:8178/v1/audio/transcriptions\"\nmodel = \"large-v3-turbo\"\n\
             [[engine]]\ntype = \"moonshine\"\nsize = \"medium\"\n\
             [[engine]]\ntype = \"moonshine\"\nsize = \"small\"\n",
        )
        .unwrap();
        let got = models(&paths, &list, &[]);
        let ids: Vec<_> = got.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            ["aka", "moonshine-medium"],
            "small has no files, so it is left out"
        );
        assert_eq!(got[1].size, Some(100));
        assert!(got[1].on_device && !got[0].on_device);
        assert_eq!(got[0].name, "large-v3-turbo");
        assert_eq!(got[1].name, "Moonshine Medium (English, streaming)");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
