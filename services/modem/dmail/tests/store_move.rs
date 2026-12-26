//! Normal starts run with cargo test. For SIGKILL, a second uid and a bounded
//! tmpfs, also run (Linux, strace and util-linux):
//! cargo test --test store_move --no-run
//! unshare --user --map-root-user --map-auto --mount <test executable> --include-ignored --test-threads=1

use std::fs;
use std::path::Path;
use std::process::Command;

use dmail::{locked, mms, sms::store::Store};
use tempfile::tempdir;

const PEER: &str = "fixture";
const PHOTO: &str = "mms/t1/0";

fn seed(root: &Path) -> Store {
    let mut db = Store::open(&root.join("messages.db")).unwrap();
    for t in 1..=8 {
        db.add_outgoing(PEER, &format!("text {t}"), t).unwrap();
    }
    for t in [10, 20] {
        db.log_call(PEER, true, "missed", (t, 0, t + 1)).unwrap();
    }
    let file = root.join(PHOTO);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"picture").unwrap();
    db.mms_notice("T1", "http://m/", PEER, None, 0, i64::MAX)
        .unwrap();
    let part = (
        "image/jpeg".into(),
        "a.jpg".into(),
        file.display().to_string(),
        7,
    );
    db.mms_fetched("T1", PEER, "photo", 9, &[part]).unwrap();
    db
}

// A snapshot before SQLite closes: the last writes are only in the WAL.
fn seed_wal(root: &Path) {
    let db = seed(root);
    let snapshot = tempdir().unwrap();
    let files = ["messages.db", "messages.db-shm", "messages.db-wal"];
    for name in files {
        fs::copy(root.join(name), snapshot.path().join(name)).unwrap();
    }
    drop(db);
    for name in files {
        fs::copy(snapshot.path().join(name), root.join(name)).unwrap();
    }
}

fn verify(root: &Path) {
    let (db, _) = locked::open(root, &[]).unwrap();
    assert_eq!(db.messages(PEER, i64::MAX, 20).unwrap().len(), 9);
    assert_eq!(db.call_log(0, 10).unwrap().len(), 2);
    let photo = root.join("store").join(PHOTO);
    assert_eq!(db.mms_kept().unwrap().0, [photo.display().to_string()]);
    assert_eq!(fs::read(photo).unwrap(), b"picture");
}

#[test]
fn clean_stop() {
    let root = tempdir().unwrap();
    drop(seed(root.path()));
    verify(root.path());
}

#[test]
fn second_start() {
    let root = tempdir().unwrap();
    drop(seed(root.path()));
    drop(locked::open(root.path(), &[]).unwrap());
    verify(root.path());
}

#[test]
fn uncheckpointed_wal() {
    let root = tempdir().unwrap();
    seed_wal(root.path());
    verify(root.path());
}

fn before_rewrite(root: &Path) {
    drop(seed(root));
    fs::create_dir(root.join("store")).unwrap();
    for name in ["mms", "messages.db"] {
        fs::rename(root.join(name), root.join("store").join(name)).unwrap();
    }
}

#[test]
fn stopped_before_path_rewrite() {
    let root = tempdir().unwrap();
    before_rewrite(root.path());
    verify(root.path());
}

#[test]
fn no_sweep_until_all_paths_are_current() {
    let root = tempdir().unwrap();
    let root = root.path();
    before_rewrite(root);
    let db = Store::open(&root.join("store/messages.db")).unwrap();
    let base = root.join("store/mms");
    fs::create_dir(base.join("other")).unwrap();
    mms::sweep(&db, &base);
    assert!(base.join("other").exists());
    assert!(base.join("t1/0").exists());
}

#[test]
fn two_databases_stay_separate() {
    let root = tempdir().unwrap();
    let root = root.path();
    drop(seed(root));
    verify(root);
    let old = root.join("messages.db");
    Store::open(&old)
        .unwrap()
        .add_outgoing(PEER, "later", 20)
        .unwrap();
    verify(root);
    let rows = Store::open(&old)
        .unwrap()
        .messages(PEER, i64::MAX, 20)
        .unwrap();
    assert_eq!(rows[0].2, "later");
}

#[path = "store_move/faults.rs"]
mod faults;

#[test]
fn finish_a_database_first_move_before_opening_sqlite() {
    let root = tempdir().unwrap();
    let root = root.path();
    seed_wal(root);
    fs::create_dir(root.join("store")).unwrap();
    fs::rename(root.join("messages.db"), root.join("store/messages.db")).unwrap();
    verify(root);
}

#[test]
fn never_replace_a_second_wal() {
    let root = tempdir().unwrap();
    let root = root.path();
    seed_wal(root);
    fs::create_dir(root.join("store")).unwrap();
    let other = root.join("store/messages.db-wal");
    fs::write(&other, b"other").unwrap();
    let error = locked::open(root, &[]).err().unwrap();
    assert!(error.contains("nothing deleted"));
    assert_eq!(fs::read(other).unwrap(), b"other");
    assert!(root.join("messages.db-wal").exists());
    assert!(root.join(PHOTO).exists());
}

#[path = "store_move/leftovers.rs"]
mod leftovers;
