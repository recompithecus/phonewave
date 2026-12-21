//! `org.denialwm.Speech1` on the session bus: Start, Stop, Cancel, and the
//! signals a keyboard draws from. `packaging/org.denialwm.Speech1.xml` is
//! the same interface as introspection XML.

use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use zbus::message::Header;
use zbus::object_server::{InterfaceRef, SignalEmitter};
use zbus::zvariant::OwnedValue;
use zbus::{Connection, interface};

use crate::capture::PwRecord;
use crate::chain::Chain;
use crate::config;
use crate::pool::Pool;
use crate::session::{self, Control, Options, Out};

pub const SERVICE_NAME: &str = "org.denialwm.Speech";
pub const OBJECT_PATH: &str = "/org/denialwm/Speech";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.denialwm.Speech1.Error")]
pub enum SpeechError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// A dictation is already running.
    Busy(String),
    /// Stop or Cancel with no dictation running.
    NotRunning(String),
    /// A Start option has the wrong type or value.
    InvalidArgs(String),
    /// The engine list cannot be read.
    Config(String),
}

/// What the interface and the event loop share.
pub struct Shared {
    pub state: &'static str,
    pub session: u32,
    pub active_engine: String,
    pub engines: Vec<String>,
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
            engines: Vec::new(),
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

/// Reads the Start options. Unknown keys are refused, so a typo is loud.
pub fn parse_options(options: &HashMap<String, OwnedValue>) -> Result<Options, SpeechError> {
    let mut out = Options::default();
    for (key, value) in options {
        let ms = u32::try_from(value)
            .map_err(|_| SpeechError::InvalidArgs(format!("{key} must be a u32 (milliseconds)")))?;
        match key.as_str() {
            "silence_timeout_ms" if ms >= 1000 => out.silence = Duration::from_millis(ms.into()),
            "partial_interval_ms" if (50..=2000).contains(&ms) => {
                out.interval = Duration::from_millis(ms.into())
            }
            "silence_timeout_ms" | "partial_interval_ms" => {
                return Err(SpeechError::InvalidArgs(format!(
                    "{key} = {ms} is out of range"
                )));
            }
            other => {
                return Err(SpeechError::InvalidArgs(format!(
                    "unknown option {other:?}"
                )));
            }
        }
    }
    Ok(out)
}

#[interface(name = "org.denialwm.Speech1")]
impl Speech {
    /// Starts a dictation and returns its session number. Text, state and
    /// errors arrive as signals tagged with that number.
    async fn start(
        &self,
        #[zbus(header)] header: Header<'_>,
        options: HashMap<String, OwnedValue>,
    ) -> Result<u32, SpeechError> {
        let options = parse_options(&options)?;
        let list = self.engines.engines().map_err(SpeechError::Config)?;
        let (control_tx, control_rx) = std::sync::mpsc::channel();
        let id = {
            let mut s = lock(&self.shared);
            if s.session != 0 {
                return Err(SpeechError::Busy(format!(
                    "session {} is running",
                    s.session
                )));
            }
            s.next_id = s.next_id.wrapping_add(1).max(1);
            s.session = s.next_id;
            s.owner = header.sender().map(|n| n.to_string());
            s.control = Some(control_tx);
            s.engines = list.iter().map(|e| e.name.clone()).collect();
            s.session
        };
        let pool = Arc::clone(&self.pool);
        let events = self.events.clone();
        std::thread::Builder::new()
            .name(format!("speechd-session-{id}"))
            .spawn(move || {
                let entries = lock_pool(&pool).take(&list);
                let mut emit = |out: Out| {
                    let _ = events.send_blocking((id, out));
                };
                let chain = session::run(
                    Chain::new(entries),
                    &PwRecord::from_env(),
                    control_rx,
                    options,
                    &mut emit,
                );
                lock_pool(&pool).give_back(list, chain.into_entries());
            })
            .map_err(|e| SpeechError::ZBus(zbus::Error::Failure(e.to_string())))?;
        Ok(id)
    }

    /// Ends the dictation: the mic closes, every phrase heard lands as Final.
    fn stop(&self) -> Result<(), SpeechError> {
        self.control(Control::Stop)
    }

    /// Ends the dictation and drops the phrase still open. Phrases already
    /// sent as Final stay where they landed.
    fn cancel(&self) -> Result<(), SpeechError> {
        self.control(Control::Cancel)
    }

    /// `idle`, `starting` (loading an engine), `listening`, `finishing`.
    #[zbus(property)]
    fn state(&self) -> String {
        lock(&self.shared).state.into()
    }

    /// The running session's number, 0 when idle.
    #[zbus(property)]
    fn session(&self) -> u32 {
        lock(&self.shared).session
    }

    /// The label of the engine entry serving the running session.
    #[zbus(property)]
    fn active_engine(&self) -> String {
        lock(&self.shared).active_engine.clone()
    }

    /// The engine stack of the last Start, in fallback order.
    #[zbus(property)]
    fn engines(&self) -> Vec<String> {
        lock(&self.shared).engines.clone()
    }

    /// Words heard so far in a phrase the engine may still change.
    #[zbus(signal)]
    pub async fn partial(
        e: &SignalEmitter<'_>,
        session: u32,
        phrase: u32,
        text: &str,
        engine: &str,
    ) -> zbus::Result<()>;

    /// A finished phrase, to insert at the caret; sent once per phrase.
    #[zbus(signal, name = "Final")]
    pub async fn final_text(
        e: &SignalEmitter<'_>,
        session: u32,
        phrase: u32,
        text: &str,
        engine: &str,
    ) -> zbus::Result<()>;

    /// The mic's level, 0.0..1.0 RMS, one per 60 ms, for the waveform.
    #[zbus(signal)]
    pub async fn level(e: &SignalEmitter<'_>, session: u32, level: f64) -> zbus::Result<()>;

    /// The serving entry failed with `code` and `to` took over.
    #[zbus(signal)]
    pub async fn engine_changed(
        e: &SignalEmitter<'_>,
        session: u32,
        from: &str,
        to: &str,
        code: &str,
        message: &str,
    ) -> zbus::Result<()>;

    /// The session cannot go on: `mic-unavailable`, or every engine failed
    /// (code of the last entry: `no-model`, `engine-unreachable`,
    /// `engine-timeout`, `engine-auth`, `engine-rate-limited`,
    /// `engine-server-error`, `engine-failed`, `no-engine`).
    #[zbus(signal)]
    pub async fn error(
        e: &SignalEmitter<'_>,
        session: u32,
        code: &str,
        message: &str,
    ) -> zbus::Result<()>;

    /// The session ended: `stopped`, `cancelled`, `silence`, `error`.
    #[zbus(signal)]
    pub async fn stopped(e: &SignalEmitter<'_>, session: u32, reason: &str) -> zbus::Result<()>;
}

impl Speech {
    fn control(&self, control: Control) -> Result<(), SpeechError> {
        let s = lock(&self.shared);
        match (&s.control, s.session) {
            (Some(tx), id) if id != 0 => {
                let _ = tx.send(control);
                Ok(())
            }
            _ => Err(SpeechError::NotRunning("no dictation is running".into())),
        }
    }
}

fn lock_pool(pool: &Arc<Mutex<Pool>>) -> MutexGuard<'_, Pool> {
    pool.lock().unwrap_or_else(|e| e.into_inner())
}

/// Turns session events into signals and property changes.
pub async fn forward(
    connection: Connection,
    events: async_channel::Receiver<(u32, Out)>,
) -> zbus::Result<()> {
    let iface: InterfaceRef<Speech> = connection.object_server().interface(OBJECT_PATH).await?;
    let e = iface.signal_emitter();
    while let Ok((id, out)) = events.recv().await {
        match out {
            Out::State(state) => {
                let shared = Arc::clone(&iface.get().await.shared);
                {
                    let mut s = lock(&shared);
                    s.state = state;
                    if state == "idle" && s.session == id {
                        s.session = 0;
                        s.owner = None;
                        s.control = None;
                        s.active_engine.clear();
                        s.idle_since = Instant::now();
                    }
                }
                let speech = iface.get().await;
                speech.state_changed(e).await?;
                speech.session_changed(e).await?;
                speech.engines_changed(e).await?;
                if state == "idle" {
                    speech.active_engine_changed(e).await?;
                }
            }
            Out::Serving(label) => {
                lock(&iface.get().await.shared).active_engine = label;
                iface.get().await.active_engine_changed(e).await?;
            }
            Out::Partial {
                phrase,
                text,
                engine,
            } => Speech::partial(e, id, phrase, &text, &engine).await?,
            Out::Final {
                phrase,
                text,
                engine,
            } => Speech::final_text(e, id, phrase, &text, &engine).await?,
            Out::Level(level) => Speech::level(e, id, level).await?,
            Out::EngineChanged {
                from,
                to,
                code,
                message,
            } => Speech::engine_changed(e, id, &from, &to, &code, &message).await?,
            Out::Error { code, message } => Speech::error(e, id, &code, &message).await?,
            Out::Stopped(reason) => Speech::stopped(e, id, reason).await?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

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
    fn options_default_to_8_s_silence() {
        let o = parse_options(&HashMap::new()).unwrap();
        assert_eq!(o.silence, Duration::from_secs(8));
    }

    #[test]
    fn options_are_checked() {
        let o = parse_options(&opts(&[("silence_timeout_ms", Value::U32(3000))])).unwrap();
        assert_eq!(o.silence, Duration::from_secs(3));
        for bad in [
            opts(&[("silence_timeout_ms", Value::U32(10))]),
            opts(&[("partial_interval_ms", Value::Str("fast".into()))]),
            opts(&[("engine", Value::U32(1))]),
        ] {
            assert!(matches!(
                parse_options(&bad),
                Err(SpeechError::InvalidArgs(_))
            ));
        }
    }
}
