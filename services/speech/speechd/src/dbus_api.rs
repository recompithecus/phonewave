//! `org.denialwm.Speech1` on the session bus, as Denial's speech-v1
//! contract (`docs/protocol/speech-v1.md` in denial) defines it.
//! `packaging/org.denialwm.Speech1.xml` is the same interface as
//! introspection XML; `forward.rs` turns session events into its signals.

use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use zbus::interface;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};

use crate::capture::PwRecord;
use crate::catalog::{self, LANGUAGES};
use crate::chain::Chain;
use crate::config::{self, EngineEntry};
use crate::pool::Pool;
use crate::session::{self, Control, Out};
use crate::start_options::{self, StartOptions};

pub const SERVICE_NAME: &str = "org.denialwm.Speech";
pub const OBJECT_PATH: &str = "/org/denialwm/Speech";
pub const PROVIDER_NAME: &str = "speechd";

/// What this provider does, in speech-v1's words.
pub const CAPABILITIES: &[&str] = &[
    "listen-automatic",
    "listen-manual",
    "listen-one-sentence",
    "partials",
    "level",
    "punctuation",
    "languages",
    "models",
];

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.denialwm.Speech1.Error")]
pub enum SpeechError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// A session is already running.
    Busy(String),
    /// Stop or Cancel with no session running.
    NotRunning(String),
    /// A known option has the wrong type or value.
    InvalidArgs(String),
    /// An optional method speechd does not offer.
    NotSupported(String),
    /// Anything else: the engine list cannot be read, a thread cannot start.
    Failed(String),
}

/// What the interface and the event loop share.
pub struct Shared {
    pub state: &'static str,
    pub session: u32,
    pub active_engine: String,
    /// The running session's language, for each signal's `details`.
    pub language: String,
    pub default_language: String,
    pub default_model: String,
    /// The unique bus name that started the running session.
    pub owner: Option<String>,
    pub control: Option<Sender<Control>>,
    pub idle_since: Instant,
    next_id: u32,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            state: "idle",
            session: 0,
            active_engine: String::new(),
            language: String::new(),
            default_language: "en".into(),
            default_model: String::new(),
            owner: None,
            control: None,
            idle_since: Instant::now(),
            next_id: 0,
        }
    }
}

pub type SharedRef = Arc<Mutex<Shared>>;

pub fn lock(shared: &SharedRef) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Speech {
    pub shared: SharedRef,
    pub pool: Arc<Mutex<Pool>>,
    pub engines: config::Source,
    pub events: async_channel::Sender<(u32, Out)>,
}

/// Puts the entry named `model` first; `None` when no entry has that name.
pub fn model_first(mut list: Vec<EngineEntry>, model: &str) -> Option<Vec<EngineEntry>> {
    let at = list.iter().position(|e| e.name == model)?;
    let entry = list.remove(at);
    list.insert(0, entry);
    Some(list)
}

/// Why a session cannot start, as speech-v1's `Error` code and message.
fn refusal(
    options: &StartOptions,
    language: &str,
    list: Vec<EngineEntry>,
) -> Result<Vec<EngineEntry>, (&'static str, String)> {
    if !start_options::offers(LANGUAGES, language) {
        return Err((
            "no-language",
            format!(
                "language {language:?} is not offered (offered: {})",
                LANGUAGES.join(", ")
            ),
        ));
    }
    match &options.model {
        None => Ok(list),
        Some(model) => model_first(list, model)
            .ok_or_else(|| ("no-language", format!("model {model:?} is not offered"))),
    }
}

#[interface(name = "org.denialwm.Speech1")]
impl Speech {
    /// Starts a session and returns its number. Text, state and errors
    /// arrive as signals tagged with that number.
    async fn start(
        &self,
        #[zbus(header)] header: Header<'_>,
        options: HashMap<String, OwnedValue>,
    ) -> Result<u32, SpeechError> {
        let mut options = start_options::parse(&options).map_err(SpeechError::InvalidArgs)?;
        let list = self.engines.engines().map_err(SpeechError::Failed)?;
        let (control_tx, control_rx) = std::sync::mpsc::channel();
        let (id, language) = {
            let mut s = lock(&self.shared);
            if s.session != 0 {
                return Err(SpeechError::Busy(format!(
                    "session {} is running",
                    s.session
                )));
            }
            if options.language.is_empty() {
                options.language = s.default_language.clone();
            }
            if options.model.is_none() && !s.default_model.is_empty() {
                options.model = Some(s.default_model.clone());
            }
            s.next_id = s.next_id.wrapping_add(1).max(1);
            s.session = s.next_id;
            s.language = options.language.clone();
            s.owner = header.sender().map(|n| n.to_string());
            s.control = Some(control_tx);
            (s.session, options.language.clone())
        };
        let pool = Arc::clone(&self.pool);
        let events = self.events.clone();
        std::thread::Builder::new()
            .name(format!("speechd-session-{id}"))
            .spawn(move || {
                let mut emit = |out: Out| {
                    let _ = events.send_blocking((id, out));
                };
                let list = match refusal(&options, &language, list) {
                    Ok(list) => list,
                    Err((code, message)) => return session::refuse(&mut emit, code, message),
                };
                let entries = lock_pool(&pool).take(&list);
                let source = PwRecord::from_env();
                let chain = session::run(
                    Chain::new(entries),
                    &source,
                    control_rx,
                    options.session,
                    &mut emit,
                );
                lock_pool(&pool).give_back(list, chain.into_entries());
            })
            .map_err(|e| SpeechError::Failed(e.to_string()))?;
        Ok(id)
    }

    /// Ends the session: the mic closes, every phrase heard lands as Final.
    fn stop(&self) -> Result<(), SpeechError> {
        self.control(Control::Stop)
    }

    /// Ends the session and drops the phrase still open. Phrases already
    /// sent as Final stay where they landed.
    fn cancel(&self) -> Result<(), SpeechError> {
        self.control(Control::Cancel)
    }

    /// Optional in speech-v1; speechd does not transcribe files yet.
    fn transcribe_file(
        &self,
        _path: String,
        _options: HashMap<String, OwnedValue>,
    ) -> Result<u32, SpeechError> {
        Err(SpeechError::NotSupported(
            "speechd does not transcribe files".into(),
        ))
    }

    /// Sets `DefaultLanguage` (`language`) and `DefaultModel` (`model`).
    async fn configure(
        &self,
        settings: HashMap<String, OwnedValue>,
        #[zbus(signal_emitter)] e: SignalEmitter<'_>,
    ) -> Result<(), SpeechError> {
        let string = |key: &str| match settings.get(key).map(|v| &**v) {
            None => Ok(None),
            Some(Value::Str(s)) => Ok(Some(s.to_string())),
            Some(_) => Err(SpeechError::InvalidArgs(format!("{key} must be a string"))),
        };
        let (language, model) = (string("language")?, string("model")?);
        {
            let mut s = lock(&self.shared);
            if let Some(language) = &language {
                s.default_language = if language.is_empty() {
                    "en".into()
                } else {
                    language.clone()
                };
            }
            if let Some(model) = &model {
                s.default_model = model.clone();
            }
        }
        if language.is_some() {
            self.default_language_changed(&e).await?;
        }
        if model.is_some() {
            self.default_model_changed(&e).await?;
        }
        Ok(())
    }

    /// Optional in speech-v1; speechd's models come with the system.
    fn download_model(&self, _id: String) -> Result<(), SpeechError> {
        Err(SpeechError::NotSupported(
            "speechd's models come with the system".into(),
        ))
    }

    /// Optional in speech-v1; speechd's models come with the system.
    fn remove_model(&self, _id: String) -> Result<(), SpeechError> {
        Err(SpeechError::NotSupported(
            "speechd's models come with the system".into(),
        ))
    }

    /// `idle`, `starting`, `listening`, `finishing` (`transcribing` unused).
    #[zbus(property)]
    fn state(&self) -> String {
        lock(&self.shared).state.into()
    }

    #[zbus(property)]
    fn session(&self) -> u32 {
        lock(&self.shared).session
    }

    #[zbus(property)]
    fn active_engine(&self) -> String {
        lock(&self.shared).active_engine.clone()
    }

    #[zbus(property)]
    fn capabilities(&self) -> Vec<String> {
        CAPABILITIES.iter().map(|c| (*c).to_owned()).collect()
    }

    #[zbus(property)]
    fn languages(&self) -> Vec<String> {
        LANGUAGES.iter().map(|l| (*l).to_owned()).collect()
    }

    #[zbus(property)]
    fn default_language(&self) -> String {
        lock(&self.shared).default_language.clone()
    }

    /// One entry per engine entry that can serve now.
    #[zbus(property)]
    fn models(&self) -> Vec<HashMap<String, OwnedValue>> {
        let list = self.engines.engines().unwrap_or_default();
        let paths = lock_pool(&self.pool).paths().clone();
        catalog::models(&paths, &list)
            .into_iter()
            .map(model_dict)
            .collect()
    }

    #[zbus(property)]
    fn default_model(&self) -> String {
        lock(&self.shared).default_model.clone()
    }

    #[zbus(property)]
    fn provider_name(&self) -> String {
        PROVIDER_NAME.into()
    }

    #[zbus(signal)]
    pub async fn partial(
        e: &SignalEmitter<'_>,
        session: u32,
        phrase: u32,
        text: &str,
        details: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<()>;

    #[zbus(signal, name = "Final")]
    pub async fn final_text(
        e: &SignalEmitter<'_>,
        session: u32,
        phrase: u32,
        text: &str,
        details: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn level(e: &SignalEmitter<'_>, session: u32, level: f64) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn progress(e: &SignalEmitter<'_>, session: u32, fraction: f64) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn engine_changed(
        e: &SignalEmitter<'_>,
        session: u32,
        from: &str,
        to: &str,
        code: &str,
        message: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn error(
        e: &SignalEmitter<'_>,
        session: u32,
        code: &str,
        message: &str,
    ) -> zbus::Result<()>;

    /// `stopped`, `cancelled`, `silence`, `complete`, `error`.
    #[zbus(signal)]
    pub async fn stopped(e: &SignalEmitter<'_>, session: u32, reason: &str) -> zbus::Result<()>;
}

fn model_dict(m: catalog::ModelInfo) -> HashMap<String, OwnedValue> {
    let mut d: HashMap<String, OwnedValue> = HashMap::new();
    let mut put = |k: &str, v: Value<'_>| {
        if let Ok(v) = OwnedValue::try_from(v) {
            d.insert(k.to_owned(), v);
        }
    };
    put("id", Value::from(m.id));
    put("name", Value::from(m.name));
    put("languages", Value::from(m.languages));
    put("state", Value::from("ready"));
    put("on_device", Value::from(m.on_device));
    if let Some(size) = m.size {
        put("size", Value::from(size));
    }
    d
}

impl Speech {
    fn control(&self, control: Control) -> Result<(), SpeechError> {
        let s = lock(&self.shared);
        match (&s.control, s.session) {
            (Some(tx), id) if id != 0 => {
                let _ = tx.send(control);
                Ok(())
            }
            _ => Err(SpeechError::NotRunning("no session is running".into())),
        }
    }
}

fn lock_pool(pool: &Arc<Mutex<Pool>>) -> MutexGuard<'_, Pool> {
    pool.lock().unwrap_or_else(|e| e.into_inner())
}

pub use crate::forward::forward;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_model_goes_first() {
        let list = config::parse("[[engine]]\ntype = \"moonshine\"\nsize = \"medium\"\n[[engine]]\ntype = \"moonshine\"\nsize = \"small\"").unwrap();
        let names = |l: &[EngineEntry]| l.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        let moved = model_first(list.clone(), "moonshine-small").unwrap();
        assert_eq!(names(&moved), ["moonshine-small", "moonshine-medium"]);
        assert!(model_first(list, "whisper").is_none());
    }

    #[test]
    fn other_languages_and_unknown_models_are_refused_with_no_language() {
        let list = config::default_list();
        let opts = StartOptions::default();
        assert!(refusal(&opts, "en-GB", list.clone()).is_ok());
        assert_eq!(
            refusal(&opts, "de", list.clone()).unwrap_err().0,
            "no-language"
        );
        let opts = StartOptions {
            model: Some("nope".into()),
            ..StartOptions::default()
        };
        assert_eq!(refusal(&opts, "en", list).unwrap_err().0, "no-language");
    }
}
