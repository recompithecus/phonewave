use crate::{Capability, Registry, Route};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, DirBuilder, File},
    io,
    os::unix::fs::DirBuilderExt,
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Plan<'a> {
    pub(crate) registry: &'a Registry,
    pub(crate) task: Capability,
    pub(crate) service: Service,
    pub(crate) routes: Vec<&'a Route>,
    pub(crate) skipped: Vec<(String, Skip)>,
}
impl<'a> Plan<'a> {
    pub fn routes(&self) -> &[&'a Route] {
        &self.routes
    }
    pub fn skipped(&self) -> &[(String, Skip)] {
        &self.skipped
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Service {
    Speech,
    Markup,
    Photos,
    Scanner,
    Assistant,
    Translate,
    Captions,
    VoiceNotes,
    Microphone,
    Settings,
}
impl Service {
    pub(crate) fn app_id(self) -> String {
        format!("dev.denial.{self:?}")
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Failure {
    Unreachable,
    Timeout,
    KeyRefused,
    RateLimited { retry_at: u64 },
    Server,
    Engine,
    KeyringLocked,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Health {
    pub failure: Failure,
    pub at: u64,
    pub retry_at: Option<u64>,
}
impl Health {
    pub fn cooling(&self) -> bool {
        self.retry_at.is_some_and(|t| t > now())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub service: Service,
    pub at: u64,
    pub elapsed_ms: u64,
    pub served: Option<String>,
    pub skipped: Vec<(String, Skip)>,
}
#[derive(Default, Debug, Serialize, Deserialize)]
pub struct History {
    pub last_used: Option<Record>,
    pub recent: Vec<Record>,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
impl Registry {
    pub(crate) fn prepare(&self) -> io::Result<()> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
    }
    fn read<T: DeserializeOwned + Default>(&self, name: &str) -> io::Result<T> {
        match fs::read(self.dir.join(name)) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
            Err(e) => Err(e),
        }
    }
    // Serialize read-modify-write across services. Readers see only whole files.
    fn update<T: Serialize + DeserializeOwned + Default>(
        &self,
        name: &str,
        f: impl FnOnce(&mut T),
    ) -> io::Result<()> {
        self.prepare()?;
        let lock = File::options()
            .create(true)
            .append(true)
            .open(self.dir.join("lock"))?;
        lock.lock()?;
        let mut value = self.read(name)?;
        f(&mut value);
        let tmp = self.dir.join("pending");
        fs::write(&tmp, serde_json::to_vec(&value)?)?;
        fs::rename(tmp, self.dir.join(name))
    }
    pub fn history(&self, task: crate::Capability) -> io::Result<History> {
        self.read(&format!("history-{task:?}.json"))
    }
    pub fn health(&self, provider: &str) -> io::Result<Option<Health>> {
        if provider.contains('/') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.read(&format!("health-{provider}.json"))
    }
    fn outcome(&self, id: &str, result: Option<Failure>) -> io::Result<()> {
        self.update(&format!("health-{id}.json"), |v: &mut Option<Health>| {
            *v = result.map(|failure| {
                let at = now();
                let retry_at = match failure {
                    Failure::Unreachable => Some(at + 60),
                    Failure::RateLimited { retry_at } => Some(retry_at),
                    _ => None,
                };
                Health {
                    failure,
                    at,
                    retry_at,
                }
            })
        })
    }
}
impl Plan<'_> {
    /// The service runs the first remaining route. Record its failure before advancing.
    pub fn failed(&mut self, failure: Failure) -> io::Result<()> {
        let route = self.routes.first().ok_or(io::ErrorKind::InvalidInput)?;
        self.skipped.push((route.id(), Skip::Failed(failure)));
        let provider = &route.provider;
        self.routes.remove(0);
        self.registry.outcome(provider, Some(failure))
    }
    /// Finish once per request: first remaining route served, or all failed/skipped.
    pub fn report(self, elapsed_ms: u64) -> io::Result<()> {
        let served = self.routes.first();
        if let Some(r) = served {
            self.registry.outcome(&r.provider, None)?;
        }
        let mut skipped = vec![];
        for r in self.registry.order(self.task) {
            if served.is_some_and(|s| std::ptr::eq(*s, r)) {
                break;
            }
            if let Some(s) = self.skipped.iter().find(|(id, _)| *id == r.id()) {
                skipped.push(s.clone())
            }
        }
        let record = Record {
            service: self.service,
            at: now(),
            elapsed_ms,
            served: served.map(|r| r.id()),
            skipped,
        };
        self.registry.update(
            &format!("history-{:?}.json", self.task),
            |h: &mut History| {
                if record.served.is_some() {
                    h.last_used = Some(record.clone())
                }
                h.recent.insert(0, record);
                h.recent.truncate(10);
            },
        )
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fit {
    NotInstalled,
    TooSlow,
    Unsupported,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Skip {
    NotAllowed,
    CantRun(Fit),
    Offline,
    Metered,
    CoolingDown,
    KeyringLocked,
    Failed(Failure),
}
