//! `DownloadModel` and `RemoveModel`: fetch a catalogue model into the
//! user's model folder, file by file, each checked against its pinned
//! SHA-256, then make it visible in one rename. A failed or cancelled
//! download leaves nothing behind but its `failed` state.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::catalogue::{File, Model};
use crate::installed::MANIFEST;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Fraction 0..1 of the model's bytes.
    Downloading(f64),
    Failed(String),
}

pub type States = Arc<Mutex<HashMap<String, State>>>;

fn lock(states: &States) -> std::sync::MutexGuard<'_, HashMap<String, State>> {
    states.lock().unwrap_or_else(|e| e.into_inner())
}

/// The manifest `installed.rs` reads.
pub fn manifest(model: &Model) -> String {
    let mut out = format!(
        "engine = \"{}\"\nname = \"{}\"\n",
        model.engine,
        model.name.replace('"', "'")
    );
    if let Some(file) = model.main_file {
        out.push_str(&format!("file = \"{file}\"\n"));
    }
    if let Some(size) = model.size_class {
        out.push_str(&format!("size = \"{size}\"\n"));
    }
    if let Some(s) = &model.sherpa {
        out.push_str(&format!(
            "streaming = {}\nmodel_type = \"{}\"\nencoder = \"{}\"\ndecoder = \"{}\"\njoiner = \"{}\"\ntokens = \"{}\"\n",
            s.streaming, s.model_type, s.encoder, s.decoder, s.joiner, s.tokens
        ));
    }
    let langs: Vec<String> = model.languages.iter().map(|l| format!("\"{l}\"")).collect();
    out.push_str(&format!("languages = [{}]\n", langs.join(", ")));
    out
}

fn fetch_file(
    agent: &ureq::Agent,
    file: &File,
    into: &Path,
    done: &mut u64,
    progress: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let response = agent
        .get(file.url)
        .call()
        .map_err(|e| format!("{}: {e}", file.url))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("{}: HTTP {status}", file.url));
    }
    let mut body = response
        .into_body()
        .into_with_config()
        .limit(file.size + 1)
        .reader();
    let path = into.join(file.name);
    let mut out = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hash = Sha256::new();
    let mut got = 0u64;
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = body
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", file.url))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|e| format!("{}: {e}", path.display()))?;
        got += n as u64;
        *done += n as u64;
        progress(*done);
    }
    out.sync_all().map_err(|e| e.to_string())?;
    let sum: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != file.size || sum != file.sha256 {
        return Err(format!(
            "{}: got {got} bytes with SHA-256 {sum}, expected {} bytes with {}",
            file.name, file.size, file.sha256
        ));
    }
    Ok(())
}

/// The part of an archive path under `top`; `None` for `top` itself;
/// an error for anything outside it or climbing out of it.
fn under_top(name: &Path, top: &str) -> Result<Option<PathBuf>, String> {
    if name.components().any(|c| {
        !matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    }) {
        return Err(format!("unsafe path {}", name.display()));
    }
    let name: PathBuf = name
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect();
    let rest = name
        .strip_prefix(top)
        .map_err(|_| format!("{} is outside {top}/", name.display()))?;
    Ok((!rest.as_os_str().is_empty()).then(|| rest.to_owned()))
}

/// Unpacks a `.tar.bz2` like `unzip`: files and folders only, under `top`.
pub fn untar_bz2(archive: &Path, top: &str, into: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(std::io::BufReader::new(file)));
    for entry in tar.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path().map_err(|e| e.to_string())?.into_owned();
        let Some(rest) = under_top(&path, top)? else {
            continue;
        };
        let out = into.join(rest);
        match entry.header().entry_type() {
            tar::EntryType::Directory => {
                std::fs::create_dir_all(&out).map_err(|e| e.to_string())?
            }
            tar::EntryType::Regular => {
                if let Some(parent) = out.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut dest =
                    std::fs::File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
                std::io::copy(&mut entry, &mut dest).map_err(|e| e.to_string())?;
            }
            // Links and devices are not model files.
            _ => {}
        }
    }
    Ok(())
}

/// Unpacks `archive` into `into`, dropping the `top` folder every entry
/// sits in. Entries outside `top`, or that climb out with `..`, are refused.
pub fn unzip(archive: &Path, top: &str, into: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{}: {e}", archive.display()))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = entry
            .enclosed_name()
            .ok_or_else(|| format!("unsafe path {:?}", entry.name()))?;
        let Ok(rest) = name.strip_prefix(top) else {
            return Err(format!("{} is outside {top}/", name.display()));
        };
        if rest.as_os_str().is_empty() {
            continue;
        }
        let out = into.join(rest);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut dest =
            std::fs::File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        std::io::copy(&mut entry, &mut dest).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Fetches `model` into `dir/<id>`. `progress` gets the fraction done.
pub fn fetch(dir: &Path, model: &Model, progress: &mut dyn FnMut(f64)) -> Result<PathBuf, String> {
    let staging = dir.join(".partial").join(model.id);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into();
    let total = model.size().max(1) as f64;
    let mut done = 0u64;
    let result = (|| {
        for file in model.files {
            fetch_file(&agent, file, &staging, &mut done, &mut |d| {
                progress(d as f64 / total)
            })?;
            if let Some(top) = file.unpack {
                let archive = staging.join(file.name);
                if file.name.ends_with(".tar.bz2") {
                    untar_bz2(&archive, top, &staging)?;
                } else {
                    unzip(&archive, top, &staging)?;
                }
                std::fs::remove_file(&archive).map_err(|e| e.to_string())?;
            }
        }
        std::fs::write(staging.join(MANIFEST), manifest(model)).map_err(|e| e.to_string())?;
        let target = dir.join(model.id);
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&staging, &target).map_err(|e| format!("{}: {e}", target.display()))?;
        Ok(target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

/// Starts a download in its own thread. `changed` runs when the state
/// moves (throttled to about four times a second) and when it ends.
pub fn spawn(
    dir: PathBuf,
    model: &'static Model,
    states: States,
    changed: impl Fn() + Send + 'static,
) -> Result<(), String> {
    {
        let mut s = lock(&states);
        if matches!(s.get(model.id), Some(State::Downloading(_))) {
            return Err(format!("{} is already downloading", model.id));
        }
        s.insert(model.id.to_owned(), State::Downloading(0.0));
    }
    changed();
    std::thread::Builder::new()
        .name(format!("speechd-download-{}", model.id))
        .spawn(move || {
            let mut last = Instant::now();
            let mut progress = |fraction: f64| {
                if last.elapsed() >= Duration::from_millis(250) {
                    last = Instant::now();
                    lock(&states).insert(model.id.to_owned(), State::Downloading(fraction));
                    changed();
                }
            };
            match fetch(&dir, model, &mut progress) {
                Ok(_) => {
                    lock(&states).remove(model.id);
                }
                Err(why) => {
                    eprintln!("speechd: download {}: {why}", model.id);
                    lock(&states).insert(model.id.to_owned(), State::Failed(why));
                }
            }
            changed();
        })
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Deletes an installed model folder under `dir`. Only folders speechd
/// manages (with a manifest) are removed.
pub fn remove(dir: &Path, id: &str) -> Result<(), String> {
    if id.is_empty() || id.contains('/') || id.starts_with('.') {
        return Err(format!("{id:?} is not a model id"));
    }
    let folder = dir.join(id);
    if !folder.join(MANIFEST).is_file() {
        return Err(format!("{id} is not an installed model"));
    }
    std::fs::remove_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))
}

#[cfg(test)]
#[path = "downloads_tests.rs"]
mod tests;
