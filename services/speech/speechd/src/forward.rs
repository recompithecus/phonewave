//! Session events to speech-v1 signals and property changes.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use zbus::Connection;
use zbus::object_server::InterfaceRef;
use zbus::zvariant::Value;

use crate::dbus_api::{OBJECT_PATH, Speech, lock};
use crate::session::Out;

/// `details` for Partial and Final: the engine label (which is also the
/// model id in speechd) and the session's language.
fn details<'a>(engine: &'a str, language: &'a str) -> HashMap<&'static str, Value<'a>> {
    HashMap::from([
        ("engine", Value::from(engine)),
        ("model", Value::from(engine)),
        ("language", Value::from(language)),
    ])
}

pub async fn forward(
    connection: Connection,
    events: async_channel::Receiver<(u32, Out)>,
) -> zbus::Result<()> {
    let iface: InterfaceRef<Speech> = connection.object_server().interface(OBJECT_PATH).await?;
    let e = iface.signal_emitter();
    let shared = Arc::clone(&iface.get().await.shared);
    while let Ok((id, out)) = events.recv().await {
        match out {
            Out::State(state) => {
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
                if state == "idle" {
                    speech.active_engine_changed(e).await?;
                }
            }
            Out::Serving(label) => {
                lock(&shared).active_engine = label;
                iface.get().await.active_engine_changed(e).await?;
            }
            Out::Partial {
                phrase,
                text,
                engine,
            } => {
                let language = lock(&shared).language.clone();
                Speech::partial(e, id, phrase, &text, details(&engine, &language)).await?
            }
            Out::Final {
                phrase,
                text,
                engine,
            } => {
                let language = lock(&shared).language.clone();
                Speech::final_text(e, id, phrase, &text, details(&engine, &language)).await?
            }
            Out::Level(level) => Speech::level(e, id, level).await?,
            Out::EngineChanged {
                from,
                to,
                code,
                message,
            } => Speech::engine_changed(e, id, &from, &to, &code, &message).await?,
            Out::Error { code, message } => Speech::error(e, id, &code, &message).await?,
            Out::Stopped(reason) => Speech::stopped(e, id, reason).await?,
            Out::ModelsChanged => {
                let speech = iface.get().await;
                speech.models_changed(e).await?;
                speech.languages_changed(e).await?;
            }
        }
    }
    Ok(())
}
