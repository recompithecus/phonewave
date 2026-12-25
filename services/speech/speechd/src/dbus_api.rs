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
use crate::catalog;
use crate::catalogue;
use crate::chain::Chain;
use crate::config::{self, EngineEntry};
use crate::downloads;
use crate::installed::{self, Installed};
use crate::journal::Journal;
use crate::pool::Pool;
use crate::session::{self, Control, Out};
use crate::stack;
use crate::start_options;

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
    "model-download",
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
    /// Model downloads in progress or failed.
    pub downloads: downloads::States,
}

impl Speech {
    /// The whole stack: configured entries, then installed models.
    fn stack(&self) -> Result<(Vec<EngineEntry>, Vec<Installed>), String> {
        let configured = self.engines.engines()?;
        let data = lock_pool(&self.pool).paths().data.clone();
        let installed = installed::scan(&data);
        Ok((stack::combined(configured, &installed), installed))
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
        let (list, _) = self.stack().map_err(SpeechError::Failed)?;
        let explicit_model = options.model.is_some();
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
                let names: Vec<String> = list.iter().map(|e| e.name.clone()).collect();
                let mut journal = Journal::new(id, options.session.mode, &language, &names);
                let mut emit = |out: Out| {
                    journal.note(&out);
                    let _ = events.send_blocking((id, out));
                };
                lock_pool(&pool).retain(&list);
                let model = options.model.as_deref();
                let chosen = stack::for_session(list.clone(), &language, model).or_else(|e| {
                    // A default model that does not speak this language steps aside.
                    if explicit_model {
                        Err(e)
                    } else {
                        stack::for_session(list, &language, None)
                    }
                });
                let list = match chosen {
                    Ok(list) => list,
                    Err((code, message)) => return session::refuse(&mut emit, code, message),
                };
                let entries = lock_pool(&pool).take(&list);
                let source = PwRecord::from_env();
                let mut chain = Chain::new(entries);
                chain.set_language(&language);
                let chain = session::run(chain, &source, control_rx, options.session, &mut emit);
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

    /// Fetches a catalogue model into the user's model folder; `Models`
    /// shows it `downloading` with its `progress`, then `ready` (or
    /// `failed`).
    fn download_model(&self, id: String) -> Result<(), SpeechError> {
        let model = catalogue::find(&id)
            .ok_or_else(|| SpeechError::InvalidArgs(format!("{id:?} is not in the catalogue")))?;
        let (_, installed) = self.stack().map_err(SpeechError::Failed)?;
        if installed.iter().any(|m| m.id == id) {
            return Ok(());
        }
        let dir = lock_pool(&self.pool).paths().data.clone();
        let events = self.events.clone();
        downloads::spawn(dir, model, Arc::clone(&self.downloads), move || {
            let _ = events.send_blocking((0, Out::ModelsChanged));
        })
        .map_err(SpeechError::Failed)
    }

    /// Deletes a model the user installed. System models stay.
    fn remove_model(&self, id: String) -> Result<(), SpeechError> {
        let dir = lock_pool(&self.pool).paths().data.clone();
        let failed = matches!(
            self.downloads
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id),
            Some(downloads::State::Failed(_))
        );
        let removed = downloads::remove(&dir, &id);
        let _ = self.events.send_blocking((0, Out::ModelsChanged));
        match removed {
            Ok(()) => Ok(()),
            Err(_) if failed => Ok(()),
            Err(why) => Err(SpeechError::InvalidArgs(why)),
        }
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
        self.stack()
            .map(|(list, _)| stack::offered(&list))
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn default_language(&self) -> String {
        lock(&self.shared).default_language.clone()
    }

    /// One entry per engine entry that can serve now.
    #[zbus(property)]
    fn models(&self) -> Vec<HashMap<String, OwnedValue>> {
        let (list, installed) = self.stack().unwrap_or_default();
        let paths = lock_pool(&self.pool).paths().clone();
        let states = self
            .downloads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        catalog::offer(catalog::models(&paths, &list, &installed), &states)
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
    put("state", Value::from(m.state));
    if let Some(progress) = m.progress {
        put("progress", Value::from(progress));
    }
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
