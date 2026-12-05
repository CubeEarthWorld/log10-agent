//! `agents` (design §3.9): `spawn`, `send` and `ask`, for every role.
//!
//! A plan is a set of `Admin::Spawn` entries in the parent's log; each task is a child session
//! (`Host::start_child`) run by `Host::run`, which ends with `Admin::End` in its own log. The only
//! state kept in memory is the kernel scheduler's fold of those entries per parent
//! (`sched::State`), rebuilt from the logs when a parent resumes, so a finished task is never run
//! again. Messages are Agent-speaker Saids without authority; a running receiver takes them at
//! its next round start. Confirmations are not messages: the Host sends a child's to its root's
//! approver. Readers share the parent's workspace read-only; writers get a git worktree each and
//! at most [`WRITERS_DEFAULT`] run at once (one in a place that is not a git repository).
//!
//! Everything here runs in the Host's `LocalSet` (children are `spawn_local` tasks).

use futures_util::future::LocalBoxFuture;
use log10_host::cell::Cell;
use log10_host::error::Error;
use log10_host::model::Model;
use log10_host::store::Store;
use log10_host::tool::{Cx, Extension, Home, Output, SessionCx, Tool};
use log10_host::{Host, Input};
use log10_kernel::grant::Grant;
use log10_kernel::sched::{self, Action, Event, State, Task};
use log10_proto::{
    Admin, Callers, Entry, Json, Labels, Mandate, Mode, Outcome, Part, RoleName, Seq, SessionId,
    Status, Tier, ToolSpec, Touch, TurnEnd,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use tokio::sync::{Notify, oneshot};

/// A report's summary, in bytes.
pub const SUMMARY_MAX: usize = 1024;
/// Earlier reports a task starts with (`after`), in all; beyond it, references only.
pub const HANDOFF_MAX: usize = 8 * 1024;
/// Writers running at once when the mandate allows more.
pub const WRITERS_DEFAULT: u32 = 8;
const NAME_MAX: usize = 64;

/// A cell rooted at a directory: the parent's workspace for a reader, a worktree for a writer.
pub type Cells = Rc<dyn Fn(&Path) -> Rc<dyn Cell>>;

pub(crate) mod report;
pub use report::{Facts, Report};

/// Saved command-line agents (`home/agents.toml`): written by a person, or by a model through
/// a task's `save_as`.
pub const SAVED: &str = "agents.toml";
/// The target list in a session's first message, in bytes.
const TARGETS_MAX: usize = 2048;
/// A saved agent's one-line description, in bytes.
const ABOUT_MAX: usize = 120;

/// What wakes an owner that is not running (the lead hooks these; see [`Agents::on_wake`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Wake {
    /// `parent`'s plan reached a point its owner must see; `report` is the last task's (the
    /// one that gathers the others) when the plan ended.
    Plan {
        parent: SessionId,
        why: sched::Wake,
        /// Boxed: an A2A task is large and wakes are many.
        report: Option<Box<Report>>,
    },
    /// A message or question for `to` from one of its agents.
    Message {
        to: SessionId,
        from: String,
        text: String,
        labels: Labels,
    },
}

/// Agents outside this Host (the `a2a` extension's peers). A call to one is a `net:` touch of
/// its host, decided by the gate before it is made.
pub trait Remote {
    /// The peer's host name, or `None` when there is no such peer.
    fn host(&self, peer: &str) -> Option<String>;
    /// Sends `text` in `context` (none: a new conversation) and waits for the reply.
    fn ask(
        &self,
        peer: &str,
        text: String,
        context: Option<String>,
    ) -> LocalBoxFuture<'_, Result<a2a::SendMessageResponse, String>>;
    /// The peers' names and one-line descriptions (for the target list).
    fn list(&self) -> Vec<(String, String)>;
}

/// Who does a task: a model in a child session, an A2A peer, or a command-line agent (its argv
/// with the model and effort filled in; `{prompt}` is filled when it runs).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Doer {
    Model,
    Peer(String),
    Command(Vec<String>),
}

/// A command-line agent saved in [`SAVED`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    about: String,
    command: Vec<String>,
    /// The values `{model}` and `{effort}` may take; the first is the default.
    #[serde(default)]
    model: Vec<String>,
    #[serde(default)]
    effort: Vec<String>,
    /// `model` when a model saved it.
    #[serde(default)]
    by: Option<String>,
    /// The labels of the context that saved it: an `external` one is neither listed nor run
    /// until a person removes them.
    #[serde(default)]
    labels: Vec<String>,
}

/// `save_as` of a task with a `command`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveAs {
    name: String,
    about: String,
    #[serde(default)]
    model: Vec<String>,
    #[serde(default)]
    effort: Vec<String>,
}

/// Returns true when it took the wake; otherwise the message is queued for the receiver.
pub type OnWake = Rc<dyn Fn(Wake) -> bool>;

/// A plan as the brief counts it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// Pending, running, done, failed, cancelled.
    pub counts: [u32; 5],
    pub phase: u32,
    pub budget_left: u64,
    pub names: Vec<String>,
}

/// `s` cut to at most `n` bytes, on a character boundary.
pub fn cut(s: &str, n: usize) -> &str {
    let mut end = n.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or_default()
}

/// The session id of attempt `attempt` of task `name` of `parent` (deterministic, so a resumed
/// plan finds its children).
pub fn child_id(parent: &SessionId, name: &str, attempt: u32) -> SessionId {
    let h = blake3::hash(format!("{}\0{name}\0{attempt}", parent.0).as_bytes());
    let hex: String = h.to_hex().chars().take(20).collect();
    SessionId(format!("c{hex}"))
}

fn terminal(s: Status) -> bool {
    matches!(s, Status::Completed | Status::Failed | Status::Canceled)
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= NAME_MAX
        && n != "parent"
        && !n.starts_with('-')
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Spec {
    prompt: String,
    after: Vec<String>,
    write: bool,
    tier: Tier,
    role: RoleName,
    mandate: Mandate,
    model: Option<String>,
    effort: Option<String>,
    provider: Option<String>,
    doer: Doer,
}

struct Run {
    state: State,
    tasks: BTreeMap<String, Spec>,
    /// Task names in the order they were planned.
    order: Vec<String>,
    changed: Rc<Notify>,
}

struct Inner<S: Store + 'static, M: Model + 'static> {
    host: RefCell<Weak<Host<S, M>>>,
    cells: Cells,
    default_role: RoleName,
    runs: RefCell<HashMap<SessionId, Run>>,
    /// Children waiting in `ask`, by session: the answer and its labels.
    asks: RefCell<HashMap<SessionId, oneshot::Sender<(String, Labels)>>>,
    on_wake: RefCell<Option<OnWake>>,
    remote: RefCell<Option<Rc<dyn Remote>>>,
    home: RefCell<Option<Rc<dyn Home>>>,
    /// The A2A context of each peer task, so `send` continues its conversation. shortcut: in
    /// memory, so a Host restart starts a new conversation; log it when that matters.
    contexts: RefCell<HashMap<SessionId, String>>,
}

/// The extension. Register it with the Host, then [`Agents::bind`] the Host to it.
pub struct Agents<S: Store + 'static, M: Model + 'static>(Rc<Inner<S, M>>);

impl<S: Store + 'static, M: Model + 'static> Clone for Agents<S, M> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

#[derive(Deserialize)]
struct TaskArgs {
    name: String,
    prompt: String,
    #[serde(default)]
    after: Vec<String>,
    #[serde(default)]
    write: bool,
    #[serde(default)]
    tier: Option<Tier>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    command: Option<Vec<String>>,
    #[serde(default)]
    save_as: Option<SaveAs>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    budget: Option<BudgetArgs>,
    #[serde(default)]
    provider: Option<String>,
}

/// A task's own budget: it can only narrow what the parent has left.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BudgetArgs {
    #[serde(default)]
    tokens: Option<u64>,
}

#[derive(Deserialize)]
struct SpawnArgs {
    #[serde(default)]
    tasks: Vec<TaskArgs>,
    #[serde(default)]
    wait: Option<bool>,
}

impl<S: Store + 'static, M: Model + 'static> Agents<S, M> {
    /// `default_role` runs a task that names none.
    pub fn new(cells: Cells, default_role: RoleName) -> Self {
        Self(Rc::new(Inner {
            host: RefCell::new(Weak::new()),
            cells,
            default_role,
            runs: RefCell::default(),
            asks: RefCell::default(),
            on_wake: RefCell::default(),
            remote: RefCell::default(),
            home: RefCell::default(),
            contexts: RefCell::default(),
        }))
    }

    /// The agents a task can name, as a session's first message lists them (empty: none).
    pub fn targets(&self, home: &dyn Home) -> String {
        self.0.targets(home)
    }

    /// Where saved command-line agents are read and a task's `save_as` is written.
    pub fn with_home(&self, h: Rc<dyn Home>) {
        *self.0.home.borrow_mut() = Some(h);
    }

    pub fn bind(&self, host: &Rc<Host<S, M>>) {
        *self.0.host.borrow_mut() = Rc::downgrade(host);
    }

    pub fn on_wake(&self, f: OnWake) {
        *self.0.on_wake.borrow_mut() = Some(f);
    }

    /// Other agents (A2A peers) that `spawn` (a task's `agent`) and `send` (`to`) may name.
    pub fn with_remote(&self, r: Rc<dyn Remote>) {
        *self.0.remote.borrow_mut() = Some(r);
    }

    /// Rebuilds `parent`'s plan from the logs and carries on with it: finished tasks stay
    /// finished, the others start or are reattached.
    pub async fn resume(&self, parent: &SessionId) -> Result<(), Error> {
        Inner::restore(&self.0, parent).await
    }

    /// `parent`'s plan while some task of it is not finished.
    pub fn progress(&self, parent: &SessionId) -> Option<Progress> {
        let runs = self.0.runs.borrow();
        let run = runs.get(parent)?;
        let tasks = run.state.tasks();
        if tasks.is_empty() || tasks.iter().all(|t| terminal(t.status)) {
            return None;
        }
        let mut counts = [0u32; 5];
        for t in tasks {
            let i = match t.status {
                Status::Submitted => 0,
                Status::Working => 1,
                Status::Completed => 2,
                Status::Failed => 3,
                Status::Canceled => 4,
            };
            if let Some(c) = counts.get_mut(i) {
                *c += 1;
            }
        }
        let phase = tasks
            .iter()
            .filter(|t| !terminal(t.status))
            .map(|t| t.phase)
            .min()
            .unwrap_or(0);
        let (spent, reserved) = (run.state.spent(), run.state.reserved());
        let budget = run
            .tasks
            .values()
            .next()
            .map_or(u64::MAX, |s| s.mandate.budget.tokens);
        Some(Progress {
            counts,
            phase,
            budget_left: budget.saturating_sub(spent.saturating_add(reserved)),
            names: run.order.clone(),
        })
    }
}

impl<S: Store + 'static, M: Model + 'static> Inner<S, M> {
    fn host(&self) -> Result<Rc<Host<S, M>>, Error> {
        self.host
            .borrow()
            .upgrade()
            .ok_or_else(|| Error::Refused("the agents extension is not bound to a host".into()))
    }

    /// The current attempt's session and whether an earlier one failed.
    async fn current(host: &Host<S, M>, parent: &SessionId, name: &str) -> (SessionId, u32) {
        let second = child_id(parent, name, 2);
        match host.store().header(&second).await {
            Ok(Some(_)) => (second, 2),
            _ => (child_id(parent, name, 1), 1),
        }
    }

    async fn state_of(host: &Host<S, M>, id: &SessionId) -> Option<Status> {
        host.store()
            .header(id)
            .await
            .ok()
            .flatten()
            .map(|h| h.state)
    }

    /// Rebuilds the plan of `parent` from its Spawn entries and its children's headers, once.
    async fn restore(me: &Rc<Self>, parent: &SessionId) -> Result<(), Error> {
        if me.runs.borrow().contains_key(parent) {
            return Ok(());
        }
        let host = me.host()?;
        let mine = host.mandate(parent)?;
        let mut budget = mine.budget;
        let ws = workspace(&host, parent)?;
        budget.writers = if ws.join(".git").exists() {
            budget.writers.min(WRITERS_DEFAULT)
        } else {
            1
        };
        let mut tasks = BTreeMap::new();
        let mut order = Vec::new();
        for e in host.entries(parent)? {
            if let Entry::Admin(a) = e
                && let Admin::Spawn {
                    name,
                    after,
                    prompt,
                    write,
                    tier,
                    role,
                    mandate,
                    model,
                    effort,
                    provider,
                    agent,
                    command,
                    ..
                } = *a
                && valid_name(&name)
                && !tasks.contains_key(&name)
            {
                order.push(name.clone());
                let doer = match (agent, command) {
                    (_, Some(argv)) => Doer::Command(argv),
                    (Some(p), None) => Doer::Peer(p),
                    (None, None) => Doer::Model,
                };
                let spec = Spec {
                    prompt,
                    after,
                    write,
                    tier,
                    role,
                    mandate: *mandate,
                    model,
                    effort,
                    provider,
                    doer,
                };
                tasks.insert(name, spec);
            }
        }
        let mut state = State::resuming(budget);
        let planned: Vec<Task> = order
            .iter()
            .filter_map(|n| tasks.get(n).map(|s| task(n, s, &mine)))
            .collect();
        if !planned.is_empty() {
            state = sched::step(state, Event::PlanAdded(planned)).0;
        }
        // Facts from the children's logs; a first attempt that failed is not final until its
        // retry ends.
        for n in &order {
            let (id, attempt) = Self::current(&host, parent, n).await;
            let Some(st) = Self::state_of(&host, &id).await.filter(|s| terminal(*s)) else {
                continue;
            };
            if st == Status::Failed && attempt == 1 {
                continue;
            }
            let tokens = spent(&host, parent, n).await;
            let ev = Event::Finished {
                name: n.clone(),
                ok: st == Status::Completed,
                tokens,
            };
            state = sched::step(state, ev).0;
        }
        let (state, actions) = sched::step(state, Event::Replayed);
        me.runs.borrow_mut().insert(
            parent.clone(),
            Run {
                state,
                tasks,
                order,
                changed: Rc::new(Notify::new()),
            },
        );
        // Wakes from the replay were sent before the stop; only the starts are carried out.
        let starts = actions
            .into_iter()
            .filter(|a| matches!(a, Action::Start(_)))
            .collect();
        me.act(parent, starts);
        Ok(())
    }

    fn step(&self, parent: &SessionId, ev: Event) -> Vec<Action> {
        let mut runs = self.runs.borrow_mut();
        let Some(run) = runs.get_mut(parent) else {
            return Vec::new();
        };
        let actions = sched::step_mut(&mut run.state, ev);
        run.changed.notify_waiters();
        actions
    }

    fn act(self: &Rc<Self>, parent: &SessionId, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Start(name) => {
                    let (me, parent) = (Rc::clone(self), parent.clone());
                    tokio::task::spawn_local(async move { me.task(parent, name).await });
                }
                Action::WakeLeader(why) => {
                    let (me, parent) = (Rc::clone(self), parent.clone());
                    tokio::task::spawn_local(async move { me.wake_plan(parent, why).await });
                }
                Action::Refuse(_) => {}
            }
        }
    }

    /// What `parent`'s plan has left of `mine` (tokens): spent and reserved are taken.
    fn left(&self, parent: &SessionId, mine: &Mandate) -> u64 {
        let runs = self.runs.borrow();
        let Some(run) = runs.get(parent) else {
            return mine.budget.tokens;
        };
        let (s, r) = (run.state.spent(), run.state.reserved());
        mine.budget.tokens.saturating_sub(s.saturating_add(r))
    }

    /// An outside agent (a peer or a command) does `parent`'s task `name`.
    fn is_outside(&self, parent: &SessionId, name: &str) -> bool {
        self.spec(parent, name)
            .is_some_and(|s| s.doer != Doer::Model)
    }

    fn spec(&self, parent: &SessionId, name: &str) -> Option<Spec> {
        self.runs.borrow().get(parent)?.tasks.get(name).cloned()
    }

    /// Runs one task to its end, with one retry in a fresh context that carries only the
    /// failure's summary, then tells the scheduler.
    async fn task(self: Rc<Self>, parent: SessionId, name: String) {
        let ok = match self.attempts(&parent, &name).await {
            Ok(r) => r.status() == Status::Completed,
            Err(e) => {
                self.record_failure(&parent, &name, &e).await;
                false
            }
        };
        let tokens = match self.host() {
            Ok(h) => spent(&h, &parent, &name).await,
            Err(_) => 0,
        };
        let ev = Event::Finished { name, ok, tokens };
        let actions = self.step(&parent, ev);
        self.act(&parent, actions);
    }

    /// A task that failed before its run could end (no git for a worktree, a refused start) is
    /// logged as Failed with the reason, so its report says why instead of an empty pending one.
    async fn record_failure(&self, parent: &SessionId, name: &str, e: &Error) {
        let Ok(host) = self.host() else { return };
        let (id, _) = Self::current(&host, parent, name).await;
        let end = Admin::End {
            status: Status::Failed,
            verified: false,
            summary: cut(&format!("did not run: {e}"), SUMMARY_MAX).to_owned(),
        };
        if host.note_task(&id, end.clone()).await.is_ok() {
            return;
        }
        // Never started: its log gets the Fork a start would have written, then the end.
        let store = host.store();
        if store.read(&id, Seq(0)).await.unwrap_or_default().is_empty() {
            let fork = Admin::Fork {
                parent: parent.clone(),
                at: Seq(0),
            };
            drop(store.append(&id, &Entry::Admin(Box::new(fork))).await);
        }
        drop(store.append(&id, &Entry::Admin(Box::new(end))).await);
    }

    async fn attempts(&self, parent: &SessionId, name: &str) -> Result<Report, Error> {
        let host = self.host()?;
        let spec = self
            .spec(parent, name)
            .ok_or_else(|| Error::NotFound(format!("task {name}")))?;
        let first = child_id(parent, name, 1);
        let earlier = Self::state_of(&host, &first).await;
        if spec.doer != Doer::Model {
            // An outside agent is asked once: a retry would only ask it again.
            let prompt = self.handoff(&host, parent, &spec).await;
            return self
                .outside(&host, parent, name, &spec, &first, prompt)
                .await;
        }
        if earlier != Some(Status::Failed) {
            let prompt = self.handoff(&host, parent, &spec).await;
            let r = self
                .attempt(&host, parent, name, &spec, &first, prompt)
                .await?;
            if r.status() != Status::Failed
                || r.summary().starts_with(log10_host::host::BUDGET_SPENT)
            {
                return Ok(r);
            }
        }
        let failed = last_report(&host, &first, name, false).await;
        let second = child_id(parent, name, 2);
        let spawn = spawn_entry(&second, &format!("{name}#2"), &spec);
        host.note_task(parent, spawn).await?;
        let prompt = format!(
            "{}\n\nAn earlier attempt at this task failed. Its summary:\n{}",
            spec.prompt,
            cut(&failed.summary(), SUMMARY_MAX)
        );
        self.attempt(&host, parent, name, &spec, &second, prompt)
            .await
    }

    /// The prompt plus the reports of the `after` tasks, at most [`HANDOFF_MAX`] bytes of them;
    /// past that only their sessions, for a gathering task to read.
    async fn handoff(&self, host: &Host<S, M>, parent: &SessionId, spec: &Spec) -> String {
        if spec.after.is_empty() {
            return spec.prompt.clone();
        }
        let mut reports = Vec::new();
        for a in &spec.after {
            let (id, _) = Self::current(host, parent, a).await;
            reports.push(last_report(host, &id, a, self.is_outside(parent, a)).await);
        }
        let text: Vec<String> = reports.iter().map(Report::json).collect();
        let all = text.join("\n");
        if all.len() <= HANDOFF_MAX {
            return format!(
                "{}\n\nReports of the tasks before this one:\n{all}",
                spec.prompt
            );
        }
        let refs: Vec<&str> = reports.iter().map(Report::session).collect();
        format!(
            "{}\n\nThe reports of the tasks before this one are too long to include. Read them with recall (range by session): {}",
            spec.prompt,
            refs.join(", ")
        )
    }

    async fn attempt(
        &self,
        host: &Host<S, M>,
        parent: &SessionId,
        name: &str,
        spec: &Spec,
        id: &SessionId,
        prompt: String,
    ) -> Result<Report, Error> {
        let fresh = host.store().header(id).await?.is_none();
        let (dir, artifacts) = place(host, parent, name, spec).await?;
        let cell = (self.cells)(&dir);
        host.start_child(
            parent,
            id.clone(),
            spec.role.clone(),
            dir,
            Rc::clone(&cell),
            "host",
        )
        .await?;
        let input = fresh.then(|| Input::Agent {
            from: "parent".into(),
            parts: vec![Part::Text(prompt)],
            labels: host.view(parent).map(|v| v.labels).unwrap_or_default(),
        });
        let end = run_drained(host, id, input).await;
        let mut r = report(host, id, name, &end)?;
        check(host, id, cell.as_ref(), &mut r).await;
        r.set_artifacts(artifacts);
        let e = Admin::End {
            status: r.status(),
            verified: r.verified(),
            summary: r.summary(),
        };
        host.note_task(id, e).await?;
        Ok(r)
    }

    /// A task an outside agent does (§3.9): an A2A peer, or a command-line agent run in the
    /// task's cell as `bash` would run it. Its session logs what it was asked and what came back.
    async fn outside(
        &self,
        host: &Host<S, M>,
        parent: &SessionId,
        name: &str,
        spec: &Spec,
        id: &SessionId,
        prompt: String,
    ) -> Result<Report, Error> {
        let (dir, artifacts) = place(host, parent, name, spec).await?;
        let cell = (self.cells)(&dir);
        host.start_child(parent, id.clone(), spec.role.clone(), dir, cell, "host")
            .await?;
        let labels = host.view(parent).map(|v| v.labels).unwrap_or_default();
        let mut r = self
            .exchange(host, id, name, &spec.doer, prompt, labels)
            .await?;
        r.set_artifacts(artifacts);
        Ok(r)
    }

    /// Asks the outside agent of task session `id` (a peer in the conversation it is in), logs
    /// both sides and the end. The answer is `external`: it is data, with no authority.
    async fn exchange(
        &self,
        host: &Host<S, M>,
        id: &SessionId,
        name: &str,
        doer: &Doer,
        prompt: String,
        labels: Labels,
    ) -> Result<Report, Error> {
        let asked = Input::Agent {
            from: "parent".into(),
            parts: vec![Part::Text(prompt.clone())],
            labels,
        };
        host.note_said(id, asked).await?;
        let (status, text) = match doer {
            Doer::Peer(p) => {
                let r = self
                    .remote()
                    .ok_or_else(|| Error::NotFound(format!("no A2A peer `{p}`")))?;
                let context = self.contexts.borrow().get(id).cloned();
                let mut cancel = host.cancelled(id)?;
                let (status, text) = tokio::select! {
                    out = within(OUTSIDE_TIMEOUT, r.ask(p, prompt, context)) => match out {
                        Ok(resp) => {
                            let (t, c, s) = report::reply(resp);
                            if let Some(c) = c {
                                self.contexts.borrow_mut().insert(id.clone(), c);
                            }
                            (s, t)
                        }
                        Err(e) => (Status::Failed, e),
                    },
                    _ = cancel.wait_for(|c| *c) => (Status::Canceled, "cancelled".to_owned()),
                };
                (status, text)
            }
            Doer::Command(argv) => {
                let (argv, stdin) = with_prompt(argv, &prompt);
                let args = json!({"argv": argv, "stdin": stdin, "timeout_s": COMMAND_TIMEOUT_S});
                let (o, text) = host.act(id, "bash", args).await?;
                match o {
                    Outcome::Ok => (Status::Completed, text),
                    Outcome::Cancelled => (Status::Canceled, text),
                    _ => (Status::Failed, format!("{text}{}", limits(&text))),
                }
            }
            Doer::Model => {
                return Err(Error::Refused(
                    "a model's task is not an outside agent's".into(),
                ));
            }
        };
        // What came back enters the task's log as an outsider's words: `external`, no authority.
        let from = match doer {
            Doer::Peer(p) => p.clone(),
            _ => "command".into(),
        };
        let reply = Input::Agent {
            from,
            parts: vec![Part::Text(text.clone())],
            labels: Labels::of(&[log10_proto::EXTERNAL]),
        };
        host.note_said(id, reply).await?;
        let summary = cut(&text, SUMMARY_MAX).to_owned();
        let end = Admin::End {
            status,
            verified: false,
            summary: summary.clone(),
        };
        host.note_task(id, end).await?;
        let context = self
            .contexts
            .borrow()
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.0.clone());
        let labels = log10_kernel::labels::labels(&host.entries(id)?)
            .join(&Labels::of(&[log10_proto::EXTERNAL]));
        let facts = Facts {
            name,
            session: &id.0,
            context: &context,
            status,
            verified: false,
            summary: &summary,
            artifacts: Vec::new(),
            cost_unknown: true,
        };
        Ok(Report::new(facts, labels))
    }

    /// Stops `parent`'s plan: nothing more starts, running tasks are cancelled (a model's turn,
    /// an outside agent's wait, a command's process tree), and tasks that never started end
    /// cancelled, so the fleet shows every task of the plan as stopped.
    async fn cancel_plan(&self, host: &Host<S, M>, parent: &SessionId) {
        // Read before the stop: stopping marks the unstarted ones in the scheduler's fold only.
        let tasks: Vec<(String, Status, Option<Spec>)> = {
            let runs = self.runs.borrow();
            let Some(run) = runs.get(parent) else { return };
            run.state
                .tasks()
                .iter()
                .map(|t| {
                    (
                        t.task.name.clone(),
                        t.status,
                        run.tasks.get(&t.task.name).cloned(),
                    )
                })
                .collect()
        };
        drop(self.step(parent, Event::Stopped));
        for (name, st, spec) in tasks {
            let (id, _) = Self::current(host, parent, &name).await;
            match st {
                Status::Working => {
                    host.cancel(&id).ok();
                }
                Status::Submitted => {
                    let Some(spec) = spec else { continue };
                    let ws = workspace(host, parent).unwrap_or_default();
                    let none: Rc<dyn Cell> = Rc::new(log10_host::cell::NoCell);
                    if host
                        .start_child(parent, id.clone(), spec.role, ws, none, "none")
                        .await
                        .is_ok()
                    {
                        let end = Admin::End {
                            status: Status::Canceled,
                            verified: false,
                            summary: "the plan was stopped before this task started".into(),
                        };
                        drop(host.note_task(&id, end).await);
                    }
                }
                _ => {}
            }
        }
    }

    async fn wake_plan(self: Rc<Self>, parent: SessionId, why: sched::Wake) {
        let Ok(host) = self.host() else { return };
        let last = self
            .runs
            .borrow()
            .get(&parent)
            .and_then(|r| r.order.last().cloned());
        let report = match (why, last) {
            (sched::Wake::Finished, Some(n)) => {
                let (id, _) = Self::current(&host, &parent, &n).await;
                Some(last_report(&host, &id, &n, self.is_outside(&parent, &n)).await)
            }
            _ => None,
        };
        let wake = Wake::Plan {
            parent: parent.clone(),
            why,
            report: report.clone().map(Box::new),
        };
        if self.hook(wake) || host.is_running(&parent) {
            return;
        }
        // A parent that is not waiting reads it at its next turn.
        let (text, labels) = match report {
            Some(r) => {
                let labels = r.labels.clone();
                (format!("plan ended; last report: {}", r.json()), labels)
            }
            None => {
                let what = match why {
                    sched::Wake::Finished => "the plan ended",
                    sched::Wake::Failed => "a task failed",
                    sched::Wake::BudgetThreshold => "the plan's budget is running low",
                    sched::Wake::Deadline => "the plan's deadline passed",
                    sched::Wake::NoCapacity => "tasks are waiting but none may start (capacity 0)",
                };
                (format!("plan: {what}"), Labels::default())
            }
        };
        let msg = Input::System {
            from: "agents".into(),
            parts: vec![Part::Text(text)],
            labels,
        };
        drop(host.deliver(&parent, msg));
    }

    fn hook(&self, w: Wake) -> bool {
        let f = self.on_wake.borrow().clone();
        f.is_some_and(|f| f(w))
    }

    /// Wakes whoever waits on `parent`'s plan (a `spawn` that waits returns on a message).
    fn poke(&self, parent: &SessionId) {
        if let Some(r) = self.runs.borrow().get(parent) {
            r.changed.notify_waiters();
        }
    }

    fn task_name(&self, parent: &SessionId, child: &SessionId) -> Option<String> {
        let runs = self.runs.borrow();
        let run = runs.get(parent)?;
        run.order
            .iter()
            .find(|n| child_id(parent, n, 1) == *child || child_id(parent, n, 2) == *child)
            .cloned()
    }

    async fn spawn(me: &Rc<Self>, session: &SessionId, args: Value, cx: &Cx<'_>) -> Output {
        match Self::spawn_inner(me, session, args, cx).await {
            Ok(o) => o,
            Err(e) => Output::error(format!("error: {e}")),
        }
    }

    async fn spawn_inner(
        me: &Rc<Self>,
        parent: &SessionId,
        args: Value,
        cx: &Cx<'_>,
    ) -> Result<Output, Error> {
        let host = me.host()?;
        let a: SpawnArgs = serde_json::from_value(args)?;
        let parent_view = host.view(parent)?;
        let role = parent_view.config.map(|c| c.role);
        let lead = role.as_ref().is_some_and(|r| r.0 == "lead");
        let wait = a.wait.unwrap_or(!lead);
        Self::restore(me, parent).await?;
        let mine = host.mandate(parent)?;
        let known: Vec<String> = me
            .runs
            .borrow()
            .get(parent)
            .map(|r| r.order.clone())
            .unwrap_or_default();
        let mut new = Vec::new();
        let labels = parent_view.labels;
        let providers = host.providers();
        for t in a.tasks {
            if !valid_name(&t.name) {
                return Err(Error::Refused(format!(
                    "task name `{}`: 1-{NAME_MAX} letters, digits, - or _",
                    t.name
                )));
            }
            if new.iter().any(|(n, _)| *n == t.name) {
                return Err(Error::Refused(format!(
                    "two tasks are named `{}`; give each its own name",
                    t.name
                )));
            }
            // Asked again after a resume: the logged plan already holds it. The same name with
            // another prompt is a new task that would only get the old one's report back.
            if known.contains(&t.name) {
                if me
                    .spec(parent, &t.name)
                    .is_some_and(|s| s.prompt == t.prompt)
                {
                    continue;
                }
                return Err(Error::Refused(format!(
                    "this plan already has a task `{}`; give the new one another name, or send to it",
                    t.name
                )));
            }
            let doer = me.doer(&t, &labels)?;
            let mut mandate = mine.clone();
            // A reader shares the parent's workspace and changes nothing in it. A command-line
            // agent runs as `bash` would in the parent: same mode, no more.
            if !t.write && !matches!(doer, Doer::Command(_)) {
                mandate.mode = Mode::ReadOnly;
            }
            if let Some(b) = &t.budget {
                narrow(&mut mandate, b, me.left(parent, &mine), &t.name)?;
            }
            if let Some(p) = &t.provider
                && !providers.contains(p)
            {
                return Err(Error::Refused(format!(
                    "task `{}`: no provider `{p}`; the person configured: [{}]",
                    t.name,
                    providers.join(", ")
                )));
            }
            let spec = Spec {
                prompt: t.prompt,
                after: t.after,
                write: t.write,
                tier: t.tier.unwrap_or_default(),
                role: t.role.map_or_else(|| me.default_role.clone(), RoleName),
                mandate,
                // A command's model is the value its `{model}` took (shown in the fleet).
                model: match &doer {
                    Doer::Peer(_) => None,
                    _ => t.model,
                },
                effort: t.effort,
                provider: t.provider,
                doer,
            };
            new.push((t.name, spec));
        }
        let names: Vec<String> = new.iter().map(|(n, _)| n.clone()).collect();
        if !new.is_empty() {
            let planned: Vec<Task> = new.iter().map(|(n, s)| task(n, s, &mine)).collect();
            let check = me
                .runs
                .borrow()
                .get(parent)
                .map(|r| sched::step(r.state.clone(), Event::PlanAdded(planned.clone())).1);
            if let Some(Action::Refuse(r)) = check
                .unwrap_or_default()
                .into_iter()
                .find(|a| matches!(a, Action::Refuse(_)))
            {
                return Err(Error::Refused(format!(
                    "the plan is refused: {}",
                    refusal(&r)
                )));
            }
            for (n, s) in &new {
                host.note_task(parent, spawn_entry(&child_id(parent, n, 1), n, s))
                    .await?;
            }
            if let Some(run) = me.runs.borrow_mut().get_mut(parent) {
                for (n, s) in new {
                    run.order.push(n.clone());
                    run.tasks.insert(n, s);
                }
            }
            let actions = me.step(parent, Event::PlanAdded(planned));
            me.act(parent, actions);
        }
        if !wait {
            let mut o = Output::ok(format!(
                "Started {} tasks. You will be woken when the plan ends, a task fails, or the budget runs low.",
                names.len()
            ));
            o.end_turn = true;
            return Ok(o);
        }
        let watched = if names.is_empty() { known } else { names };
        me.wait(&host, parent, &watched, cx).await
    }

    /// Who does task `t`: a model, an A2A peer or a saved command (`agent`), or a command given
    /// inline (`command`, saved under `save_as`). `labels` are the planning session's.
    fn doer(&self, t: &TaskArgs, labels: &Labels) -> Result<Doer, Error> {
        let name = &t.name;
        match (&t.agent, &t.command) {
            (Some(_), Some(_)) => Err(Error::Refused(format!(
                "task `{name}`: give `agent` or `command`, not both"
            ))),
            (None, None) => {
                if t.save_as.is_some() {
                    return Err(Error::Refused(format!(
                        "task `{name}`: save_as saves a `command`"
                    )));
                }
                Ok(Doer::Model)
            }
            (None, Some(cmd)) => {
                let argv = fill(cmd, t.model.as_deref(), t.effort.as_deref(), &[], &[], name)?;
                if let Some(s) = &t.save_as {
                    self.save(s, cmd, labels)?;
                }
                Ok(Doer::Command(argv))
            }
            (Some(agent), None) => {
                if t.save_as.is_some() {
                    return Err(Error::Refused(format!(
                        "task `{name}`: save_as saves a `command`"
                    )));
                }
                if self.remote().and_then(|r| r.host(agent)).is_some() {
                    if t.model.is_some() || t.effort.is_some() {
                        return Err(Error::Refused(format!(
                            "task `{name}`: the A2A agent `{agent}` chooses its own model and effort"
                        )));
                    }
                    return Ok(Doer::Peer(agent.clone()));
                }
                let saved = self.saved()?;
                let Some(s) = saved.get(agent).filter(|s| s.labels.is_empty()) else {
                    let mut names: Vec<String> = self
                        .remote()
                        .map(|r| r.list().into_iter().map(|(n, _)| n).collect())
                        .unwrap_or_default();
                    names.extend(
                        saved
                            .iter()
                            .filter(|(_, s)| s.labels.is_empty())
                            .map(|(n, _)| n.clone()),
                    );
                    return Err(Error::NotFound(format!(
                        "task `{name}`: no agent `{agent}`; there are: [{}]",
                        names.join(", ")
                    )));
                };
                let argv = fill(
                    &s.command,
                    t.model.as_deref(),
                    t.effort.as_deref(),
                    &s.model,
                    &s.effort,
                    agent,
                )?;
                Ok(Doer::Command(argv))
            }
        }
    }

    /// The saved command-line agents; none without a home or a file.
    fn saved(&self) -> Result<BTreeMap<String, Saved>, Error> {
        let Some(text) = self.home.borrow().as_ref().and_then(|h| h.read(SAVED)) else {
            return Ok(BTreeMap::new());
        };
        // The parser's message can quote the file; only where it failed is told.
        toml::from_str(&text)
            .map_err(|e| Error::Config(format!("{SAVED}: invalid at {:?}", e.span())))
    }

    /// Saves an inline command as a named agent, marked as a model's with the labels of the
    /// context that wrote it (an `external` one waits for a person, see [`Saved::labels`]).
    fn save(&self, s: &SaveAs, command: &[String], labels: &Labels) -> Result<(), Error> {
        let home = self
            .home
            .borrow()
            .clone()
            .ok_or_else(|| Error::Refused("there is no home to save agents in".into()))?;
        let about = s.about.trim();
        if !valid_name(&s.name)
            || about.is_empty()
            || about.len() > ABOUT_MAX
            || about.contains(['\n', '\r'])
        {
            return Err(Error::Refused(format!(
                "save_as: a name of 1-{NAME_MAX} letters, digits, - or _, and an about of one line up to {ABOUT_MAX} bytes"
            )));
        }
        let taken = self.saved()?.contains_key(&s.name)
            || self.remote().and_then(|r| r.host(&s.name)).is_some();
        if taken {
            return Err(Error::Refused(format!(
                "save_as: an agent `{}` exists; a person can remove it from {SAVED}",
                s.name
            )));
        }
        let list = |v: &[String]| serde_json::to_string(v).unwrap_or_default();
        let labels: Vec<String> = labels.0.iter().map(|l| l.0.clone()).collect();
        // JSON strings and arrays of strings are TOML values; the key is a checked bare name.
        let block = format!(
            "\n[{}]\nabout = {}\ncommand = {}\nmodel = {}\neffort = {}\nby = \"model\"\nlabels = {}\n",
            s.name,
            serde_json::to_string(about).unwrap_or_default(),
            list(command),
            list(&s.model),
            list(&s.effort),
            list(&labels),
        );
        let text = home.read(SAVED).unwrap_or_default() + &block;
        home.write(SAVED, &text).map_err(Error::Config)
    }

    /// The agents a model may name in `agent`, for the session's first message: names, one
    /// line each and the values they take; never a command line, path, key or variable name.
    fn targets(&self, home: &dyn Home) -> String {
        let mut lines = Vec::new();
        if let Some(r) = self.remote() {
            for (n, about) in r.list() {
                lines.push(format!("- {n}: {} (A2A)", cut(about.trim(), ABOUT_MAX)));
            }
        }
        let saved: BTreeMap<String, Saved> = home
            .read(SAVED)
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default();
        for (n, s) in saved.iter().filter(|(_, s)| s.labels.is_empty()) {
            let mut l = format!(
                "- {n}: {}",
                cut(s.about.lines().next().unwrap_or(""), ABOUT_MAX)
            );
            if !s.model.is_empty() {
                l.push_str(&format!(" (model: {})", s.model.join(" | ")));
            }
            if !s.effort.is_empty() {
                l.push_str(&format!(" (effort: {})", s.effort.join(" | ")));
            }
            lines.push(l);
        }
        if lines.is_empty() {
            return String::new();
        }
        let mut out = String::from("<agents>Agents a spawn task can name in `agent`:\n");
        for l in lines {
            if out.len() + l.len() + 10 > TARGETS_MAX {
                break;
            }
            out.push_str(&l);
            out.push('\n');
        }
        out.push_str("</agents>");
        out
    }

    fn remote(&self) -> Option<Rc<dyn Remote>> {
        self.remote.borrow().clone()
    }

    /// Waits for `names` to finish, or returns early when a message for `parent` arrives (it is
    /// shown at the next round; the plan goes on).
    async fn wait(
        &self,
        host: &Host<S, M>,
        parent: &SessionId,
        names: &[String],
        cx: &Cx<'_>,
    ) -> Result<Output, Error> {
        let mut cancel = cx.cancel.clone();
        loop {
            let Some(changed) = self
                .runs
                .borrow()
                .get(parent)
                .map(|r| Rc::clone(&r.changed))
            else {
                break;
            };
            let notified = changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let left: Vec<String> = {
                let runs = self.runs.borrow();
                let st = runs.get(parent).map(|r| r.state.tasks().to_vec());
                st.unwrap_or_default()
                    .into_iter()
                    .filter(|t| names.contains(&t.task.name) && !terminal(t.status))
                    .map(|t| t.task.name)
                    .collect()
            };
            if left.is_empty() {
                break;
            }
            if host.has_mail(parent) {
                let mut o = Output::ok(format!(
                    "A message arrived (shown next). Still running: {}. Answer it, then call spawn with no tasks to wait again.",
                    left.join(", ")
                ));
                o.status = Outcome::Ok;
                return Ok(o);
            }
            tokio::select! {
                () = &mut notified => {}
                r = cancel.wait_for(|c| *c) => {
                    if r.is_ok() {
                        // Cancelling the waiting owner cancels its plan, every kind of task.
                        self.cancel_plan(host, parent).await;
                        return Ok(Output { status: Outcome::Cancelled, ..Output::ok("cancelled the plan") });
                    }
                }
            }
        }
        let mut lines = Vec::new();
        let mut labels = Labels::default();
        let mut bytes = 0;
        for n in names {
            let (id, _) = Self::current(host, parent, n).await;
            let r = last_report(host, &id, n, self.is_outside(parent, n)).await;
            labels = labels.join(&r.labels);
            let line = r.json();
            bytes += line.len();
            if bytes <= HANDOFF_MAX {
                lines.push(line);
            } else {
                lines.push(format!(
                    "{n}: {}, report in session {}",
                    serde_json::to_value(r.status())
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default(),
                    r.session()
                ));
            }
        }
        let mut o = Output::ok(lines.join("\n"));
        o.labels = labels;
        Ok(o)
    }

    /// `to`: a child's name, "parent", a sibling's name, or a session of the same root.
    fn resolve(&self, host: &Host<S, M>, me: &SessionId, to: &str) -> Result<SessionId, Error> {
        let latest = |parent: &SessionId, n: &str| {
            let has = self
                .runs
                .borrow()
                .get(parent)
                .is_some_and(|r| r.tasks.contains_key(n));
            has.then(|| {
                let second = child_id(parent, n, 2);
                if host.is_live(&second) {
                    second
                } else {
                    child_id(parent, n, 1)
                }
            })
        };
        if to == "parent" {
            return host
                .parent(me)?
                .ok_or_else(|| Error::Refused("this session has no parent".into()));
        }
        if let Some(c) = latest(me, to) {
            return Ok(c);
        }
        if let Some(p) = host.parent(me)?
            && let Some(c) = latest(&p, to)
        {
            return Ok(c);
        }
        let id = SessionId(to.to_owned());
        if host.is_live(&id) && host.root(&id)? == host.root(me)? {
            return Ok(id);
        }
        Err(Error::NotFound(format!(
            "no agent `{to}`: name a task of this plan, \"parent\", or a listed agent"
        )))
    }

    fn sender_name(&self, host: &Host<S, M>, me: &SessionId, to: &SessionId) -> String {
        match host.parent(me) {
            Ok(Some(p)) => self.task_name(&p, me).unwrap_or_else(|| me.0.clone()),
            _ if host.parent(to).ok().flatten().as_ref() == Some(me) => "parent".into(),
            _ => me.0.clone(),
        }
    }

    async fn send(&self, me: &SessionId, args: Value) -> Output {
        match self.send_inner(me, args).await {
            Ok(o) => o,
            Err(e) => Output::error(format!("error: {e}")),
        }
    }

    async fn send_inner(&self, me: &SessionId, args: Value) -> Result<Output, Error> {
        let host = self.host()?;
        let to = args.get("to").and_then(Value::as_str).unwrap_or_default();
        let text = args
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        // A peer's name wins over a task of the same name: the gate decided on the peer.
        if let Some(r) = self.remote().filter(|r| r.host(to).is_some()) {
            let key = SessionId(format!("{}\0{to}", me.0));
            let context = self.contexts.borrow().get(&key).cloned();
            let (text, context, status) = match r.ask(to, text, context).await {
                Ok(resp) => report::reply(resp),
                Err(e) => (e, None, Status::Failed),
            };
            if let Some(c) = &context {
                self.contexts.borrow_mut().insert(key, c.clone());
            }
            let facts = Facts {
                name: to,
                session: to,
                context: context.as_deref().unwrap_or_default(),
                status,
                verified: false,
                summary: &text,
                artifacts: Vec::new(),
                cost_unknown: true,
            };
            let r = Report::new(facts, Labels::of(&[log10_proto::EXTERNAL]));
            let mut o = Output::ok(r.json());
            o.labels = r.labels;
            return Ok(o);
        }
        let target = self.resolve(&host, me, to)?;
        let labels = host.view(me)?.labels;
        // A task an outside agent does: a peer continues its conversation (its A2A context); a
        // command keeps none.
        if host.parent(&target)?.as_ref() == Some(me)
            && let Some(name) = self.task_name(me, &target)
            && let Some(spec) = self.spec(me, &name)
            && spec.doer != Doer::Model
        {
            let Doer::Peer(p) = &spec.doer else {
                return Err(Error::Refused(format!(
                    "`{to}` is a command-line agent and keeps no conversation; spawn a new task"
                )));
            };
            // `to` names a task, not the peer: the gate decides on the peer's host here.
            let peer_host = self.remote().and_then(|r| r.host(p)).unwrap_or_default();
            let touch = Touch {
                target: log10_proto::Target(format!("net:{peer_host}")),
                class: log10_proto::Class::Read,
            };
            // Held like the grants a tool's touches get: the peer's client makes the call.
            let _grant = host
                .authorize_touch(me, "send", &touch, &args)
                .await
                .map_err(Error::Refused)?;
            let r = self
                .exchange(&host, &target, &name, &spec.doer, text, labels)
                .await?;
            let mut o = Output::ok(r.json());
            o.labels = r.labels;
            return Ok(o);
        }
        // A question waiting for its owner's answer.
        if host.parent(&target)?.as_ref() == Some(me)
            && let Some(tx) = self.asks.borrow_mut().remove(&target)
        {
            drop(tx.send((text, labels)));
            return Ok(Output::ok(format!("answered {to}")));
        }
        let from = self.sender_name(&host, me, &target);
        if host.is_running(&target) {
            host.deliver(
                &target,
                Input::Agent {
                    from,
                    parts: vec![Part::Text(text)],
                    labels,
                },
            )?;
            self.poke(&target);
            return Ok(Output::ok(format!("delivered to {to} at its next round")));
        }
        let w = Wake::Message {
            to: target.clone(),
            from: from.clone(),
            text: text.clone(),
            labels: labels.clone(),
        };
        if self.hook(w) {
            return Ok(Output::ok(format!("delivered to {to}")));
        }
        // A finished child goes on in its own context and reports again.
        let Some(parent) = host.parent(&target)?.filter(|p| p == me) else {
            host.deliver(
                &target,
                Input::Agent {
                    from,
                    parts: vec![Part::Text(text)],
                    labels,
                },
            )?;
            return Ok(Output::ok(format!("queued for {to}")));
        };
        let name = self
            .task_name(&parent, &target)
            .unwrap_or_else(|| to.into());
        let input = Input::Agent {
            from,
            parts: vec![Part::Text(text)],
            labels,
        };
        let end = run_drained(&host, &target, Some(input)).await;
        let mut r = report(&host, &target, &name, &end)?;
        let cell = (self.cells)(&workspace(&host, &target)?);
        check(&host, &target, cell.as_ref(), &mut r).await;
        let e = Admin::End {
            status: r.status(),
            verified: r.verified(),
            summary: r.summary(),
        };
        host.note_task(&target, e).await?;
        let mut o = Output::ok(r.json());
        o.labels = r.labels;
        Ok(o)
    }

    async fn ask(&self, me: &SessionId, args: Value, cx: &Cx<'_>) -> Output {
        match self.ask_inner(me, args, cx).await {
            Ok(o) => o,
            Err(e) => Output::error(format!("error: {e}")),
        }
    }

    async fn ask_inner(&self, me: &SessionId, args: Value, cx: &Cx<'_>) -> Result<Output, Error> {
        #[derive(Deserialize)]
        struct AskArgs {
            questions: Vec<log10_proto::Question>,
        }
        let host = self.host()?;
        let questions = serde_json::from_value::<AskArgs>(args)?.questions;
        if questions.is_empty() || questions.iter().any(|q| q.question.trim().is_empty()) {
            return Err(Error::Refused("ask needs one or more questions".into()));
        }
        // The budget counts questions, every question of every ask so far.
        let asked: usize = host.with_entries(me, |entries| {
            entries
                .iter()
                .filter_map(|e| match e {
                    Entry::Turn { calls, .. } => Some(calls),
                    _ => None,
                })
                .flatten()
                .filter(|c| c.tool == "ask")
                .filter_map(|c| serde_json::from_str::<AskArgs>(&c.args.0).ok())
                .map(|a| a.questions.len())
                .sum()
        })?;
        if asked > host.mandate(me)?.budget.questions as usize {
            return Err(Error::Refused("this task's questions are used up".into()));
        }
        let listed: Vec<String> = questions
            .iter()
            .enumerate()
            .map(|(i, q)| {
                let mut l = format!("{}. {}", i + 1, q.question.trim());
                if !q.options.is_empty() {
                    let how = if q.multi { "one or more of" } else { "one of" };
                    l.push_str(&format!(" ({how}: {})", q.options.join(" | ")));
                }
                l
            })
            .collect();
        let question = listed.join("\n");
        let lead = host.view(me)?.config.is_some_and(|c| c.role.0 == "lead");
        let parent = host.parent(me)?.filter(|_| !lead);
        let Some(parent) = parent else {
            // The owner of a root (and of the lead's rounds) is the person.
            let mut o = Output::ok(
                "Your question is shown to the person. End your turn now; their answer comes as their next message.",
            );
            o.display = Some(format!("question: {question}"));
            o.end_turn = true;
            return Ok(o);
        };
        let name = self.task_name(&parent, me).unwrap_or_else(|| me.0.clone());
        let text = format!(
            "questions from {name}:\n{question}\nAnswer all of them in one send({{\"to\": \"{name}\", \"text\": ...}}), in order, or ask your own owner."
        );
        let labels = host.view(me)?.labels;
        let (tx, rx) = oneshot::channel();
        self.asks.borrow_mut().insert(me.clone(), tx);
        let msg = Input::Agent {
            from: name.clone(),
            parts: vec![Part::Text(text.clone())],
            labels: labels.clone(),
        };
        if host.is_running(&parent) {
            host.deliver(&parent, msg)?;
            self.poke(&parent);
        } else if !self.hook(Wake::Message {
            to: parent.clone(),
            from: name,
            text,
            labels,
        }) {
            host.deliver(&parent, msg)?;
        }
        let mut cancel = cx.cancel.clone();
        tokio::select! {
            r = rx => match r {
                Ok((answer, labels)) => {
                    let mut o = Output::ok(answer);
                    o.labels = labels;
                    Ok(o)
                }
                Err(_) => Err(Error::Refused("the question was dropped".into())),
            },
            _ = cancel.wait_for(|c| *c) => {
                self.asks.borrow_mut().remove(me);
                Ok(Output { status: Outcome::Cancelled, ..Output::ok("cancelled while waiting for the answer") })
            }
        }
    }
}

/// A task with its own budget reserves it in the plan; without one it reserves nothing.
fn task(name: &str, s: &Spec, parent: &Mandate) -> Task {
    let own = |mine: u64, theirs: u64| if mine < theirs { mine } else { 0 };
    Task {
        name: name.to_owned(),
        tier: s.tier,
        after: s.after.clone(),
        tokens: own(s.mandate.budget.tokens, parent.budget.tokens),
        write: s.write,
    }
}

/// Narrows `m` to the task's own budget; more than the parent has `left` (tokens) is
/// refused, since a child never gets more than its parent.
fn narrow(m: &mut Mandate, b: &BudgetArgs, left: u64, name: &str) -> Result<(), Error> {
    if let Some(t) = b.tokens {
        if t > left {
            return Err(Error::Refused(format!(
                "task `{name}`: a budget of {t} tokens is more than the {} this plan has left",
                left
            )));
        }
        m.budget.tokens = t;
    }
    Ok(())
}

fn spawn_entry(session: &SessionId, name: &str, s: &Spec) -> Admin {
    Admin::Spawn {
        session: session.clone(),
        name: name.to_owned(),
        after: s.after.clone(),
        prompt: s.prompt.clone(),
        write: s.write,
        tier: s.tier,
        role: s.role.clone(),
        mandate: Box::new(s.mandate.clone()),
        model: s.model.clone(),
        effort: s.effort.clone(),
        provider: s.provider.clone(),
        agent: match &s.doer {
            Doer::Peer(p) => Some(p.clone()),
            _ => None,
        },
        command: match &s.doer {
            Doer::Command(a) => Some(a.clone()),
            _ => None,
        },
    }
}

/// How long an outside agent may take: an A2A peer's answer, or a command-line agent's run
/// (the cell clamps that to its own limit).
const OUTSIDE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3600);
const COMMAND_TIMEOUT_S: u64 = OUTSIDE_TIMEOUT.as_secs();

/// `fut`, or an error once `limit` passed without an answer.
async fn within<T>(
    limit: std::time::Duration,
    fut: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(limit, fut).await.unwrap_or_else(|_| {
        Err(format!(
            "no answer within {} s; the peer may still be working: send again to ask",
            limit.as_secs()
        ))
    })
}

/// Where a task runs: a writer in a git place gets its own worktree (an artifact of its
/// report), anyone else the parent's workspace.
async fn place<S: Store, M: Model>(
    host: &Host<S, M>,
    parent: &SessionId,
    name: &str,
    spec: &Spec,
) -> Result<(PathBuf, Vec<String>), Error> {
    let ws = workspace(host, parent)?;
    if spec.write && ws.join(".git").exists() {
        // What git executes is compared before the Host runs git itself (C7).
        host.check_git(parent).await?;
        let wt = worktree(&ws, &parent.0, name).await?;
        let art = vec![format!("worktree {}", wt.display())];
        return Ok((wt, art));
    }
    Ok((ws, Vec::new()))
}

/// A command's argv with `{model}` and `{effort}` filled in, each element as a whole argument
/// (no shell reads it). A value outside a saved agent's list is refused with the list; with no
/// value the first listed is used; an `{effort}` with no value is left out, with the flag just
/// before it.
fn fill(
    cmd: &[String],
    model: Option<&str>,
    effort: Option<&str>,
    models: &[String],
    efforts: &[String],
    name: &str,
) -> Result<Vec<String>, Error> {
    if cmd.is_empty() {
        return Err(Error::Refused(format!("`{name}`: the command is empty")));
    }
    let pick = |key: &str, v: Option<&str>, list: &[String]| -> Result<Option<String>, Error> {
        let used = cmd.iter().any(|e| e.contains(&format!("{{{key}}}")));
        match v {
            Some(_) if !used => Err(Error::Refused(format!("`{name}` takes no {key}"))),
            Some(v) if !list.is_empty() && !list.iter().any(|x| x == v) => Err(Error::Refused(
                format!("`{name}`: {key} `{v}` is not one of [{}]", list.join(", ")),
            )),
            Some(v) => Ok(Some(v.to_owned())),
            None => Ok(list.first().cloned()),
        }
    };
    let model = pick("model", model, models)?;
    let effort = pick("effort", effort, efforts)?;
    let mut out: Vec<String> = Vec::new();
    for e in cmd {
        let mut s = e.clone();
        if s.contains("{model}") {
            let v = model
                .as_deref()
                .ok_or_else(|| Error::Refused(format!("`{name}` needs a model")))?;
            s = s.replace("{model}", v);
        }
        if s.contains("{effort}") {
            let Some(v) = &effort else {
                if e == "{effort}" && out.last().is_some_and(|f| f.starts_with('-')) {
                    out.pop();
                }
                continue;
            };
            s = s.replace("{effort}", v);
        }
        out.push(s);
    }
    Ok(out)
}

/// The argv with `{prompt}` filled in, or the prompt for stdin when it has no `{prompt}`.
/// A model-written prompt that would fill a whole argument and starts with `-` gets a leading
/// space, so no option parser can read it as a flag (`--dangerously-...`). A `--` separator
/// would not do: it breaks `-p {prompt}`, where the prompt is an option's value.
fn with_prompt(argv: &[String], prompt: &str) -> (Vec<String>, Option<String>) {
    if argv.iter().any(|e| e.contains("{prompt}")) {
        let a = argv
            .iter()
            .map(|e| {
                if e.starts_with("{prompt}") && prompt.starts_with('-') {
                    e.replacen("{prompt}", &format!(" {prompt}"), 1)
                        .replace("{prompt}", prompt)
                } else {
                    e.replace("{prompt}", prompt)
                }
            })
            .collect();
        (a, None)
    } else {
        (argv.to_vec(), Some(prompt.to_owned()))
    }
}

/// Why a command-line agent may have failed in the cell, said plainly; the cell is never
/// loosened for it (design §3.9).
fn limits(out: &str) -> &'static str {
    let o = out.to_ascii_lowercase();
    let any = |ws: &[&str]| ws.iter().any(|w| o.contains(w));
    if o.contains("cannot start") {
        "\n[log10: the program was not found or could not start inside the cell: the cell sees only its own PATH and workspace.]"
    } else if any(&[
        "connect",
        "network",
        "resolve",
        "dns",
        "getaddrinfo",
        "unreachable",
        "proxy",
        "tls",
        "ssl",
        "certificate",
        "timed out",
    ]) {
        "\n[log10: this looks like the cell's network: there is no direct connection from the cell, only the egress to hosts the rules allow. It is not opened for this.]"
    } else if any(&[
        "no such file",
        "not found",
        "permission denied",
        "access is denied",
        "credential",
        "api key",
        "api_key",
        "unauthorized",
        "not logged in",
        "login",
        "config",
    ]) {
        "\n[log10: this looks like files the cell cannot read: a command-line agent's own config and credentials outside the workspace (for example in your profile) are not visible in the cell. They are not exposed for this.]"
    } else {
        ""
    }
}

fn workspace<S: Store, M: Model>(host: &Host<S, M>, id: &SessionId) -> Result<PathBuf, Error> {
    let c = host
        .view(id)?
        .config
        .ok_or_else(|| Error::Corrupt(format!("session {} has no config", id.0)))?;
    Ok(PathBuf::from(c.workspace))
}

/// Tokens the task's attempts spent (their headers).
async fn spent<S: Store, M: Model>(host: &Host<S, M>, parent: &SessionId, name: &str) -> u64 {
    let mut t = 0u64;
    for a in [1, 2] {
        if let Ok(Some(h)) = host.store().header(&child_id(parent, name, a)).await {
            t = t.saturating_add(h.usage.input.saturating_add(h.usage.output));
        }
    }
    t
}

/// Runs the session, then again while messages wait for it (one arrived as its turn ended).
async fn run_drained<S: Store, M: Model>(
    host: &Host<S, M>,
    id: &SessionId,
    input: Option<Input<'_>>,
) -> Result<TurnEnd, Error> {
    let mut end = host.run(id, input).await;
    while end.is_ok() && host.has_mail(id) {
        end = host.run(id, None).await;
    }
    end
}

/// The role's stop check (§3.8: one command before it stops), run once in the child's cell:
/// `verified` is whether it passed, and a failure's output is added to the summary. A task that
/// may not change its cell (a reader) is not checked: its role's command could change it.
async fn check<S: Store, M: Model>(
    host: &Host<S, M>,
    id: &SessionId,
    cell: &dyn Cell,
    r: &mut Report,
) {
    let Some(role) = host.view(id).ok().and_then(|v| v.config).map(|c| c.role) else {
        return;
    };
    let Some(cmd) = host.role_data(&role).stop_check else {
        return;
    };
    let readonly = host.mandate(id).is_ok_and(|m| m.mode == Mode::ReadOnly);
    if r.status() != Status::Completed || readonly {
        return;
    }
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let out = Output::from_cell(cell.run("bash", json!({ "command": cmd }), rx).await);
    let verified = out.status == Outcome::Ok;
    r.set_verified(verified);
    if !verified {
        let note = format!("\ncheck `{cmd}` failed: {}", out.model.trim());
        let keep = SUMMARY_MAX.saturating_sub(note.len().min(SUMMARY_MAX / 2));
        let summary = r.summary();
        r.set_summary(&format!(
            "{}{}",
            cut(&summary, keep),
            cut(&note, SUMMARY_MAX / 2)
        ));
    }
}

/// The report of a run that just ended: its last text as the summary.
fn report<S: Store, M: Model>(
    host: &Host<S, M>,
    id: &SessionId,
    name: &str,
    end: &Result<TurnEnd, Error>,
) -> Result<Report, Error> {
    let entries = host.entries(id)?;
    let text = entries
        .iter()
        .rev()
        .find_map(|e| match e {
            Entry::Turn { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or_default();
    let (status, summary) = match end {
        Ok(TurnEnd::Done) => (Status::Completed, cut(text, SUMMARY_MAX).to_owned()),
        Ok(TurnEnd::Cancelled) => (Status::Canceled, cut(text, SUMMARY_MAX).to_owned()),
        Ok(TurnEnd::Failed { message }) => (Status::Failed, cut(message, SUMMARY_MAX).to_owned()),
        Err(e) => (Status::Failed, cut(&e.to_string(), SUMMARY_MAX).to_owned()),
    };
    let facts = Facts {
        name,
        session: &id.0,
        context: &id.0,
        status,
        verified: false,
        summary: &summary,
        artifacts: Vec::new(),
        cost_unknown: false,
    };
    Ok(Report::new(facts, log10_kernel::labels::labels(&entries)))
}

/// The last `Admin::End` of a child's log, as a report (its labels are its log's). `outside`:
/// an outside agent did it, so its cost is unknown.
async fn last_report<S: Store, M: Model>(
    host: &Host<S, M>,
    id: &SessionId,
    name: &str,
    outside: bool,
) -> Report {
    let entries = match host.entries(id) {
        Ok(e) => e,
        Err(_) => host.store().read(id, Seq(0)).await.unwrap_or_default(),
    };
    let end = entries.iter().rev().find_map(|e| match e.admin() {
        Some(Admin::End {
            status,
            verified,
            summary,
        }) => Some((*status, *verified, summary.clone())),
        _ => None,
    });
    let (status, verified, summary) = end.unwrap_or((Status::Submitted, false, String::new()));
    let facts = Facts {
        name,
        session: &id.0,
        context: &id.0,
        status,
        verified,
        summary: &summary,
        artifacts: Vec::new(),
        cost_unknown: outside,
    };
    Report::new(facts, log10_kernel::labels::labels(&entries))
}

/// A writer's own checkout: `git worktree add -b log10/<parent>/<task>` under
/// `.log10/worktrees`. An existing one is reused (resume). Names are checked before (letters,
/// digits, - and _), so nothing that reaches git looks like an option.
async fn worktree(workspace: &Path, parent: &str, task: &str) -> Result<PathBuf, Error> {
    if !workspace.is_absolute() || parent.starts_with('-') || task.starts_with('-') {
        return Err(Error::Cell(format!(
            "no worktree for {parent}/{task} in {}",
            workspace.display()
        )));
    }
    let dir = workspace.join(".log10/worktrees").join(parent).join(task);
    if dir.exists() {
        return Ok(dir);
    }
    if let Some(p) = dir.parent() {
        tokio::fs::create_dir_all(p).await?;
    }
    let branch = format!("log10/{parent}/{task}");
    // A branch left by a crashed attempt is checked out instead of created. `host_git` runs no
    // hook or config the cell could have planted (C7).
    for create in [true, false] {
        let mut git = tokio::process::Command::from(log10_cell::host_git(workspace));
        git.args(["worktree", "add"]);
        if create {
            git.arg("-b").arg(&branch).arg(&dir);
        } else {
            git.arg(&dir).arg(&branch);
        }
        let out = git.output().await?;
        if out.status.success() {
            return Ok(dir);
        }
        if !create {
            let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(Error::Cell(format!("git worktree add failed: {why}")));
        }
    }
    Err(Error::Cell("git worktree add failed".into()))
}

enum Kind {
    Spawn,
    Send,
    Ask,
}

struct AgentTool<S: Store + 'static, M: Model + 'static> {
    spec: ToolSpec,
    kind: Kind,
    inner: Rc<Inner<S, M>>,
}

impl<S: Store + 'static, M: Model + 'static> Tool for AgentTool<S, M> {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn exposure(&self) -> log10_proto::Exposure {
        log10_proto::Exposure::Deferred
    }

    /// spawn/send wait on child sessions (each bounded by its own calls), ask on a person.
    fn deadline(&self) -> Option<std::time::Duration> {
        None
    }

    /// Nothing outside the host (a child's own calls go through the gate under its mandate),
    /// except an A2A peer: a `net:` read of its host, as the egress treats any connection.
    fn touches(&self, args: &Value) -> Vec<Touch> {
        let Some(r) = self.inner.remote() else {
            return Vec::new();
        };
        let peers: Vec<&str> = match self.kind {
            Kind::Spawn => args
                .get("tasks")
                .and_then(Value::as_array)
                .map(|ts| ts.iter().filter_map(|t| t.get("agent")?.as_str()).collect())
                .unwrap_or_default(),
            Kind::Send => args.get("to").and_then(Value::as_str).into_iter().collect(),
            Kind::Ask => Vec::new(),
        };
        let mut hosts: Vec<String> = peers.into_iter().filter_map(|p| r.host(p)).collect();
        hosts.sort();
        hosts.dedup();
        hosts
            .into_iter()
            .map(|h| Touch {
                target: log10_proto::Target(format!("net:{h}")),
                class: log10_proto::Class::Read,
            })
            .collect()
    }

    fn run<'a>(
        &'a self,
        args: Value,
        _grants: Vec<Grant>,
        cx: Cx<'a>,
    ) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            match self.kind {
                Kind::Spawn => Inner::spawn(&self.inner, cx.session, args, &cx).await,
                Kind::Send => self.inner.send(cx.session, args).await,
                Kind::Ask => self.inner.ask(cx.session, args, &cx).await,
            }
        })
    }
}

/// Why the scheduler refused a plan, in words.
fn refusal(r: &sched::Refusal) -> String {
    use sched::Refusal as R;
    match r {
        R::Duplicate(n) => format!("two tasks are named `{n}`"),
        R::Unknown(n) => format!("`after` names `{n}`, which is no task of this plan"),
        R::Cycle => "the `after` lists form a cycle".into(),
        R::Stopped => "the plan was stopped; no task starts again".into(),
        R::NotRunning(n) => format!("task `{n}` is not running"),
    }
}

fn spec(name: &str, summary: &str, schema: Value, retryable: bool) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        summary: summary.into(),
        schema: Json(schema.to_string()),
        callers: Callers::Both,
        retryable,
        paths: Vec::new(),
    }
}

impl<S: Store + 'static, M: Model + 'static> Extension for Agents<S, M> {
    fn id(&self) -> &str {
        "agents"
    }

    /// The agents a task can name, in the first message (shortcut: every role's, also one
    /// without these tools; scope it to the role's extensions when that list reaches here).
    fn session_context<'a>(&'a self, cx: &'a SessionCx<'a>) -> LocalBoxFuture<'a, Vec<Part>> {
        Box::pin(async move {
            let t = self.0.targets(cx.home);
            if t.is_empty() {
                Vec::new()
            } else {
                vec![Part::Text(t)]
            }
        })
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        let task = json!({"type": "object", "properties": {
            "name": {"type": "string"}, "prompt": {"type": "string"},
            "after": {"type": "array", "items": {"type": "string"}},
            "write": {"type": "boolean"}, "tier": {"enum": ["lead", "work", "scout"]},
            "role": {"type": "string"},
            "model": {"type": "string"}, "effort": {"type": "string"},
            "budget": {"type": "object"}, "provider": {"type": "string"}, "agent": {"type": "string"},
            "command": {"type": "array", "items": {"type": "string"}}, "save_as": {"type": "object"}},
            "required": ["name", "prompt"]});
        let tools = [
            (
                // Retryable: a resumed plan finds its tasks in the log and runs only the rest.
                spec(
                    "spawn",
                    "Child tasks: name, prompt; after (waits; a failed one cancels it), write (git worktree, 8 at once; else read-only), model, effort, provider, budget {tokens}; agent (listed) or command (argv; {prompt} {model} {effort}; save_as {name,about,model[],effort[]}). Retried once. wait (default, not lead): reports (last text, 1KB). No tasks: wait.",
                    json!({"type": "object", "properties": {"tasks": {"type": "array", "items": task}, "wait": {"type": "boolean"}}}),
                    true,
                ),
                Kind::Spawn,
            ),
            (
                spec(
                    "send",
                    "To a child, \"parent\" or a sibling: a running one reads it next round; a finished child reruns and this waits for its report.",
                    json!({"type": "object", "properties": {"to": {"type": "string"}, "text": {"type": "string"}}, "required": ["to", "text"]}),
                    false,
                ),
                Kind::Send,
            ),
            (
                spec(
                    "ask",
                    "Ask your owner: questions [{question, options[], multi}]. A child waits; a root or lead ends the turn, answer next.",
                    json!({"type": "object", "properties": {"questions": {"type": "array", "items": {"type": "object"}}}, "required": ["questions"]}),
                    false,
                ),
                Kind::Ask,
            ),
        ];
        tools
            .into_iter()
            .map(|(spec, kind)| {
                Rc::new(AgentTool {
                    spec,
                    kind,
                    inner: Rc::clone(&self.0),
                }) as Rc<dyn Tool>
            })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod outside_tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    /// A prompt can never become an option of the command-line agent.
    #[test]
    fn a_prompt_starting_with_dashes_is_never_a_flag() {
        let (a, stdin) = with_prompt(&v(&["agent", "-p", "{prompt}"]), "--yolo rm everything");
        assert_eq!(a, v(&["agent", "-p", " --yolo rm everything"]));
        assert!(stdin.is_none());
        let (a, _) = with_prompt(&v(&["agent", "{prompt}"]), "-x");
        assert!(!a.iter().skip(1).any(|e| e.starts_with('-')), "{a:?}");
        // Embedded or ordinary prompts are left as they are.
        let (a, _) = with_prompt(&v(&["agent", "--prompt={prompt}"]), "--x");
        assert_eq!(a, v(&["agent", "--prompt=--x"]));
        let (a, _) = with_prompt(&v(&["agent", "{prompt}"]), "fix the bug");
        assert_eq!(a, v(&["agent", "fix the bug"]));
        // No placeholder: the prompt goes to stdin, untouched.
        let (a, stdin) = with_prompt(&v(&["agent"]), "--x");
        assert_eq!((a, stdin.as_deref()), (v(&["agent"]), Some("--x")));
    }

    struct Silent;
    impl Remote for Silent {
        fn host(&self, _: &str) -> Option<String> {
            Some("peer.test".into())
        }
        fn ask(
            &self,
            _: &str,
            _: String,
            _: Option<String>,
        ) -> LocalBoxFuture<'_, Result<a2a::SendMessageResponse, String>> {
            Box::pin(std::future::pending())
        }
        fn list(&self) -> Vec<(String, String)> {
            Vec::new()
        }
    }

    /// A peer that never answers ends the call with an error instead of holding it forever.
    #[tokio::test(flavor = "current_thread")]
    async fn a_silent_peer_times_out_with_a_clear_error() {
        let r = Silent;
        let t0 = std::time::Instant::now();
        let out = within(
            std::time::Duration::from_millis(50),
            r.ask("p", "hi".into(), None),
        )
        .await;
        assert!(t0.elapsed() < std::time::Duration::from_secs(10));
        assert!(
            matches!(&out, Err(e) if e.starts_with("no answer within")),
            "{:?}",
            out.err()
        );
        assert_eq!(COMMAND_TIMEOUT_S, OUTSIDE_TIMEOUT.as_secs());
        let ok = within(std::time::Duration::from_secs(5), async {
            Ok::<_, String>(1)
        })
        .await;
        assert_eq!(ok, Ok(1));
    }
}
