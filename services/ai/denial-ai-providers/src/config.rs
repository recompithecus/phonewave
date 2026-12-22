use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::PathBuf,
};
use url::{Host, Url};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    Speech,
    Ocr,
    PrivateDetails,
    Assistant,
    PhotoSearch,
    Translation,
    NoiseRemoval,
    ScanCleanup,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "kebab-case")]
pub enum Context {
    PasswordField,
    MarkupRedact,
}
impl Context {
    pub(crate) fn task(self) -> Capability {
        match self {
            Self::PasswordField => Capability::Speech,
            Self::MarkupRedact => Capability::Ocr,
        }
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "lowercase")]
pub enum Reach {
    Phone,
    Devices,
    Cloud,
}
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Npu,
    Cpu,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretRef {
    pub service: String,
    pub account: String,
}
#[derive(Clone, Debug)]
pub enum Endpoint {
    Local(Runtime),
    Remote {
        base_url: Url,
        key: Option<SecretRef>,
    },
}
#[derive(Clone, Debug)]
pub struct Route {
    pub provider: String,
    pub name: String,
    pub model: String,
    pub endpoint: Endpoint,
    pub timeout_ms: Option<u64>,
    pub reach: Reach,
    pub skip_on_metered: bool,
}
impl Route {
    pub fn id(&self) -> String {
        format!("{}/{}", self.provider, self.model)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u8,
    #[serde(default)]
    provider: Vec<Provider>,
    #[serde(default)]
    capability: BTreeMap<Capability, Task>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    id: String,
    name: Option<String>,
    kind: String,
    runtime: Option<Runtime>,
    base_url: Option<String>,
    key: Option<String>,
    reach: Option<Reach>,
    skip_on_metered: Option<bool>,
    #[serde(default)]
    offers: BTreeMap<Capability, Vec<String>>,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    ceiling: Option<Reach>,
    #[serde(default)]
    contexts: BTreeMap<Context, Reach>,
    routes: Option<Vec<Entry>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    provider: String,
    model: String,
    timeout_ms: Option<u64>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid ai-providers.toml")
}
fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && s != "."
        && s != ".."
}
fn secret(s: &str) -> io::Result<SecretRef> {
    let (service, account) = s
        .strip_prefix("secret-service:")
        .and_then(|v| v.split_once('/'))
        .ok_or_else(invalid)?;
    if !identifier(service) || !identifier(account) {
        return Err(invalid());
    }
    Ok(SecretRef {
        service: service.into(),
        account: account.into(),
    })
}
fn classify(url: &Url) -> Reach {
    let device = match url.host() {
        Some(Host::Domain(name)) => name.trim_end_matches('.').ends_with(".ts.net"),
        Some(Host::Ipv4(ip)) => matches!(ip.octets(), [100, 64..=127, _, _]),
        _ => false,
    };
    if device { Reach::Devices } else { Reach::Cloud }
}
impl Provider {
    fn endpoint(&self) -> io::Result<(Endpoint, Reach)> {
        if !identifier(&self.id)
            || self
                .name
                .as_ref()
                .is_some_and(|s| s.contains([';', '\n', '\r']))
        {
            return Err(invalid());
        }
        match (self.kind.as_str(), self.runtime, self.base_url.as_deref()) {
            ("on-device", Some(rt), None)
                if self.key.is_none()
                    && self.reach.unwrap_or(Reach::Phone) == Reach::Phone
                    && matches!(
                        (self.id.as_str(), rt),
                        ("phone-cpu", Runtime::Cpu) | ("phone-npu", Runtime::Npu)
                    ) =>
            {
                Ok((Endpoint::Local(rt), Reach::Phone))
            }
            ("openai-compatible", None, Some(base))
                if !matches!(self.id.as_str(), "phone-cpu" | "phone-npu") =>
            {
                let url = Url::parse(base).map_err(|_| invalid())?;
                let minimum = classify(&url);
                let reach = self.reach.unwrap_or(minimum);
                if reach < minimum
                    || !matches!(url.scheme(), "http" | "https")
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(invalid());
                }
                Ok((
                    Endpoint::Remote {
                        base_url: url,
                        key: self.key.as_deref().map(secret).transpose()?,
                    },
                    reach,
                ))
            }
            _ => Err(invalid()),
        }
    }
}

pub struct Registry {
    pub(crate) dir: PathBuf,
    tasks: BTreeMap<Capability, Task>,
    routes: BTreeMap<Capability, Vec<Route>>,
}
impl Registry {
    /// Only a missing file permits the legacy loader. Never silently discard bad policy.
    pub fn load() -> io::Result<Option<Self>> {
        let var = |k| {
            env::var_os(k)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let base = var("XDG_CONFIG_HOME")
            .or_else(|| var("HOME").map(|h| h.join(".config")))
            .ok_or_else(invalid)?;
        let text = match fs::read_to_string(base.join("denial/ai-providers.toml")) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        Self::parse(&text, var("XDG_RUNTIME_DIR").ok_or_else(invalid)?).map(Some)
    }
    pub fn parse(text: &str, runtime_dir: PathBuf) -> io::Result<Self> {
        // Parser diagnostics can include the offending line, including a pasted key.
        let File {
            version,
            mut provider,
            mut capability,
        } = toml::from_str(text).map_err(|_| invalid())?;
        if version != 1 {
            return Err(invalid());
        }
        for (id, rt) in [("phone-cpu", Runtime::Cpu), ("phone-npu", Runtime::Npu)] {
            if !provider.iter().any(|p| p.id == id) {
                provider.push(Provider {
                    id: id.into(),
                    name: None,
                    kind: "on-device".into(),
                    runtime: Some(rt),
                    base_url: None,
                    key: None,
                    reach: None,
                    skip_on_metered: None,
                    offers: BTreeMap::new(),
                });
            }
        }
        let mut providers = BTreeMap::new();
        for p in &provider {
            if providers.insert(&p.id, (p, p.endpoint()?)).is_some() {
                return Err(invalid());
            }
            for task in p.offers.keys() {
                capability.entry(*task).or_default();
            }
        }
        let mut routes = BTreeMap::new();
        for (&task, spec) in &mut capability {
            if spec.contexts.keys().any(|c| c.task() != task) {
                return Err(invalid());
            }
            let suggested = spec.routes.is_none();
            let entries = spec.routes.take().unwrap_or_else(|| {
                provider
                    .iter()
                    .flat_map(|p| {
                        p.offers
                            .get(&task)
                            .into_iter()
                            .flatten()
                            .map(|model| Entry {
                                provider: p.id.clone(),
                                model: model.clone(),
                                timeout_ms: None,
                            })
                    })
                    .collect()
            });
            let mut seen = BTreeSet::new();
            let mut list = Vec::new();
            for e in entries {
                let (p, (endpoint, reach)) = providers.get(&e.provider).ok_or_else(invalid)?;
                if e.model.is_empty()
                    || e.model.len() > 256
                    || e.model.chars().any(char::is_control)
                    || e.timeout_ms == Some(0)
                    || !seen.insert((e.provider.clone(), e.model.clone()))
                {
                    return Err(invalid());
                }
                if task == Capability::PhotoSearch
                    && list.first().is_some_and(|r: &Route| r.model != e.model)
                {
                    return Err(invalid());
                }
                list.push(Route {
                    provider: e.provider,
                    name: p.name.clone().unwrap_or_else(|| p.id.clone()),
                    model: e.model,
                    endpoint: endpoint.clone(),
                    reach: *reach,
                    timeout_ms: e
                        .timeout_ms
                        .or((task == Capability::Speech).then_some(8000)),
                    skip_on_metered: p.skip_on_metered.unwrap_or(*reach == Reach::Cloud),
                });
            }
            if suggested {
                list.sort_by_key(|r| match r.endpoint {
                    Endpoint::Local(Runtime::Npu) => 1,
                    Endpoint::Local(Runtime::Cpu) => 2,
                    _ if r.reach == Reach::Cloud => 4,
                    _ if task == Capability::Assistant => 0,
                    _ => 3,
                });
            }
            routes.insert(task, list);
        }
        Ok(Self {
            dir: runtime_dir.join("denial-ai"),
            tasks: capability,
            routes,
        })
    }
    pub fn order(&self, task: Capability) -> &[Route] {
        self.routes
            .get(&task)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    pub fn limit(&self, task: Capability, context: Option<Context>) -> io::Result<Reach> {
        let spec = self.tasks.get(&task);
        let default = match task {
            Capability::PrivateDetails | Capability::NoiseRemoval => Reach::Phone,
            _ => Reach::Devices,
        };
        let limit = spec.and_then(|s| s.ceiling).unwrap_or(default);
        match context {
            Some(c) if c.task() != task => Err(invalid()),
            Some(c) => Ok(limit.min(
                spec.and_then(|s| s.contexts.get(&c))
                    .copied()
                    .unwrap_or(Reach::Phone),
            )),
            None => Ok(limit),
        }
    }
}
