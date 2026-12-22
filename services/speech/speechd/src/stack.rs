//! The stack one session runs: the configured entries, then every installed
//! model they do not name, kept to those that speak the session's language,
//! with a requested model first.

use crate::config::{EngineEntry, EngineSpec};
use crate::installed::Installed;
use crate::start_options::offers;
use crate::whisper;

/// The languages an entry transcribes (BCP 47 primary subtags).
pub fn languages(spec: &EngineSpec) -> Vec<String> {
    match spec {
        EngineSpec::Moonshine { .. } | EngineSpec::Remote { .. } => vec!["en".into()],
        EngineSpec::Whisper { languages, .. } if !languages.is_empty() => languages.clone(),
        EngineSpec::Whisper { .. } => whisper::LANGUAGES.iter().map(|l| (*l).to_owned()).collect(),
        EngineSpec::Vosk { languages, .. } | EngineSpec::Sherpa { languages, .. } => {
            languages.clone()
        }
    }
}

/// Configured entries first, then installed models not already listed.
pub fn combined(mut configured: Vec<EngineEntry>, installed: &[Installed]) -> Vec<EngineEntry> {
    for model in installed {
        if !configured.iter().any(|e| e.name == model.entry.name) {
            configured.push(model.entry.clone());
        }
    }
    configured
}

/// Every language some entry offers, in order of first appearance.
pub fn offered(list: &[EngineEntry]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in list {
        for language in languages(&entry.spec) {
            if !out.contains(&language) {
                out.push(language);
            }
        }
    }
    out
}

/// The entries for one session, or speech-v1's error code and message.
pub fn for_session(
    list: Vec<EngineEntry>,
    language: &str,
    model: Option<&str>,
) -> Result<Vec<EngineEntry>, (&'static str, String)> {
    let mut serving: Vec<EngineEntry> = list
        .into_iter()
        .filter(|e| {
            let langs = languages(&e.spec);
            offers(
                &langs.iter().map(String::as_str).collect::<Vec<_>>(),
                language,
            )
        })
        .collect();
    if let Some(model) = model {
        let at = serving
            .iter()
            .position(|e| e.name == model)
            .ok_or_else(|| {
                (
                    "no-language",
                    format!("model {model:?} is not offered for {language:?}"),
                )
            })?;
        let entry = serving.remove(at);
        serving.insert(0, entry);
    }
    if serving.is_empty() {
        return Err((
            "no-language",
            format!("no model offers language {language:?}"),
        ));
    }
    Ok(serving)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use std::path::PathBuf;

    fn whisper(name: &str, langs: &[&str]) -> Installed {
        Installed {
            id: name.into(),
            name: name.into(),
            folder: PathBuf::from("/m"),
            entry: EngineEntry {
                name: name.into(),
                spec: EngineSpec::Whisper {
                    model_path: PathBuf::from("/m/x.bin"),
                    languages: langs.iter().map(|l| (*l).to_owned()).collect(),
                },
            },
        }
    }

    fn names(list: &[EngineEntry]) -> Vec<&str> {
        list.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn installed_models_follow_the_configured_ones_once() {
        let list = combined(
            config::default_list(),
            &[
                whisper("whisper-base", &[]),
                whisper("moonshine-medium", &[]),
            ],
        );
        assert_eq!(names(&list), ["moonshine-medium", "whisper-base"]);
    }

    #[test]
    fn english_keeps_moonshine_first_and_german_goes_to_whisper() {
        let list = combined(config::default_list(), &[whisper("whisper-base", &[])]);
        assert_eq!(
            names(&for_session(list.clone(), "en", None).unwrap()),
            ["moonshine-medium", "whisper-base"]
        );
        assert_eq!(
            names(&for_session(list.clone(), "de-CH", None).unwrap()),
            ["whisper-base"]
        );
        assert_eq!(
            for_session(config::default_list(), "de", None)
                .unwrap_err()
                .0,
            "no-language"
        );
        let first = for_session(list.clone(), "en", Some("whisper-base")).unwrap();
        assert_eq!(names(&first), ["whisper-base", "moonshine-medium"]);
        assert_eq!(
            for_session(list, "de", Some("moonshine-medium"))
                .unwrap_err()
                .0,
            "no-language"
        );
    }

    #[test]
    fn offered_languages_are_the_union_in_order() {
        let list = combined(
            config::default_list(),
            &[whisper("whisper-fr", &["fr", "en"])],
        );
        assert_eq!(offered(&list), ["en", "fr"]);
        let all = combined(config::default_list(), &[whisper("whisper-base", &[])]);
        assert_eq!(offered(&all).len(), whisper::LANGUAGES.len());
    }
}
