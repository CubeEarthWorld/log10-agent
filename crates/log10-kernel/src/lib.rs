//! Pure kernel of log10 (spec/design.md §3.3): no I/O, no clock, no randomness.
#![forbid(unsafe_code)]

pub mod attention;
pub mod batch;
pub mod brief;
pub mod catalog;
pub mod compact;
pub mod entry;
pub mod fork;
pub mod grant;
pub mod log;
pub mod mandate;
pub mod mode;
pub mod policy;
pub mod project;
pub mod recover;
pub mod sched;
pub mod taint;
