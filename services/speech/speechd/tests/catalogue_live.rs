//! The real catalogue against the real servers: every pinned file still
//! downloads and matches its hash. Skipped unless
//! `SPEECHD_TEST_LIVE_DOWNLOAD` names the model ids to fetch (comma-separated).

use speechd::{catalogue, downloads, installed};

#[test]
fn pinned_models_download_and_install() {
    let Ok(ids) = std::env::var("SPEECHD_TEST_LIVE_DOWNLOAD") else {
        eprintln!("skipped: set SPEECHD_TEST_LIVE_DOWNLOAD=whisper-tiny,...");
        return;
    };
    let dir = std::env::temp_dir().join(format!("speechd-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for id in ids.split(',') {
        let model = catalogue::find(id).unwrap_or_else(|| panic!("{id} is not in the catalogue"));
        let started = std::time::Instant::now();
        downloads::fetch(&dir, model, &mut |_| {}).unwrap();
        eprintln!(
            "{id}: {} MB in {:.1} s",
            model.size() / 1_000_000,
            started.elapsed().as_secs_f64()
        );
    }
    let found: Vec<String> = installed::scan(&dir).into_iter().map(|m| m.id).collect();
    for id in ids.split(',') {
        assert!(
            found.iter().any(|f| f == id),
            "{id} not installed: {found:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
