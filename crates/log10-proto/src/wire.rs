//! Commands (Front → Host) and events (Host → Front) for the five topics (§3.7). Only what the
//! topics need: subscribing, speaking, cancelling, answering cards.

use crate::{
    Approver, Choice, Entry, Exposure, InstanceKey, Json, Labels, Mode, Part, RequestId, RoleName,
    RunId, Scope, ScopeKey, Seq, SessionId, Status, Tier, Touch,
};
use serde::{Deserialize, Serialize};

/// The wire protocol's version. `Hello` carries it and the Host refuses another; raise it on every
/// incompatible change of these types (crate versions are not the protocol).
pub const PROTOCOL: &str = "3";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    /// The session's display items.
    Session(SessionId),
    /// Runs → phases → agents.
    Fleet,
    /// Coalesced cards.
    Attention,
    /// The tool list as a session sees it (`/` filtering).
    Tools(SessionId),
    Settings,
    /// What the session spent: tokens, cost, rounds, its children (a whole value per change).
    Stats(SessionId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub id: u64,
    pub cmd: Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    /// The first message on a socket: the client's version and the launch token. The Host
    /// checks both and the peer process before it binds the connection to an Operator.
    Hello {
        version: String,
        token: String,
    },
    Subscribe {
        topic: Topic,
        from: Option<Seq>,
    },
    Unsubscribe {
        topic: Topic,
    },
    /// Starts or resumes a session: a floor command, only an Operator-bound connection may
    /// send it. `workspace` and `env` are the connecting side's; `cell` is `os`, `none` or
    /// `host`; `exec` marks a headless caller (its mode is capped by the home settings).
    Start {
        session: SessionId,
        role: RoleName,
        model: String,
        mode: Option<Mode>,
        approver: Option<Approver>,
        workspace: String,
        env: Vec<(String, String)>,
        cell: String,
        exec: bool,
    },
    Submit {
        session: SessionId,
        parts: Vec<Part>,
    },
    Cancel {
        session: SessionId,
    },
    /// Answers one instance of a card. Only an Operator-bound connection may send it. A
    /// question or failure card (no instances) is dismissed by any answer to it.
    Answer {
        request: RequestId,
        instance: InstanceKey,
        choice: Choice,
        scope: Scope,
    },
    /// A person runs one tool themselves (`/name`, `!command`), through the gate as the
    /// Operator; the call and its result are logged as Said. Ends with `TurnDone` like Submit.
    Run {
        session: SessionId,
        tool: String,
        args: Json,
    },
    /// Stores bytes for an attachment; the blob is their blake3, which the client computes and
    /// then names in a `Part::Attachment` of its Submit.
    Put {
        data: Vec<u8>,
    },
    /// Hands a connection's key to the Host, which keeps it in the secrets store (an empty value
    /// deletes it). The Host never logs it and never sends it back; a front never reads it.
    SetSecret {
        provider: String,
        value: SecretText,
    },
    /// Asks the Host for a connection's model list; answered by [`Event::Models`].
    Models {
        provider: String,
    },
    /// Asks the Host to place a pinned artifact library in `home/cache/artifact-runtime/<sha256>`
    /// (extensions.md §6.6): it downloads `npm` from jsDelivr through its egress and keeps the
    /// bytes only when their SHA-256 is `sha256`. Answered by the reply alone; nothing is logged.
    Library {
        npm: String,
        sha256: String,
    },
}

/// A key on its way to the Host: `Debug` never shows it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretText(pub String);

impl std::fmt::Debug for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretText(••••)")
    }
}

/// One model a connection offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub reasoning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Reply {
        id: u64,
        result: Result<(), String>,
    },
    Snapshot {
        topic: Topic,
        seq: Seq,
        state: State,
    },
    Delta {
        topic: Topic,
        seq: Seq,
        /// Boxed: an entry is large and deltas are many.
        change: Box<Change>,
    },
    /// Deltas were dropped for this subscriber; it resubscribes. The Host never ends on overload.
    Lagged {
        topic: Topic,
    },
    /// Streamed text, screens only: not logged, droppable; the finished Turn replaces it.
    Partial {
        session: SessionId,
        text: String,
    },
    /// The text streamed so far is void: the answer broke off and is asked again from the
    /// start. Screens drop what `Partial` showed of it.
    PartialReset {
        session: SessionId,
    },
    TurnDone {
        session: SessionId,
        outcome: TurnEnd,
    },
    /// How one model response's calls were scheduled: `groups` batches ran one after another,
    /// the calls inside each at once. Not logged; for the benchmark.
    Groups {
        session: SessionId,
        calls: u32,
        groups: u32,
    },
    /// The answer to [`Command::Models`]: the list, or why there is none. Never holds a key.
    Models {
        provider: String,
        models: Vec<ModelEntry>,
        error: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    Done,
    Cancelled,
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub seq: Seq,
    pub entry: Entry,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Session(Vec<Item>),
    Fleet(Vec<Run>),
    Attention(Vec<CardView>),
    Tools(Vec<ToolInfo>),
    Settings(SettingsView),
    /// Boxed: it lists every child.
    Stats(Box<Stats>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Item(Item),
    /// Upsert keyed by (run, session).
    Task {
        run: RunId,
        task: Task,
    },
    /// Upsert keyed by `request`.
    Card(CardView),
    Resolved(RequestId),
    /// Upsert keyed by name.
    Tool(ToolInfo),
    Settings(SettingsView),
    /// Boxed: it lists every child.
    Stats(Box<Stats>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub run: RunId,
    pub tasks: Vec<Task>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub session: SessionId,
    pub name: String,
    /// DAG depth: 0 for tasks without `after`.
    pub phase: u32,
    pub tier: Tier,
    /// The model (or, for a command-line agent, the value its `{model}` took); empty unknown.
    pub model: String,
    pub status: Status,
    pub tokens: u64,
    pub cost_micros: u64,
    pub elapsed_ms: u64,
}

/// What one session spent, from its log: every Turn's usage and every Charge (reviewer rounds,
/// compaction summaries). `cost_micros` is `None` when some of it has no known price (no price
/// in `models.toml` and none reported by the provider): never a guessed 0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    pub session: SessionId,
    /// The task's name for a child; empty for the session itself.
    #[serde(default)]
    pub name: String,
    /// The model of its last round; empty before the first.
    pub model: String,
    /// Model rounds (Turns a model answered).
    pub rounds: u64,
    pub usage: crate::Usage,
    pub cost_micros: Option<u64>,
    /// Time spent waiting on the model, since this Host opened the session; `None` unknown.
    pub model_ms: Option<u64>,
    /// Wall time of a child task since it started; `None` for a root or unknown.
    pub elapsed_ms: Option<u64>,
}

/// The `Stats` topic: the session, each child it spawned, and the sum of all of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub own: Spent,
    pub children: Vec<Spent>,
    /// `own` plus every child (and theirs); its cost is `None` when any part's is.
    pub total: Spent,
}

impl Spent {
    /// Nothing spent yet, at a known cost of 0.
    pub fn new(session: SessionId) -> Self {
        Self {
            session,
            name: String::new(),
            model: String::new(),
            rounds: 0,
            usage: crate::Usage::default(),
            cost_micros: Some(0),
            model_ms: None,
            elapsed_ms: None,
        }
    }
}

/// One card: one scope key under one set of labels in one run. Different contents are listed as
/// separate instances, never merged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardView {
    pub request: RequestId,
    pub root: SessionId,
    pub scope: ScopeKey,
    pub labels: Labels,
    pub instances: Vec<InstanceView>,
    /// Approval cards have instances; question and failure cards have none.
    #[serde(default, skip_serializing_if = "CardKind::is_approval")]
    pub kind: CardKind,
}

/// The three contents of the one card (ui.md §3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardKind {
    #[default]
    Approval,
    /// `ask` from a root session: the person answers every question, and the answers are said
    /// in `session` as one message ([`answers`]).
    Question {
        session: SessionId,
        questions: Vec<Question>,
    },
    /// A turn of `session` failed.
    Failure { session: SessionId, what: String },
}

impl CardKind {
    pub fn is_approval(&self) -> bool {
        *self == CardKind::Approval
    }
}

/// One question of an `ask` (design §3.5): `options` are choices, `multi` allows several, and a
/// written answer is always allowed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multi: bool,
}

/// The one message that answers every question in order (the TUI and the GUI send this).
pub fn answers(questions: &[Question], answers: &[String]) -> String {
    use std::fmt::Write;
    let mut s = String::from("Answers:");
    for (i, q) in questions.iter().enumerate() {
        let a = answers.get(i).map_or("", |a| a.trim());
        let a = if a.is_empty() { "(no answer)" } else { a };
        write!(s, "\n{}. {} → {a}", i + 1, q.question.trim()).ok();
    }
    s
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceView {
    pub key: InstanceKey,
    pub touch: Touch,
    /// Every distinct form of the thing being approved (command, path, arguments) the waiters
    /// sent, cut to a bound in all; `more` counts the distinct forms left out.
    pub details: Vec<String>,
    pub more: u32,
    /// Number of coalesced requesters.
    pub count: u32,
    pub scopes: Vec<Scope>,
    /// Roles that may answer; empty = any Operator.
    pub roles: Vec<RoleName>,
    /// Only a human Operator may answer (no reviewer).
    pub human: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub summary: String,
    pub exposure: Exposure,
    /// Callable in the session now.
    pub loaded: bool,
    /// Its catalog group (`skills` for a skill, the extension otherwise): the `/` list's kind.
    #[serde(default)]
    pub group: String,
    /// Calling it may ask for a confirmation under the session's mode and rules ("確認あり").
    #[serde(default)]
    pub asks: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsView {
    pub mode: Mode,
    pub approver: Approver,
    /// Hash of the effective configuration.
    pub digest: String,
    /// The model ids the Host's table knows (`/model`).
    #[serde(default)]
    pub models: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::round;
    use crate::{Class, Target};

    fn sid() -> SessionId {
        SessionId("s".into())
    }

    fn card() -> CardView {
        CardView {
            request: RequestId("r".into()),
            root: sid(),
            scope: ScopeKey {
                tool: "fetch".into(),
                target: Target("net:a.org".into()),
                class: Class::Read,
            },
            labels: Labels::of(&["external"]),
            instances: vec![InstanceView {
                key: InstanceKey("k".into()),
                touch: Touch {
                    target: Target("net:a.org".into()),
                    class: Class::Read,
                },
                details: vec!["GET /".into()],
                more: 1,
                count: 3,
                scopes: vec![Scope::Once, Scope::Session, Scope::Run, Scope::Always],
                roles: vec![RoleName("admin".into())],
                human: true,
            }],
            kind: CardKind::Approval,
        }
    }

    fn task() -> Task {
        Task {
            session: sid(),
            name: "t".into(),
            phase: 1,
            tier: Tier::Scout,
            model: "m".into(),
            status: Status::Working,
            tokens: 1,
            cost_micros: 2,
            elapsed_ms: 3,
        }
    }

    #[test]
    fn commands_and_events_round_trip() {
        let topics = [
            Topic::Session(sid()),
            Topic::Fleet,
            Topic::Attention,
            Topic::Tools(sid()),
            Topic::Settings,
        ];
        let mut cmds = vec![
            Command::Hello {
                version: "0.1.0".into(),
                token: "t".into(),
            },
            Command::Start {
                session: sid(),
                role: RoleName("general".into()),
                model: "m".into(),
                mode: Some(Mode::Normal),
                approver: None,
                workspace: "/w".into(),
                env: vec![("PATH".into(), "/bin".into())],
                cell: "none".into(),
                exec: true,
            },
            Command::Submit {
                session: sid(),
                parts: vec![Part::Text("hi".into())],
            },
            Command::Cancel { session: sid() },
            Command::Run {
                session: sid(),
                tool: "bash".into(),
                args: Json(r#"{"command":"ls"}"#.into()),
            },
            Command::Put {
                data: vec![0, 255, 7],
            },
        ];
        for (choice, scope) in [(Choice::Allow, Scope::Run), (Choice::Deny, Scope::Once)] {
            cmds.push(Command::Answer {
                request: RequestId("r".into()),
                instance: InstanceKey("k".into()),
                choice,
                scope,
            });
        }
        for topic in &topics {
            cmds.push(Command::Subscribe {
                topic: topic.clone(),
                from: Some(Seq(2)),
            });
            cmds.push(Command::Unsubscribe {
                topic: topic.clone(),
            });
        }
        for (id, cmd) in cmds.into_iter().enumerate() {
            round(Envelope { id: id as u64, cmd });
        }
        let settings = SettingsView {
            mode: Mode::ReadOnly,
            approver: Approver::None,
            digest: "d".into(),
            models: vec!["m1".into()],
        };
        let mut question = card();
        question.instances.clear();
        question.kind = CardKind::Question {
            session: sid(),
            questions: vec![
                Question {
                    question: "which?".into(),
                    options: vec!["a".into(), "b".into()],
                    multi: true,
                },
                Question {
                    question: "why?".into(),
                    options: vec![],
                    multi: false,
                },
            ],
        };
        let mut failure = question.clone();
        failure.kind = CardKind::Failure {
            session: sid(),
            what: "model: 500".into(),
        };
        // An approval card serializes as before: no `kind` key.
        let plain = serde_json::to_string(&card()).unwrap_or_default();
        assert!(!plain.contains("kind"), "{plain}");
        let item = Item {
            seq: Seq(0),
            entry: Entry::Fold {
                summary: "s".into(),
            },
        };
        let tool = ToolInfo {
            name: "read".into(),
            summary: "Read a file".into(),
            exposure: Exposure::Direct,
            loaded: true,
            group: "files".into(),
            asks: false,
        };
        let states = [
            State::Session(vec![item.clone()]),
            State::Fleet(vec![Run {
                run: RunId("run".into()),
                tasks: vec![task()],
            }]),
            State::Attention(vec![card(), question, failure]),
            State::Tools(vec![tool.clone()]),
            State::Settings(settings.clone()),
        ];
        let changes = [
            Change::Item(item),
            Change::Task {
                run: RunId("run".into()),
                task: task(),
            },
            Change::Card(card()),
            Change::Resolved(RequestId("r".into())),
            Change::Tool(tool),
            Change::Settings(settings),
        ];
        let mut events = vec![
            Event::Reply {
                id: 1,
                result: Ok(()),
            },
            Event::Reply {
                id: 2,
                result: Err("no".into()),
            },
            Event::Partial {
                session: sid(),
                text: "p".into(),
            },
            Event::PartialReset { session: sid() },
            Event::TurnDone {
                session: sid(),
                outcome: TurnEnd::Failed {
                    message: "x".into(),
                },
            },
            Event::TurnDone {
                session: sid(),
                outcome: TurnEnd::Cancelled,
            },
            Event::Groups {
                session: sid(),
                calls: 3,
                groups: 2,
            },
        ];
        for (topic, state) in topics.iter().zip(states) {
            events.push(Event::Snapshot {
                topic: topic.clone(),
                seq: Seq(1),
                state,
            });
            events.push(Event::Lagged {
                topic: topic.clone(),
            });
        }
        for change in changes {
            events.push(Event::Delta {
                topic: Topic::Attention,
                seq: Seq(4),
                change: Box::new(change),
            });
        }
        for e in events {
            round(e);
        }
    }
}
