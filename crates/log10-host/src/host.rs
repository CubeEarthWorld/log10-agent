//! The Host (design §3.5, §3.7): one driver, [`Host::run`]; one gate, [`Host::authorize`]. A
//! session's state is its log: the Host keeps the entries it read and the caches derived from
//! them, nothing else. Mode, approver and answers are entries; settings are files.

use crate::catalog::{self, Catalog};
use crate::cell::Cell;
use crate::error::{Error, ModelError};
use crate::model::{self, Event as ModelEvent, Model, Sleep, with_retry};
use crate::session::{self, Config};
use crate::settings::{self, Effective};
use crate::shape::shape;
use crate::store::Store;
use crate::tool::{Cx, Output, Registry, Tool};
use futures_util::future::join_all;
use futures_util::stream::{FuturesUnordered, StreamExt};
use log10_kernel::attention::{Attention, Pending};
use log10_kernel::batch;
use log10_kernel::decide::{Decision, Verdict, strictness};
use log10_kernel::grant::{self, Grant};
use log10_kernel::key::Subject;
use log10_kernel::labels::labels;
use log10_kernel::project::{
    Cfg, Message as KMessage, Part as KPart, Request, Role as KRole, project,
};
use log10_kernel::recover::{Recovery, recover};
use log10_kernel::seal::{Answer, AnswerRule, Operator, Seal};
use log10_proto::{
    Admin, Approver, Blob, Budget, Call, CallId, CardView, Change, Choice, Course, Domain,
    EXTERNAL, Entry, Event, InstanceKey, InstanceView, Item, Json, Labels, Mandate, Mode, Outcome,
    Part, PartyId, RequestId, RoleName, Rule, Scope, Seq, SessionId, SettingsView, Speaker,
    ToolInfo, Topic, Touch, TurnEnd, Usage, View, Workspace,
};
use serde_json::Value;
use std::cell::{Cell as Flag, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use tokio::sync::{broadcast, oneshot, watch};

mod admit;
mod agents;
pub use admit::{ATTACH_MAX, accepted};
pub use agents::BUDGET_SPENT;
#[cfg(test)]
mod edge_tests;
pub(crate) mod front;
#[cfg(test)]
mod nested_tests;
mod notice;
mod review;
mod stats;

/// Model rounds in one `run` before it gives up.
const MAX_ROUNDS: usize = 200;
/// The most a role's fixed part may take, per wire format (offline: 3 bytes per token, so 2,000
/// tokens).
pub const PREFIX_LIMIT: usize = 6_000;
const BYTES_PER_TOKEN: u64 = 3;
const SUMMARY_PROMPT: &str = "Summarize this session so you can continue it from the summary alone: the goal, what you did and learned, the current state, and what remains. Facts only. Do not call tools.";
const SUMMARY_RETRY: &str = "Your last reply had no text. Write the session summary now as plain text, with no tool calls: the goal, what you did and learned, the current state, and what remains.";

/// A tool output over this many bytes is shown to the summarizer as a trace.
const TRACE_OVER: usize = 8_192;

/// `1` or unset: the optimization is on; `0`: off.
fn env_flag(name: &str) -> bool {
    std::env::var(name).map_or(true, |v| v.trim() != "0")
}

/// Reasoning is replayed only where a provider's contract needs it: in the assistant messages
/// after the last message a person, party or agent wrote (the tool loop in progress). Earlier
/// turns' reasoning is not sent again.
fn drop_old_reasoning(req: &mut Request) {
    let said = |m: &KMessage| {
        matches!(
            m.from,
            Some(Speaker::Operator { .. } | Speaker::Party { .. } | Speaker::Agent { .. })
        )
    };
    let last = req.messages.iter().rposition(said).unwrap_or(0);
    for m in req.messages.iter_mut().take(last) {
        if m.role == KRole::Assistant {
            m.parts.retain(|p| !matches!(p, KPart::Reasoning(_)));
        }
    }
}

/// What one model request answered.
#[derive(Default)]
struct Answered {
    text: String,
    reasoning: Vec<String>,
    calls: Vec<Call>,
    usage: Usage,
    /// It stopped at the output limit.
    cut: bool,
}

/// `min(window * 3/4, price-tier boundary)`: compact before the window fills, and before the
/// price tier changes.
fn compact_at(window: u64, boundary: Option<u64>) -> u64 {
    let w = window / 4 * 3;
    boundary.map_or(w, |b| w.min(b))
}

/// Bytes a request carries (bodies from `blobs`), for the offline token estimate.
fn request_bytes(req: &Request, tools_bytes: usize, blobs: &HashMap<Blob, Vec<u8>>) -> u64 {
    let body = |b: &Blob| blobs.get(b).map_or(0, Vec::len);
    let msgs: usize = req
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .map(|p| match p {
            KPart::Text(t) => t.len(),
            KPart::Attachment { .. } => 0,
            KPart::Reasoning(b) | KPart::Result { body: b, .. } => body(b),
            KPart::Call(c) => c.tool.len() + c.args.0.len(),
        })
        .sum();
    (req.system.len() + tools_bytes + msgs) as u64
}

/// Bytes of the text an entry adds to a request.
fn entry_bytes(e: &Entry) -> u64 {
    match e {
        Entry::Said { parts, .. } => parts
            .iter()
            .map(|p| match p {
                Part::Text(t) => t.len() as u64,
                Part::Attachment { .. } => 0,
            })
            .sum(),
        _ => 0,
    }
}

/// A role: the fixed system text a session runs with (design §3.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub name: RoleName,
    pub system: String,
    /// Ids of the extensions whose tools this role has. One Host runs many roles at once.
    pub extensions: Vec<String>,
}

/// Where a session was started from. `Exec` is capped by the home settings (§3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Front {
    Interactive,
    Exec,
}

pub struct Start {
    pub role: RoleName,
    pub model: String,
    /// `None`: what the log last says; a new session starts `Normal`.
    pub mode: Option<Mode>,
    /// `None`: what the log last says; a new session starts with `None` (headless).
    pub approver: Option<Approver>,
    pub workspace: PathBuf,
    pub front: Front,
    pub cell: Rc<dyn Cell>,
    /// The cell kind for `<env>` (`os`, `none`, `host`).
    pub cell_kind: &'static str,
}

/// What a run starts with. Only an authenticated [`Operator`] can speak as one.
pub enum Input<'a> {
    Operator(&'a Operator, Vec<Part>),
    /// Someone without authority (a customer, a player): `external`.
    Party(PartyId, Vec<Part>),
    Agent {
        from: String,
        parts: Vec<Part>,
        labels: Labels,
    },
    System {
        from: String,
        parts: Vec<Part>,
        labels: Labels,
    },
}

impl Input<'_> {
    fn entry(self) -> Entry {
        let (speaker, parts, labels) = match self {
            Input::Operator(op, parts) => (
                Speaker::Operator {
                    id: op.id().clone(),
                    role: op.role().clone(),
                },
                parts,
                Labels::default(),
            ),
            Input::Party(id, parts) => (Speaker::Party { id }, parts, Labels::of(&[EXTERNAL])),
            Input::Agent {
                from,
                parts,
                labels,
            } => (Speaker::Agent { from }, parts, labels),
            Input::System {
                from,
                parts,
                labels,
            } => (Speaker::System { from }, parts, labels),
        };
        Entry::Said {
            speaker,
            parts,
            labels,
        }
    }
}

/// The developer's approver: answers one instance of a card, as an Operator it holds.
pub type ApproveFn = Rc<dyn Fn(&CardView, &InstanceView) -> Option<Answer>>;

/// The tools a session fixed at its start, stored as a blob its `Admin::Config` names: the
/// catalog after the exposure rules, and each tool's origin (never shown to the model).
#[derive(serde::Serialize, serde::Deserialize)]
struct Pin {
    groups: BTreeMap<String, String>,
    tools: Vec<catalog::Tool>,
    origins: BTreeMap<String, String>,
}

/// A session's [`Pin`], role data, their blob digests, and the units whose text a new session
/// shows the model (empty on resume: the context is in the log already).
type Pinned = (
    Pin,
    crate::roles::RoleData,
    String,
    String,
    std::collections::BTreeSet<String>,
);

struct Live {
    id: SessionId,
    workspace: PathBuf,
    cell: Rc<dyn Cell>,
    cell_kind: &'static str,
    entries: RefCell<Vec<Entry>>,
    effective: RefCell<Effective>,
    /// Session and run answers, rebuilt from the log on start.
    answers: RefCell<Vec<AnswerRule>>,
    /// Bodies the requests refer to: a cache of the store, never the truth.
    blobs: RefCell<HashMap<Blob, Vec<u8>>>,
    cancel: watch::Sender<bool>,
    busy: Flag<bool>,
    /// A compaction found nothing to write this run; do not ask again until the next run.
    compact_off: Flag<bool>,
    /// Milliseconds spent waiting on the model since this Host opened the session (stats).
    model_ms: Flag<u64>,
    /// When this Host opened the session: a root's wall time in the stats (entries carry no time).
    opened: std::time::Instant,
    /// The cell reached outside through the egress since the last Result: that one is `external`
    /// and records the digests of the rules that allowed it.
    relayed: RefCell<Option<Vec<String>>>,
    /// The tools the session fixed at its start ([`Pin`]): its array never changes, whatever
    /// the settings, the registry or a resume do later (design §3.6).
    catalog: Rc<Catalog>,
    /// Each tool's origin as recorded: the extension it came from.
    origins: BTreeMap<String, String>,
    /// The registry generation the session opened with: a unit installed or approved later
    /// reaches new sessions only (extensions.md §2.3).
    registry: Rc<Registry>,
    /// The role's data as recorded at the start.
    role: crate::roles::RoleData,
    /// The units whose text a new session shows the model ([`Pinned`]); empty on resume.
    shown: std::collections::BTreeSet<String>,
    /// The projection `maybe_compact` just measured, with the log length it was made at; the
    /// round that follows takes it instead of projecting again. Dropped by every change to the
    /// log (`push`) and to the settings (`refresh`), and refused when the length differs.
    request: RefCell<Option<(usize, Request)>>,
    /// Labels accumulated by completed nested `tool` calls while a command runs, applied to
    /// subsequent nested calls in the same command and merged into the command's Result.
    in_flight: RefCell<Labels>,
    /// Depth of currently executing nested `tool` calls; dynamic touches refuse to ask while > 0.
    in_nested: Flag<usize>,
    /// What git executes in the workspace, as the session found it (C7).
    git: RefCell<log10_cell::GitGuard>,
    /// Incremental caches maintained alongside `entries` in `push` to avoid O(n) rescans.
    labels: RefCell<Labels>,
    header: RefCell<crate::store::Header>,
}

impl Live {
    fn config(&self) -> Result<Config, Error> {
        session::config(&self.entries.borrow())
            .ok_or_else(|| Error::Corrupt(format!("session {} has no config", self.id.0)))
    }

    /// The role its config records (a resumed session's too).
    pub(super) fn role_name(&self) -> String {
        self.config().map(|c| c.role.0).unwrap_or_default()
    }

    pub(super) fn labels(&self) -> Labels {
        let mut l = self.labels.borrow().clone();
        let in_flight = self.in_flight.borrow();
        if !in_flight.0.is_empty() {
            l = l.join(&in_flight);
        }
        if self.relayed.borrow().is_some() {
            l = l.join(&Labels::of(&[EXTERNAL]));
        }
        l
    }

    async fn cancelled(&self) {
        let mut rx = self.cancel.subscribe();
        if rx.wait_for(|v| *v).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Ends a call on Cancel or at its [`Tool::deadline`], even when the tool does not watch
/// `Cx::cancel` (a hung extension then frees the turn instead of holding it forever).
async fn run_tool(
    cancelled: impl std::future::Future<Output = ()>,
    limit: Option<std::time::Duration>,
    call: impl std::future::Future<Output = Output>,
) -> Output {
    let bounded = async {
        match limit {
            Some(l) => tokio::time::timeout(l, call).await.unwrap_or_else(|_| {
                Output::error(format!("tool timed out after {} seconds", l.as_secs()))
            }),
            None => call.await,
        }
    };
    tokio::pin!(bounded);
    tokio::select! {
        out = &mut bounded => return out,
        () = cancelled => {}
    }
    // A tool that watches `Cx::cancel` gets a moment to wind down (agents cancel their tasks).
    tokio::time::timeout(CANCEL_GRACE, bounded)
        .await
        .unwrap_or_else(|_| Output {
            status: log10_proto::Outcome::Cancelled,
            ..Output::ok("cancelled")
        })
}

/// Tool calls one command may have running at once (`tool` in a shell command).
const MAX_NESTED: usize = 8;

/// How long a cancelled call may take to stop by itself before the Host abandons it.
const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(test)]
#[tokio::test(flavor = "current_thread")]
async fn non_cooperative_extension_calls_stop_and_time_out() {
    use std::future::{pending, ready};
    // A tool that ignores Cancel is abandoned after the grace; one that stops reports itself.
    let stopped = run_tool(ready(()), None, pending()).await;
    assert_eq!(stopped.status, Outcome::Cancelled);
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let cooperative = async {
        rx.await.ok();
        Output::ok("wound down")
    };
    let cancel = async {
        tx.send(()).ok();
    };
    assert_eq!(
        run_tool(cancel, None, cooperative).await.model,
        "wound down"
    );
    let expired = run_tool(pending(), Some(std::time::Duration::ZERO), pending()).await;
    assert_eq!(expired.status, Outcome::Error);
    assert!(expired.model.contains("timed out"));
    let fast = run_tool(
        pending(),
        Some(crate::tool::DEADLINE),
        ready(Output::ok("done")),
    )
    .await;
    assert_eq!(fast.model, "done");
}

struct Busy<'a>(&'a Flag<bool>);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// One call, resolved before its group runs.
enum Prep {
    Run {
        tool: Rc<dyn Tool>,
        name: String,
        args: Value,
        touches: Vec<Touch>,
    },
    Done(Output),
}

/// A result's files on their way to the model: its call, its labels, (media type, bytes).
type ResultFiles = (CallId, Labels, Vec<(String, Vec<u8>)>);

type Waiters = HashMap<(RequestId, InstanceKey), Vec<oneshot::Sender<Option<Grant>>>>;

pub struct Host<S: Store, M: Model> {
    store: Rc<S>,
    model: Rc<M>,
    seal: &'static Seal,
    home: PathBuf,
    /// The generation new sessions take ([`Host::generation`]).
    registry: RefCell<Rc<Registry>>,
    /// The extensions every generation shares: built once, they keep their state (schedules,
    /// agents, MCP servers).
    shared: Vec<Rc<dyn crate::tool::Extension>>,
    /// Makes the declared extensions (skills, command tools) of the approved units; `None`: the
    /// registry never changes.
    declare: RefCell<Option<Declare>>,
    /// The state table's hash the current generation was made from.
    stamp: RefCell<Option<blake3::Hash>>,
    /// Each generation made here and the unit version folders it reads: a folder no live
    /// generation (a running session's, or the current) reads may be deleted (§2.2).
    gens: RefCell<Vec<(std::rc::Weak<Registry>, Vec<String>)>>,
    /// The built-in units the registered extensions bring (extensions.md §2.1).
    units: RefCell<Vec<crate::ext::Manifest>>,
    /// Keys and model lists for the fronts ([`crate::providers`]); `None`: refused.
    providers: Option<Rc<dyn crate::providers::Providers>>,
    /// Why a connection's key was not stored (`SetSecret`): the next model list asked for that
    /// connection answers with it, not with the "no key" that follows from it.
    key_errors: RefCell<HashMap<String, String>>,
    roles: RefCell<BTreeMap<RoleName, Role>>,
    developer: Vec<Rule>,
    approve_fn: Option<ApproveFn>,
    sleep: Sleep,
    live: RefCell<HashMap<SessionId, Rc<Live>>>,
    attention: RefCell<Attention>,
    waiters: RefCell<Waiters>,
    next: Flag<u64>,
    /// Topic deltas and partial text for the transport's subscribers. A receiver that falls
    /// behind loses deltas (the channel says how many) and is given a fresh snapshot.
    bus: broadcast::Sender<Event>,
    /// Last delta number per topic: a snapshot carries the number it was taken at.
    seqs: RefCell<HashMap<Topic, u64>>,
    /// The settings topic: the config last recorded by any session.
    settings: RefCell<Option<SettingsView>>,
    models: model::Table,
    /// Set by the resident Host's socket server; only it runs schedules (§3.2).
    resident: Flag<bool>,
    /// Connected fronts, counted by the transport.
    fronts: Flag<usize>,
    /// The roles' data (default mode, rules, exposure, instructions policy...).
    role_data: RefCell<BTreeMap<RoleName, crate::roles::RoleData>>,
    /// The [`PREFIX_LIMIT`] budget is enforced (false only for [`Host::new_unbounded`]).
    bounded: bool,
    /// §3.13 item 2: resend reasoning only where a provider's contract needs it.
    min_reasoning: bool,
    /// §3.13 item 7: at a compaction, show the summarizer short traces for superseded and large
    /// tool outputs.
    trace_outputs: bool,
    /// Reasoning strength every round asks for; `None` is the provider's default.
    effort: Option<String>,
    /// Names inbox files uniquely within this process (`deliver`).
    mail_seq: Flag<u64>,
    /// Question and failure cards of the attention topic (approval cards are the kernel's).
    notices: RefCell<Vec<CardView>>,
    /// The reviewer's denials per calling session: (in a row, in this turn).
    denials: RefCell<HashMap<SessionId, (u32, u32)>>,
    /// When each child of this process started and, once it ended, how long it ran: the one
    /// fleet number the logs do not hold (entries carry no time).
    clocks: RefCell<HashMap<SessionId, (std::time::Instant, Option<u64>)>>,
    /// What children this Host has not opened spent, read once from the store ([`Host::warm_stats`]).
    cold: RefCell<HashMap<SessionId, stats::Cold>>,
}

/// A root session's mandate: its mode, the whole workspace, no budget limit (children get theirs
/// from `Admin::Spawn`).
pub(crate) fn root_mandate(mode: Mode) -> Mandate {
    Mandate {
        view: View {
            workspace: Workspace::Rw,
            hidden: Default::default(),
            readonly: Default::default(),
            labelled: Default::default(),
        },
        mode,
        rules: Vec::new(),
        budget: Budget {
            tokens: u64::MAX,
            deadline_ms: None,
            agents: u32::MAX,
            concurrency: u32::MAX,
            writers: u32::MAX,
            questions: u32::MAX,
        },
    }
}

fn spill_name(session: &SessionId, call: &CallId) -> String {
    let mut h = blake3::Hasher::new();
    h.update(session.0.as_bytes());
    h.update(&[0]);
    h.update(call.0.as_bytes());
    // The hex form is plain ASCII, so the first 16 bytes are always a char boundary.
    h.finalize()
        .to_hex()
        .as_str()
        .get(..16)
        .unwrap_or_default()
        .to_owned()
}

/// A cell path with `..` could name anything (links): it is widened to the whole cell, so the
/// planner treats it as a barrier. shortcut: lexical, no filesystem lookup; the cell (C1) owns
/// real path resolution.
fn widen(t: Touch) -> Touch {
    let dotdot = t
        .target
        .0
        .strip_prefix("cell:")
        .is_some_and(|p| p.split(['/', '\\']).any(|s| s == ".."));
    if dotdot {
        Touch {
            target: log10_proto::Target("cell:".into()),
            class: t.class,
        }
    } else {
        t
    }
}

/// What the model reads of the person's `/goal` at the end of every request.
fn goal_note(goal: &str) -> String {
    format!(
        "<goal>{goal}</goal>\nThe person set this goal for the session (/goal). Keep working \
         toward it across turns; when it is reached, say so plainly. They clear it with /goal clear."
    )
}

/// The text of the session's first Operator message.
fn first_request(entries: &[Entry]) -> Option<String> {
    entries.iter().find_map(|e| match e {
        Entry::Said {
            speaker: Speaker::Operator { .. },
            parts,
            ..
        } => {
            let t: Vec<&str> = parts
                .iter()
                .filter_map(|p| match p {
                    Part::Text(t) => Some(t.as_str()),
                    Part::Attachment { .. } => None,
                })
                .collect();
            Some(t.join("\n"))
        }
        _ => None,
    })
}

/// The result of a call whose arguments the output limit cut off (S2).
const CUT: &str = "error: output cut at the output limit; send it in smaller parts";

/// Why the gate refused a touch, and what still runs (S1): the model is told the limit.
fn refusal(name: &str, t: &Touch, mode: Mode, by_rule: bool) -> String {
    let target = &t.target.0;
    if mode == Mode::ReadOnly && t.class > log10_proto::Class::Read {
        format!(
            "denied: this session is read-only (mode read_only), and `{name}` would change \
             {target}. Calls that only read still run."
        )
    } else if by_rule {
        format!(
            "denied: a rule (the settings, or this task's mandate) forbids `{name}` on {target}. \
             Other targets are judged on their own."
        )
    } else {
        format!("denied: `{name}` names {target}, which has no form the gate can judge")
    }
}

/// Whether a role has `unit`: `Some(false)` when it names it, `Some(true)` when only its `"*"`
/// brings it (such tools are deferred, whatever they declare), `None` when it does not.
fn member(role: &crate::roles::RoleData, unit: &str) -> Option<bool> {
    if role.extensions.iter().any(|x| x == unit) {
        Some(false)
    } else {
        role.extensions.iter().any(|x| x == "*").then_some(true)
    }
}

/// The fixed part of a role (its system text and the tools shown whole) over [`PREFIX_LIMIT`]
/// bytes in some wire format (§3.13: under 2,000 tokens, counted offline at 3 bytes per token):
/// the reason, naming the largest declarations so the fix is clear. A role with `"*"` is counted
/// with the bridge, which it always has once any unit is installed.
fn prefix_over(name: &RoleName, role: &crate::roles::RoleData, tools: &[Value]) -> Option<String> {
    let mut counted = tools.to_vec();
    let deferred = |t: &Value| t.get("defer_loading").is_some();
    if role.extensions.iter().any(|x| x == "*") && !counted.iter().any(deferred) {
        counted.push(serde_json::json!({"name": "_", "description": "", "input_schema": {}, "defer_loading": true}));
    }
    let (format, n) = model::fixed_bytes(&role.system, &counted)
        .into_iter()
        .find(|(_, n)| *n > PREFIX_LIMIT)?;
    let mut big: Vec<(usize, &str)> = tools
        .iter()
        .filter(|t| !deferred(t))
        .map(|t| {
            let name = t
                .get("name")
                .or_else(|| t.pointer("/function/name"))
                .and_then(Value::as_str)
                .unwrap_or("?");
            (t.to_string().len(), name)
        })
        .collect();
    big.sort_unstable_by(|a, b| b.cmp(a));
    let big: Vec<String> = big
        .iter()
        .take(5)
        .map(|(n, t)| format!("{t} {n}"))
        .collect();
    Some(format!(
        "role `{}` fixes {n} bytes in the {format:?} format, {} over the limit of {PREFIX_LIMIT} (system {}, largest tools: {})",
        name.0,
        n - PREFIX_LIMIT,
        role.system.len(),
        big.join(", ")
    ))
}

/// Makes the declared extensions (skills, command tools) of the approved units given: one call
/// per registry generation ([`Host::set_declared`]).
pub type Declare =
    Rc<dyn Fn(&[crate::ext::Approved]) -> Result<Vec<Rc<dyn crate::tool::Extension>>, String>>;

/// The built-in units the extensions bring, each once; a unit whose extension votes is marked
/// so (only a person turns it off, §2.4), and one any tool belongs to is marked `tools` (only a
/// person turns it on).
pub fn builtin_units(exts: &[Rc<dyn crate::tool::Extension>]) -> Vec<crate::ext::Manifest> {
    let mut units: Vec<crate::ext::Manifest> = Vec::new();
    for x in exts {
        for mut m in x.units() {
            m.votes |= x.votes();
            match units.iter_mut().find(|u| u.id == m.id) {
                Some(u) => u.votes |= m.votes,
                None => units.push(m),
            }
        }
    }
    for x in exts {
        for t in x.tools() {
            let id = crate::ext::unit_of(t.group(), x.id());
            if let Some(u) = units.iter_mut().find(|u| u.id == id) {
                u.tools = true;
            }
        }
    }
    units
}

/// The session's rules as the gate reads them before a call's votes: its settings, and its and
/// its root's answers (§3.5: a child runs under its root's answers).
fn rules_of(live: &Live, root: &Live) -> log10_kernel::decide::Rules {
    let mut rules = live.effective.borrow().rules();
    for a in live.answers.borrow().iter() {
        rules.add_answer(a.clone());
    }
    if root.id != live.id {
        for a in root.answers.borrow().iter() {
            rules.add_answer(a.clone());
        }
    }
    rules
}

fn denied(why: impl Into<String>) -> Output {
    Output {
        status: Outcome::Denied,
        ..Output::ok(why)
    }
}

impl<S: Store, M: Model> Host<S, M> {
    /// `home` holds the settings files. Tools come only from `extensions`.
    pub fn new(
        store: Rc<S>,
        model: Rc<M>,
        seal: &'static Seal,
        home: PathBuf,
        extensions: Vec<Rc<dyn crate::tool::Extension>>,
        roles: Vec<Role>,
    ) -> Result<Self, Error> {
        let mut host = Self::new_unbounded(store, model, seal, home, extensions, roles)?;
        host.bounded = true;
        host.check_prefix()?;
        Ok(host)
    }

    /// Like [`Host::new`], without the fixed-part prefix budget, at construction or session
    /// start (for baseline benchmarks that intentionally declare 30–1,000 direct tools).
    pub fn new_unbounded(
        store: Rc<S>,
        model: Rc<M>,
        seal: &'static Seal,
        home: PathBuf,
        extensions: Vec<Rc<dyn crate::tool::Extension>>,
        roles: Vec<Role>,
    ) -> Result<Self, Error> {
        let models = model::Table::load(&home).map_err(Error::Config)?;
        let registry = Registry::new(extensions.clone())?;
        let units = builtin_units(registry.extensions());
        let mut skipped: Vec<String> = registry
            .extensions()
            .iter()
            .flat_map(|x| x.notices())
            .collect();
        skipped.extend(
            crate::roles::load(&home)
                .map(|l| l.notices)
                .unwrap_or_default(),
        );
        let host = Self {
            store,
            model,
            seal,
            home,
            registry: RefCell::new(Rc::new(registry)),
            shared: extensions,
            declare: RefCell::default(),
            stamp: RefCell::default(),
            gens: RefCell::default(),
            units: RefCell::new(units),
            providers: None,
            key_errors: RefCell::default(),
            roles: RefCell::new(roles.into_iter().map(|r| (r.name.clone(), r)).collect()),
            developer: Vec::new(),
            approve_fn: None,
            sleep: model::tokio_sleep(),
            live: RefCell::default(),
            attention: RefCell::default(),
            waiters: RefCell::default(),
            next: Flag::new(0),
            bus: broadcast::channel(1024).0,
            seqs: RefCell::default(),
            settings: RefCell::default(),
            models,
            resident: Flag::new(false),
            fronts: Flag::new(0),
            role_data: RefCell::default(),
            bounded: false,
            min_reasoning: env_flag("LOG10_ABLATE_REASONING"),
            trace_outputs: env_flag("LOG10_ABLATE_PRUNE"),
            effort: None,
            mail_seq: Flag::new(0),
            notices: RefCell::default(),
            denials: RefCell::default(),
            clocks: RefCell::default(),
            cold: RefCell::default(),
        };
        for what in skipped {
            host.notify(what);
        }
        Ok(host)
    }

    /// Where the fronts' keys go and their model lists come from.
    #[must_use]
    pub fn with_providers(mut self, p: Rc<dyn crate::providers::Providers>) -> Self {
        self.providers = Some(p);
        self
    }

    /// Stores a connection's key; a failure is also kept for that connection's next model list.
    pub(crate) async fn set_key(&self, provider: &str, value: &str) -> Result<(), Error> {
        let r = self.connections()?.set_key(provider, value).await;
        let mut errs = self.key_errors.borrow_mut();
        match &r {
            Ok(()) => errs.remove(provider),
            Err(e) => errs.insert(provider.to_owned(), e.clone()),
        };
        r.map_err(Error::Refused)
    }

    /// The model list of a connection, or why there is none: the store's own error when its key
    /// could not be stored just before.
    pub(crate) async fn models_of(
        &self,
        provider: &str,
    ) -> Result<Vec<log10_proto::ModelEntry>, String> {
        if let Some(e) = self.key_errors.borrow_mut().remove(provider) {
            return Err(format!("the key was not stored: {e}"));
        }
        self.connections()
            .map_err(|e| e.to_string())?
            .models(provider)
            .await
    }

    pub(crate) fn connections(&self) -> Result<Rc<dyn crate::providers::Providers>, Error> {
        self.providers
            .clone()
            .ok_or_else(|| Error::Refused("this Host keeps no connections".into()))
    }

    /// The built-in units of this build, for the extension functions ([`crate::ext`]).
    pub fn builtin_units(&self) -> Vec<crate::ext::Manifest> {
        self.units.borrow().clone()
    }

    /// The declared extensions of the approved units come from `declare` from now on: every
    /// change of the state table (a unit installed, approved, removed, turned on or off) makes a
    /// new registry generation for the sessions opened after it, and the roles are read again.
    /// Running sessions keep the generation they opened with (extensions.md §2.3).
    pub fn set_declared(&self, declare: Declare) {
        *self.declare.borrow_mut() = Some(declare);
        *self.stamp.borrow_mut() = None;
        self.generation();
    }

    /// The extensions every generation shares (as given to [`Host::new`]): what a unit's
    /// check counts as registered besides the declared ones.
    pub fn shared(&self) -> &[Rc<dyn crate::tool::Extension>] {
        &self.shared
    }

    /// The registry a session opening now takes: made again when the state table changed since
    /// the current one. A unit whose tools clash with a registered name is left out with a
    /// notice (a log10 update may bring a built-in tool of its name, §2.2).
    fn generation(&self) -> Rc<Registry> {
        let Some(declare) = self.declare.borrow().clone() else {
            return Rc::clone(&self.registry.borrow());
        };
        let stamp = blake3::hash(
            &std::fs::read(self.home.join(crate::ext::STATE_FILE)).unwrap_or_default(),
        );
        if *self.stamp.borrow() == Some(stamp) {
            return Rc::clone(&self.registry.borrow());
        }
        let fs = crate::tool::FsHome(self.home.clone());
        let units = crate::ext::approved(&fs);
        let dirs: Vec<String> = units.iter().map(|u| u.dir.clone()).collect();
        let build = |units: &[crate::ext::Approved]| {
            let mut all = self.shared.clone();
            all.extend(declare(units)?);
            Registry::new(all).map_err(|e| e.to_string())
        };
        let made = build(&units).or_else(|_| {
            // One by one, to name the unit that cannot be registered.
            let mut kept = Vec::new();
            for u in units {
                kept.push(u);
                if let Err(e) = build(&kept) {
                    let u = kept.pop().map(|u| u.id).unwrap_or_default();
                    self.notify(format!("extension `{u}` is not used: {e}"));
                }
            }
            build(&kept)
        });
        let reg = match made {
            Ok(r) => Rc::new(r),
            Err(e) => {
                self.notify(format!("the extensions could not be loaded again: {e}"));
                return Rc::clone(&self.registry.borrow());
            }
        };
        match crate::roles::load(&self.home) {
            Ok(l) => {
                *self.roles.borrow_mut() =
                    l.roles.into_iter().map(|r| (r.name.clone(), r)).collect();
                *self.role_data.borrow_mut() = l.data;
                for n in l.notices {
                    self.notify(n);
                }
            }
            Err(e) => self.notify(format!("roles: {e}")),
        }
        {
            let mut units = self.units.borrow_mut();
            for m in builtin_units(reg.extensions()) {
                if !units.iter().any(|u| u.id == m.id) {
                    units.push(m);
                }
            }
        }
        let shared = self
            .shared
            .iter()
            .flat_map(|x| x.tools())
            .map(|t| t.spec().name.clone())
            .collect();
        if let Err(e) = crate::ext::write_registered(&self.home, &shared) {
            self.notify(e);
        }
        *self.registry.borrow_mut() = Rc::clone(&reg);
        *self.stamp.borrow_mut() = Some(stamp);
        // Old versions go once no live generation reads them (at a Host's start, none does).
        let in_use = {
            let mut gens = self.gens.borrow_mut();
            gens.retain(|(g, _)| g.strong_count() > 0);
            gens.push((Rc::downgrade(&reg), dirs));
            gens.iter().flat_map(|(_, d)| d.iter().cloned()).collect()
        };
        if let Err(e) = crate::ext::prune_versions(&self.home, &in_use) {
            self.notify(e);
        }
        reg
    }

    /// The fixed part of every role (its system text and the tools shown whole) must stay under
    /// [`PREFIX_LIMIT`] bytes in every wire format (§3.13: under 2,000 tokens, counted offline at
    /// 3 bytes per token). A role over it cannot be registered.
    fn check_prefix(&self) -> Result<(), Error> {
        let home = settings::load_home(&self.home).map_err(Error::Config)?;
        let units = crate::ext::units(&self.home, &self.units.borrow());
        let (active, shown) = (crate::ext::active(&units), crate::ext::shown(&units));
        let reg = Rc::clone(&self.registry.borrow());
        for role in self.roles.borrow().values() {
            let eff = Effective {
                home: home.clone(),
                system: role.system.clone(),
                ..Effective::default()
            };
            let data = self.data_of(role);
            let tools = self
                .catalog(&reg, &eff, &data, &active, &shown)
                .0
                .declared()
                .to_vec();
            if let Some(e) = prefix_over(&role.name, &data, &tools) {
                return Err(Error::Config(e));
            }
        }
        Ok(())
    }

    /// The transport's subscription: `Event::Delta` and `Event::Partial` (design §3.7).
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.bus.subscribe()
    }

    fn bump_seq(&self, topic: Topic) -> Seq {
        let mut m = self.seqs.borrow_mut();
        let n = m.entry(topic).or_insert(0);
        *n += 1;
        Seq(*n)
    }

    /// Announces a change of `topic` under its next number.
    fn publish(&self, topic: Topic, change: Change) {
        let seq = self.bump_seq(topic.clone());
        if self.bus.receiver_count() > 0 {
            drop(self.bus.send(Event::Delta {
                topic,
                seq,
                change: Box::new(change),
            }));
        }
    }

    /// The number of the last delta of `topic`: a snapshot taken now carries it.
    pub fn topic_seq(&self, topic: &Topic) -> Seq {
        Seq(self.seqs.borrow().get(topic).copied().unwrap_or(0))
    }

    /// The settings topic's state: the config last recorded by any session, or the defaults of
    /// a new one (normal mode, no approver) under the home file's digest.
    pub fn settings_view(&self) -> Result<SettingsView, Error> {
        if let Some(v) = self.settings.borrow().clone() {
            return Ok(v);
        }
        let home = settings::load_home(&self.home).map_err(Error::Config)?;
        Ok(SettingsView {
            mode: Mode::Normal,
            approver: Approver::None,
            digest: Effective {
                home,
                ..Effective::default()
            }
            .digest(),
            models: self.model_ids(),
        })
    }

    fn model_ids(&self) -> Vec<String> {
        self.models.ids().map(str::to_owned).collect()
    }

    /// Stores an attachment's bytes (the `Put` command); the blob is their hash.
    pub async fn put_blob(&self, data: &[u8]) -> Result<Blob, Error> {
        self.store.put_blob(data).await
    }

    /// Marks this Host as the resident one (done by the socket server). Only it runs schedules,
    /// so one schedule never fires twice (§3.2).
    pub fn set_resident(&self, on: bool) {
        self.resident.set(on);
    }

    /// Schedules and triggers run in the resident Host only; a TUI or `exec` with its own Host
    /// never runs them.
    pub fn runs_schedules(&self) -> bool {
        self.resident.get()
    }

    /// Whether the resident Host must keep running: a session is running, a front is connected,
    /// or a schedule is pending. Anything else may exit.
    pub fn keeps_alive(&self, schedules_pending: bool) -> bool {
        self.resident.get()
            && (schedules_pending
                || self.fronts.get() > 0
                || self.live.borrow().values().any(|l| l.busy.get()))
    }

    pub(crate) fn front_joined(&self, joined: bool) {
        let n = self.fronts.get();
        self.fronts
            .set(if joined { n + 1 } else { n.saturating_sub(1) });
    }

    /// The settings directory this Host reads.
    pub fn home(&self) -> &std::path::Path {
        &self.home
    }

    /// The Operator a socket peer becomes after the token and process checks (§3.5). Only the
    /// transport calls this; the Seal stays inside the Host.
    pub(crate) fn peer_operator(&self) -> Operator {
        self.seal.operator(
            log10_proto::OperatorId("owner".into()),
            RoleName("owner".into()),
        )
    }

    /// The tool list as one session sees it (the `/` topic).
    pub fn tool_infos(&self, id: &SessionId) -> Result<Vec<ToolInfo>, Error> {
        let live = self.get(id)?;
        let cat = &live.catalog;
        let loaded: std::collections::BTreeSet<String> = catalog::loaded(&live.entries.borrow());
        let mandate = self.mandate_of(&live)?;
        let rules = live.effective.borrow().rules();
        let labels = live.labels();
        let none = Json("{}".into());
        // What the tool declares it touches before any argument is known, judged like a call:
        // "may ask" for the list, not a decision (the real call is judged on its arguments).
        let asks = |name: &str| {
            live.registry.get(name).is_some_and(|tool| {
                tool.touches(&serde_json::json!({}))
                    .into_iter()
                    .map(widen)
                    .any(|t| {
                        let s = Subject::new(name, &t, &none, &[], live.cell.root());
                        log10_kernel::decide::decide_decision(&s, &rules, &labels, &mandate)
                            == Decision::Ask
                    })
            })
        };
        Ok(cat
            .tools()
            .iter()
            .map(|t| ToolInfo {
                name: t.name.clone(),
                summary: t.description.clone(),
                exposure: t.exposure,
                loaded: loaded.contains(&t.name),
                group: t.group.clone(),
                asks: asks(&t.name),
            })
            .collect())
    }

    /// The developer's rules (code): they loosen, and their `deny` is final.
    #[must_use]
    pub fn with_developer_rules(mut self, rules: Vec<Rule>) -> Self {
        self.developer = rules;
        self
    }

    /// The function `Approver::Developer` sessions ask.
    #[must_use]
    pub fn with_approver(mut self, f: ApproveFn) -> Self {
        self.approve_fn = Some(f);
        self
    }

    #[must_use]
    pub fn with_sleep(mut self, sleep: Sleep) -> Self {
        self.sleep = sleep;
        self
    }

    /// The data of the roles ([`crate::roles::load`]): their default mode, approver, rules and
    /// exposure apply to the sessions that run them.
    #[must_use]
    pub fn with_role_data(self, data: BTreeMap<RoleName, crate::roles::RoleData>) -> Self {
        *self.role_data.borrow_mut() = data;
        self
    }

    /// A role's data; the empty one for a role given as code.
    pub fn role_data(&self, role: &RoleName) -> crate::roles::RoleData {
        self.role_data
            .borrow()
            .get(role)
            .cloned()
            .unwrap_or_default()
    }

    /// Switches the two token optimizations (both default on; the environment variables
    /// `LOG10_ABLATE_REASONING` and `LOG10_ABLATE_PRUNE` set them at construction, 0 = off).
    #[must_use]
    pub fn with_ablation(mut self, min_reasoning: bool, trace_outputs: bool) -> Self {
        self.min_reasoning = min_reasoning;
        self.trace_outputs = trace_outputs;
        self
    }

    /// The reasoning strength every model round asks for (the provider names it).
    #[must_use]
    pub fn with_effort(mut self, effort: Option<String>) -> Self {
        self.effort = effort;
        self
    }

    fn get(&self, id: &SessionId) -> Result<Rc<Live>, Error> {
        self.live
            .borrow()
            .get(id)
            .cloned()
            .ok_or_else(|| Error::Refused(format!("session {} is not started", id.0)))
    }

    pub(crate) fn resident_os_cell(&self, id: &SessionId) -> Option<Rc<dyn Cell>> {
        self.get(id)
            .ok()
            .filter(|l| l.cell_kind == "os")
            .map(|l| Rc::clone(&l.cell))
    }

    fn effective(
        &self,
        role: &crate::roles::RoleData,
        workspace: &std::path::Path,
    ) -> Result<Effective, Error> {
        Ok(Effective {
            developer: self.developer.clone(),
            home: settings::load_home(&self.home).map_err(Error::Config)?,
            project: settings::load_project(workspace).map_err(Error::Config)?,
            system: role.system.clone(),
            role_rules: role.rules.clone(),
        })
    }

    /// A role's data with the system text and extensions of the role itself (a role given as
    /// code has no data file).
    fn data_of(&self, role: &Role) -> crate::roles::RoleData {
        crate::roles::RoleData {
            system: role.system.clone(),
            extensions: role.extensions.clone(),
            ..self.role_data(&role.name)
        }
    }

    /// A blob a Config names by its digest, parsed.
    async fn pinned<T: serde::de::DeserializeOwned>(&self, digest: &str) -> Result<T, Error> {
        let h =
            blake3::Hash::from_hex(digest).map_err(|_| Error::Corrupt("config digest".into()))?;
        let body = self.store.get_blob(&Blob(*h.as_bytes())).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    /// The tools array and role data of a session: the ones its last Config recorded, else
    /// (a new session, or a log from before the fields) built now and stored.
    async fn pin(
        &self,
        reg: &Registry,
        before: Option<&Config>,
        role: &RoleName,
        workspace: &std::path::Path,
    ) -> Result<Pinned, Error> {
        if let Some(c) = before
            && let (Some(t), Some(r)) = (&c.tools, &c.role_data)
        {
            return Ok((
                self.pinned(t).await?,
                self.pinned(r).await?,
                t.clone(),
                r.clone(),
                std::collections::BTreeSet::new(),
            ));
        }
        let no_role = || Error::Refused(format!("no role `{}`", role.0));
        let role = self.roles.borrow().get(role).cloned().ok_or_else(no_role)?;
        let data = self.data_of(&role);
        let units = crate::ext::units(&self.home, &self.units.borrow());
        let (active, shown) = (crate::ext::active(&units), crate::ext::shown(&units));
        if data.unit.as_ref().is_some_and(|u| !active.contains(u)) {
            return Err(no_role());
        }
        let (cat, origins) = self.catalog(
            reg,
            &self.effective(&data, workspace)?,
            &data,
            &active,
            &shown,
        );
        // A role a person edited since the Host started may no longer fit (§2.3).
        if let Some(e) = self
            .bounded
            .then(|| prefix_over(&role.name, &data, cat.declared()))
            .flatten()
        {
            return Err(Error::Refused(e));
        }
        let here = shown
            .into_iter()
            .filter(|u| member(&data, u).is_some())
            .collect();
        let pin = Pin {
            groups: cat.groups().clone(),
            tools: cat.tools().to_vec(),
            origins,
        };
        let t = self.store.put_blob(&serde_json::to_vec(&pin)?).await?;
        let r = self.store.put_blob(&serde_json::to_vec(&data)?).await?;
        Ok((pin, data, settings::hex(&t.0), settings::hex(&r.0), here))
    }

    /// Starts or resumes a session: a floor command, so only an Operator can give it. Its mode and
    /// approver go into the log (`Admin::Config`); nowhere else holds them.
    pub async fn start(&self, _op: &Operator, id: SessionId, s: Start) -> Result<(), Error> {
        self.open(id, s).await
    }

    /// [`Host::start`] without the Operator: also a child's start ([`Host::start_child`]).
    async fn open(&self, id: SessionId, s: Start) -> Result<(), Error> {
        if self.live.borrow().get(&id).is_some_and(|l| l.busy.get()) {
            return Err(Error::Refused(format!("session {} is running", id.0)));
        }
        let entries = self.store.read(&id, log10_proto::Seq(0)).await?;
        let before = session::config(&entries);
        // A resumed session keeps its role: its tools array and role data belong to it.
        let role = before.as_ref().map_or(s.role, |c| c.role.clone());
        let registry = self.generation();
        let (pin, data, tools_d, role_d, here) = self
            .pin(&registry, before.as_ref(), &role, &s.workspace)
            .await?;
        let eff = self.effective(&data, &s.workspace)?;
        let mode = s
            .mode
            .or(before.as_ref().map(|c| c.mode))
            .or(data.mode)
            .unwrap_or(Mode::Normal);
        let approver = s
            .approver
            .or(before.as_ref().map(|c| c.approver))
            .or(data.approver)
            .unwrap_or(Approver::None);
        if s.front == Front::Exec {
            let cap = eff.home.exec;
            if strictness(mode) < strictness(cap.mode)
                || (approver != Approver::None && approver != cap.approver)
            {
                return Err(Error::Refused(format!(
                    "exec may ask for at most mode {:?} with approver {:?} (home {})",
                    cap.mode,
                    cap.approver,
                    settings::HOME_FILE
                )));
            }
        }
        self.approver_available(approver)?;
        let answers = entries
            .iter()
            .filter_map(|e| match e.admin() {
                // "Always" answers live in the home file, which is canonical.
                Some(a @ Admin::Answer { scope, .. }) if *scope != Scope::Always => {
                    self.seal.restore(a)
                }
                _ => None,
            })
            .collect();
        let cached_labels = labels(&entries);
        let mut cached_header = crate::store::Header::new(id.clone());
        for e in &entries {
            cached_header.apply(e);
        }
        let live = Rc::new(Live {
            id: id.clone(),
            workspace: s.workspace.clone(),
            cell: s.cell,
            cell_kind: s.cell_kind,
            entries: RefCell::new(entries),
            effective: RefCell::new(eff.clone()),
            answers: RefCell::new(answers),
            blobs: RefCell::default(),
            cancel: watch::channel(false).0,
            busy: Flag::new(false),
            compact_off: Flag::new(false),
            model_ms: Flag::new(0),
            opened: std::time::Instant::now(),
            relayed: RefCell::new(None),
            // The recorded exposures are final: no rule applies again.
            catalog: Rc::new(Catalog::new(
                pin.groups,
                pin.tools,
                &catalog::Settings {
                    direct_budget: 0,
                    ..catalog::Settings::default()
                },
            )),
            origins: pin.origins,
            registry,
            role: data,
            shown: here.clone(),
            request: RefCell::new(None),
            in_flight: RefCell::default(),
            in_nested: Flag::new(0),
            git: RefCell::new(log10_cell::snapshot(&s.workspace)),
            labels: RefCell::new(cached_labels),
            header: RefCell::new(cached_header),
        });
        self.live.borrow_mut().insert(id, Rc::clone(&live));
        // A child's log starts with the Fork that names its parent (`start_child`).
        let fresh = live.entries.borrow().iter().all(|e| {
            matches!(
                e.admin(),
                Some(Admin::Fork {
                    at: log10_proto::Seq(0),
                    ..
                })
            )
        });
        if fresh {
            let mut parts = vec![
                Part::Text(crate::env::env_text(
                    &s.workspace,
                    s.cell_kind,
                    &crate::env::state_for(mode, approver, &self.home, s.cell_kind),
                )),
                Part::Text(crate::env::CALLS.to_owned()),
            ];
            // The deferred tools by group: without it the model guesses group names (R1).
            let bridge = self.model.search_schemas();
            let index = catalog::index(&live.catalog, catalog::INDEX_BUDGET, bridge);
            if !index.is_empty() {
                parts.push(Part::Text(format!("<tools>\n{index}</tools>")));
            }
            let cx = crate::tool::SessionCx {
                session: &live.id,
                role: &role,
                data: &live.role,
                workspace: &s.workspace,
                cell: live.cell.as_ref(),
                home: &crate::tool::FsHome(self.home.clone()),
                shown: &here,
            };
            // Only the extensions with a unit shown in this session add text (§2.3); one that
            // carries installed units' text is asked when such a unit is shown.
            let units = self.units.borrow().clone();
            let installed = here.iter().any(|u| !units.iter().any(|m| m.id == *u));
            for x in live.registry.extensions() {
                if x.units().iter().any(|u| here.contains(&u.id))
                    || (installed && x.carries_units())
                {
                    parts.extend(x.session_context(&cx).await);
                }
            }
            let env = Entry::Said {
                speaker: Speaker::System {
                    from: "host".into(),
                },
                parts,
                labels: Labels::default(),
            };
            self.push(&live, env).await?;
        } else {
            self.recover(&live).await?;
        }
        self.store.put_blob(&eff.bytes()).await?;
        self.check_model_labels(&live, &s.model)?;
        let cfg = Config {
            mode,
            approver,
            role,
            model: s.model,
            workspace: s.workspace.to_string_lossy().into_owned(),
            digest: eff.digest(),
            course: before.as_ref().map_or(Course::Running, |c| c.course),
            effort: before.as_ref().and_then(|c| c.effort.clone()),
            provider: before.as_ref().and_then(|c| c.provider.clone()),
            tools: Some(tools_d),
            role_data: Some(role_d),
        };
        self.record(&live, before, cfg).await
    }

    /// Changes mode and approver: a floor command (§3.5), given only by an Operator.
    pub async fn set(
        &self,
        _op: &Operator,
        id: &SessionId,
        mode: Mode,
        approver: Approver,
    ) -> Result<(), Error> {
        self.approver_available(approver)?;
        let live = self.get(id)?;
        let before = live.config()?;
        let cfg = Config {
            mode,
            approver,
            ..before.clone()
        };
        self.record(&live, Some(before), cfg).await
    }

    fn approver_available(&self, a: Approver) -> Result<(), Error> {
        match a {
            Approver::Developer if self.approve_fn.is_none() => {
                Err(Error::Refused("no developer approver is registered".into()))
            }
            _ => Ok(()),
        }
    }

    /// Appends the config when it differs from the last one; a new mode is told to the model by
    /// a System Said at the end (the tools array never changes).
    async fn record(&self, live: &Live, before: Option<Config>, c: Config) -> Result<(), Error> {
        if before.as_ref() == Some(&c) {
            return Ok(());
        }
        let told = before.as_ref().is_some_and(|b| b.mode != c.mode);
        let mode = c.mode;
        let digest = c.digest.clone();
        let admin = Admin::Config {
            mode: c.mode,
            approver: c.approver,
            role: c.role,
            model: c.model,
            workspace: c.workspace,
            digest: c.digest,
            course: c.course,
            effort: c.effort,
            provider: c.provider,
            tools: c.tools,
            role_data: c.role_data,
        };
        self.push(live, Entry::Admin(Box::new(admin))).await?;
        let view = SettingsView {
            mode,
            approver: c.approver,
            digest,
            models: self.model_ids(),
        };
        *self.settings.borrow_mut() = Some(view.clone());
        self.publish(Topic::Settings, Change::Settings(view));
        if told {
            let note = format!("The mode is now {}.", crate::env::word(&mode));
            self.say_host(live, &note).await?;
        }
        Ok(())
    }

    /// Before the session's first utterance: the shown extensions' text cued by it (§6.2's
    /// recall), logged as one System Said with the labels they give (only tightening). Only
    /// `<env>` precedes it, so it stays out of the fixed prefix and the tools array.
    async fn first_said(&self, live: &Live, said: &Entry) -> Result<(), Error> {
        let first = !live.entries.borrow().iter().any(|e| {
            matches!(e, Entry::Said { speaker, .. } if !matches!(speaker, Speaker::System { .. }))
        });
        if !first || live.shown.is_empty() {
            return Ok(());
        }
        let (gate, mandate) = self.gate_of(live).map_err(Error::Refused)?;
        let role = live.role_name();
        let cx = Cx {
            session: &live.id,
            cell: live.cell.as_ref(),
            cancel: live.cancel.subscribe(),
            rules: &gate,
            mandate: &mandate,
            labels: live.labels(),
            role: &role,
        };
        let (mut parts, mut labels) = (Vec::new(), Labels::default());
        for x in live.registry.extensions() {
            if x.units().iter().any(|u| live.shown.contains(&u.id)) {
                let (p, l) = x.first_said(&cx, said).await;
                parts.extend(p);
                labels = labels.join(&l);
            }
        }
        if parts.is_empty() {
            return Ok(());
        }
        let note = Entry::Said {
            speaker: Speaker::System {
                from: "host".into(),
            },
            parts,
            labels,
        };
        self.push(live, note).await
    }

    /// A System Said from the Host at the end of the log (the tools array never changes).
    async fn say_host(&self, live: &Live, text: &str) -> Result<(), Error> {
        let note = Entry::Said {
            speaker: Speaker::System {
                from: "host".into(),
            },
            parts: vec![Part::Text(text.into())],
            labels: Labels::default(),
        };
        self.push(live, note).await
    }

    /// Re-reads the settings files; a change is a new `Admin::Config` with the new digest, so
    /// every decision is made under a config the log names. Only the rules change: the tools
    /// array and the role data stay as recorded.
    async fn refresh(&self, live: &Live) -> Result<(), Error> {
        let c = live.config()?;
        let eff = self.effective(&live.role, &live.workspace)?;
        let digest = eff.digest();
        if digest != c.digest {
            self.store.put_blob(&eff.bytes()).await?;
            *live.effective.borrow_mut() = eff;
            live.request.borrow_mut().take();
            let new = Config {
                digest,
                ..c.clone()
            };
            self.record(live, Some(c), new).await?;
        }
        Ok(())
    }

    /// The settings a session decided with at log position `at`: the last config before it.
    pub async fn settings_at(&self, id: &SessionId, at: usize) -> Result<Effective, Error> {
        let entries = self.store.read(id, log10_proto::Seq(0)).await?;
        let c = session::config(entries.get(..at).unwrap_or(&entries))
            .ok_or_else(|| Error::NotFound("config".into()))?;
        let bytes = blake3::Hash::from_hex(&c.digest)
            .map_err(|_| Error::Corrupt("config digest".into()))?;
        let body = self.store.get_blob(&Blob(*bytes.as_bytes())).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    pub fn is_live(&self, id: &SessionId) -> bool {
        self.live.borrow().contains_key(id)
    }

    pub fn with_entries<T>(
        &self,
        id: &SessionId,
        f: impl FnOnce(&[Entry]) -> T,
    ) -> Result<T, Error> {
        Ok(f(&self.get(id)?.entries.borrow()))
    }

    pub fn entries(&self, id: &SessionId) -> Result<Vec<Entry>, Error> {
        Ok(self.get(id)?.entries.borrow().clone())
    }

    pub fn view(&self, id: &SessionId) -> Result<session::View, Error> {
        Ok(session::fold(&self.get(id)?.entries.borrow()))
    }

    pub fn cards(&self) -> Vec<CardView> {
        let mut v = self.attention.borrow().view();
        v.extend(self.notices.borrow().iter().cloned());
        v
    }

    pub fn cancel(&self, id: &SessionId) -> Result<(), Error> {
        self.get(id)?.cancel.send_replace(true);
        Ok(())
    }

    /// Watch for Cancel between accepting a front command and starting its task.
    pub(crate) fn cancel_marker(&self, id: &SessionId) -> Result<watch::Receiver<bool>, Error> {
        Ok(self.get(id)?.cancel.subscribe())
    }

    async fn push(&self, live: &Live, e: Entry) -> Result<(), Error> {
        let spends =
            matches!(&e, Entry::Turn { .. }) || matches!(e.admin(), Some(Admin::Charge { .. }));
        let seq = self.store.append(&live.id, &e).await?;
        let topic = Topic::Session(live.id.clone());
        if self.bus.receiver_count() > 0 {
            let item = Item {
                seq,
                entry: e.clone(),
            };
            self.publish(topic, Change::Item(item));
        } else {
            self.bump_seq(topic);
        }
        let n = live.entries.borrow().len();
        if usize::try_from(seq.0).ok() == Some(n) {
            if let Entry::Said { labels, .. } | Entry::Result { labels, .. } = &e {
                let mut cached = live.labels.borrow_mut();
                for l in &labels.0 {
                    if !cached.0.contains(l) {
                        cached.0.insert(l.clone());
                    }
                }
            }
            live.header.borrow_mut().apply(&e);
            live.entries.borrow_mut().push(e);
        } else {
            // Memory is behind the log (an earlier append failed after writing): follow the log.
            let all = self.store.read(&live.id, log10_proto::Seq(0)).await?;
            let mut h = crate::store::Header::new(live.id.clone());
            for entry in &all {
                h.apply(entry);
            }
            *live.labels.borrow_mut() = labels(&all);
            *live.header.borrow_mut() = h;
            *live.entries.borrow_mut() = all;
        }
        live.request.borrow_mut().take();
        if let Some(e) = live.entries.borrow().last() {
            for x in live.registry.extensions() {
                x.on_entry(&live.id, e);
            }
        }
        if spends {
            self.publish_stats(live);
        }
        Ok(())
    }

    async fn put(&self, live: &Live, bytes: Vec<u8>) -> Result<Blob, Error> {
        let b = self.store.put_blob(&bytes).await?;
        live.blobs.borrow_mut().insert(b, bytes);
        Ok(b)
    }

    /// The only driver (§3.7): a person's message, a child's task, a leader's episode and `exec`
    /// are all this call with a different role and mandate.
    /// The `.git` guard checks at both ends of the turn (C7).
    pub async fn run(&self, id: &SessionId, input: Option<Input<'_>>) -> Result<TurnEnd, Error> {
        // A person speaking answers the session's question and clears its failure.
        if matches!(input, Some(Input::Operator(..))) {
            self.clear_notices(id);
        }
        self.denials.borrow_mut().remove(id);
        let end = self.turn(id, input).await;
        let end = match self.check_git(id).await {
            Ok(()) => end,
            Err(e) => Err(e),
        };
        self.after_turn(id, &end).await;
        end
    }

    async fn turn(&self, id: &SessionId, input: Option<Input<'_>>) -> Result<TurnEnd, Error> {
        let live = self.get(id)?;
        if live.busy.replace(true) {
            return Err(Error::Refused(format!("session {} is running", id.0)));
        }
        let _busy = Busy(&live.busy);
        live.cancel.send_replace(false);
        self.check_git(id).await?;
        live.compact_off.set(false);
        self.refresh(&live).await?;
        // A turn that ended in an error after logging calls left them without Results; the
        // projection stops at such a group, so nothing said after it would reach the model.
        self.recover(&live).await?;
        if let Some(i) = input {
            let by = match &i {
                Input::Operator(o, _) => Some(*o),
                _ => None,
            };
            let entry = i.entry();
            let slash = match by {
                Some(op) => self.try_slash(&live, op, &entry).await?,
                None => None,
            };
            match slash {
                // A skill's body is in the log: the model takes it from here.
                Some(true) => {}
                Some(false) => {
                    return Ok(if *live.cancel.borrow() {
                        TurnEnd::Cancelled
                    } else {
                        TurnEnd::Done
                    });
                }
                None => {
                    let entry = self.admit(&live, entry).await?;
                    self.load_inline(&live, &entry).await?;
                    // Compact before the message enters the log, so the model reads it verbatim after.
                    if !self.maybe_compact(&live, entry_bytes(&entry)).await? {
                        return Ok(TurnEnd::Cancelled);
                    }
                    self.first_said(&live, &entry).await?;
                    self.push(&live, entry).await?;
                }
            }
        }
        let (mut refused, mut continued, mut stalls, mut lowered) = (false, false, 0u8, false);
        for round in 0..MAX_ROUNDS {
            if *live.cancel.borrow() {
                return Ok(TurnEnd::Cancelled);
            }
            if round > 0 && !self.maybe_compact(&live, 0).await? {
                return Ok(TurnEnd::Cancelled);
            }
            // Messages from other agents enter at the round start, written by this loop (§3.9).
            self.take_mail(&live).await?;
            let (calls, cut, empty) = match self.round(&live, std::mem::take(&mut lowered)).await {
                Ok(Some(c)) => c,
                Ok(None) => return Ok(TurnEnd::Cancelled),
                // The provider refused the size: shrink the context once, then ask again.
                Err(Error::Model(ModelError::ContextLength(_))) if !refused => {
                    refused = true;
                    if !self.compact(&live, true).await? {
                        return Ok(TurnEnd::Cancelled);
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            // No text and no call (empty, or only thinking, cut or not) means the model did not
            // converge. Replaying its thinking and asking again keeps it thinking, so the retry
            // sends no thinking back and lowers it for that one round; the third is a failure.
            if empty {
                stalls += 1;
                if stalls > 2 {
                    return Ok(TurnEnd::Failed {
                        message: "the model answered with no text and no call three times".into(),
                    });
                }
                lowered = true;
                let note = "Your answer was empty (only thinking, or cut before any text). Take the next concrete step now: call a tool, or answer briefly.";
                self.say_host(&live, note).await?;
                continue;
            }
            // An answer with text cut at the output limit is told once per turn and continued
            // (S2); a second cut is a failure, not a finished answer: the work was never done.
            if calls.is_empty() && cut {
                if continued {
                    return Ok(TurnEnd::Failed {
                        message: "the answer was cut at the output limit twice".into(),
                    });
                }
                continued = true;
                let note = "Your answer was cut at the output limit. Continue where it stopped, in smaller parts.";
                self.say_host(&live, note).await?;
                continue;
            }
            if calls.is_empty() {
                return Ok(TurnEnd::Done);
            }
            // A task that spent its mandate's budget stops before it does more (§3.9).
            if let Some(why) = self.over_budget(&live)? {
                // Every logged call gets its Result, or the log stays open at this group.
                for c in &calls {
                    let out = Output {
                        status: Outcome::Cancelled,
                        ..Output::ok(format!("not run: {why}"))
                    };
                    self.commit(&live, &c.id, out, Vec::new()).await?;
                }
                return Ok(TurnEnd::Failed { message: why });
            }
            if self.calls(&live, &calls).await? {
                return Ok(if *live.cancel.borrow() {
                    TurnEnd::Cancelled
                } else {
                    TurnEnd::Done
                });
            }
        }
        Ok(TurnEnd::Failed {
            message: format!("stopped after {MAX_ROUNDS} model rounds"),
        })
    }

    /// The role's tools under the exposure table. Nothing becomes direct by size: only what the
    /// developer and the Operator made direct is shown whole (the fixed-prefix budget, §3.6).
    /// With each tool's origin. Only the working units (`active`) of the role (named, or through
    /// its `"*"`) are in it; a `"*"` unit's tools are deferred, and a unit not `shown` to the
    /// model is hidden (a person still calls it by `/name`).
    fn catalog(
        &self,
        reg: &Registry,
        eff: &Effective,
        role: &crate::roles::RoleData,
        active: &std::collections::BTreeSet<String>,
        shown: &std::collections::BTreeSet<String>,
    ) -> (Catalog, BTreeMap<String, String>) {
        let st = crate::ext::state(&crate::tool::FsHome(self.home.clone()));
        let mut origins = BTreeMap::new();
        let mut tools = Vec::new();
        // The project layer only tightens: it carries the `"*"` and `model = false` limits, so
        // no exposure rule of the person's can lift them.
        let mut limits = Vec::new();
        for (t, ext) in reg.tools() {
            let unit = crate::ext::unit_of(t.group(), ext);
            let Some(star) = member(role, unit) else {
                continue;
            };
            if !active.contains(unit) {
                continue;
            }
            let s = t.spec();
            let limit = if !shown.contains(unit) {
                Some(log10_proto::Exposure::Hidden)
            } else {
                star.then_some(log10_proto::Exposure::Deferred)
            };
            if let Some(exposure) = limit {
                limits.push(log10_proto::ExposureRule {
                    pattern: s.name.clone(),
                    exposure,
                });
            }
            origins.insert(s.name.clone(), self.origin(unit, ext, t.group(), &st));
            tools.push(catalog::Tool {
                name: s.name.clone(),
                group: t.group().unwrap_or(ext).to_owned(),
                description: s.summary.clone(),
                schema: serde_json::from_str(&s.schema.0)
                    .unwrap_or_else(|_| serde_json::json!({"type": "object"})),
                exposure: t.exposure(),
            });
        }
        let groups = reg
            .extensions()
            .iter()
            .filter(|x| {
                x.units()
                    .iter()
                    .any(|u| member(role, &u.id).is_some() && shown.contains(&u.id))
            })
            .flat_map(|x| x.groups());
        let s = catalog::Settings {
            direct_budget: 0,
            user: role
                .exposure
                .iter()
                .chain(&eff.home.exposure)
                .cloned()
                .collect(),
            project: eff.project.exposure.iter().cloned().chain(limits).collect(),
            ..catalog::Settings::default()
        };
        (Catalog::new(groups, tools, &s), origins)
    }

    /// Where a tool comes from (never shown to the model): the extension and group of a
    /// built-in unit; an installed unit's id and the id made when it was installed, so a unit
    /// removed and installed again under the same id is another origin.
    fn origin(&self, unit: &str, ext: &str, group: Option<&str>, st: &crate::ext::State) -> String {
        if self.units.borrow().iter().any(|m| m.id == unit) {
            return format!("{ext}/{}", group.unwrap_or(ext));
        }
        let install = st
            .get(unit)
            .and_then(|r| r.install.as_deref())
            .unwrap_or("");
        format!("unit:{unit}:{install}")
    }

    /// The tool `name` of the session's recorded list, if the registry still has it with the
    /// definition and origin recorded; else why not (removed, installed again, changed).
    fn check(&self, live: &Live, name: &str) -> Result<Rc<dyn Tool>, String> {
        let Some((t, ext)) = live.registry.entry(name) else {
            return Err(format!(
                "`{name}` is no longer available: it was removed after this session started. A new session shows the current tools."
            ));
        };
        let unit = crate::ext::unit_of(t.group(), ext);
        let builtin = self.units.borrow().iter().any(|m| m.id == unit);
        let st = if builtin {
            crate::ext::State::default()
        } else {
            crate::ext::state(&crate::tool::FsHome(self.home.clone()))
        };
        if !builtin && st.get(unit).is_some_and(|r| r.removing) {
            return Err(format!(
                "the extension `{unit}` that brought `{name}` is being removed"
            ));
        }
        if live.origins.get(name) != Some(&self.origin(unit, ext, t.group(), &st)) {
            return Err(if !builtin && !st.contains_key(unit) {
                format!("the extension `{unit}` that brought `{name}` was removed")
            } else {
                format!(
                    "`{name}` now comes from another installation of `{unit}`; a new session uses it"
                )
            });
        }
        let s = t.spec();
        if !live.catalog.same(name, &s.summary, &s.schema.0) {
            return Err(format!(
                "`{name}` changed since this session started; a new session uses the new version"
            ));
        }
        Ok(Rc::clone(t))
    }

    /// The request the log projects to under the session's role and settings.
    fn request(&self, live: &Live) -> Request {
        let len = live.entries.borrow().len();
        if let Some((at, req)) = live.request.borrow_mut().take()
            && at == len
        {
            return req;
        }
        let system = live.effective.borrow().system.clone();
        let cfg = Cfg {
            system,
            tools: live.catalog.declared().to_vec(),
        };
        let mut req = project(&live.entries.borrow(), &cfg);
        if self.min_reasoning {
            drop_old_reasoning(&mut req);
        }
        req
    }

    /// Loads the bodies `req` refers to into the session's cache.
    async fn load(&self, live: &Live, req: &Request) -> Result<(), Error> {
        let need = {
            let have = live.blobs.borrow();
            model::missing(req, &|b| have.get(b).map(Vec::as_slice))
        };
        for b in need {
            let body = self.store.get_blob(&b).await?;
            live.blobs.borrow_mut().insert(b, body);
        }
        Ok(())
    }

    /// Refuses models whose `models.toml` `labels` do not list every restricted label in context.
    fn check_model_labels(&self, live: &Live, model: &str) -> Result<(), Error> {
        let eff = live.effective.borrow();
        let labels = live.labels();
        let allowed = &self.models.info(model).labels;
        for l in &labels.0 {
            let restricted =
                l.0 == log10_proto::PRIVATE || eff.home.restricted.iter().any(|r| r.label == *l);
            if restricted && !allowed.iter().any(|a| a == &l.0) {
                return Err(Error::Refused(format!(
                    "model `{model}` does not accept the `{}` label (models.toml labels)",
                    l.0
                )));
            }
        }
        Ok(())
    }

    pub(crate) async fn switch_model(&self, id: &SessionId, model: &str) -> Result<(), Error> {
        let live = self.get(id)?;
        self.check_model_labels(&live, model)?;
        let before = live.config()?;
        let cfg = Config {
            model: model.to_owned(),
            ..before.clone()
        };
        self.record(&live, Some(before), cfg).await
    }

    /// Sends `req` (every request, a summary's too, goes through here) and collects the answer.
    /// `None` when cancelled. Text is announced as `Event::Partial` when `partial`.
    async fn exchange(
        &self,
        live: &Live,
        req: &Request,
        model_id: &str,
        partial: bool,
        lowered: bool,
    ) -> Result<Option<Answered>, Error> {
        self.check_model_labels(live, model_id)?;
        self.load(live, req).await?;
        // The cache is taken out so no borrow is held across the send.
        let c = live.config()?;
        let blobs = std::mem::take(&mut *live.blobs.borrow_mut());
        let settings = model::Settings {
            model: model_id.to_owned(),
            // "off" is sent as "low" by a model that cannot switch thinking off.
            effort: if lowered {
                Some("off".into())
            } else {
                c.effort.or_else(|| self.effort.clone())
            },
            max_output: None,
            provider: c.provider,
            session: Some(live.id.0.clone()),
        };
        let seed = live.entries.borrow().len() as u64;
        let resolve = |b: &Blob| blobs.get(b).map(Vec::as_slice);
        // The whole answer is one attempt: a stream that breaks midway (idle timeout, reset) is
        // retried like a failed open. Nothing of it was logged yet, so the retry loses nothing.
        let answered = with_retry(seed, &self.sleep, || {
            self.gather(live, req, &settings, &resolve, partial)
        });
        let t0 = std::time::Instant::now();
        let got = tokio::select! {
            r = answered => Some(r),
            () = live.cancelled() => None,
        };
        *live.blobs.borrow_mut() = blobs;
        let ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
        live.model_ms.set(live.model_ms.get().saturating_add(ms));
        got.transpose()
    }

    /// One send and its whole stream, gathered.
    async fn gather(
        &self,
        live: &Live,
        req: &Request,
        settings: &model::Settings,
        resolve: model::Resolve<'_>,
        partial: bool,
    ) -> Result<Answered, Error> {
        let mut rx = self.model.send(req, settings, resolve).await?;
        let mut out = Answered::default();
        let mut shown = false;
        let end = loop {
            match rx.recv().await {
                Some(Ok(ModelEvent::Text(t))) => {
                    if partial && self.bus.receiver_count() > 0 {
                        shown = true;
                        drop(self.bus.send(Event::Partial {
                            session: live.id.clone(),
                            text: t.clone(),
                        }));
                    }
                    out.text.push_str(&t);
                }
                Some(Ok(ModelEvent::Reasoning(r))) => out.reasoning.push(r),
                Some(Ok(ModelEvent::Call(call))) => out.calls.push(call),
                Some(Ok(ModelEvent::Usage(u))) => out.usage = u,
                Some(Ok(ModelEvent::Stop(s))) => {
                    out.cut = s == model::Stop::MaxTokens;
                    break Ok(std::mem::take(&mut out));
                }
                // Closed without its final event: an incomplete answer, never a finished one.
                None => {
                    let e = ModelError::Retryable("stream ended before the final event".into());
                    break Err(e.into());
                }
                Some(Err(e)) => break Err(e.into()),
            }
        };
        // What screens were shown of a failed attempt is void: a retry streams it again.
        if end.is_err() && shown {
            drop(self.bus.send(Event::PartialReset {
                session: live.id.clone(),
            }));
        }
        end
    }

    /// One model round: project, send, stream, log the Turn. `None` when cancelled; else the
    /// calls, whether the answer stopped at the output limit, and whether it said nothing (no
    /// text, no call).
    async fn round(
        &self,
        live: &Live,
        lowered: bool,
    ) -> Result<Option<(Vec<Call>, bool, bool)>, Error> {
        let c = live.config()?;
        let mut req = self.request(live);
        // The goal goes last, outside the log: it survives a Fold and never moves the prefix.
        if let Some(g) = crate::session::goal(&live.entries.borrow()) {
            req.messages.push(KMessage {
                role: KRole::User,
                from: Some(Speaker::System {
                    from: "host".into(),
                }),
                parts: vec![KPart::Text(goal_note(&g))],
            });
        }
        let Some(mut a) = self.exchange(live, &req, &c.model, true, lowered).await? else {
            return Ok(None);
        };
        // A call the provider sent without an id gets one unique in this log: the Turn's position
        // and the call's place in it (a provider may refuse an id repeated across turns).
        let at = live.entries.borrow().len();
        for (k, call) in a.calls.iter_mut().enumerate() {
            if call.id.0.is_empty() {
                call.id = CallId(format!("call_{at}_{k}"));
            }
        }
        let empty = a.text.trim().is_empty() && a.calls.is_empty();
        // Thinking that ended in no text and no call is not kept: it is not replayed.
        let mut reasoning = Vec::new();
        if !empty {
            for r in a.reasoning {
                reasoning.push(self.put(live, r.into_bytes()).await?);
            }
        }
        let turn = Entry::Turn {
            text: a.text,
            reasoning,
            calls: a.calls.clone(),
            usage: a.usage,
            model: c.model,
        };
        self.push(live, turn).await?;
        Ok(Some((a.calls, a.cut, empty)))
    }

    /// Compacts when the next request, `extra` bytes larger, reaches the model's threshold: the
    /// smaller of three quarters of its window and its price-tier boundary (§3.13). `false` when
    /// cancelled meanwhile.
    async fn maybe_compact(&self, live: &Live, extra: u64) -> Result<bool, Error> {
        let c = live.config()?;
        let info = self.models.info(&c.model);
        if info.window == 0 || live.compact_off.get() {
            return Ok(true);
        }
        let req = self.request(live);
        self.load(live, &req).await?;
        let tools_bytes = live.catalog.declared_bytes();
        let bytes = request_bytes(&req, tools_bytes, &live.blobs.borrow()) + extra;
        if bytes.div_ceil(BYTES_PER_TOKEN) < compact_at(info.window, info.tier_boundary) {
            // The next request is this one unless the log changes before the round (mail).
            *live.request.borrow_mut() = Some((live.entries.borrow().len(), req));
            return Ok(true);
        }
        self.compact(live, false).await
    }

    /// Asks the model for a summary and logs it as a `Fold`. The request is the normal
    /// projection plus one instruction, built and sent exactly like any other request. A reply
    /// without text is asked for once more; if that fails too, the run goes on uncompacted.
    /// A request the provider calls too long loses its older half and is sent again.
    /// `false` when cancelled.
    async fn compact(&self, live: &Live, forced: bool) -> Result<bool, Error> {
        let c = live.config()?;
        let mut req = self.request(live);
        if forced {
            Self::drop_older(&mut req);
        }
        if self.trace_outputs {
            self.trace(live, &mut req).await?;
        }
        let (mut ask, mut shrinks) = (SUMMARY_PROMPT, 0);
        for _ in 0..4 {
            let mut asked = req.clone();
            asked.messages.push(KMessage {
                role: KRole::User,
                from: None,
                parts: vec![KPart::Text(ask.into())],
            });
            let got = self.exchange(live, &asked, &c.model, false, false).await;
            // A summary costs like any round: counted in the session's charges (budgets).
            if let Ok(Some(a)) = &got
                && a.usage != Usage::default()
            {
                let charge = Admin::Charge {
                    by: format!("compaction {}", c.model),
                    usage: a.usage,
                    model: c.model.clone(),
                };
                self.push(live, Entry::Admin(Box::new(charge))).await?;
            }
            match got {
                Ok(None) => return Ok(false),
                Ok(Some(a)) if !a.text.trim().is_empty() => {
                    // Marked, so the model does not take it for a new request (S5). A forced
                    // fold dropped the oldest messages unread: the person's first request is
                    // kept verbatim.
                    let mut summary = format!("[summary of earlier work]\n{}", a.text);
                    if forced && let Some(first) = first_request(&live.entries.borrow()) {
                        summary.push_str("\n[the first request, verbatim]\n");
                        summary.push_str(&first);
                    }
                    self.push(live, Entry::Fold { summary }).await?;
                    live.blobs.borrow_mut().clear();
                    return Ok(true);
                }
                Ok(Some(_)) if ask == SUMMARY_PROMPT => ask = SUMMARY_RETRY,
                Ok(Some(_)) => break,
                Err(Error::Model(ModelError::ContextLength(_))) if shrinks < 2 => {
                    shrinks += 1;
                    Self::drop_older(&mut req);
                }
                Err(e) => return Err(e),
            }
        }
        live.compact_off.set(true);
        Ok(true)
    }

    /// Replaces the bodies of tool results the summary does not need verbatim with a one-line
    /// trace: a result whose call was made again later (superseded: the stale read), and any
    /// result over [`TRACE_OVER`] bytes. The log itself is not touched.
    async fn trace(&self, live: &Live, req: &mut Request) -> Result<(), Error> {
        self.load(live, req).await?;
        let mut args: HashMap<CallId, (String, String)> = HashMap::new();
        for p in req.messages.iter().flat_map(|m| &m.parts) {
            if let KPart::Call(c) = p {
                args.insert(c.id.clone(), (c.tool.clone(), c.args.0.clone()));
            }
        }
        let mut last: HashMap<(String, String), usize> = HashMap::new();
        let mut n = 0;
        for p in req.messages.iter().flat_map(|m| &m.parts) {
            if let KPart::Result { call, .. } = p {
                if let Some(k) = args.get(call) {
                    last.insert(k.clone(), n);
                }
                n += 1;
            }
        }
        let mut n = 0;
        for p in req.messages.iter_mut().flat_map(|m| m.parts.iter_mut()) {
            let KPart::Result { call, body, .. } = p else {
                continue;
            };
            let size = live.blobs.borrow().get(body).map_or(0, Vec::len);
            let stale = args
                .get(call)
                .is_some_and(|k| last.get(k).is_some_and(|l| *l > n));
            n += 1;
            let note = if stale {
                format!("[output omitted: {size} bytes, the call was made again later]")
            } else if size > TRACE_OVER {
                format!("[output omitted: {size} bytes]")
            } else {
                continue;
            };
            if note.len() < size {
                *body = self.put(live, note.into_bytes()).await?;
            }
        }
        Ok(())
    }

    /// Drops the older half of the messages after the first (the `<env>` message), and any tool
    /// results left without their call.
    fn drop_older(req: &mut Request) {
        let n = req.messages.len();
        if n > 2 {
            req.messages.drain(1..=n / 2);
        }
        while req.messages.get(1).is_some_and(|m| m.role == KRole::Tool) {
            req.messages.remove(1);
        }
    }

    /// Resolves a call through the catalog (and its bridge) to the tool it reaches.
    fn prepare(&self, c: &Call, live: &Live, loaded: &mut Vec<String>) -> Prep {
        let cat = &live.catalog;
        // The decoders pass on arguments that are not JSON only from an answer cut at the
        // output limit (S2): nothing ran; the model is told to send less at once.
        let Ok(args) = serde_json::from_str::<Value>(&c.args.0) else {
            return Prep::Done(Output::error(CUT));
        };
        let known: std::collections::BTreeSet<String> = loaded.iter().cloned().collect();
        if c.tool == catalog::SEARCH {
            let schemas = if self.model.search_schemas() {
                catalog::SEARCH_LIMIT
            } else {
                0
            };
            let (body, found) = catalog::search_call(cat, &args, schemas);
            loaded.extend(found);
            return Prep::Done(Output::ok(body));
        }
        let resolved = if c.tool == catalog::CALL {
            catalog::bridge_call(cat, &known, &args).map(|(n, a, loads)| {
                if loads {
                    loaded.push(n.clone());
                }
                (n, a)
            })
        } else {
            catalog::resolve(cat, &known, &c.tool).and_then(|(t, loads)| {
                catalog::check_args(t, &args)?;
                if loads {
                    loaded.push(t.name.clone());
                }
                Ok((t.name.clone(), args))
            })
        };
        let (name, args) = match resolved {
            Ok(x) => x,
            Err(e) => return Prep::Done(Output::error(format!("error: {e}"))),
        };
        let tool = match self.check(live, &name) {
            Ok(t) => t,
            Err(why) => return Prep::Done(Output::error(format!("error: {why}"))),
        };
        if tool.spec().callers == log10_proto::Callers::Operator {
            return Prep::Done(denied(format!("denied: only a person may call `{name}`")));
        }
        Prep::Run {
            touches: tool.touches(&args).into_iter().map(widen).collect(),
            tool,
            name,
            args,
        }
    }

    /// Runs one response's calls: groups from `batch::plan` over the declared touches run at
    /// once; Results are logged in call order. True when a result ends the turn.
    async fn calls(&self, live: &Live, calls: &[Call]) -> Result<bool, Error> {
        let mut end = false;
        let mut shown: Vec<ResultFiles> = Vec::new();
        let mut loaded: Vec<String> = catalog::loaded(&live.entries.borrow())
            .into_iter()
            .collect();
        let before = loaded.len();
        let preps: Vec<Prep> = calls
            .iter()
            .map(|c| self.prepare(c, live, &mut loaded))
            .collect();
        let touches: Vec<Vec<Touch>> = preps
            .iter()
            .map(|p| match p {
                Prep::Run { touches, .. } => touches.clone(),
                Prep::Done(_) => Vec::new(),
            })
            .collect();
        let plan = batch::plan(&touches);
        drop(self.bus.send(Event::Groups {
            session: live.id.clone(),
            calls: calls.len() as u32,
            groups: plan.len() as u32,
        }));
        for group in plan {
            let members: Vec<(&Call, &Prep)> = calls
                .iter()
                .zip(&preps)
                .skip(group.start)
                .take(group.len())
                .collect();
            let outs = if *live.cancel.borrow() {
                members
                    .iter()
                    .map(|_| {
                        let o = Output {
                            status: Outcome::Cancelled,
                            ..Output::ok("cancelled before it ran")
                        };
                        (o, Vec::new())
                    })
                    .collect()
            } else {
                join_all(members.iter().map(|(c, p)| self.exec(live, c, p))).await
            };
            for ((c, _), (mut out, rules)) in members.iter().zip(outs) {
                end |= out.end_turn;
                self.note_question(live, c, &out);
                let files = std::mem::take(&mut out.attachments);
                if !files.is_empty() {
                    let accepts = self.models.info(&live.config()?.model).attachments;
                    let (sent, left): (Vec<_>, Vec<_>) =
                        files.into_iter().partition(|(m, _)| accepted(&accepts, m));
                    for (m, b) in &left {
                        out.model.push_str(&format!(
                            "\n[a {m} of {} bytes is not shown to you: the model does not read {m}]",
                            b.len()
                        ));
                    }
                    if !sent.is_empty() {
                        shown.push((c.id.clone(), out.labels.clone(), sent));
                    }
                }
                self.commit(live, &c.id, out, rules).await?;
            }
        }
        // A result's files follow all of the round's results (the wires want the results
        // together), as a Said with the result's labels, admitted (resized / size-checked).
        for (call, labels, files) in shown {
            let mut parts = vec![Part::Text(format!(
                "[files the result of {} carries]",
                call.0
            ))];
            for (media, bytes) in files {
                let blob = self.put(live, bytes).await?;
                let name = format!("{}-{}", call.0, parts.len());
                parts.push(Part::Attachment { blob, media, name });
            }
            let said = Entry::Said {
                speaker: Speaker::System {
                    from: "result".into(),
                },
                parts,
                labels,
            };
            let said = self.admit(live, said).await?;
            self.push(live, said).await?;
        }
        if loaded.len() > before {
            let tools = loaded.split_off(before);
            self.push(
                live,
                Entry::Admin(Box::new(Admin::Loaded {
                    tools: tools.clone(),
                })),
            )
            .await?;
            if let Ok(infos) = self.tool_infos(&live.id) {
                for t in infos.into_iter().filter(|t| tools.contains(&t.name)) {
                    self.publish(Topic::Tools(live.id.clone()), Change::Tool(t));
                }
            }
        }
        Ok(end)
    }

    /// The call's output and the digests of the rules that decided its touches.
    async fn exec(&self, live: &Live, call: &Call, p: &Prep) -> (Output, Vec<String>) {
        let (tool, name, args, touches) = match p {
            Prep::Done(o) => return (o.clone(), Vec::new()),
            Prep::Run {
                tool,
                name,
                args,
                touches,
            } => (tool, name, args, touches),
        };
        let mut grants = Vec::with_capacity(touches.len());
        let mut rules = Vec::new();
        // One JSON form of the arguments serves every touch's gate and its extension votes.
        let args_json = Json(args.to_string());
        let labels = live.labels();
        for t in touches {
            match self
                .authorize_with(
                    live,
                    &tool.spec().paths,
                    name,
                    t,
                    args,
                    None,
                    true,
                    &args_json,
                    &labels,
                )
                .await
            {
                Ok((g, used)) => {
                    grants.push(g);
                    rules.extend(used);
                }
                Err(why) => return (denied(why), Vec::new()),
            }
        }
        rules.sort();
        rules.dedup();
        let (gate, mandate) = match self.gate_of(live) {
            Ok(g) => g,
            Err(why) => return (denied(why), Vec::new()),
        };
        let role = live.role_name();
        let cx = Cx {
            session: &live.id,
            cell: live.cell.as_ref(),
            cancel: live.cancel.subscribe(),
            rules: &gate,
            mandate: &mandate,
            labels: live.labels(),
            role: &role,
        };
        let run = run_tool(
            live.cancelled(),
            tool.deadline(),
            tool.run(args.clone(), grants, cx),
        );
        // A call that touches the whole cell is a command, which may call tools itself. The core
        // knows no tool by name: the barrier touch is what says so.
        let command = touches
            .iter()
            .any(|t| t.target.0 == "cell:" && t.class == log10_proto::Class::Change);
        let mut nested = Vec::new();
        let mut out = if command {
            let mut res = self.serving(live, run, &mut nested).await;
            let in_flight = std::mem::take(&mut *live.in_flight.borrow_mut());
            res.labels = res.labels.join(&in_flight);
            res
        } else {
            run.await
        };
        if !nested.is_empty() {
            let mut count: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
            for (n, o) in &nested {
                let c = count.entry(n).or_default();
                c.0 += 1;
                c.1 += usize::from(o.status != Outcome::Ok);
                out.labels = out.labels.join(&o.labels);
            }
            let list: Vec<String> = count
                .iter()
                .map(|(n, (calls, failed))| match failed {
                    0 => format!("{} ×{calls}", n.escape_default()),
                    f => format!("{} ×{calls} ({f} failed)", n.escape_default()),
                })
                .collect();
            // The audit trail: what the command called is in no other entry of the log.
            out.model.push_str(&format!(
                "\n[tools called from the command: {}]",
                list.join(", ")
            ));
        }
        // Pure inside-cell non-command calls cannot trigger outside egress, so they must not steal
        // a concurrent call's relayed rule digests or EXTERNAL label.
        let pure_cell = !touches.is_empty()
            && !command
            && touches.iter().all(|t| t.target.domain() == Domain::Inside);
        let relayed = if pure_cell {
            None
        } else {
            live.relayed.borrow_mut().take()
        };
        if let Some(used) = &relayed {
            rules.extend(used.iter().cloned());
            rules.sort();
            rules.dedup();
        }
        if relayed.is_some() || touches.iter().any(|t| t.target.domain() == Domain::Outside) {
            out.labels = out.labels.join(&Labels::of(&[EXTERNAL]));
        }
        let out = shape(out, &spill_name(&live.id, &call.id), live.cell.as_ref()).await;
        (out, rules)
    }

    /// Runs `command` (a call that is a shell command in the cell) and meanwhile serves the tools
    /// it calls with `tool`, each as [`Host::nested_call`]; `done` gets (name, output) of those
    /// that finished. Calls still running when the command ends are dropped.
    async fn serving(
        &self,
        live: &Live,
        command: impl std::future::Future<Output = Output>,
        done: &mut Vec<(String, Output)>,
    ) -> Output {
        // A nested call never loads a tool into the model's list, so one snapshot of the loaded
        // names serves every nested call instead of a log rev-scan per call.
        let loaded: Vec<String> = catalog::loaded(&live.entries.borrow())
            .into_iter()
            .collect();
        let mut command = std::pin::pin!(command);
        let mut busy = FuturesUnordered::new();
        loop {
            tokio::select! {
                out = &mut command => return out,
                (k, tool, args) = live.cell.nested() => {
                    if busy.len() >= MAX_NESTED {
                        let e = format!("error: more than {MAX_NESTED} tool calls at once");
                        live.cell.answer(k, e, true);
                        continue;
                    }
                    let mut loaded = loaded.clone();
                    busy.push(async move {
                        let o = self.nested_call(live, &tool, args, &mut loaded).await;
                        (k, tool, o)
                    });
                }
                Some((k, tool, o)) = busy.next(), if !busy.is_empty() => {
                    let next = live.in_flight.borrow().join(&o.labels);
                    *live.in_flight.borrow_mut() = next;
                    live.cell.answer(k, o.model.clone(), o.status != Outcome::Ok);
                    done.push((tool, o));
                }
            }
        }
    }

    /// A call a command made with `tool NAME ...`: resolved and gated like the model's own, but
    /// never asked (the command is waiting), and its output goes to the command whole, not shaped.
    async fn nested_call(
        &self,
        live: &Live,
        name: &str,
        args: Value,
        loaded: &mut [String],
    ) -> Output {
        let c = Call {
            id: CallId(String::new()),
            tool: name.to_owned(),
            args: Json(args.to_string()),
        };
        let mut loaded = loaded.to_vec();
        let (tool, name, args, touches) = match self.prepare(&c, live, &mut loaded) {
            Prep::Done(o) => return o,
            Prep::Run {
                tool,
                name,
                args,
                touches,
            } => (tool, name, args, touches),
        };
        if tool.deadline().is_none() {
            return Output::error(format!(
                "error: `{name}` waits on a person or a child session; call it directly, not from a command"
            ));
        }
        if touches.iter().any(|t| {
            log10_kernel::key::canonical_target(&t.target.0).is_some_and(|c| c.starts_with("cell:"))
        }) {
            return Output::error(format!(
                "error: `{name}` works in the cell; do it in the command itself"
            ));
        }
        let mut grants = Vec::with_capacity(touches.len());
        let mut outside = Vec::new();
        // One JSON form of the arguments serves every touch's gate and its extension votes.
        let args_json = Json(args.to_string());
        let labels = live.labels();
        for t in &touches {
            match self
                .authorize_with(
                    live,
                    &tool.spec().paths,
                    &name,
                    t,
                    &args,
                    None,
                    false,
                    &args_json,
                    &labels,
                )
                .await
            {
                Ok((g, used)) => {
                    grants.push(g);
                    if t.target.domain() == Domain::Outside {
                        outside.extend(used);
                    }
                }
                Err(why) => return denied(why),
            }
        }
        let outside_touch = touches.iter().any(|t| t.target.domain() == Domain::Outside);
        // Like `authorize_touch`: the command's Result then carries `external` and these rules.
        if outside_touch {
            live.relayed
                .borrow_mut()
                .get_or_insert_with(Vec::new)
                .extend(outside);
        }
        struct NestGuard<'a>(&'a Flag<usize>);
        impl Drop for NestGuard<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get().saturating_sub(1));
            }
        }
        live.in_nested.set(live.in_nested.get() + 1);
        let _nest = NestGuard(&live.in_nested);
        let (gate, mandate) = match self.gate_of(live) {
            Ok(g) => g,
            Err(why) => return denied(why),
        };
        let role = live.role_name();
        let cx = Cx {
            session: &live.id,
            cell: live.cell.as_ref(),
            cancel: live.cancel.subscribe(),
            rules: &gate,
            mandate: &mandate,
            labels: live.labels(),
            role: &role,
        };
        let mut out = run_tool(
            live.cancelled(),
            tool.deadline(),
            tool.run(args, grants, cx),
        )
        .await;
        drop(_nest);
        if outside_touch {
            out.labels = out.labels.join(&Labels::of(&[EXTERNAL]));
        }
        if out.model.len() > log10_cell::nested::MAX {
            out.status = Outcome::Error;
            out.model = "error: result over 1 MiB".to_owned();
        }
        if !out.attachments.is_empty() {
            let n = out.attachments.len();
            out.model
                .push_str(&format!("\n[{n} attachment(s) not passed to the command]"));
        }
        out
    }

    async fn commit(
        &self,
        live: &Live,
        call: &CallId,
        out: Output,
        rules: Vec<String>,
    ) -> Result<(), Error> {
        let body = self.put(live, out.model.into_bytes()).await?;
        let display = match out.display {
            Some(d) => Some(self.put(live, d.into_bytes()).await?),
            None => None,
        };
        let e = Entry::Result {
            call: call.clone(),
            status: out.status,
            body,
            display,
            labels: out.labels,
            rules,
        };
        self.push(live, e).await
    }

    /// Calls a crash left without a Result: retryable ones run again, the rest are closed as
    /// unknown and never re-run (§3.3).
    async fn recover(&self, live: &Live) -> Result<(), Error> {
        let open = recover(&live.entries.borrow(), |c| {
            live.registry
                .get(&c.tool)
                .is_some_and(|t| t.spec().retryable)
        });
        for (c, how) in open {
            let (out, rules) = match how {
                Recovery::Unknown => (
                    Output {
                        status: Outcome::Unknown,
                        ..Output::ok(
                            "outcome unknown: the host stopped before this call finished. It was not run again; check the current state before repeating it.",
                        )
                    },
                    Vec::new(),
                ),
                Recovery::Retry => {
                    let p = self.prepare(&c, live, &mut Vec::new());
                    self.exec(live, &c, &p).await
                }
            };
            self.commit(live, &c.id, out, rules).await?;
        }
        Ok(())
    }

    /// One outbound connection of the session's cell through the egress (C3): a `net:<host>`
    /// Read through the gate, under the relay's name [`crate::egress::RELAY`]. Outside contact is
    /// disclosure (§3.3), so an unknown host asks or is refused as the mode says; once allowed,
    /// the next Result carries `external`.
    pub async fn authorize_net(
        &self,
        id: &SessionId,
        host: &str,
        port: u16,
    ) -> Result<Grant, String> {
        let live = self.get(id).map_err(|e| e.to_string())?;
        let touch = Touch {
            target: log10_proto::Target(format!("net:{host}")),
            class: log10_proto::Class::Read,
        };
        let args = serde_json::json!({"host": host, "port": port});
        let (g, used) = self
            .authorize(
                &live,
                &[],
                crate::egress::RELAY,
                &touch,
                &args,
                &Json(args.to_string()),
                &live.labels(),
            )
            .await?;
        live.relayed
            .borrow_mut()
            .get_or_insert_with(Vec::new)
            .extend(used);
        Ok(g)
    }

    /// A touch a running call finds only while it runs (a page's own navigation, a form post, a
    /// download in the browser): the same gate as a declared touch, under the tool's name. The
    /// rules that decided it go into the call's Result, which then carries `external`.
    pub async fn authorize_touch(
        &self,
        id: &SessionId,
        tool: &str,
        touch: &Touch,
        args: &Value,
    ) -> Result<Grant, String> {
        let live = self.get(id).map_err(|e| e.to_string())?;
        let may_ask = live.in_nested.get() == 0;
        let (g, used) = self
            .authorize_with(
                &live,
                &[],
                tool,
                touch,
                args,
                None,
                may_ask,
                &Json(args.to_string()),
                &live.labels(),
            )
            .await?;
        live.relayed
            .borrow_mut()
            .get_or_insert_with(Vec::new)
            .extend(used);
        Ok(g)
    }

    /// The `.git` guard (design §3.4, C7), for every point the Host must compare: turn start and
    /// end (done by [`Host::run`]), a background job's exit, and before the Host runs git itself
    /// (with [`log10_cell::host_git`]). If what git executes changed, the cell is stopped first,
    /// then the files are restored, and the session is told.
    pub async fn check_git(&self, id: &SessionId) -> Result<(), Error> {
        let live = self.get(id)?;
        let changes: Vec<log10_cell::Change> = live
            .git
            .borrow()
            .check(&live.workspace)
            .into_iter()
            .filter(|c| c.kind != log10_cell::ChangeKind::Unknown)
            .collect();
        if changes.is_empty() {
            return Ok(());
        }
        let new_repo = live.workspace.join(".git");
        // Nested repositories and a `.git` the cell created are reported, never restored.
        let restore = changes.iter().any(|c| !c.nested && c.path != new_repo);
        let undone = if restore {
            match live.cell.stop().await {
                Ok(stopped) => live.git.borrow().restore(&live.workspace, &stopped),
                Err(e) => Err(format!("the cell could not be stopped ({e})")),
            }
        } else {
            Ok(Vec::new())
        };
        let list: Vec<String> = changes
            .iter()
            .map(|c| format!("{:?} {}", c.kind, c.path.display()))
            .collect();
        let list = list.join(", ");
        let text = match &undone {
            Ok(_) if restore => format!(
                "The host stopped this session's cell and restored what git executes, which the cell had changed: {list}. Tools no longer run in this session."
            ),
            Ok(_) => format!(
                "New git configuration or hooks appeared; check them before running git: {list}"
            ),
            Err(e) => format!(
                "What git executes was changed ({list}) and could not be restored: {e}. Do not run git in this workspace until it is checked."
            ),
        };
        // Re-record only what is now the session's own; a failed restore keeps warning.
        if undone.is_ok() {
            *live.git.borrow_mut() = log10_cell::snapshot(&live.workspace);
        }
        let note = Entry::Said {
            speaker: Speaker::System {
                from: "host".into(),
            },
            parts: vec![Part::Text(text)],
            labels: Labels::default(),
        };
        self.push(&live, note).await
    }

    /// The gate (§3.5): `decide` over the session's rules, labels and mandate; a Grant when it
    /// allows, the approver when it asks, a reason when it refuses. `paths` are the argument
    /// fields that hold cell paths.
    #[allow(clippy::too_many_arguments, reason = "the gate's one extra switch")]
    async fn authorize(
        &self,
        live: &Live,
        paths: &[String],
        name: &str,
        touch: &Touch,
        args: &Value,
        args_json: &Json,
        labels: &Labels,
    ) -> Result<(Grant, Vec<String>), String> {
        self.authorize_with(
            live, paths, name, touch, args, None, true, args_json, labels,
        )
        .await
    }

    /// The gate; `by` is the Operator who made the call themselves (`/name`): a confirmation is
    /// then answered by them, except for a commit, which is still asked.
    #[allow(clippy::too_many_arguments, reason = "the gate's one extra switch")]
    async fn authorize_by(
        &self,
        live: &Live,
        paths: &[String],
        name: &str,
        touch: &Touch,
        args: &Value,
        by: Option<&Operator>,
        args_json: &Json,
        labels: &Labels,
    ) -> Result<(Grant, Vec<String>), String> {
        self.authorize_with(live, paths, name, touch, args, by, true, args_json, labels)
            .await
    }

    /// [`Host::authorize_by`]; with `may_ask` false a touch that would need a confirmation is
    /// refused instead (no card is made).
    #[allow(clippy::too_many_arguments, reason = "the gate's one extra switch")]
    async fn authorize_with(
        &self,
        live: &Live,
        paths: &[String],
        name: &str,
        touch: &Touch,
        args: &Value,
        by: Option<&Operator>,
        may_ask: bool,
        args_json: &Json,
        labels: &Labels,
    ) -> Result<(Grant, Vec<String>), String> {
        let subject = Subject::new(name, touch, args_json, paths, live.cell.root());
        // A child asks its root's approver under its own mandate; the run's answers are the
        // root's (§3.5: approvals never go up the owner chain).
        let root = self.root_live(live).map_err(|e| e.to_string())?;
        let cfg = root.config().map_err(|e| e.to_string())?;
        let mut rules = rules_of(live, &root);
        let call = Call {
            id: CallId(String::new()),
            tool: name.to_owned(),
            args: args_json.clone(),
        };
        for x in live.registry.extensions() {
            if let Some(v) = x.vote(touch, &call) {
                rules.votes.push(Rule {
                    tool: log10_proto::Pattern::Exact(name.to_owned()),
                    target: log10_proto::Pattern::Exact(subject.touch().target.0.clone()),
                    class: subject.touch().class,
                    args: Vec::new(),
                    labels: Labels::default(),
                    roles: Vec::new(),
                    value: v,
                });
            }
        }
        let mandate = self.mandate_of(live).map_err(|e| e.to_string())?;
        let refused =
            |v: Verdict| refusal(name, subject.touch(), mandate.mode, !v.used().is_empty());
        match grant::authorize(&subject, &rules, labels, &mandate) {
            Ok(g) => {
                let used = g.rules().to_vec();
                return Ok((g, used));
            }
            Err(v) if v.decision() == Decision::Deny => return Err(refused(v)),
            // shortcut: nested calls never ask (a command's timeout keeps running while a person
            // decides), upgrade when asks can be withdrawn per request
            Err(_) if !may_ask => {
                return Err(format!(
                    "denied: `{name}` on {} needs a confirmation; call it directly, not from a command",
                    touch.target.0
                ));
            }
            Err(_) => {}
        }
        let detail = format!("{name} {} {args}", touch.target.0);
        let instance = subject.instance().clone();
        let pending = Pending::new(
            root.id.clone(),
            live.id.clone(),
            subject.clone(),
            &rules,
            labels.clone(),
            &mandate,
            detail,
        )
        .map_err(refused)?;
        let used = pending.verdict().used().to_vec();
        self.ask(live, cfg.approver, instance, pending, by, (name, args))
            .await
            .map(|g| (g, used))
    }

    /// What a call's [`Cx`] carries of its gate: the session's rules and its mandate's rules.
    fn gate_of(&self, live: &Live) -> Result<(log10_kernel::decide::Rules, Vec<Rule>), String> {
        let root = self.root_live(live).map_err(|e| e.to_string())?;
        let mandate = self.mandate_of(live).map_err(|e| e.to_string())?;
        Ok((rules_of(live, &root), mandate.rules))
    }

    async fn ask(
        &self,
        live: &Live,
        approver: Approver,
        instance: InstanceKey,
        pending: Pending,
        by: Option<&Operator>,
        call: (&str, &Value),
    ) -> Result<Grant, String> {
        let by = by.filter(|_| pending.subject().touch().class != log10_proto::Class::Commit);
        let approver = if by.is_some() {
            Approver::Human
        } else {
            approver
        };
        if approver == Approver::None {
            let mode = self.mandate_of(live).map_or(Mode::Normal, |m| m.mode);
            return Err(format!(
                "denied: `{}` on {} needs a confirmation in mode {}, and this session's approver \
                 is none, so it is refused. What the mode allows without asking still runs \
                 (the workspace, and hosts a rule allows).",
                call.0,
                pending.subject().touch().target.0,
                crate::env::word(&mode)
            ));
        }
        // The reviewer never sees a floor item, a restricted label's touch or an internal
        // effect, and gives way after too many denials: those go to a person (§3.5).
        let reviewed = approver == Approver::Reviewer
            && pending.verdict().decision() < Decision::AskHuman
            && !pending.verdict().floor()
            && pending.subject().touch().target.domain() == Domain::Outside
            && !self.reviewer_tired(&live.id);
        let touch = pending.subject().touch().clone();
        let n = self.next.get() + 1;
        self.next.set(n);
        let request = self
            .attention
            .borrow_mut()
            .ask(RequestId(format!("r{n}")), pending)
            .map_err(|e| format!("denied: {e:?}"))?;
        if let Some(card) = self
            .attention
            .borrow()
            .view()
            .into_iter()
            .find(|c| c.request == request)
        {
            self.publish(Topic::Attention, Change::Card(card));
        }
        let (tx, rx) = oneshot::channel();
        self.waiters
            .borrow_mut()
            .entry((request.clone(), instance.clone()))
            .or_default()
            .push(tx);
        if let Some(op) = by {
            let a = op.answer(
                request.clone(),
                instance.clone(),
                Choice::Allow,
                Scope::Once,
            );
            self.resolve(a).await.map_err(|e| format!("denied: {e}"))?;
        }
        if by.is_none()
            && approver == Approver::Developer
            && let Some(f) = &self.approve_fn
        {
            let views = self.attention.borrow().view();
            let card = views.iter().find(|c| c.request == request);
            let inst = card.and_then(|c| c.instances.iter().find(|i| i.key == instance));
            let a = card.zip(inst).and_then(|(c, i)| f(c, i));
            if let Some(a) = a {
                self.resolve(a).await.map_err(|e| format!("denied: {e}"))?;
            }
        }
        if reviewed {
            let (model, verdict) = self.review(live, call.0, &touch, call.1).await;
            let choice = match &verdict {
                review::Review::Allow => Some(Choice::Allow),
                review::Review::Deny(_) => Some(Choice::Deny),
                review::Review::Escalate => None,
            };
            if let Some(choice) = choice {
                let a = self
                    .seal
                    .reviewer(model)
                    .answer(request.clone(), instance.clone(), choice);
                // A person may have answered while the reviewer thought: theirs stands.
                let spent = self.resolve(a).await.is_ok();
                // The reason goes back to the agent, so it can look for another way.
                if let (true, review::Review::Deny(why)) = (spent, verdict) {
                    return Err(format!("denied by the reviewer: {why}"));
                }
            }
        }
        tokio::select! {
            r = rx => r.ok().flatten().ok_or_else(|| "denied by the approver".to_owned()),
            () = live.cancelled() => {
                // The card goes with the cancelled session; nobody can grant it later.
                let before = self.attention.borrow().view();
                let gone = self.attention.borrow_mut().withdraw(&live.id);
                let after = self.attention.borrow().view();
                for r in gone {
                    self.waiters.borrow_mut().retain(|(q, _), _| *q != r);
                    self.publish(Topic::Attention, Change::Resolved(r));
                }
                for c in after {
                    if before.iter().any(|b| b.request == c.request && b != &c) {
                        self.publish(Topic::Attention, Change::Card(c));
                    }
                }
                Err("cancelled while waiting for approval".into())
            }
        }
    }

    /// An Operator answers one instance of a card. Only the authenticated front holds an
    /// `Operator`, so nothing a tool or a file says can answer.
    pub async fn answer(
        &self,
        op: &Operator,
        request: RequestId,
        instance: InstanceKey,
        choice: Choice,
        scope: Scope,
    ) -> Result<(), Error> {
        if self.dismiss(&request) {
            return Ok(());
        }
        self.resolve(op.answer(request, instance, choice, scope))
            .await
    }

    async fn resolve(&self, a: Answer) -> Result<(), Error> {
        let r = self
            .attention
            .borrow_mut()
            .answer(a)
            .map_err(|e| Error::Refused(format!("answer: {e:?}")))?;
        let key = match &r.record {
            Admin::Answer {
                request, instance, ..
            } => (request.clone(), instance.clone()),
            _ => return Err(Error::Corrupt("answer record".into())),
        };
        // A card with instances left is updated; one with none is gone.
        let left = self
            .attention
            .borrow()
            .view()
            .into_iter()
            .find(|c| c.request == key.0);
        self.publish(
            Topic::Attention,
            left.map_or_else(|| Change::Resolved(key.0.clone()), Change::Card),
        );
        let senders = self.waiters.borrow_mut().remove(&key).unwrap_or_default();
        // The answer is in the log before any grant is spent; if it cannot be logged, the
        // waiters are refused (dropping the senders).
        let root = self.get(&r.root)?;
        self.push(&root, Entry::Admin(Box::new(r.record))).await?;
        let mut grants = r.grants.into_iter();
        for tx in senders {
            tx.send(grants.next()).ok();
        }
        if let Some((scope, rule)) = r.rule {
            if scope == Scope::Always {
                settings::add_home_rule(&self.home, rule.rule().clone()).map_err(Error::Config)?;
            }
            root.answers.borrow_mut().push(rule);
        }
        Ok(())
    }
}
