//! The conductor (指揮, design §3.9, §3.13): runs a plan of child sessions under the kernel
//! scheduler, keeps the attention queue, and wakes the leader in short episodes.
//!
//! Nothing here is stored beyond the logs. A run is its root log (`root-<run>`: the human's
//! request, the mandate, one `Admin::Spawn` per task, the Run-scope rules, the `Admin::Control`
//! changes); a task is a session, and its outcome is the `Admin::End` at the end of that
//! session's log. `resume` folds them back into the scheduler. All of it runs on the host's
//! `current_thread` runtime, so state is `Rc`/`RefCell` and no borrow is held across an await.
//!
//! | file          | what                                                                  |
//! | `mod.rs`      | the types, the public API, the scheduler's events and the wake queue  |
//! | `leader.rs`   | the Builder `lead`, its tools, its episodes and the brief's state     |
//! | `child.rs`    | one task: its model, cell, worktree, driver and report                |
//! | `approvals.rs`| the attention queue, answers and the human's standing instructions    |
//! | `resume.rs`   | folding the logs back into runs, and the leader's wake from a run     |
//! | `recall.rs`   | what `recall` may find in the past, and how it ranks it               |

mod approvals;
mod child;
pub(crate) mod leader;
mod recall;
mod resume;
#[cfg(test)]
mod tests;

use crate::a2a::{self, Life, Report, Spec};
use crate::actor::HostCfg;
use crate::cell::Cell;
use crate::error::Error;
use crate::model::Model;
use crate::prompt::Builder;
use crate::session::{Cancel, Params};
use crate::store::Store;
use crate::tools::Gate;
use log10_kernel::attention::Attention;
use log10_kernel::brief::Trigger;
use log10_kernel::entry::{Admin, Control, Entry};
use log10_kernel::grant::Grant;
use log10_kernel::mandate::Mandate;
use log10_kernel::policy::{Effect, Rule};
use log10_kernel::sched::{Action, Event, State as Sched, Tier, Wake, step};
use log10_kernel::taint::Taint;
use log10_proto::{
    Answer, AttentionItem, RequestId, Run as FleetRun, RunId, Seq, SessionId, Status,
    Task as FleetTask,
};
use serde_json::Value;
use std::cell::{Cell as Count, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Instant, SystemTime};
use tokio::sync::{Notify, oneshot};

const MAX_TASKS: usize = 1000;
/// The conversation the human sees as one thread (design 3.9 "画面では1本のスレッド").
const THREAD: &str = "thread";

/// Tier → model (§3.9: "設定が段をモデルに対応させる").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tiers {
    pub lead: Params,
    pub work: Params,
    pub scout: Params,
}

impl Tiers {
    pub fn get(&self, t: Tier) -> &Params {
        match t {
            Tier::Lead => &self.lead,
            Tier::Work => &self.work,
            Tier::Scout => &self.scout,
        }
    }
}

pub struct Config {
    /// Where `standing.json` lives.
    pub dir: PathBuf,
    /// The mandate a new run gets; a run inside it starts without a question.
    pub mandate: Mandate,
    /// Tokens reserved for each task (capped by the run's budget).
    pub task_tokens: u64,
    pub tiers: Tiers,
    /// The Builders a task may name (`coding`, ...).
    pub builders: Vec<Builder>,
}

/// What the actor turns into `Delta` events.
pub enum Notice {
    Task(RunId, FleetTask),
    Attention(AttentionItem),
    Resolved(RequestId),
    Settings(Value),
}

/// A refused `authorize`.
#[derive(Debug, PartialEq, Eq)]
pub enum Denied {
    Policy,
    Answer,
    Unknown,
}

/// The sessions the conductor owns: the root logs, the leader's episodes and thread, and the
/// tasks (`r<12 hex>-<name>`; a human's own session is `s<12 hex>`). Only the conductor writes
/// them, so `Submit` and `Cancel` on them are refused.
pub fn owns(id: &SessionId) -> bool {
    let s = id.0.as_str();
    let task = s
        .strip_prefix('r')
        .and_then(|r| r.split_once('-'))
        .is_some_and(|(hex, _)| hex.len() == 12 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    s == THREAD || s.starts_with("root-") || s.starts_with("ep-") || task
}

/// Why the leader wakes.
enum Cause {
    Human {
        workspace: String,
        text: String,
    },
    Wake {
        run: RunId,
        wake: Wake,
        /// The tasks the wake is about (the failed ones), in the order they were reported.
        subjects: Vec<String>,
        trigger: Trigger,
        taint: Taint,
        /// The A2A form of the wake, kept in the run's log.
        event: Box<a2a::TaskStatusUpdateEvent>,
    },
}

struct TaskInfo {
    spec: Spec,
    session: SessionId,
    used: Rc<Count<u64>>,
    cancel: Cancel,
    /// The session is open and being driven, so a `send` lands in a log that has begun.
    live: bool,
    /// Waits for an approval.
    approval: bool,
    /// How it ended: the `Admin::End` of its log. `None` while it can still run.
    end: Option<Report>,
    taint: Taint,
    started: Option<Instant>,
    ended: Option<Instant>,
}

impl TaskInfo {
    fn new(spec: Spec, session: SessionId, used: u64, taint: Taint) -> Self {
        Self {
            spec,
            session,
            used: Rc::new(Count::new(used)),
            cancel: Cancel::new(),
            live: false,
            approval: false,
            end: None,
            taint,
            started: None,
            ended: None,
        }
    }
}

struct Run {
    id: RunId,
    root: SessionId,
    workspace: String,
    request: String,
    mandate: Mandate,
    sched: Sched,
    tasks: Vec<TaskInfo>,
    /// Run-scope answers (the root log's `Admin::Rule`s): they bind every descendant.
    rules: Vec<Rule>,
    taint: Taint,
}

fn terminal(s: Status) -> bool {
    matches!(s, Status::Done | Status::Failed | Status::Cancelled)
}

impl Run {
    fn active(&self) -> bool {
        self.sched.tasks().iter().any(|t| !terminal(t.status))
    }

    fn task(&self, name: &str) -> Option<&TaskInfo> {
        self.tasks.iter().find(|t| t.spec.name == name)
    }

    fn task_mut(&mut self, name: &str) -> Option<&mut TaskInfo> {
        self.tasks.iter_mut().find(|t| t.spec.name == name)
    }

    fn dir(&self) -> PathBuf {
        Path::new(&self.workspace)
            .join(".log10/runs")
            .join(&self.id.0)
    }

    /// Feeds the scheduler one event. Returns what it asks for and the tasks whose state changed.
    fn step(&mut self, ev: Event) -> (Vec<Action>, Vec<String>) {
        let before: Vec<Status> = self.sched.tasks().iter().map(|s| s.status).collect();
        let fresh = Sched::new(self.mandate.budget);
        let (s, acts) = step(std::mem::replace(&mut self.sched, fresh), ev);
        self.sched = s;
        let slots = self.sched.tasks().iter().enumerate();
        let changed = slots.filter(|(i, s)| before.get(*i) != Some(&s.status));
        (acts, changed.map(|(_, s)| s.name.clone()).collect())
    }

    /// The task's life: the scheduler's state, how it ended, whether it waits for an approval.
    fn life(&self, t: &TaskInfo) -> Life {
        if let Some(e) = &t.end {
            return match e.status {
                Status::Done => Life::Done,
                Status::Cancelled => Life::Cancelled,
                _ => Life::Failed,
            };
        }
        let slot = self.sched.tasks().iter().find(|s| s.name == t.spec.name);
        match slot.map(|s| s.status) {
            None | Some(Status::Pending) => Life::Pending,
            Some(Status::Running) if t.approval => Life::Approval,
            Some(Status::Running) => Life::Running,
            Some(Status::Done) => Life::Done,
            Some(Status::Failed) => Life::Failed,
            Some(Status::Cancelled) => Life::Cancelled,
        }
    }

    fn view(&self, t: &TaskInfo) -> FleetTask {
        let slot = self.sched.tasks().iter().find(|s| s.name == t.spec.name);
        FleetTask {
            session: t.session.clone(),
            name: t.spec.name.clone(),
            phase: slot.map_or(0, |s| s.phase),
            status: self.life(t).status(),
            tokens: t.used.get(),
            cost_micros: 0,
            elapsed_ms: t.started.map_or(0, |s| {
                let end = t.ended.unwrap_or_else(Instant::now);
                u64::try_from(end.duration_since(s).as_millis()).unwrap_or(u64::MAX)
            }),
        }
    }

    /// The tokens the run may still start work with.
    fn budget_left(&self) -> u64 {
        let b = self.mandate.budget.tokens;
        b.saturating_sub(self.sched.spent())
            .saturating_sub(self.sched.reserved())
    }

    fn busy(&self, t: &TaskInfo) -> bool {
        matches!(self.life(t), Life::Running | Life::Approval)
    }
}

#[derive(Default)]
struct St {
    runs: Vec<Run>,
    attention: Attention,
    /// Who waits on each card, in the order of the card's waiters.
    pending: HashMap<RequestId, Vec<oneshot::Sender<Option<Grant>>>>,
    /// Standing instructions the leader proposed. They live here and on the human's card only.
    proposals: Vec<(RequestId, String)>,
    standing: Vec<(u64, String)>,
    next_standing: u64,
    /// "Always" answers: human rules for every run.
    always: Vec<Rule>,
    last: Option<(String, String)>,
    queue: VecDeque<Cause>,
    episode: bool,
    human: bool,
    ids: u64,
}

impl St {
    fn run_mut(&mut self, id: &RunId) -> Option<&mut Run> {
        self.runs.iter_mut().find(|r| r.id == *id)
    }

    fn run_by_root(&mut self, root: &SessionId) -> Option<&mut Run> {
        self.runs.iter_mut().find(|r| r.root == *root)
    }

    fn by_session(&mut self, s: &SessionId) -> Option<(&mut Run, usize)> {
        self.runs.iter_mut().find_map(|r| {
            let i = r.tasks.iter().position(|t| t.session == *s)?;
            Some((r, i))
        })
    }
}

pub(crate) struct Core<S, M, C> {
    host: Rc<HostCfg<S, M, C>>,
    cfg: Config,
    notice: Box<dyn Fn(Notice)>,
    st: RefCell<St>,
    wake: Notify,
}

/// The log of the host's own approvals (MCP servers): not a run, not a conversation.
pub const HOST_LOG: &str = "host-config";

/// The conductor. Cheap to clone.
pub struct Conductor<S, M, C>(Rc<Core<S, M, C>>);

impl<S, M, C> Clone for Conductor<S, M, C> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// The last thing a session said, if anything.
fn last_text(entries: &[Entry]) -> Option<&str> {
    entries.iter().rev().find_map(|e| match e {
        Entry::Assistant { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
        _ => None,
    })
}

fn tokens_of(entries: &[Entry]) -> u64 {
    entries
        .iter()
        .map(|e| match e {
            Entry::Assistant { usage: u, .. } => u.input + u.cache_read + u.cache_write + u.output,
            _ => 0,
        })
        .sum()
}

impl<S: Store + 'static, M: Model + 'static, C: Cell + 'static> Conductor<S, M, C> {
    pub fn new(host: Rc<HostCfg<S, M, C>>, cfg: Config, notice: Box<dyn Fn(Notice)>) -> Self {
        Self(Rc::new(Core {
            host,
            cfg,
            notice,
            st: RefCell::new(St::default()),
            wake: Notify::new(),
        }))
    }

    /// Reads the standing instructions, folds every unfinished run back from the logs and starts
    /// the episode loop. Call once, inside the `LocalSet`.
    pub async fn start(&self) -> Result<(), Error> {
        self.0.load_standing();
        let this = self.0.clone();
        tokio::task::spawn_local(async move {
            loop {
                let next = {
                    let mut st = this.st.borrow_mut();
                    let c = st.queue.pop_front();
                    st.episode = c.is_some();
                    c
                };
                match next {
                    Some(c) => this.episode(c).await,
                    None => this.wake.notified().await,
                }
            }
        });
        self.0.resume().await
    }

    /// The human says something. It wakes the leader; no run exists until the leader spawns.
    /// `workspace` must be an absolute path to a directory.
    pub fn say(&self, workspace: &str, text: &str) -> Result<(), String> {
        let dir = Path::new(workspace);
        if !dir.is_absolute() || !dir.is_dir() {
            return Err(format!("not an absolute path to a directory: {workspace}"));
        }
        let cause = Cause::Human {
            workspace: workspace.to_owned(),
            text: text.to_owned(),
        };
        self.0.st.borrow_mut().queue.push_back(cause);
        self.0.wake.notify_one();
        Ok(())
    }

    pub fn fleet(&self) -> Vec<FleetRun> {
        let st = self.0.st.borrow();
        let run = |r: &Run| FleetRun {
            run: r.id.clone(),
            tasks: r.tasks.iter().map(|t| r.view(t)).collect(),
        };
        st.runs.iter().map(run).collect()
    }

    pub fn attention(&self) -> Vec<AttentionItem> {
        self.0.attention_view()
    }

    pub fn settings(&self) -> Value {
        self.0.settings_view()
    }

    /// A human-interactive session is running: one slot stays free for it.
    pub fn human_active(&self, on: bool) {
        let ids: Vec<RunId> = {
            let mut st = self.0.st.borrow_mut();
            st.human = on;
            st.runs.iter().map(|r| r.id.clone()).collect()
        };
        for id in ids {
            self.0.apply(&id, Event::HumanActive(on), "");
        }
    }

    pub async fn pause(&self, run: &RunId) -> Result<(), String> {
        self.0.control(run, Event::Paused).await
    }

    pub async fn resume(&self, run: &RunId) -> Result<(), String> {
        self.0.control(run, Event::Resumed).await
    }

    /// Stops the run: pending tasks are cancelled and running ones are told to stop.
    pub async fn stop(&self, run: &RunId) -> Result<(), String> {
        let cancels: Vec<Cancel> = {
            let st = self.0.st.borrow();
            let r = st.runs.iter().find(|r| r.id == *run).ok_or("no such run")?;
            let live = r.tasks.iter().filter(|t| r.busy(t));
            live.map(|t| t.cancel.clone()).collect()
        };
        self.0.deny_cards(run).await;
        self.0.control(run, Event::Stopped).await?;
        for c in cancels {
            c.fire();
        }
        Ok(())
    }

    /// The human answers a card (an approval, or a proposed standing instruction).
    pub async fn answer(&self, a: Answer) -> Result<(), String> {
        self.0.answer(a).await
    }

    pub fn add_standing(&self, text: &str) -> Result<(), String> {
        self.0.edit_standing(None, Some(text))
    }

    pub fn edit_standing(&self, id: u64, text: &str) -> Result<(), String> {
        self.0.edit_standing(Some(id), Some(text))
    }

    pub fn delete_standing(&self, id: u64) -> Result<(), String> {
        self.0.edit_standing(Some(id), None)
    }

    /// A card for an effect of the host itself (starting an MCP server is a `Config` effect),
    /// not of a run. The answer is logged in the [`HOST_LOG`] session, where the host reads it
    /// back at its next start.
    pub async fn ask_host(&self, effect: Effect, summary: String) -> Result<Grant, Denied> {
        self.0.ask_host(effect, summary).await
    }

    /// `ask_host` as the gate of the host's own sessions: the human answers on a card.
    pub fn gate(&self) -> Gate {
        let c = self.clone();
        Rc::new(move |effect, _| {
            let c = c.clone();
            Box::pin(async move {
                let summary = approvals::describe(&effect);
                c.ask_host(effect, summary).await.ok()
            })
        })
    }

    /// The egress layer (W9b) calls this when external or private data entered `session`; until
    /// it exists only the tests do. The taint is logged first, then it floors the run's decisions.
    pub async fn taint(&self, session: &SessionId, t: Taint) -> Result<(), Error> {
        self.0
            .host
            .store
            .append(session, &Entry::Admin(Admin::Taint(t)))
            .await?;
        let mut st = self.0.st.borrow_mut();
        if let Some((r, i)) = st.by_session(session) {
            r.taint = r.taint.join(t);
            if let Some(task) = r.tasks.get_mut(i) {
                task.taint = task.taint.join(t);
            }
        }
        Ok(())
    }

    /// Nothing is queued, no episode runs and no task is running.
    pub fn quiet(&self) -> bool {
        let st = self.0.st.borrow();
        let running = st.runs.iter().any(|r| r.tasks.iter().any(|t| r.busy(t)));
        st.queue.is_empty() && !st.episode && !running
    }
}

impl<S: Store + 'static, M: Model + 'static, C: Cell + 'static> Core<S, M, C> {
    fn id(&self, tag: &str) -> String {
        let mut st = self.st.borrow_mut();
        st.ids += 1;
        let seed = format!("{:?}{}{tag}", SystemTime::now(), st.ids);
        blake3::hash(seed.as_bytes())
            .to_hex()
            .chars()
            .take(12)
            .collect()
    }

    fn lead_model(&self) -> String {
        self.cfg.tiers.lead.settings.model.clone()
    }

    async fn log(&self, session: &SessionId, e: Entry) -> Result<Seq, Error> {
        self.host.store.append(session, &e).await
    }

    /// Feeds the scheduler of `run` one event and carries out what it asks.
    fn apply(self: &Rc<Self>, run: &RunId, ev: Event, subject: &str) {
        let launch = {
            let mut st = self.st.borrow_mut();
            let St { runs, queue, .. } = &mut *st;
            let Some(r) = runs.iter_mut().find(|r| r.id == *run) else {
                return;
            };
            let (acts, changed) = r.step(ev);
            self.act(r, queue, acts, &changed, subject)
        };
        self.wake.notify_one();
        for name in launch {
            self.launch(run.clone(), name);
        }
    }

    /// The scheduler's actions: starts (returned, to be launched), wakes (queued) and a notice for
    /// every task whose state changed.
    fn act(
        &self,
        r: &mut Run,
        queue: &mut VecDeque<Cause>,
        acts: Vec<Action>,
        changed: &[String],
        subject: &str,
    ) -> Vec<String> {
        let mut launch = Vec::new();
        for a in acts {
            match a {
                Action::Start(n) => {
                    if let Some(t) = r.task_mut(&n) {
                        t.started = Some(Instant::now());
                    }
                    launch.push(n);
                }
                Action::WakeLeader(w) => enqueue_wake(r, queue, w, subject),
                Action::Refuse(_) => {}
            }
        }
        for t in changed.iter().filter_map(|n| r.task(n)) {
            (self.notice)(Notice::Task(r.id.clone(), r.view(t)));
        }
        launch
    }

    async fn control(self: &Rc<Self>, run: &RunId, ev: Event) -> Result<(), String> {
        let root = {
            let st = self.st.borrow();
            st.runs
                .iter()
                .find(|r| r.id == *run)
                .map(|r| r.root.clone())
        };
        let root = root.ok_or("no such run")?;
        let control = match &ev {
            Event::Stopped => Some(Control::Stopped),
            Event::Paused => Some(Control::Paused),
            Event::Resumed => Some(Control::Resumed),
            _ => None,
        };
        if let Some(c) = control {
            let e = Entry::Admin(Admin::Control(c));
            self.log(&root, e).await.map_err(|e| e.to_string())?;
        }
        self.apply(run, ev, "");
        Ok(())
    }

    /// Charges tokens the leader used for `run` to its budget (and logs them for a restart).
    async fn charge(self: &Rc<Self>, run: &RunId, tokens: u64) {
        let root = {
            let st = self.st.borrow();
            st.runs
                .iter()
                .find(|r| r.id == *run)
                .map(|r| r.root.clone())
        };
        if let (Some(root), true) = (root, tokens > 0) {
            drop(self.log(&root, Entry::Admin(Admin::Charge(tokens))).await);
            self.apply(run, Event::Charged(tokens), "");
        }
    }

    fn launch(self: &Rc<Self>, run: RunId, name: String) {
        let this = self.clone();
        tokio::task::spawn_local(async move { this.drive(run, name).await });
    }
}

/// Queues the leader's wake for `w`. A wake already queued for the run is joined, not repeated:
/// failures add their task to it, so none is lost.
fn enqueue_wake(r: &Run, queue: &mut VecDeque<Cause>, w: Wake, subject: &str) {
    // A task the human cancelled is not a failure to report.
    let by_human = r
        .task(subject)
        .and_then(|t| t.end.as_ref())
        .is_some_and(|e| e.status == Status::Cancelled);
    if w == Wake::Failed && by_human {
        return;
    }
    let same = |q: &Cause| matches!(q, Cause::Wake { run, wake, .. } if *run == r.id && *wake == w);
    match queue.iter().position(same) {
        None => queue.push_back(resume::wake_cause(r, w, &[subject.to_owned()])),
        Some(i) if w == Wake::Failed => {
            let Some(Cause::Wake { subjects, .. }) = queue.get_mut(i) else {
                return;
            };
            if subjects.iter().any(|s| s == subject) {
                return;
            }
            subjects.push(subject.to_owned());
            let all = subjects.clone();
            if let Some(q) = queue.get_mut(i) {
                *q = resume::wake_cause(r, w, &all);
            }
        }
        Some(_) => {}
    }
}
