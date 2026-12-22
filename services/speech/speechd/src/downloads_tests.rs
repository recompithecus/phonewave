use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};

use sha2::{Digest, Sha256};

use super::*;
use crate::catalogue::{File, Model};
use crate::installed;

/// Serves `files` (path → bytes) over plain HTTP GET; anything else is 404.
fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let path = line
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
            }
            let mut stream = stream;
            match files.iter().find(|(p, _)| *p == path) {
                Some((_, body)) => {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(body);
                }
                None => {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                }
            }
        }
    });
    base
}

fn sha(bytes: &[u8]) -> &'static str {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Box::leak(hex.into_boxed_str())
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// A one-file Whisper model served at `base`, with `sha` as its pinned hash.
fn model(id: &'static str, base: &str, sha256: &'static str, size: u64) -> &'static Model {
    let files: &'static [File] = Box::leak(Box::new([File {
        name: "ggml-test.bin",
        url: leak(format!("{base}/ggml-test.bin")),
        sha256,
        size,
        unpack: None,
    }]));
    Box::leak(Box::new(Model {
        id,
        name: "Whisper Test",
        engine: "whisper",
        languages: &[],
        size_class: None,
        main_file: Some("ggml-test.bin"),
        sherpa: None,
        files,
    }))
}

fn tempdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("speechd-dl-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_checked_download_becomes_an_installed_model() {
    let body = vec![7u8; 300_000];
    let base = serve(vec![("/ggml-test.bin", body.clone())]);
    let dir = tempdir("ok");
    let m = model("whisper-test", &base, sha(&body), body.len() as u64);
    let mut last = 0.0;
    let folder = fetch(&dir, m, &mut |f| last = f).unwrap();
    assert_eq!(folder, dir.join("whisper-test"));
    assert!((last - 1.0).abs() < 1e-9);
    let found = installed::scan(&dir);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "whisper-test");
    assert!(!dir.join(".partial/whisper-test").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_wrong_hash_leaves_nothing() {
    let body = vec![1u8; 1000];
    let base = serve(vec![("/ggml-test.bin", body.clone())]);
    let dir = tempdir("bad");
    let m = model(
        "whisper-bad",
        &base,
        sha(b"something else"),
        body.len() as u64,
    );
    let err = fetch(&dir, m, &mut |_| {}).unwrap_err();
    assert!(err.contains("SHA-256"), "{err}");
    assert!(!dir.join("whisper-bad").exists() && !dir.join(".partial/whisper-bad").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_file_is_an_error() {
    let base = serve(vec![]);
    let dir = tempdir("404");
    let err = fetch(&dir, model("whisper-404", &base, sha(b""), 1), &mut |_| {}).unwrap_err();
    assert!(err.contains("404"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn spawn_reports_downloading_then_clears_and_refuses_a_second_start() {
    let body = vec![3u8; 50_000];
    let base = serve(vec![("/ggml-test.bin", body.clone())]);
    let dir = tempdir("spawn");
    let m = model("whisper-spawn", &base, sha(&body), body.len() as u64);
    let states = States::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = std::sync::mpsc::channel();
    let c = Arc::clone(&calls);
    spawn(dir.clone(), m, Arc::clone(&states), move || {
        c.fetch_add(1, Ordering::SeqCst);
        let _ = tx.send(());
    })
    .unwrap();
    // While it runs (or just after), a second start is refused or allowed
    // only once the first has ended; wait for the end.
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && lock(&states).contains_key("whisper-spawn") {
        let _ = rx.recv_timeout(Duration::from_millis(100));
    }
    assert!(lock(&states).is_empty(), "{:?}", lock(&states));
    assert!(calls.load(Ordering::SeqCst) >= 2, "start and end");
    assert!(dir.join("whisper-spawn").join(MANIFEST).is_file());

    lock(&states).insert("whisper-spawn".into(), State::Downloading(0.5));
    assert!(spawn(dir.clone(), m, Arc::clone(&states), || {}).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn remove_deletes_only_managed_folders() {
    let dir = tempdir("rm");
    std::fs::create_dir_all(dir.join("whisper-x")).unwrap();
    std::fs::write(dir.join("whisper-x").join(MANIFEST), "x").unwrap();
    std::fs::create_dir_all(dir.join("photos")).unwrap();
    assert!(remove(&dir, "photos").is_err());
    assert!(remove(&dir, "../etc").is_err());
    assert!(remove(&dir, ".partial").is_err());
    remove(&dir, "whisper-x").unwrap();
    assert!(!dir.join("whisper-x").exists() && dir.join("photos").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manifests_round_trip_through_installed() {
    let m = crate::catalogue::find("moonshine-small").unwrap();
    let dir = tempdir("manifest");
    let folder = dir.join(m.id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(MANIFEST), manifest(m)).unwrap();
    std::fs::write(folder.join("tokenizer.bin"), b"t").unwrap();
    let found = installed::scan(&dir);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, m.name);
    assert!(matches!(
        &found[0].entry.spec,
        crate::config::EngineSpec::Moonshine { size: crate::moonshine::Size::Small, model_dir: Some(d) } if *d == folder
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A zip with `entries` (path, bytes), stored without compression.
fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut out);
    let opts =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (path, bytes) in entries {
        zip.start_file(*path, opts).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
    out.into_inner()
}

#[test]
fn a_zip_unpacks_without_its_top_folder_and_refuses_strays() {
    let dir = tempdir("zip");
    let good = dir.join("good.zip");
    std::fs::write(
        &good,
        zip_of(&[
            ("vosk-x/conf/model.conf", b"c"),
            ("vosk-x/am/final.mdl", b"m"),
        ]),
    )
    .unwrap();
    let into = dir.join("model");
    std::fs::create_dir_all(&into).unwrap();
    unzip(&good, "vosk-x", &into).unwrap();
    assert_eq!(std::fs::read(into.join("conf/model.conf")).unwrap(), b"c");
    assert!(into.join("am/final.mdl").is_file());

    let stray = dir.join("stray.zip");
    std::fs::write(&stray, zip_of(&[("other/readme", b"r")])).unwrap();
    assert!(unzip(&stray, "vosk-x", &into).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_vosk_download_unpacks_and_installs() {
    let body = zip_of(&[
        ("vosk-model-t/conf/model.conf", b"c"),
        ("vosk-model-t/am/final.mdl", b"m"),
    ]);
    let base = serve(vec![("/vosk-model-t.zip", body.clone())]);
    let dir = tempdir("voskdl");
    let files: &'static [File] = Box::leak(Box::new([File {
        name: "vosk-model-t.zip",
        url: leak(format!("{base}/vosk-model-t.zip")),
        sha256: sha(&body),
        size: body.len() as u64,
        unpack: Some("vosk-model-t"),
    }]));
    let m: &'static Model = Box::leak(Box::new(Model {
        id: "vosk-t",
        name: "Vosk T",
        engine: "vosk",
        languages: &["de"],
        size_class: None,
        main_file: None,
        sherpa: None,
        files,
    }));
    fetch(&dir, m, &mut |_| {}).unwrap();
    assert!(
        !dir.join("vosk-t/vosk-model-t.zip").exists(),
        "the zip is removed"
    );
    let found = installed::scan(&dir);
    assert_eq!(found.len(), 1);
    assert!(
        matches!(&found[0].entry.spec, crate::config::EngineSpec::Vosk { languages, .. } if languages == &["de"])
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A .tar.bz2 with `entries` (path, bytes).
fn tar_bz2_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let enc = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    let mut tar = tar::Builder::new(enc);
    for (path, bytes) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_size(bytes.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, path, *bytes).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

#[test]
fn a_tar_bz2_unpacks_without_its_top_folder_and_refuses_strays() {
    let dir = tempdir("tbz");
    let good = dir.join("m.tar.bz2");
    std::fs::write(
        &good,
        tar_bz2_of(&[("sh-x/tokens.txt", b"t"), ("sh-x/test_wavs/0.wav", b"w")]),
    )
    .unwrap();
    let into = dir.join("model");
    std::fs::create_dir_all(&into).unwrap();
    untar_bz2(&good, "sh-x", &into).unwrap();
    assert_eq!(std::fs::read(into.join("tokens.txt")).unwrap(), b"t");
    assert!(into.join("test_wavs/0.wav").is_file());
    let stray = dir.join("s.tar.bz2");
    std::fs::write(&stray, tar_bz2_of(&[("other/x", b"x")])).unwrap();
    assert!(untar_bz2(&stray, "sh-x", &into).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_sherpa_manifest_installs_as_a_sherpa_engine() {
    let m = crate::catalogue::find("parakeet-v3").unwrap();
    let dir = tempdir("sherpa-manifest");
    let folder = dir.join(m.id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(MANIFEST), manifest(m)).unwrap();
    for f in [
        "encoder.int8.onnx",
        "decoder.int8.onnx",
        "joiner.int8.onnx",
        "tokens.txt",
    ] {
        std::fs::write(folder.join(f), b"x").unwrap();
    }
    let found = installed::scan(&dir);
    assert_eq!(found.len(), 1, "{}", manifest(m));
    match &found[0].entry.spec {
        crate::config::EngineSpec::Sherpa { model, languages } => {
            assert!(!model.streaming && model.model_type == "nemo_transducer");
            assert_eq!(languages.len(), 25);
        }
        other => panic!("{other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}
