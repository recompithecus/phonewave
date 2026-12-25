//! divergence: counts mobile data per SIM and billing cycle, from the link
//! dmail's data session uses, and serves the count on the system bus.

pub mod book;
pub mod bus;
pub mod calendar;
pub mod cycle;
pub mod daemon;
pub mod dmail;
pub mod enforce;
pub mod guard;
pub mod meter;
pub mod names;
pub mod polkit;
pub mod store;
pub mod sysfs;
