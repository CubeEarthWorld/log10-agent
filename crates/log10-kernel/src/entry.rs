//! The six Entry kinds (§3.3). Bodies live elsewhere; entries hold their blake3 hashes.

use crate::mandate::Mandate;
use crate::policy::Rule;
use crate::sched::Tier;
use crate::taint::Taint;
use log10_proto::{Answer, EffectKey, Mode, Seq, SessionId, Status};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// blake3 of a stored body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Blob(pub [u8; 32]);

impl Blob {
    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }
}

/// Origin of an `Observation`. Human text is `User`, model text `Assistant`, tool output `Result` (§3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    External,
    Child,
    Peer,
    Host,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// Reasoning tokens, already included in `output`; 0 when the provider does not report them.
    #[serde(default)]
    pub reasoning: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Error,
    Denied,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    /// Only from the bound Front.
    User {
        text: String,
    },
    Observation {
        source: Source,
        text: String,
    },
    Assistant {
        text: String,
        reasoning: Vec<Blob>,
        calls: Vec<Call>,
        usage: Usage,
        model: String,
    },
    Result {
        call: String,
        status: Outcome,
        /// What the model sees.
        body: Blob,
        /// What a screen shows instead, when it differs. `project` never reads it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<Blob>,
    },
    Summary {
        text: String,
    },
    Admin(Admin),
}

/// What the human or the Host did to a run (`Admin::Control`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Paused,
    Resumed,
    Stopped,
    /// The leader has been told how the run ended.
    Reported,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Admin {
    Answer {
        answer: Answer,
        key: EffectKey,
    },
    Mode(Mode),
    Mandate(Mandate),
    /// A Run/Always answer recorded in the root log; applies to every descendant.
    Rule(Rule),
    /// A task of a plan: written to the run's root log, where a restart reads the plan from. The
    /// leader's own log gets the same entry without the prompt.
    Spawn {
        session: SessionId,
        name: String,
        after: Vec<String>,
        #[serde(default)]
        prompt: String,
        #[serde(default)]
        write: bool,
        #[serde(default)]
        tier: Tier,
        #[serde(default)]
        builder: String,
    },
    /// How a task ended, in the log of its session: the one place a restart (and the leader's
    /// report) reads the outcome from. `status` is Done, Failed or Cancelled; `verified` is that
    /// the stop-check passed; `summary` is at most `brief::SUMMARY_MAX` bytes.
    End {
        status: Status,
        verified: bool,
        summary: String,
    },
    /// A change of a run's course, in its root log.
    Control(Control),
    /// Tokens a leader episode used for the run, in its root log.
    Charge(u64),
    /// Host-observed taint (e.g. a connector read of private data, a child's taint).
    Taint(Taint),
    /// The Builder, model and workspace a session runs with: recorded at its start and again at
    /// every switch. Restart and the fleet view read the latest one (the log is the only record).
    Session {
        builder: String,
        model: String,
        workspace: String,
    },
    /// Deferred tools a `tool_search` result or a human `/use` loaded (design 3.4). They stay
    /// callable until the next Summary: a compaction does not carry loading over.
    Loaded {
        tools: Vec<String>,
    },
    /// First entry after a fork's seed: this log began as a copy of `parent` before position `at`.
    Fork {
        parent: SessionId,
        at: Seq,
    },
}
