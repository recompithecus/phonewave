//! The service's D-Bus names, polkit action and state directory.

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
