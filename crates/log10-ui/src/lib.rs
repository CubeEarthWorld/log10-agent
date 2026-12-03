//! The log10 GUI screen (ui.md §5, workplan G2-G5). Written in Dioxus, compiled to wasm32 and run
//! inside the shell's webview (or a plain browser). It draws the Host's five topics from snapshots
//! and deltas and computes no Host state. The shell uses only `msg` (feature `view` off).
pub mod msg;
pub mod store;

#[cfg(feature = "view")]
mod artifact;
#[cfg(feature = "view")]
mod contrib;
#[cfg(feature = "view")]
mod fleet;
#[cfg(feature = "view")]
mod layout;
#[cfg(feature = "view")]
mod log;
#[cfg(feature = "view")]
mod md;
#[cfg(feature = "view")]
mod prefs;
#[cfg(feature = "view")]
mod slash;
#[cfg(feature = "view")]
mod stats;
#[cfg(feature = "view")]
mod text;
#[cfg(feature = "view")]
mod theme;
#[cfg(test)]
mod tokens;
#[cfg(feature = "view")]
mod ui;
#[cfg(feature = "view")]
mod view;

#[cfg(feature = "view")]
pub use view::launch;
