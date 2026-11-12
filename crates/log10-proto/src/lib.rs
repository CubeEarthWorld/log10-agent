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

/// A secret value (an API key). It serializes as a plain string so a front can send it, but its
/// `Debug` never shows it, so a logged command or error cannot leak it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

/// How a tool is shown to the model (design 3.4). Presentation, never access control.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exposure {
    /// Declared from the first request.
    Direct,
    /// Listed by name; its definition reaches the model through `tool_search` or `tool_call`.
    #[default]
    Deferred,
    /// Registered, never shown, never executed.
    Hidden,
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
    /// Reply: `[SessionInfo]`, newest first.
    ListSessions,
    /// Reply: `ConfigView` (never the key).
    GetConfig,
    /// Saves the provider in `config.json`; reply `{"restart": true}` (no live model swap).
    SetProvider {
        provider: String,
        base_url: Option<String>,
        model: String,
        effort: Option<String>,
        /// Id of a key file written by `SetKey`.
        key: Option<String>,
    },
    SetKey {
        id: String,
        key: Secret,
    },
    /// A new session that starts as a copy of `session` before the position `at` (the end when
    /// `None`); the original stays as it was. Reply `{"session": id}`.
    Fork {
        session: SessionId,
        at: Option<Seq>,
    },
    /// Reply: `[ToolInfo]`, for the host's tools or, with `session`, as that session sees them.
    ListTools {
        session: Option<SessionId>,
    },
    /// Saved; effective in sessions opened after this (a session's tool array is fixed).
    SetToolExposure {
        pattern: String,
        exposure: Exposure,
    },
    /// `config` is an MCP server config. It is saved and shown as a card; it starts on approval.
    AddMcp {
        config: Value,
    },
    RemoveMcp {
        name: String,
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
    /// The whole thing being approved (full command, path, setting key); empty = `summary` says it all.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// One row of `ListSessions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session: SessionId,
    pub title: String,
    pub workspace: String,
    pub model: String,
    /// Number of entries.
    pub len: u64,
    /// The session this one was forked from, and the position it was forked at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Seq>,
    pub mode: Mode,
}

/// Reply of `GetConfig`. Carries no key: `has_key` says whether one is found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigView {
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub key_id: Option<String>,
    pub has_key: bool,
    pub api_key_env: Option<String>,
    /// The OS sandbox in use (`none` until one is wired in).
    pub cell: String,
    pub mode: Mode,
    /// Names of the configured MCP servers.
    pub mcp: Vec<String>,
}

/// One row of `ListTools`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub group: String,
    pub description: String,
    pub exposure: Exposure,
    /// Callable in the session now (direct, or deferred and loaded).
    pub loaded: bool,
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
            detail: String::new(),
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
            Command::UseTool {
                session: sid(),
                tool: "t".into(),
            },
            Command::ListSessions,
            Command::GetConfig,
            Command::SetProvider {
                provider: "anthropic".into(),
                base_url: None,
                model: "m".into(),
                effort: None,
                key: None,
            },
            Command::SetProvider {
                provider: "openai-chat".into(),
                base_url: Some("http://x/v1".into()),
                model: "m".into(),
                effort: Some("low".into()),
                key: Some("main".into()),
            },
            Command::SetKey {
                id: "main".into(),
                key: Secret("sk-x".into()),
            },
            Command::Fork {
                session: sid(),
                at: None,
            },
            Command::Fork {
                session: sid(),
                at: Some(Seq(4)),
            },
            Command::ListTools { session: None },
            Command::ListTools {
                session: Some(sid()),
            },
            Command::AddMcp {
                config: json!({"name": "m", "command": "x", "args": ["a"]}),
            },
            Command::RemoveMcp { name: "m".into() },
        ];
        for exposure in [Exposure::Direct, Exposure::Deferred, Exposure::Hidden] {
            cmds.push(Command::SetToolExposure {
                pattern: "mcp__*".into(),
                exposure,
            });
        }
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
        let detailed = AttentionItem {
            detail: "rm -rf x".into(),
            ..item()
        };
        round(Event::Delta {
            topic: Topic::Attention,
            seq: Seq(0),
            change: Change::Attention(detailed),
        });
        round(SessionInfo {
            session: sid(),
            title: "t".into(),
            workspace: "/w".into(),
            model: "m".into(),
            len: 3,
            parent: Some(SessionId("p".into())),
            at: Some(Seq(2)),
            mode: Mode::Auto,
        });
        round(SessionInfo {
            session: sid(),
            title: String::new(),
            workspace: String::new(),
            model: String::new(),
            len: 0,
            parent: None,
            at: None,
            mode: Mode::ReadOnly,
        });
        round(ConfigView {
            provider: Some("anthropic".into()),
            base_url: None,
            model: Some("m".into()),
            effort: None,
            key_id: Some("main".into()),
            has_key: true,
            api_key_env: None,
            cell: "none".into(),
            mode: Mode::ReadOnly,
            mcp: vec!["fs".into()],
        });
        round(ToolInfo {
            name: "read".into(),
            group: "core".into(),
            description: "d".into(),
            exposure: Exposure::Direct,
            loaded: true,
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

    #[test]
    fn secret_never_shows_in_debug_and_is_a_plain_string() {
        let k = Secret("sk-SECRET".into());
        assert_eq!(format!("{k:?}"), "***");
        let c = Command::SetKey {
            id: "main".into(),
            key: k,
        };
        let env = Envelope {
            id: 1,
            cmd: c.clone(),
        };
        assert!(!format!("{c:?}{env:?}").contains("sk-SECRET"));
        let j = serde_json::to_value(&c).unwrap();
        assert_eq!(j, json!({"set_key": {"id": "main", "key": "sk-SECRET"}}));
    }

    #[test]
    fn attention_detail_is_optional_on_the_wire() {
        let old = json!({"request": "r", "effect_key": "k", "summary": "s", "count": 1, "scopes": ["once"]});
        let it: AttentionItem = serde_json::from_value(old).unwrap();
        assert_eq!(it.detail, "");
        let s = serde_json::to_string(&item()).unwrap();
        assert!(!s.contains("detail"), "{s}");
    }
}
