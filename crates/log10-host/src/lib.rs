//! log10 host (spec/v2/design.md §3.5–§3.7): the store, the one loop, the gate, the extension
//! registry and the model wires.
#![forbid(unsafe_code)]

pub use log10_cell::b64;
pub mod catalog;
pub mod cell;
pub mod config;
pub mod db;
pub mod egress;
pub mod embed;
pub mod env;
pub mod error;
pub mod ext;
pub mod fetch;
pub mod host;
pub mod install;
pub mod listing;
pub mod model;
pub mod providers;
pub mod roles;
pub mod secrets;
pub mod session;
pub mod settings;
pub mod shape;
pub mod store;
pub mod tool;
pub mod transport;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod testutil;

pub use error::{Error, ModelError};
pub use host::{Front, Host, Input, Role, Start};
