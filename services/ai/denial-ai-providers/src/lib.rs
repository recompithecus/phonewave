//! Shared policy, runtime state and Secret Service access.
mod config;
pub mod doc;
mod policy;
pub mod secrets;
pub mod session;
mod state;

pub use config::{Capability, Context, Endpoint, Reach, Registry, Route, Runtime, SecretRef};
pub use policy::{Access, Network, Request};
pub use state::{Failure, Fit, Health, History, Plan, Record, Service, Skip};

#[cfg(test)]
mod tests;
