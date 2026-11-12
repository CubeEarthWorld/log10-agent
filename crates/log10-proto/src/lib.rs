//! Commands (Front → Host) and events (Host → Front). Types only (spec/design.md §3.7).
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(pub String);

/// An approval request (one card in the attention queue).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub String);

/// Per-topic monotone event number; also a log position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

/// Hex blake3 of an effect; equal keys are coalesced into one approval card.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EffectKey(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    ReadOnly,
    Auto,
    FullAccess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Allow,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Once,
    Run,
    Always,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub request: RequestId,
    pub choice: Choice,
    pub scope: Scope,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Session(SessionId),
    Fleet,
    Attention,
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub id: u64,
    pub cmd: Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    Submit {
        session: SessionId,
        text: String,
    },
    Cancel {
        session: SessionId,
    },
    Answer(Answer),
    Subscribe {
        topic: Topic,
        from: Option<Seq>,
    },
    Unsubscribe {
        topic: Topic,
    },
    NewSession {
        builder: String,
        workspace: String,
    },
    /// A human-started run: `text` goes to a new `lead` session as its first User entry.
    Spawn {
        workspace: String,
        text: String,
    },
    SetMode {
        session: SessionId,
        mode: Mode,
    },
    Pause {
        run: RunId,
    },
    Stop {
        run: RunId,
    },
    Resume {
        run: RunId,
    },
    ReadEntries {
        session: SessionId,
        from: Seq,
        limit: u32,
    },
    /// Standing instructions are written by the human only (§3.9); the leader can only propose
    /// one, which arrives as an attention item. The list is the `Settings` topic.
    AddStanding {
        text: String,
    },
    EditStanding {
        id: u64,
        text: String,
    },
    DeleteStanding {
        id: u64,
    },
    /// The human loads a deferred tool into a session (`/use`): recorded as `Admin::Loaded`
    /// until the next compaction. A developer-hidden tool cannot be loaded.
    UseTool {
        session: SessionId,
        tool: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// `result` is command-specific (e.g. entries for `ReadEntries`); `Err` is a message.
    Reply {
        id: u64,
        result: Result<Value, String>,
    },
    Snapshot {
        topic: Topic,
        seq: Seq,
        state: State,
    },
    Delta {
        topic: Topic,
        seq: Seq,
        change: Change,
    },
    /// The Host dropped deltas for this subscriber; resubscribe. The Host never terminates on overload.
    Lagged { topic: Topic },
    /// A piece of the answer being streamed. For screens only: it is not logged, may be dropped
    /// under load, and the finished `Assistant` entry replaces it.
    Partial { session: SessionId, text: String },
    /// A turn started by `Submit` has ended (after its last entry was published). Sent to the
    /// session's subscribers and to the connection that submitted.
    TurnDone {
        session: SessionId,
        outcome: TurnEnd,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    /// The model stopped (and the stop check, if any, was satisfied or gave up).
    Done,
    Cancelled,
    Failed {
        message: String,
    },
}

/// Session entries are `Value` because the Entry type lives in log10-kernel, which depends on this crate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Session(Vec<Value>),
    Fleet(Vec<Run>),
    Attention(Vec<AttentionItem>),
    Settings(Value),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Entry(Value),
    /// Upsert of one task, keyed by (run, session).
    Task {
        run: RunId,
        task: Task,
    },
    Attention(AttentionItem),
    Resolved(RequestId),
    Settings(Value),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub run: RunId,
    pub tasks: Vec<Task>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub session: SessionId,
    pub name: String,
    /// DAG depth: 0 for tasks without `after`.
    pub phase: u32,
    pub status: Status,
    pub tokens: u64,
    pub cost_micros: u64,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionItem {
    pub request: RequestId,
    pub effect_key: EffectKey,
    pub summary: String,
    /// Number of coalesced requesters.
    pub count: u32,
    pub scopes: Vec<Scope>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::json;

    fn round<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(v: T) {
        let s = serde_json::to_string(&v).unwrap();
        assert_eq!(serde_json::from_str::<T>(&s).unwrap(), v, "{s}");
    }

    fn sid() -> SessionId {
        SessionId("s1".into())
    }

    fn item() -> AttentionItem {
        AttentionItem {
            request: RequestId("r1".into()),
            effect_key: EffectKey("ab".into()),
            summary: "pypi.org read".into(),
            count: 12,
            scopes: vec![Scope::Once, Scope::Run, Scope::Always],
        }
    }

    fn task(status: Status) -> Task {
        Task {
            session: sid(),
            name: "t".into(),
            phase: 1,
            status,
            tokens: 10,
            cost_micros: 20,
            elapsed_ms: 30,
        }
    }

    #[test]
    fn commands_round_trip() {
        let run = RunId("run".into());
        let topics = [
            Topic::Session(sid()),
            Topic::Fleet,
            Topic::Attention,
            Topic::Settings,
        ];
        let mut cmds = vec![
            Command::Submit {
                session: sid(),
                text: "hi".into(),
            },
            Command::Cancel { session: sid() },
            Command::NewSession {
                builder: "coding".into(),
                workspace: "/w".into(),
            },
            Command::Spawn {
                workspace: "/w".into(),
                text: "goal".into(),
            },
            Command::Pause { run: run.clone() },
            Command::Stop { run: run.clone() },
            Command::Resume { run },
            Command::ReadEntries {
                session: sid(),
                from: Seq(3),
                limit: 50,
            },
            Command::AddStanding { text: "t".into() },
            Command::EditStanding {
                id: 1,
                text: "u".into(),
            },
            Command::DeleteStanding { id: 1 },
        ];
        for choice in [Choice::Allow, Choice::Deny] {
            for scope in [Scope::Once, Scope::Run, Scope::Always] {
                cmds.push(Command::Answer(Answer {
                    request: RequestId("r".into()),
                    choice,
                    scope,
                }));
            }
        }
        for mode in [Mode::ReadOnly, Mode::Auto, Mode::FullAccess] {
            cmds.push(Command::SetMode {
                session: sid(),
                mode,
            });
        }
        for topic in topics {
            cmds.push(Command::Subscribe {
                topic: topic.clone(),
                from: None,
            });
            cmds.push(Command::Subscribe {
                topic: topic.clone(),
                from: Some(Seq(7)),
            });
            cmds.push(Command::Unsubscribe { topic });
        }
        for (id, cmd) in cmds.into_iter().enumerate() {
            round(Envelope { id: id as u64, cmd });
        }
    }

    #[test]
    fn events_round_trip() {
        let run = Run {
            run: RunId("run".into()),
            tasks: [
                Status::Pending,
                Status::Running,
                Status::Done,
                Status::Failed,
                Status::Cancelled,
            ]
            .into_iter()
            .map(task)
            .collect(),
        };
        let states = [
            State::Session(vec![json!({"user": {"text": "hi"}})]),
            State::Fleet(vec![run.clone()]),
            State::Attention(vec![item()]),
            State::Settings(json!({"mode": "auto"})),
        ];
        let changes = [
            Change::Entry(json!({"summary": {"text": "s"}})),
            Change::Task {
                run: run.run.clone(),
                task: task(Status::Done),
            },
            Change::Attention(item()),
            Change::Resolved(RequestId("r1".into())),
            Change::Settings(json!(1)),
        ];
        round(Event::Reply {
            id: 1,
            result: Ok(json!([1, 2])),
        });
        round(Event::Reply {
            id: 2,
            result: Err("no such session".into()),
        });
        round(Event::Lagged {
            topic: Topic::Fleet,
        });
        round(Event::Partial {
            session: sid(),
            text: "par".into(),
        });
        for outcome in [
            TurnEnd::Done,
            TurnEnd::Cancelled,
            TurnEnd::Failed {
                message: "boom".into(),
            },
        ] {
            round(Event::TurnDone {
                session: sid(),
                outcome,
            });
        }
        for (i, state) in states.into_iter().enumerate() {
            round(Event::Snapshot {
                topic: Topic::Fleet,
                seq: Seq(i as u64),
                state,
            });
        }
        for (i, change) in changes.into_iter().enumerate() {
            round(Event::Delta {
                topic: Topic::Attention,
                seq: Seq(i as u64),
                change,
            });
        }
    }
}
