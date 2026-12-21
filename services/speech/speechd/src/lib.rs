//! speechd: dictation for Denial. A session D-Bus service that owns the
//! microphone only while dictating and turns speech into text through an
//! ordered stack of engines (remote servers, on-device Moonshine).

pub mod capture;
pub mod catalog;
pub mod chain;
pub mod config;
pub mod dbus_api;
pub mod engine;
pub mod forward;
pub mod keys;
pub mod moonshine;
pub mod pool;
pub mod remote;
pub mod session;
pub mod start_options;
pub mod wav;

#[cfg(test)]
mod fake;
