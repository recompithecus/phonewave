//! divergence: counts mobile data per SIM and billing cycle. See README.md.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use divergence::book::Book;
use divergence::bus::{self, Shared};
use divergence::names::{DAEMON, STATE_DIR};
use divergence::store::{self, Loaded};
use divergence::{daemon, sysfs};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{DAEMON}: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    if let Some(arg) = std::env::args().nth(1) {
        return Err(format!("unknown argument {arg}; usage: {DAEMON}"));
    }
    let dir = PathBuf::from(STATE_DIR);
    let book = match store::load(&dir) {
        Loaded::Book(book) => book,
        Loaded::Empty => Book::default(),
        Loaded::Unreadable(path, why) => {
            eprintln!("{DAEMON}: {}: {why}; counting from nothing", path.display());
            Book::default()
        }
    };
    let shared = Arc::new(Mutex::new(Shared::new(book, dir)));
    async_io::block_on(async {
        let (wake, woken) = async_channel::bounded(1);
        let conn = bus::serve(shared.clone(), wake)
            .await
            .map_err(|e| format!("D-Bus: {e}"))?;
        eprintln!("{DAEMON}: on the system bus");
        daemon::run(conn, shared, Path::new(sysfs::NET), woken).await
    })
}
