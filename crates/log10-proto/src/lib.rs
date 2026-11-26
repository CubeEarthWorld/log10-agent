//! Types shared by Front, Host and kernel (spec/v2/design.md §3.3, §3.5, §3.7). Types only: no
//! logic beyond a few one-line accessors, no dependency but serde.
#![forbid(unsafe_code)]

mod entry;
pub mod rank;
mod wire;
#[cfg(test)]
mod edge_tests;

pub use entry::*;
pub use wire::*;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

macro_rules! id {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => {$(
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);
    )*};
}

id! {
    SessionId,
    RunId,
    /// One card in the attention queue.
    RequestId,
    /// A tool call, as the model named it.
    CallId,
    OperatorId,
    PartyId,
    /// An Operator's role (`admin`, `agent`, ...): who may answer a card.
    RoleName,
    /// Hex blake3 of (tool, normalised Touch, normalised arguments). Grants and coalescing use it.
    InstanceKey,
}

/// Per-topic monotone event number; also a log position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

/// JSON text: tool arguments and schemas. The kernel parses it; proto does not depend on a JSON
/// value type, so no Entry holds an untyped value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Json(pub String);

/// blake3 of a stored body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Blob(pub [u8; 32]);

/// What a context contains (§3.3). Open set; `external` and `private` are built in.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Label(pub String);

pub const EXTERNAL: &str = "external";
/// The built-in restricted label.
pub const PRIVATE: &str = "private";

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Labels(pub BTreeSet<Label>);

impl Labels {
    pub fn of(names: &[&str]) -> Self {
        Self(names.iter().map(|n| Label((*n).to_owned())).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn is_subset(&self, o: &Labels) -> bool {
        self.0.is_subset(&o.0)
    }

    pub fn join(&self, o: &Labels) -> Labels {
        Labels(self.0.union(&o.0).cloned().collect())
    }
}

/// Ordered by power: read < change the tool declared reversible < irreversible commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    Read,
    Change,
    Commit,
}

/// A hierarchical name: `cell:`, `net:<host>`, `web:<origin>`, `svc:<port>/<op>`, `ui:<app>`,
/// `agent:`, `host:`, `config:`. Extensions add namespaces.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Target(pub String);

/// The only two domains: inside the cell, and everything else (§3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Inside,
    Outside,
}

impl Target {
    /// Decided by the name alone, never by where the tool runs.
    pub fn domain(&self) -> Domain {
        if self.0.starts_with("cell:") {
            Domain::Inside
        } else {
            Domain::Outside
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Touch {
    pub target: Target,
    pub class: Class,
}

/// A name pattern. Explicit variants, so a name containing `*` is never a wildcard.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pattern {
    Any,
    Prefix(String),
    Exact(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scalar {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonType {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

/// A closed comparison on one argument field; not an expression language (§3.3).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Eq(Scalar),
    Le(i64),
    Ge(i64),
    In(Vec<Scalar>),
    Type(JsonType),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Cond {
    /// JSON pointer into the arguments (`/amount`).
    pub field: String,
    pub op: Op,
}

/// Ordered by strictness; the join is `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permit {
    Allow,
    Ask,
    Deny,
}

/// One rule (§3.3). Its source is not a field: it is the slot of the kernel's rule set the Host
/// put it in, which the Host decides by where it read it (code, home file, workspace, extension).
/// A file therefore cannot claim to be the developer or the Operator.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Rule {
    pub tool: Pattern,
    pub target: Pattern,
    /// The strongest class the rule covers.
    pub class: Class,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<Cond>,
    /// Loosening sources: an `allow` is valid only while every context label is in this set.
    /// Tightening sources: the rule applies once all these labels are present (empty = always).
    #[serde(default, skip_serializing_if = "Labels::is_empty")]
    pub labels: Labels,
    /// Operator roles that may answer the confirmation this rule asks for; empty = any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<RoleName>,
    pub value: Permit,
}

/// A restricted label and the targets a context carrying it may still reach without a human.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Restricted {
    pub label: Label,
    pub allow: Vec<Pattern>,
}

/// The three modes (§3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    ReadOnly,
    Normal,
    Full,
}

/// The course of a run, set by the Operator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Course {
    #[default]
    Running,
    Paused,
    /// Final: no task starts again.
    Stopped,
}

/// Who answers confirmations for a session root (§3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approver {
    Human,
    Reviewer,
    Developer,
    /// Every confirmation is refused (the headless default).
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Allow,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Once,
    Session,
    Run,
    Always,
}

/// (tool, target, class): what "this session / this run / always" answers become rules for.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ScopeKey {
    pub tool: String,
    pub target: Target,
    pub class: Class,
}

/// Who may call a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Callers {
    Model,
    Operator,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    /// One line.
    pub summary: String,
    /// JSON Schema of the arguments.
    pub schema: Json,
    pub callers: Callers,
    /// Running it again after a crash is harmless. Billed or counted reads say `false`.
    pub retryable: bool,
    /// Top-level argument fields holding paths; made relative to the cell root before hashing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
}

/// How a tool is shown to the model. Presentation, never access control.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exposure {
    Direct,
    #[default]
    Deferred,
    Hidden,
}

/// One row of the exposure table, separate from the rules: it looks at the tool only.
/// `pattern` matches a tool name; `*` is any run of characters. Later rows win.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExposureRule {
    pub pattern: String,
    pub exposure: Exposure,
}

/// Ordered by power: None < Ro < Rw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Workspace {
    None,
    Ro,
    Rw,
}

/// What the cell shows (§3.3). Paths are relative to the cell root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub workspace: Workspace,
    #[serde(default)]
    pub hidden: BTreeSet<String>,
    #[serde(default)]
    pub readonly: BTreeSet<String>,
    /// Paths whose visibility puts these labels on the session from its start.
    #[serde(default)]
    pub labelled: BTreeMap<String, Labels>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub tokens: u64,
    /// Host clock, milliseconds since the Unix epoch; `None` = no deadline.
    pub deadline_ms: Option<u64>,
    /// Agents started in all.
    pub agents: u32,
    /// Agents running at once.
    pub concurrency: u32,
    /// Writers running at once.
    pub writers: u32,
    /// `ask` calls.
    pub questions: u32,
}

/// View, mode and tightening rules, and budget. A child's is never more than its parent's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mandate {
    pub view: View,
    pub mode: Mode,
    /// Only tighten.
    #[serde(default)]
    pub rules: Vec<Rule>,
    pub budget: Budget,
}

/// Which kind of model runs a task; the Host maps it to a model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Lead,
    #[default]
    Work,
    Scout,
}

/// A task's state in the A2A v1 vocabulary (`TaskState`, the same names on the wire), so a
/// child, an outside agent and a command-line agent read the same (design §3.9). The mapping to
/// the `a2a` crate's type is in `log10_ext::agents`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Status {
    #[serde(rename = "TASK_STATE_SUBMITTED")]
    Submitted,
    #[serde(rename = "TASK_STATE_WORKING")]
    Working,
    #[serde(rename = "TASK_STATE_COMPLETED")]
    Completed,
    #[serde(rename = "TASK_STATE_FAILED")]
    Failed,
    #[serde(rename = "TASK_STATE_CANCELED")]
    Canceled,
}

#[cfg(test)]
pub(crate) mod tests {
    use serde::Serialize;
    use serde::de::DeserializeOwned;

    pub fn round<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(v: T) {
        let s = serde_json::to_string(&v).unwrap();
        assert_eq!(serde_json::from_str::<T>(&s).unwrap(), v, "{s}");
    }

    #[test]
    fn domain_is_the_name_only() {
        use super::{Domain, Target};
        assert_eq!(Target("cell:src/a.rs".into()).domain(), Domain::Inside);
        for t in ["svc:mcp/read", "net:a.org", "CELL:x", "config:mode", ""] {
            assert_eq!(Target(t.into()).domain(), Domain::Outside, "{t}");
        }
    }
}
