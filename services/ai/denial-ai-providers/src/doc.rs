//! Edit the same versioned document that Registry validates.
use crate::{Capability, Context, Reach, Registry, config::invalid};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
#[derive(Default, Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Doc {
    pub version: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provider: Vec<Provider>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub capability: BTreeMap<String, Task>,
}
#[derive(Default, Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub id: String,
    pub name: Option<String>,
    pub kind: String,
    pub runtime: Option<String>,
    pub base_url: Option<String>,
    pub key: Option<String>,
    pub reach: Option<String>,
    pub skip_on_metered: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub offers: BTreeMap<String, Vec<String>>,
}
#[derive(Default, Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub ceiling: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub contexts: BTreeMap<String, String>,
    pub routes: Option<Vec<Entry>>,
}
#[derive(Default, Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub provider: String,
    pub model: String,
    pub timeout_ms: Option<u64>,
}

fn absolute(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}
pub fn path() -> Option<PathBuf> {
    Some(
        absolute("XDG_CONFIG_HOME")
            .or_else(|| absolute("HOME").map(|h| h.join(".config")))?
            .join("denial/ai-providers.toml"),
    )
}
pub fn runtime() -> Option<PathBuf> {
    absolute("XDG_RUNTIME_DIR")
}
pub fn reach_word(r: Reach) -> &'static str {
    match r {
        Reach::Devices => "devices",
        Reach::Cloud => "cloud",
        Reach::Phone => "phone",
    }
}
pub fn context_word(c: Context) -> &'static str {
    match c {
        Context::MarkupRedact => "markup-redact",
        Context::PasswordField => "password-field",
    }
}
pub fn task_word(c: Capability) -> &'static str {
    use Capability::*;
    match c {
        Assistant => "assistant",
        NoiseRemoval => "noise-removal",
        Ocr => "ocr",
        PhotoSearch => "photo-search",
        PrivateDetails => "private-details",
        ScanCleanup => "scan-cleanup",
        Speech => "speech",
        Translation => "translation",
    }
}
impl Doc {
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(s) => {
                let doc: Self = toml::from_str(&s).map_err(|_| invalid())?;
                if doc.version != 1 {
                    return Err(invalid());
                }
                Ok(doc)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self {
                version: 1,
                ..Default::default()
            }),
            Err(e) => Err(e),
        }
    }
    pub fn text(&self) -> io::Result<String> {
        toml::to_string(self).map_err(|_| invalid())
    }
    pub fn registry(&self, runtime: PathBuf) -> io::Result<Registry> {
        Registry::parse(&self.text()?, runtime)
    }
    /// Validate before touching the file. Reject future schemas instead of erasing them.
    pub fn save(&self, path: &Path, runtime: PathBuf) -> io::Result<()> {
        let next = self.text()?;
        Registry::parse(&next, runtime.clone())?;
        let data = match fs::read_to_string(path) {
            Ok(old) => {
                Registry::parse(&old, runtime)?;
                if toml::from_str::<Self>(&old).map_err(|_| invalid())? == *self {
                    old
                } else {
                    next
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => next,
            Err(e) => return Err(e),
        };
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(data.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| e.error)?;
        fs::File::open(parent)?.sync_all()
    }
    pub fn provider_mut(&mut self, id: &str) -> Option<&mut Provider> {
        self.provider.iter_mut().find(|item| item.id == id)
    }
    fn edit(&mut self, c: Capability) -> &mut Task {
        self.capability.entry(task_word(c).into()).or_default()
    }
    pub fn set_context(&mut self, c: Capability, context: Context, r: Reach) {
        let key = context_word(context);
        let rules = &mut self.edit(c).contexts;
        if r == Reach::Phone {
            rules.remove(key);
        } else {
            rules.insert(key.into(), reach_word(r).into());
        }
    }
    pub fn set_ceiling(&mut self, c: Capability, r: Reach) {
        self.edit(c).ceiling = Some(reach_word(r).into());
    }
    pub fn reset_order(&mut self, c: Capability) {
        self.edit(c).routes = None;
    }
    pub fn set_order(&mut self, c: Capability, order: &[(String, String)], _registry: &Registry) {
        let task = self.edit(c);
        let previous = task
            .routes
            .take()
            .unwrap_or_default()
            .into_iter()
            .map(|e| ((e.provider, e.model), e.timeout_ms))
            .collect::<BTreeMap<_, _>>();
        task.routes = Some(
            order
                .iter()
                .map(|pair| Entry {
                    provider: pair.0.clone(),
                    model: pair.1.clone(),
                    timeout_ms: previous.get(pair).copied().flatten(),
                })
                .collect(),
        );
    }
    /// Call only after confirmation: this may raise the selected tasks' ceilings.
    pub fn add(
        &mut self,
        item: Provider,
        r: Reach,
        selected: &[(Capability, String)],
        registry: &Registry,
    ) {
        for (c, model) in selected {
            let mut ids: Vec<_> = registry
                .order(*c)
                .iter()
                .map(|route| (route.provider.clone(), route.model.clone()))
                .collect();
            ids.push((item.id.clone(), model.clone()));
            self.set_order(*c, &ids, registry);
            if registry.limit(*c, None).is_ok_and(|limit| limit < r) {
                self.set_ceiling(*c, r);
            }
        }
        self.provider.push(item);
    }
    pub fn remove(&mut self, id: &str) {
        if matches!(id, "phone-npu" | "phone-cpu") {
            return;
        }
        self.provider.retain(|p| p.id != id);
        for task in self.capability.values_mut() {
            if let Some(entries) = &mut task.routes {
                entries.retain(|e| e.provider != id);
            }
        }
    }
}
