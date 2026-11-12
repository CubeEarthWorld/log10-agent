//! Port to the session's sandbox (design §3.1, §3.2). W5 (tools) and W9/W10 (OS cells) implement it.

use crate::error::Error;
use log10_kernel::policy::Effect;
use serde_json::Value;

/// Result of one tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// What the model sees (body and `[exit N]`, nothing else).
    pub model: String,
    /// What a Front shows instead, if different (e.g. an edit's diff).
    pub display: Option<String>,
    /// Process exit code, for tools that spawn one.
    pub exit: Option<i32>,
}

/// One cell per session. All tools (read, edit, write, grep, glob, bash) run inside it.
///
/// Contract:
/// - `run` executes one call with the session's confinement. A tool-level failure (file missing,
///   non-zero exit, timeout) is an `Ok(Output)` the model can read; `Err` means the cell itself
///   failed (cannot start, died).
/// - `cancel` stops every in-flight `run`; each returns promptly with an `Output` saying so.
///   Calls issued after `cancel` run normally. It must not be blocked behind a running call.
/// - Calls may overlap: the loop runs independent reads concurrently (§3.6).
#[allow(
    async_fn_in_trait,
    reason = "generic use only; hosts run on one current_thread runtime"
)]
pub trait Cell {
    async fn run(&self, name: &str, args: &Value) -> Result<Output, Error>;
    async fn cancel(&self) -> Result<(), Error>;
    /// What a call does beyond this cell's boundary: `None` when the cell confines it, else the
    /// effect a human must allow first (an unconfined cell's writes and commands are `Escalate`).
    /// The session decides it and redeems the grant immediately before `run`. Required (no
    /// default) so a wrapper cannot silently drop its inner cell's answer.
    fn effect(&self, name: &str, args: &Value) -> Option<Effect>;
    /// The cell's owner is done after the calls it just ran, so the turn ends without another
    /// model round (a leader episode ends after `spawn`, design 3.9).
    fn finished(&self) -> bool {
        false
    }
}
