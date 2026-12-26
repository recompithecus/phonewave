use super::*;

fn opened() -> tempfile::TempDir {
    let root = tempdir().unwrap();
    drop(seed(root.path()));
    verify(root.path());
    assert!(root.path().join("store/inbox.key").exists());
    root
}

// Snapshot a different database's live WAL, not just a file with that name.
fn foreign_wal(root: &Path) -> Vec<u8> {
    let other = tempdir().unwrap();
    let mut old = Store::open(&other.path().join("messages.db")).unwrap();
    old.add_outgoing(PEER, "other", 1).unwrap();
    let bytes = fs::read(other.path().join("messages.db-wal")).unwrap();
    fs::write(root.join("messages.db-wal"), &bytes).unwrap();
    bytes
}

#[test]
fn foreign_wal_after_clean_close() {
    let root = opened();
    let root = root.path();
    assert!(!root.join("store/messages.db-wal").exists());
    let bytes = foreign_wal(root);
    verify(root);
    assert_eq!(fs::read(root.join("messages.db-wal")).unwrap(), bytes);
}

#[test]
fn two_wals_after_open() {
    let root = opened();
    let root = root.path();
    let _live = Store::open(&root.join("store/messages.db")).unwrap();
    assert!(root.join("store/messages.db-wal").exists());
    let bytes = foreign_wal(root);
    verify(root);
    assert_eq!(fs::read(root.join("messages.db-wal")).unwrap(), bytes);
}

#[test]
fn late_picture_directory() {
    let root = opened();
    let root = root.path();
    fs::create_dir(root.join("mms")).unwrap();
    verify(root);
    fs::write(root.join("mms/other"), b"other").unwrap();
    verify(root);
    assert_eq!(fs::read(root.join("mms/other")).unwrap(), b"other");
}

#[test]
fn empty_picture_directory_on_a_new_phone() {
    let root = tempdir().unwrap();
    fs::create_dir(root.path().join("mms")).unwrap();
    drop(locked::open(root.path(), &[]).unwrap());
    assert!(root.path().join("store/messages.db").exists());
}

#[test]
fn rollback_leaves_the_key_but_not_the_database() {
    let root = opened();
    let root = root.path();
    for name in ["mms", "messages.db"] {
        fs::rename(root.join("store").join(name), root.join(name)).unwrap();
    }
    verify(root);
}

#[test]
fn fresh_database_never_inherits_a_stray_wal() {
    let root = tempdir().unwrap();
    let root = root.path();
    let bytes = foreign_wal(root);
    let (db, _) = locked::open(root, &[]).unwrap();
    assert!(db.messages(PEER, i64::MAX, 20).unwrap().is_empty());
    assert_eq!(fs::read(root.join("messages.db-wal")).unwrap(), bytes);
}
