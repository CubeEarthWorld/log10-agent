//! Pure kernel of log10 (spec/v2/design.md §3.3, §3.5): no I/O, no clock, no randomness. The one
//! piece of process state is the one-shot [`seal::Seal`].
#![forbid(unsafe_code)]

pub mod attention;
pub mod batch;
pub mod decide;
#[cfg(test)]
mod edge_tests;
pub mod grant;
pub mod key;
pub mod labels;
pub mod log;
pub mod mandate;
pub mod memory;
pub mod project;
pub mod recover;
pub mod sched;
pub mod seal;

#[cfg(all(feature = "test-seal", not(debug_assertions)))]
compile_error!("the `test-seal` feature is for tests only and cannot be built in release");
