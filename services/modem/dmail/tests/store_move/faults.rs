use super::*;
use std::os::unix::process::ExitStatusExt;

// Run just this test in a traced process, using a private temporary directory.
#[test]
#[ignore = "child of the interrupted move tests"]
fn child() {
    let Some(root) = std::env::var_os("DMAIL_MOVE_TEST_DIR") else {
        return;
    };
    verify(Path::new(&root));
}

fn interrupted(n: usize) {
    let root = tempfile::tempdir_in(".").unwrap();
    let root = root.path();
    seed_wal(root);
    // Four live files and the first inbox key.
    let status = Command::new("strace")
        .args(["-f", "-qq", "-e", "trace=rename,renameat,renameat2", "-e"])
        .arg(format!(
            "inject=rename,renameat,renameat2:signal=KILL:when={n}"
        ))
        .arg(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "faults::child"])
        .env("DMAIL_MOVE_TEST_DIR", root)
        .status()
        .unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    if n == 6 {
        assert!(root.join("store/inbox.key").exists());
        assert!(!root.join("inbox.pub").exists());
        fs::create_dir(root.join("mms")).unwrap();
    }
    verify(root);
    assert!(root.join("store/inbox.key").exists());
}

macro_rules! killed {
    ($name:ident, $n:literal) => {
        #[test]
        #[ignore = "requires strace"]
        fn $name() {
            interrupted($n);
        }
    };
}
killed!(rename_1, 1);
killed!(rename_2, 2);
killed!(rename_3, 3);
killed!(rename_4, 4);
killed!(rename_5, 5);
killed!(after_inbox_key, 6);

#[test]
#[ignore = "requires mapped uid 1000"]
fn other_owner() {
    let root = tempdir().unwrap();
    seed_wal(root.path());
    assert!(
        Command::new("chown")
            .args(["-R", "1000:1000"])
            .arg(root.path())
            .status()
            .unwrap()
            .success()
    );
    verify(root.path());
}

struct Mount(tempfile::TempDir);

impl Drop for Mount {
    fn drop(&mut self) {
        let _ = Command::new("umount").arg(self.0.path()).status();
    }
}

fn low_space(wal: bool, kib: u64) {
    use std::os::unix::fs::MetadataExt;
    let dir = tempdir().unwrap();
    assert!(
        Command::new("mount")
            .args(["-t", "tmpfs", "-o", "size=8M", "tmpfs"])
            .arg(dir.path())
            .status()
            .unwrap()
            .success()
    );
    let mount = Mount(dir);
    let root = mount.0.path();
    if wal {
        seed_wal(root);
    } else {
        // A 32 KiB database page plus WAL framing and the 32 KiB shared
        // index exceed 64 KiB even on a host with 4 KiB filesystem blocks.
        rusqlite::Connection::open(root.join("messages.db"))
            .unwrap()
            .execute_batch("PRAGMA page_size = 32768; VACUUM")
            .unwrap();
        drop(seed(root));
    }
    let used: u64 = fs::read_dir(root)
        .unwrap()
        .map(|f| f.unwrap().metadata().unwrap().blocks() * 512)
        .sum::<u64>()
        + root.join(PHOTO).metadata().unwrap().blocks() * 512;
    let ballast = root.join("ballast");
    fs::write(
        &ballast,
        vec![0; (8 * 1024 * 1024 - used - kib * 1024) as usize],
    )
    .unwrap();
    for _ in 0..2 {
        let attempt = locked::open(root, &[]);
        if kib == 0 {
            assert!(attempt.is_err());
        }
    }
    fs::remove_file(ballast).unwrap();
    verify(root);
}

macro_rules! disk {
    ($name:ident, $wal:literal, $free:literal) => {
        #[test]
        #[ignore = "requires a private mount namespace"]
        fn $name() {
            low_space($wal, $free);
        }
    };
}
disk!(clean_0, false, 0);
disk!(clean_64, false, 64);
disk!(clean_600, false, 600);
disk!(wal_0, true, 0);
disk!(wal_64, true, 64);
disk!(wal_600, true, 600);
