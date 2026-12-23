//! The book on disk: one JSON file, `usage.json`, in the state directory.
//! The book and the link's last reading are in the same file, so a crash
//! never counts a byte twice: what was counted since the last save is lost
//! with the reading it came from, and counted again from the older one.
//! Each save is a new file renamed over the old one.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::book::Book;

const FILE: &str = "usage.json";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct OnDisk {
    version: u32,
    #[serde(flatten)]
    book: Book,
}

/// What `load` found.
#[derive(Debug)]
pub enum Loaded {
    /// The saved book.
    Book(Book),
    /// Nothing saved yet.
    Empty,
    /// A file that does not read, moved aside to this path.
    Unreadable(PathBuf, String),
}

/// The book saved in `dir`.
pub fn load(dir: &Path) -> Loaded {
    let path = dir.join(FILE);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Loaded::Empty,
        Err(e) => return set_aside(&path, e.to_string()),
    };
    match serde_json::from_str::<OnDisk>(&text) {
        Ok(d) if d.version == VERSION => Loaded::Book(d.book),
        Ok(d) => set_aside(&path, format!("format {} is not {VERSION}", d.version)),
        Err(e) => set_aside(&path, e.to_string()),
    }
}

/// Keeps a file that does not read, for a person to look at, out of the way
/// of the next save.
fn set_aside(path: &Path, why: String) -> Loaded {
    let aside = path.with_extension("json.bad");
    match fs::rename(path, &aside) {
        Ok(()) => Loaded::Unreadable(aside, why),
        Err(e) => Loaded::Unreadable(path.to_owned(), format!("{why}; not moved: {e}")),
    }
}

/// Saves `book` in `dir`, in place of the last save.
pub fn save(dir: &Path, book: &Book) -> io::Result<()> {
    let path = dir.join(FILE);
    let new = dir.join(format!("{FILE}.new"));
    let text = serde_json::to_vec(&OnDisk {
        version: VERSION,
        book: book.clone(),
    })
    .map_err(io::Error::other)?;
    {
        let mut f = File::create(&new)?;
        f.write_all(&text)?;
        f.sync_all()?;
    }
    fs::rename(&new, &path)?;
    // The rename itself survives a power cut once the folder is on disk.
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::Now;
    use crate::calendar::FixedZone;
    use crate::cycle::CycleDay;
    use crate::meter::Reading;

    const ZONE: FixedZone = FixedZone(-7 * 3600);

    fn reading(rx: u64, uptime: u64) -> Reading {
        Reading {
            boot: "b1".into(),
            name: "rmnet_data0".into(),
            ifindex: 6,
            rx,
            tx: rx / 2,
            uptime,
        }
    }

    fn now(uptime: u64, wall: i64, synced: bool) -> Now {
        Now {
            wall,
            uptime,
            boot: "b1".into(),
            synced,
        }
    }

    #[test]
    fn a_saved_book_reads_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let wall = 1_797_922_800;
        let mut book = Book::default();
        book.record(reading(0, 10), &now(10, wall, true), "sim", &ZONE);
        book.record(reading(1000, 20), &now(20, wall + 10, true), "sim", &ZONE);
        book.record(reading(1500, 30), &now(30, wall + 20, false), "sim", &ZONE);
        book.set_cycle_day("sim", CycleDay::new(31).unwrap());
        book.correct("sim", 9999, wall + 20, &ZONE);
        save(dir.path(), &book).unwrap();
        let Loaded::Book(back) = load(dir.path()) else {
            panic!("not read back");
        };
        assert_eq!(back, book);
        assert_eq!(back.usage("sim", wall + 20, &ZONE).total, 9999);
        assert!(!dir.path().join("usage.json.new").exists());
    }

    #[test]
    fn a_counter_restarted_from_its_save_counts_each_byte_once() {
        // A crash after the save: the next reading counts from the saved one.
        let dir = tempfile::tempdir().unwrap();
        let wall = 1_797_922_800;
        let mut book = Book::default();
        book.record(reading(0, 10), &now(10, wall, true), "sim", &ZONE);
        book.record(reading(1000, 20), &now(20, wall + 10, true), "sim", &ZONE);
        save(dir.path(), &book).unwrap();
        book.record(reading(5000, 30), &now(30, wall + 20, true), "sim", &ZONE);
        let Loaded::Book(mut back) = load(dir.path()) else {
            panic!("not read back");
        };
        back.record(reading(6000, 40), &now(40, wall + 30, true), "sim", &ZONE);
        assert_eq!(back.usage("sim", wall + 30, &ZONE).counted.rx, 6000);
    }

    #[test]
    fn nothing_saved_is_an_empty_book() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(load(dir.path()), Loaded::Empty));
    }

    #[test]
    fn a_file_that_does_not_read_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("usage.json"), "{not json").unwrap();
        let Loaded::Unreadable(aside, _) = load(dir.path()) else {
            panic!("read");
        };
        assert_eq!(fs::read_to_string(aside).unwrap(), "{not json");
        assert!(matches!(load(dir.path()), Loaded::Empty));
        fs::write(dir.path().join("usage.json"), r#"{"version":99}"#).unwrap();
        assert!(matches!(load(dir.path()), Loaded::Unreadable(..)));
    }
}
