//! The five Entry kinds (§3.3). Bodies live in blobs; entries hold their hashes.

use crate::{
    Approver, Blob, CallId, Choice, Course, InstanceKey, Json, Labels, Mandate, Mode, OperatorId,
    PartyId, RequestId, RoleName, Scope, ScopeKey, Seq, SessionId, Status, Tier,
};
use serde::{Deserialize, Serialize};

/// Four speakers; only the Operator has authority, and an entry naming one grants nothing (the
/// authenticated Operator is a sealed kernel type).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    Operator {
        id: OperatorId,
        role: RoleName,
    },
    Party {
        id: PartyId,
    },
    /// A parent, a child or another agent; `from` names it for the model.
    Agent {
        from: String,
    },
    /// A trigger or a Host notice.
    System {
        from: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Text(String),
    Attachment {
        blob: Blob,
        media: String,
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    pub id: CallId,
    pub tool: String,
    pub args: Json,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// Already included in `output`; 0 when the provider does not report it.
    #[serde(default)]
    pub reasoning: u64,
    /// What the turn cost, priced by the Host from its model table. A run's charges are the sum
    /// over its sessions' Turns, so they need no entry of their own.
    #[serde(default)]
    pub cost_micros: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Error,
    Denied,
    Cancelled,
    /// Closed on resume: the call may have crossed the boundary and is never run again.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    Said {
        speaker: Speaker,
        parts: Vec<Part>,
        #[serde(default, skip_serializing_if = "Labels::is_empty")]
        labels: Labels,
    },
    Turn {
        text: String,
        reasoning: Vec<Blob>,
        calls: Vec<Call>,
        usage: Usage,
        model: String,
    },
    Result {
        call: CallId,
        status: Outcome,
        /// What the model sees.
        body: Blob,
        /// What a screen shows instead, when it differs. Projection never reads it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<Blob>,
        #[serde(default, skip_serializing_if = "Labels::is_empty")]
        labels: Labels,
        /// Hex blake3 digests of the rules that decided this call's outside touches (from
        /// `Grant::redeem`); their text is stored as blobs, so a later edit of the configuration
        /// does not hide which rules allowed it (§3.5). Empty for calls that touched only the cell.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rules: Vec<String>,
    },
    /// Compaction boundary and its summary.
    Fold {
        summary: String,
    },
    Admin(Box<Admin>),
}

impl Entry {
    /// Returns the inner `Admin` payload when this entry is `Entry::Admin`.
    pub fn admin(&self) -> Option<&Admin> {
        match self {
            Self::Admin(a) => Some(a),
            _ => None,
        }
    }
}

/// Who answered a card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    Operator { id: OperatorId, role: RoleName },
    Reviewer { model: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Admin {
    /// An answer to one instance of a card, with the labels the card showed.
    Answer {
        request: RequestId,
        instance: InstanceKey,
        scope_key: ScopeKey,
        labels: Labels,
        choice: Choice,
        scope: Scope,
        by: By,
    },
    /// The settings a session runs with: at its start and at every change, the last one wins.
    /// `digest` is the hash of the effective configuration (rules, roles, exposure, models).
    /// Pausing, resuming and stopping a run are changes of `course` in its root log.
    Config {
        mode: Mode,
        approver: Approver,
        role: RoleName,
        model: String,
        workspace: String,
        digest: String,
        #[serde(default)]
        course: Course,
        /// Reasoning strength; `None` is the Host's default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        /// The name of a connection the person configured in the home; `None` is the default one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        /// Digest of the blob holding the session's tools array with each tool's origin, fixed
        /// at its start and kept by every later Config and on resume (design §3.6).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tools: Option<String>,
        /// Digest of the blob holding the data of the session's role, fixed the same way.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role_data: Option<String>,
    },
    /// A task of a plan.
    Spawn {
        session: SessionId,
        name: String,
        #[serde(default)]
        after: Vec<String>,
        #[serde(default)]
        prompt: String,
        #[serde(default)]
        write: bool,
        #[serde(default)]
        tier: Tier,
        role: RoleName,
        /// Boxed: it is the largest part of the largest entry.
        mandate: Box<Mandate>,
        /// The child's model, effort and connection; `None`: the tier's model, the Host's
        /// effort, the default connection.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        /// An outside agent does the task instead of a model: an A2A peer by name, or a
        /// command-line agent by its argv (`{prompt}` filled when it runs).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<Vec<String>>,
    },
    /// How a task ended. `status` is Completed, Failed or Canceled.
    End {
        status: Status,
        verified: bool,
        summary: String,
    },
    /// Deferred tools loaded until the next Fold.
    Loaded { tools: Vec<String> },
    /// The person's goal for the session (`/goal`), shown to the model every round; the last one
    /// wins, `None` clears it.
    Goal {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// This log began as a copy of `parent` before position `at`.
    Fork { parent: SessionId, at: Seq },
    /// Model use that is not a Turn of this session (the reviewer's rounds, compaction
    /// summaries): counted in the session's and so the run's charges, never shown to the model.
    Charge {
        by: String,
        usage: Usage,
        /// The model that was used, to price it; empty in logs from before it was recorded.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        model: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::round;
    use crate::{
        Budget, Class, Cond, Label, Op, Pattern, Permit, Rule, Scalar, Target, View, Workspace,
    };

    fn mandate() -> Mandate {
        Mandate {
            view: View {
                workspace: Workspace::Rw,
                hidden: [".env".to_owned()].into(),
                readonly: Default::default(),
                labelled: [("secrets".to_owned(), Labels::of(&["private"]))].into(),
            },
            mode: Mode::Normal,
            rules: vec![Rule {
                tool: Pattern::Any,
                target: Pattern::Prefix("net:".into()),
                class: Class::Commit,
                args: vec![Cond {
                    field: "/amount".into(),
                    op: Op::Le(5000),
                }],
                labels: Labels::of(&["external"]),
                roles: vec![RoleName("admin".into())],
                value: Permit::Ask,
            }],
            budget: Budget {
                tokens: 1,
                agents: 2,
                concurrency: 3,
                deadline_ms: Some(5),
                writers: 6,
                questions: 7,
            },
        }
    }

    #[test]
    fn entries_round_trip() {
        let labels = Labels(
            [Label("external".into()), Label("phi".into())]
                .into_iter()
                .collect(),
        );
        let speakers = [
            Speaker::Operator {
                id: OperatorId("o".into()),
                role: RoleName("admin".into()),
            },
            Speaker::Party {
                id: PartyId("p".into()),
            },
            Speaker::Agent {
                from: "child".into(),
            },
            Speaker::System {
                from: "cron".into(),
            },
        ];
        let mut entries: Vec<Entry> = speakers
            .into_iter()
            .map(|speaker| Entry::Said {
                speaker,
                parts: vec![
                    Part::Text("hi".into()),
                    Part::Attachment {
                        blob: Blob([7; 32]),
                        media: "image/png".into(),
                        name: "a.png".into(),
                    },
                ],
                labels: labels.clone(),
            })
            .collect();
        entries.push(Entry::Turn {
            text: "t".into(),
            reasoning: vec![Blob([1; 32])],
            calls: vec![Call {
                id: CallId("c".into()),
                tool: "read".into(),
                args: Json(r#"{"path":"a"}"#.into()),
            }],
            usage: Usage {
                input: 1,
                output: 2,
                cache_read: 3,
                cache_write: 4,
                reasoning: 1,
                cost_micros: 9,
            },
            model: "m".into(),
        });
        for status in [
            Outcome::Ok,
            Outcome::Error,
            Outcome::Denied,
            Outcome::Cancelled,
            Outcome::Unknown,
        ] {
            entries.push(Entry::Result {
                call: CallId("c".into()),
                status,
                body: Blob([2; 32]),
                display: Some(Blob([3; 32])),
                labels: labels.clone(),
                rules: vec!["ab".into()],
            });
        }
        entries.push(Entry::Result {
            call: CallId("c".into()),
            status: Outcome::Ok,
            body: Blob([2; 32]),
            display: None,
            labels: Labels::default(),
            rules: vec![],
        });
        entries.push(Entry::Fold {
            summary: "s".into(),
        });
        let by = [
            By::Operator {
                id: OperatorId("o".into()),
                role: RoleName("r".into()),
            },
            By::Reviewer { model: "m".into() },
        ];
        for (by, scope) in by.into_iter().zip([Scope::Once, Scope::Always]) {
            entries.push(Entry::Admin(Box::new(Admin::Answer {
                request: RequestId("r".into()),
                instance: InstanceKey("ab".into()),
                scope_key: ScopeKey {
                    tool: "fetch".into(),
                    target: Target("net:a.org".into()),
                    class: Class::Read,
                },
                labels: labels.clone(),
                choice: Choice::Allow,
                scope,
                by,
            })));
        }
        entries.push(Entry::Admin(Box::new(Admin::Config {
            mode: Mode::Full,
            approver: Approver::Reviewer,
            role: RoleName("code".into()),
            model: "m".into(),
            workspace: "/w".into(),
            digest: "d".into(),
            course: Course::Paused,
            effort: Some("low".into()),
            provider: Some("fast".into()),
            tools: Some("t".into()),
            role_data: Some("r".into()),
        })));
        entries.push(Entry::Admin(Box::new(Admin::Spawn {
            session: SessionId("s".into()),
            name: "n".into(),
            after: vec!["a".into()],
            prompt: "p".into(),
            write: true,
            tier: Tier::Scout,
            role: RoleName("code".into()),
            mandate: Box::new(mandate()),
            model: Some("m2".into()),
            effort: None,
            provider: Some("fast".into()),
            agent: None,
            command: Some(vec!["cli".into(), "{prompt}".into()]),
        })));
        entries.push(Entry::Admin(Box::new(Admin::End {
            status: Status::Completed,
            verified: true,
            summary: "ok".into(),
        })));
        entries.push(Entry::Admin(Box::new(Admin::Loaded {
            tools: vec!["t".into()],
        })));
        entries.push(Entry::Admin(Box::new(Admin::Goal {
            text: Some("ship".into()),
        })));
        entries.push(Entry::Admin(Box::new(Admin::Goal { text: None })));
        entries.push(Entry::Admin(Box::new(Admin::Fork {
            parent: SessionId("p".into()),
            at: Seq(3),
        })));
        entries.push(Entry::Admin(Box::new(Admin::Charge {
            by: "reviewer".into(),
            model: "m".into(),
            usage: Usage {
                input: 9,
                cost_micros: 4,
                ..Usage::default()
            },
        })));
        assert_eq!(
            serde_json::to_string(&Entry::Admin(Box::new(Admin::Goal { text: None }))).unwrap(),
            r#"{"admin":{"goal":{}}}"#
        );
        for e in entries {
            round(e);
        }
        round(Scalar::Null);
        for op in [
            Op::Eq(Scalar::Bool(true)),
            Op::Ge(1),
            Op::In(vec![Scalar::Int(1), Scalar::Str("x".into())]),
            Op::Type(crate::JsonType::Object),
        ] {
            round(op);
        }
        round(Pattern::Exact("a*".into()));
    }
}
