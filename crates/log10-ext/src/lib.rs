//! log10 standard extensions (design §3.2, §3.6). Each extension is one cargo feature; an
//! embedding app picks the ones it needs. Extensions reach files, network and processes only
//! through their ports (`Cx`), never directly.
#![forbid(unsafe_code)]

#[cfg(feature = "files")]
pub mod files;

#[cfg(feature = "commands")]
pub mod commands;
#[cfg(any(
    feature = "skills",
    feature = "commands",
    feature = "mcp",
    feature = "instructions"
))]
mod declared;
#[cfg(feature = "front")]
pub mod front;
#[cfg(feature = "instructions")]
pub mod instructions;
#[cfg(feature = "long-term-memory")]
pub mod long_term_memory;
#[cfg(feature = "mcp")]
pub mod mcp;
#[cfg(feature = "media")]
pub mod media;
#[cfg(feature = "notify")]
pub mod notify;
#[cfg(feature = "skills")]
pub mod skills;
/// The declared extensions of installed units and the check of their versions.
#[cfg(all(feature = "skills", feature = "commands", feature = "mcp"))]
pub mod units;
#[cfg(feature = "web")]
pub mod web;

#[cfg(feature = "a2a")]
pub mod a2a;
#[cfg(feature = "agents")]
pub mod agents;
#[cfg(feature = "lead")]
pub mod lead;
#[cfg(feature = "recall")]
pub mod recall;
#[cfg(feature = "schedule")]
pub mod schedule;

#[cfg(test)]
mod testkit;
