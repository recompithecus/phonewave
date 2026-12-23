//! The service's names, in one place. The name `divergence` is not settled:
//! to rename it, change these, the two literals zbus needs in `bus.rs`
//! (`interface(name)` and the error prefix) and the files in `packaging/`.
//! `git grep -n divergence` lists them all; the tests in `bus.rs` fail when
//! one of them is left behind.

/// The well-known name on the system bus.
pub const BUS_NAME: &str = "org.divergence";
/// The object that carries `INTERFACE`.
pub const PATH: &str = "/org/divergence";
/// Mobile data use per SIM and billing cycle.
pub const INTERFACE: &str = "org.divergence.Usage1";
/// The prefix of the errors the methods return.
pub const ERROR_PREFIX: &str = "org.divergence.Error";
/// The polkit action a caller other than root needs to change a setting.
pub const CONFIGURE_ACTION: &str = "org.divergence.configure";
/// Where the counts live; systemd's `StateDirectory=`.
pub const STATE_DIR: &str = "/var/lib/divergence";
/// The name the daemon logs under.
pub const DAEMON: &str = "divergence";
