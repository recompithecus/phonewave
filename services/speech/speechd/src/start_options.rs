//! speech-v1's `Start` options. Unknown keys are ignored (the contract can
//! grow without breaking providers); a known key with a wrong type or value
//! is refused.

use std::collections::HashMap;
use std::time::Duration;

use zbus::zvariant::{OwnedValue, Value};

use crate::session::{Mode, Options};

#[derive(Clone, Debug, Default)]
pub struct StartOptions {
    pub session: Options,
    /// BCP 47; empty means the provider's default.
    pub language: String,
    /// A model id from `Models` to try first.
    pub model: Option<String>,
    /// Ask for punctuated text. Moonshine and Whisper punctuate already.
    pub punctuation: bool,
}

fn text(key: &str, value: &OwnedValue) -> Result<String, String> {
    match &**value {
        Value::Str(s) => Ok(s.to_string()),
        _ => Err(format!("{key} must be a string")),
    }
}

fn flag(key: &str, value: &OwnedValue) -> Result<bool, String> {
    bool::try_from(value).map_err(|_| format!("{key} must be a boolean"))
}

fn millis(
    key: &str,
    value: &OwnedValue,
    range: std::ops::RangeInclusive<u32>,
) -> Result<Duration, String> {
    let ms = u32::try_from(value).map_err(|_| format!("{key} must be a u32 (milliseconds)"))?;
    if !range.contains(&ms) {
        return Err(format!("{key} = {ms} is out of range"));
    }
    Ok(Duration::from_millis(ms.into()))
}

pub fn parse(options: &HashMap<String, OwnedValue>) -> Result<StartOptions, String> {
    let mut out = StartOptions {
        punctuation: true,
        ..StartOptions::default()
    };
    for (key, value) in options {
        match key.as_str() {
            "mode" => {
                let mode = text(key, value)?;
                out.session.mode = Mode::parse(&mode)
                    .ok_or(format!("mode {mode:?}: automatic, manual or one-sentence"))?;
            }
            "language" => out.language = text(key, value)?,
            "model" => out.model = Some(text(key, value)?).filter(|m| !m.is_empty()),
            "partials" => out.session.partials = flag(key, value)?,
            "punctuation" => out.punctuation = flag(key, value)?,
            "silence_timeout_ms" => out.session.silence = millis(key, value, 1000..=u32::MAX)?,
            // speechd's own: how often the engine runs over new audio.
            "partial_interval_ms" => out.session.interval = millis(key, value, 50..=2000)?,
            _ => {}
        }
    }
    Ok(out)
}

/// True when a BCP 47 tag asks for one of `offered` (`en-GB` matches `en`).
pub fn offers(offered: &[&str], language: &str) -> bool {
    let primary = language
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    offered
        .iter()
        .any(|o| o.eq_ignore_ascii_case(language) || o.eq_ignore_ascii_case(&primary))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(pairs: &[(&str, Value<'_>)]) -> HashMap<String, OwnedValue> {
        pairs
            .iter()
            .map(|(k, v)| {
                (
                    (*k).to_owned(),
                    OwnedValue::try_from(v.try_clone().unwrap()).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn defaults_follow_the_contract() {
        let o = parse(&HashMap::new()).unwrap();
        assert_eq!(o.session.mode, Mode::Automatic);
        assert!(o.session.partials && o.punctuation);
        assert_eq!(o.session.silence, Duration::from_secs(8));
        assert_eq!(o.language, "");
        assert_eq!(o.model, None);
    }

    #[test]
    fn every_contract_key_is_read() {
        let o = parse(&opts(&[
            ("mode", Value::from("one-sentence")),
            ("language", Value::from("en-GB")),
            ("model", Value::from("moonshine-small")),
            ("partials", Value::Bool(false)),
            ("punctuation", Value::Bool(false)),
            ("silence_timeout_ms", Value::U32(3000)),
        ]))
        .unwrap();
        assert_eq!(o.session.mode, Mode::OneSentence);
        assert_eq!(o.language, "en-GB");
        assert_eq!(o.model.as_deref(), Some("moonshine-small"));
        assert!(!o.session.partials && !o.punctuation);
        assert_eq!(o.session.silence, Duration::from_secs(3));
    }

    #[test]
    fn unknown_keys_are_ignored_and_bad_values_refused() {
        assert!(parse(&opts(&[("initial_prompt", Value::from("Kubernetes"))])).is_ok());
        for bad in [
            opts(&[("mode", Value::from("press"))]),
            opts(&[("mode", Value::U32(1))]),
            opts(&[("partials", Value::from("yes"))]),
            opts(&[("silence_timeout_ms", Value::U32(10))]),
            opts(&[("partial_interval_ms", Value::from("fast"))]),
        ] {
            assert!(parse(&bad).is_err());
        }
    }

    #[test]
    fn languages_match_on_the_primary_subtag() {
        assert!(offers(&["en"], "en"));
        assert!(offers(&["en"], "en-GB"));
        assert!(offers(&["en"], "EN_us"));
        assert!(!offers(&["en"], "de"));
    }
}
