//! The Host actor (design §3.1, §3.7). One task owns all mutable state and never awaits: store
//! reads and turns run as local tasks and report back by message, so `Cancel` is always read.
//!
//! Topics: `Session` (its `Seq` is the entry's log position) is served by the actor itself.
//! `Fleet`, `Attention` and `Settings` are served from the conductor (snapshot, then deltas); a
//! host started without one answers those commands with an error.
//!
//! A session is in memory (`Slot`) while someone watches it or it runs: the entries as JSON for
//! snapshots and, after its first turn, the live `Session`, which later turns reuse. An idle slot
//! nobody subscribes to is dropped; the next use loads it again.

use crate::cell::Cell;
use crate::conductor::{self, Conductor, Config as ConductorCfg, Notice};
use crate::error::Error;
use crate::mcp::{HostSpawn, McpServer, ServerConfig};
use crate::model::Model;
use crate::prompt::Builder;
use crate::session::{Cancel, Params, Ports, Published, Session, Sink, env_text};
use crate::store::Store;
use crate::tools::Toolbox;
use log10_kernel::entry::{Admin, Entry};
use log10_kernel::policy::Effect;
use log10_proto::{
    Change, Choice, Command, Envelope, Event, Mode, Scope, Seq, SessionId, State, Topic, TurnEnd,
};
use serde_json::{Value, json};
use std::cell::{Cell as Count, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{
    Receiver, Sender, UnboundedReceiver, UnboundedSender, channel, unbounded_channel,
};
use tokio::time::timeout;

/// Sends that may wait for a full connection at once; the next one cuts the connection.
const PENDING_MAX: usize = 8;
/// How long a waiting send is kept before it is given up.
const SEND_WAIT: Duration = Duration::from_secs(30);

pub struct HostCfg<S, M, C> {
    pub store: Rc<S>,
    pub model: Rc<M>,
    pub make_cell: Box<dyn Fn(&Path) -> C>,
    pub builder: Builder,
    pub params: Params,
    /// `<env>` text for the network policy and the sandbox (e.g. `"none"`).
    pub net: String,
    pub sandbox: String,
    /// Where `config.json` and `keys/` live; without it `SetProvider` and `SetKey` are not available.
    pub home: Option<PathBuf>,
    /// The mode sessions start in (chosen by the human at start: `--mode`).
    pub mode: Mode,
}

enum Msg {
    Conn(u64, Sender<Event>),
    Cmd(u64, Envelope),
    Appended(SessionId, Seq, Value),
    Text(SessionId, String),
    Loaded(SessionId, Result<Vec<Value>, String>),
    Notice(Notice),
    /// A reply that was not ready when the command arrived: connection, command id.
    Reply(u64, u64, Result<Value, String>),
    Done {
        id: SessionId,
        result: Result<TurnEnd, Error>,
        /// Reply to send: connection and command id.
        reply: Option<(u64, u64)>,
        /// A `Submit` turn (its end is announced), not a session creation.
        turn: bool,
    },
}

/// Sends commands. Cheap to clone.
#[derive(Clone)]
pub struct Handle {
    tx: UnboundedSender<Msg>,
    conn: u64,
    next: Arc<AtomicU64>,
}

/// One connection: commands in through `handle`, events out through `events`.
pub struct Client {
    pub handle: Handle,
    pub events: Receiver<Event>,
}

impl Handle {
    pub fn send(&self, env: Envelope) {
        self.tx.send(Msg::Cmd(self.conn, env)).ok();
    }

    /// Opens a connection whose event buffer holds `cap` events; a reader slower than that is
    /// told `Lagged` and loses deltas, never the process.
    pub fn connect(&self, cap: usize) -> Client {
        let conn = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, events) = channel(cap.max(1));
        self.tx.send(Msg::Conn(conn, tx)).ok();
        Client {
            handle: Self {
                conn,
                ..self.clone()
            },
            events,
        }
    }
}

struct Conn {
    tx: Sender<Event>,
    /// Sends waiting in their own tasks because `tx` was full.
    pending: Rc<Count<usize>>,
}

impl Conn {
    /// Sends from a task of its own, so the actor never waits.
    fn later(&self, ev: Event) {
        self.pending.set(self.pending.get() + 1);
        let (tx, n) = (self.tx.clone(), self.pending.clone());
        tokio::task::spawn_local(async move {
            drop(timeout(SEND_WAIT, tx.send(ev)).await);
            n.set(n.get().saturating_sub(1));
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Entries are being read from the store; commands for the session wait in `waiting`.
    Loading,
    Idle,
    Running,
}

type Live<S, M, C> = Rc<RefCell<Option<Session<S, M, C>>>>;

struct Slot<S, M, C> {
    entries: Vec<Value>,
    subs: Vec<u64>,
    phase: Phase,
    cancel: Cancel,
    /// Taken by the running turn and put back after it; `None` until the first turn.
    live: Live<S, M, C>,
    waiting: Vec<(u64, Envelope)>,
    /// The connection whose `Submit` started the running turn.
    turn_conn: Option<u64>,
}

impl<S, M, C> Slot<S, M, C> {
    fn new(entries: Vec<Value>, phase: Phase) -> Self {
        Self {
            entries,
            subs: Vec::new(),
            phase,
            cancel: Cancel::new(),
            live: Rc::new(RefCell::new(None)),
            waiting: Vec::new(),
            turn_conn: None,
        }
    }
}

/// Subscribers and the event number of a topic other than a session.
#[derive(Default)]
struct Feed {
    subs: Vec<u64>,
    seq: u64,
}

pub struct Host<S, M, C> {
    cfg: Rc<HostCfg<S, M, C>>,
    tx: UnboundedSender<Msg>,
    conns: HashMap<u64, Conn>,
    slots: HashMap<SessionId, Slot<S, M, C>>,
    made: u64,
    cond: Option<Conductor<S, M, C>>,
    feeds: HashMap<Topic, Feed>,
    /// Interactive turns running: while any does, the conductor keeps a slot free.
    humans: u32,
    /// Host tools: a session opened later gets the current set, fixed for its life.
    tools: Rc<RefCell<Toolbox>>,
}

/// Spawns the actor on the current `LocalSet` and returns its handle.
pub fn start<S: Store + 'static, M: Model + 'static, C: Cell + 'static>(
    cfg: HostCfg<S, M, C>,
) -> Handle {
    start_with(cfg, None)
}

/// Like `start`, with a conductor (design 3.9) that serves Fleet, Attention and Settings and the
/// commands that go with them. It resumes the runs found in the store before it wakes anyone.
pub fn start_with<S: Store + 'static, M: Model + 'static, C: Cell + 'static>(
    cfg: HostCfg<S, M, C>,
    conductor: Option<ConductorCfg>,
) -> Handle {
    let tooling = Tooling {
        toolbox: Toolbox::default(),
        mcp: Vec::new(),
        dir: std::env::temp_dir().join("log10-mcp"),
        limit: Duration::from_secs(30),
    };
    start_tools(cfg, conductor, tooling)
}

/// Like `start_with`, with host tools: an app's own tools (`tooling.toolbox`) and MCP servers,
/// which start in the background, approved servers first (see `Tooling`).
pub fn start_tools<S: Store + 'static, M: Model + 'static, C: Cell + 'static>(
    cfg: HostCfg<S, M, C>,
    conductor: Option<ConductorCfg>,
    mut tooling: Tooling,
) -> Handle {
    let (tx, rx) = unbounded_channel();
    let cfg = Rc::new(cfg);
    let cond = conductor.map(|cc| {
        let t = tx.clone();
        let notice = Box::new(move |n| drop(t.send(Msg::Notice(n))));
        let c = Conductor::new(cfg.clone(), cc, notice);
        let started = c.clone();
        tokio::task::spawn_local(async move { drop(started.start().await) });
        c
    });
    // A host with a conductor has an approver: what the policy asks about becomes a card.
    if tooling.toolbox.gate.is_none() {
        tooling.toolbox.gate = cond.as_ref().map(Conductor::gate);
    }
    let tools = Rc::new(RefCell::new(std::mem::take(&mut tooling.toolbox)));
    let host = Host {
        cfg,
        tx: tx.clone(),
        conns: HashMap::new(),
        slots: HashMap::new(),
        made: 0,
        cond: cond.clone(),
        feeds: HashMap::new(),
        humans: 0,
        tools: tools.clone(),
    };
    if !tooling.mcp.is_empty() {
        let store = host.cfg.store.clone();
        tokio::task::spawn_local(start_mcp(store, cond, tools, tooling));
    }
    tokio::task::spawn_local(host.run(rx));
    Handle {
        tx,
        conn: 0,
        next: Arc::new(AtomicU64::new(1)),
    }
}

/// `what` is never a command's `Debug` text: a command can carry a secret.
fn no_conductor(what: &str) -> String {
    format!("not available: {what} needs a conductor, and this host has none")
}

/// The workspace in the latest `Admin::Session` entry (entries as JSON).
fn workspace_of(entries: &[Value]) -> Option<String> {
    let path = |e: &Value| Some(e.pointer("/admin/session/workspace")?.as_str()?.to_owned());
    entries.iter().rev().find_map(path)
}

impl<S: Store + 'static, M: Model + 'static, C: Cell + 'static> Host<S, M, C> {
    async fn run(mut self, mut rx: UnboundedReceiver<Msg>) {
        while let Some(m) = rx.recv().await {
            match m {
                Msg::Conn(c, tx) => {
                    let pending = Rc::new(Count::new(0));
                    self.conns.insert(c, Conn { tx, pending });
                }
                Msg::Cmd(c, env) => {
                    self.sweep();
                    let id = env.id;
                    if let Some(result) = self.command(c, env) {
                        self.deliver(c, Event::Reply { id, result });
                    }
                }
                Msg::Appended(id, seq, v) => self.publish(&id, seq, &v),
                Msg::Text(id, text) => self.partial(&id, &text),
                Msg::Loaded(id, r) => self.loaded(&id, r),
                Msg::Notice(n) => self.notice(n),
                Msg::Reply(c, id, result) => self.deliver(c, Event::Reply { id, result }),
                Msg::Done {
                    id,
                    result,
                    reply,
                    turn,
                } => self.done(&id, result, reply, turn),
            }
        }
    }

    /// Forgets closed connections and idle slots nobody watches.
    fn sweep(&mut self) {
        self.conns.retain(|_, c| !c.tx.is_closed());
        let conns = &self.conns;
        self.slots.retain(|_, s| {
            s.subs.retain(|c| conns.contains_key(c));
            s.phase != Phase::Idle || !s.subs.is_empty() || !s.waiting.is_empty()
        });
    }

    fn gc(&mut self, id: &SessionId) {
        let idle =
            |s: &Slot<S, M, C>| s.phase == Phase::Idle && s.subs.is_empty() && s.waiting.is_empty();
        if self.slots.get(id).is_some_and(idle) {
            self.slots.remove(id);
        }
    }

    /// Sends a reply or snapshot. If the buffer is full the event waits in its own task, at most
    /// `PENDING_MAX` of them; past that the connection is told `Lagged` and cut.
    fn deliver(&mut self, conn: u64, ev: Event) {
        let Some(c) = self.conns.get(&conn) else {
            return;
        };
        match c.tx.try_send(ev) {
            Ok(()) => {}
            Err(TrySendError::Full(ev)) if c.pending.get() < PENDING_MAX => c.later(ev),
            Err(TrySendError::Full(_)) => {
                // Connection-level: the topic names nothing in particular.
                c.later(Event::Lagged {
                    topic: Topic::Settings,
                });
                self.conns.remove(&conn);
            }
            Err(TrySendError::Closed(_)) => {
                self.conns.remove(&conn);
            }
        }
    }

    /// Fans one entry out. A full subscriber loses the delta and its subscription, and is told
    /// `Lagged` (from its own task, so this never waits).
    fn publish(&mut self, id: &SessionId, seq: Seq, v: &Value) {
        let Some(slot) = self.slots.get_mut(id) else {
            return;
        };
        if usize::try_from(seq.0).ok() != Some(slot.entries.len()) {
            return;
        }
        slot.entries.push(v.clone());
        let topic = Topic::Session(id.clone());
        let conns = &self.conns;
        slot.subs.retain(|c| {
            let Some(conn) = conns.get(c) else {
                return false;
            };
            let ev = Event::Delta {
                topic: topic.clone(),
                seq,
                change: Change::Entry(v.clone()),
            };
            match conn.tx.try_send(ev) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    conn.later(Event::Lagged {
                        topic: topic.clone(),
                    });
                    false
                }
                Err(TrySendError::Closed(_)) => false,
            }
        });
    }

    /// Partial text is for screens: a full subscriber simply misses it.
    fn partial(&self, id: &SessionId, text: &str) {
        let Some(slot) = self.slots.get(id) else {
            return;
        };
        for conn in slot.subs.iter().filter_map(|c| self.conns.get(c)) {
            let (session, text) = (id.clone(), text.to_owned());
            conn.tx.try_send(Event::Partial { session, text }).ok();
        }
    }

    fn loaded(&mut self, id: &SessionId, r: Result<Vec<Value>, String>) {
        let Some(slot) = self.slots.get_mut(id) else {
            return;
        };
        let waiting = std::mem::take(&mut slot.waiting);
        match r {
            Ok(entries) => {
                slot.entries = entries;
                slot.phase = Phase::Idle;
            }
            Err(m) => {
                self.slots.remove(id);
                for (c, env) in waiting {
                    let result = Err(m.clone());
                    self.deliver(c, Event::Reply { id: env.id, result });
                }
                return;
            }
        }
        for (c, env) in waiting {
            let n = env.id;
            if let Some(result) = self.command(c, env) {
                self.deliver(c, Event::Reply { id: n, result });
            }
        }
        self.gc(id);
    }

    fn done(
        &mut self,
        id: &SessionId,
        result: Result<TurnEnd, Error>,
        reply: Option<(u64, u64)>,
        turn: bool,
    ) {
        let mut watchers = Vec::new();
        if let Some(s) = self.slots.get_mut(id) {
            s.phase = Phase::Idle;
            watchers.clone_from(&s.subs);
            let submitter = s.turn_conn.take();
            watchers.extend(submitter.filter(|c| !s.subs.contains(c)));
        }
        if turn {
            self.humans = self.humans.saturating_sub(1);
            if let (0, Some(c)) = (self.humans, &self.cond) {
                c.human_active(false);
            }
            let outcome = match &result {
                Ok(t) => t.clone(),
                Err(e) => TurnEnd::Failed {
                    message: e.to_string(),
                },
            };
            for c in watchers {
                let session = id.clone();
                let outcome = outcome.clone();
                self.deliver(c, Event::TurnDone { session, outcome });
            }
        }
        if let Some((c, n)) = reply {
            let result = result
                .map(|_| json!({"session": id.0}))
                .map_err(|e| e.to_string());
            self.deliver(c, Event::Reply { id: n, result });
        }
        self.gc(id);
    }

    /// True when `env` must wait: the session's entries are not in memory yet. The first command
    /// for an unknown session starts the read, in a task of its own.
    fn not_loaded(&mut self, id: &SessionId, conn: u64, env: &Envelope) -> bool {
        match self.slots.get_mut(id) {
            Some(s) if s.phase == Phase::Loading => s.waiting.push((conn, env.clone())),
            Some(_) => return false,
            None => {
                let mut slot = Slot::new(Vec::new(), Phase::Loading);
                slot.waiting.push((conn, env.clone()));
                self.slots.insert(id.clone(), slot);
                let (store, tx, id) = (self.cfg.store.clone(), self.tx.clone(), id.clone());
                tokio::task::spawn_local(async move {
                    let r = match store.read(&id, Seq(0)).await {
                        Ok(es) if es.is_empty() => Err(format!("no such session: {}", id.0)),
                        Ok(es) => Ok(es
                            .iter()
                            .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
                            .collect()),
                        Err(e) => Err(e.to_string()),
                    };
                    tx.send(Msg::Loaded(id, r)).ok();
                });
            }
        }
        true
    }

    /// Starts a local task that runs a turn on the session, opening it first if the slot has no
    /// live one (then it is created, or recovered, as needed).
    fn spawn_turn(
        &mut self,
        id: SessionId,
        workspace: String,
        act: Act,
        reply: Option<(u64, u64)>,
        submitter: Option<u64>,
    ) {
        let Some(slot) = self.slots.get_mut(&id) else {
            return;
        };
        slot.phase = Phase::Running;
        slot.cancel.reset();
        slot.turn_conn = submitter;
        let (cancel, live) = (slot.cancel.clone(), slot.live.clone());
        let (cfg, tx) = (self.cfg.clone(), self.tx.clone());
        let sink: Sink = {
            let tx = tx.clone();
            Rc::new(move |id: &SessionId, p: Published<'_>| {
                let msg = match p {
                    Published::Entry(seq, e) => {
                        let v = serde_json::to_value(e).unwrap_or(Value::Null);
                        Msg::Appended(id.clone(), seq, v)
                    }
                    Published::Text(t) => Msg::Text(id.clone(), t.to_owned()),
                };
                tx.send(msg).ok();
            })
        };
        let turn = matches!(act, Act::Submit(_));
        let tools = Rc::new(self.tools.borrow().clone());
        if turn {
            self.humans += 1;
            if let Some(c) = &self.cond {
                c.human_active(true);
            }
        }
        tokio::task::spawn_local(async move {
            let mut session = live.take();
            let ctx = (tools, sink);
            let result = run_turn(&cfg, &id, &mut session, workspace, act, ctx, &cancel).await;
            *live.borrow_mut() = session;
            tx.send(Msg::Done {
                id,
                result,
                reply,
                turn,
            })
            .ok();
        });
    }

    /// Returns the reply to send now, or `None` when the reply comes later.
    fn command(&mut self, conn: u64, env: Envelope) -> Option<Result<Value, String>> {
        // The conductor's sessions have one writer: the conductor. A second one (a Submit that
        // opens a task's session again) would run a read-only child writable.
        if let Command::Submit { session, .. } | Command::Cancel { session } = &env.cmd
            && conductor::owns(session)
        {
            let what = "it belongs to the conductor; talk to the leader instead";
            return Some(Err(format!("not available: {}: {what}", session.0)));
        }
        if let Command::Submit { session, .. }
        | Command::UseTool { session, .. }
        | Command::ReadEntries { session, .. }
        | Command::Subscribe {
            topic: Topic::Session(session),
            ..
        } = &env.cmd
            && self.not_loaded(session, conn, &env)
        {
            return None;
        }
        let cmd_id = env.id;
        Some(match env.cmd {
            Command::Submit { session, text } => self.submit(conn, &session, text),
            Command::UseTool { session, tool } => {
                let slot = self.slots.get(&session);
                if slot.is_some_and(|s| s.phase == Phase::Running) {
                    return Some(Err(format!("busy: {} is running a turn", session.0)));
                }
                let ws = slot.and_then(|s| workspace_of(&s.entries));
                let Some(ws) = ws else {
                    return Some(Err("corrupt: the log has no session record".into()));
                };
                if let Some(s) = self.slots.get_mut(&session) {
                    s.phase = Phase::Running;
                }
                self.spawn_turn(session, ws, Act::Use(tool), Some((conn, cmd_id)), None);
                return None;
            }
            Command::Cancel { session } => {
                if let Some(s) = self.slots.get(&session) {
                    s.cancel.fire();
                }
                Ok(Value::Null)
            }
            Command::NewSession { builder, workspace } => {
                return self.new_session(conn, cmd_id, &builder, workspace);
            }
            Command::Subscribe {
                topic: Topic::Session(sid),
                from,
            } => self.subscribe(conn, &sid, from),
            Command::Subscribe { topic, .. } => self.subscribe_feed(conn, topic),
            Command::Unsubscribe { topic } => {
                if let Topic::Session(sid) = topic {
                    if let Some(s) = self.slots.get_mut(&sid) {
                        s.subs.retain(|c| *c != conn);
                        self.gc(&sid);
                    }
                } else if let Some(f) = self.feeds.get_mut(&topic) {
                    f.subs.retain(|c| *c != conn);
                }
                Ok(Value::Null)
            }
            Command::ReadEntries {
                session,
                from,
                limit,
            } => {
                let all = self.slots.get(&session).map_or(&[][..], |s| &s.entries);
                let from = usize::try_from(from.0).unwrap_or(usize::MAX);
                let page = all.iter().skip(from).take(limit as usize);
                let page = Value::Array(page.cloned().collect());
                self.gc(&session);
                Ok(page)
            }
            Command::SetMode { .. } => {
                Err("not available: modes are set by the run's mandate".into())
            }
            cmd @ (Command::ListSessions
            | Command::GetConfig
            | Command::SetProvider { .. }
            | Command::SetKey { .. }) => self.admin(&cmd),
            Command::Fork { session, at } => self.fork(&session, at),
            cmd @ (Command::ListTools { .. }
            | Command::SetToolExposure { .. }
            | Command::AddMcp { .. }
            | Command::RemoveMcp { .. }) => crate::tooling::handle(&cmd),
            cmd => return self.conduct(conn, cmd_id, cmd),
        })
    }

    /// The commands the conductor serves. Those that wait for a store write reply later.
    fn conduct(&mut self, conn: u64, id: u64, cmd: Command) -> Option<Result<Value, String>> {
        let Some(c) = self.cond.clone() else {
            return Some(Err(no_conductor("this command")));
        };
        let ok = |r: Result<(), String>| r.map(|()| Value::Null);
        match cmd {
            Command::Spawn { workspace, text } => Some(ok(c.say(&workspace, &text))),
            Command::AddStanding { text } => Some(ok(c.add_standing(&text))),
            Command::EditStanding { id, text } => Some(ok(c.edit_standing(id, &text))),
            Command::DeleteStanding { id } => Some(ok(c.delete_standing(id))),
            Command::Answer(a) => self.later(conn, id, async move { ok(c.answer(a).await) }),
            Command::Pause { run } => self.later(conn, id, async move { ok(c.pause(&run).await) }),
            Command::Stop { run } => self.later(conn, id, async move { ok(c.stop(&run).await) }),
            Command::Resume { run } => {
                self.later(conn, id, async move { ok(c.resume(&run).await) })
            }
            _ => Some(Err("not a conductor command".into())),
        }
    }

    fn later(
        &self,
        conn: u64,
        id: u64,
        fut: impl Future<Output = Result<Value, String>> + 'static,
    ) -> Option<Result<Value, String>> {
        let tx = self.tx.clone();
        tokio::task::spawn_local(async move {
            let r = fut.await;
            tx.send(Msg::Reply(conn, id, r)).ok();
        });
        None
    }

    /// Snapshot of Fleet, Attention or Settings; the deltas follow from `notice`.
    fn subscribe_feed(&mut self, conn: u64, topic: Topic) -> Result<Value, String> {
        let c = self
            .cond
            .as_ref()
            .ok_or_else(|| no_conductor(&format!("topic {topic:?}")))?;
        let state = match &topic {
            Topic::Fleet => State::Fleet(c.fleet()),
            Topic::Attention => State::Attention(c.attention()),
            Topic::Settings => State::Settings(c.settings()),
            Topic::Session(_) => return Err("a session topic is not a feed".into()),
        };
        let feed = self.feeds.entry(topic.clone()).or_default();
        if !feed.subs.contains(&conn) {
            feed.subs.push(conn);
        }
        let seq = Seq(feed.seq);
        self.deliver(conn, Event::Snapshot { topic, seq, state });
        Ok(Value::Null)
    }

    /// Sends one conductor change to the subscribers of its topic. A full subscriber loses the
    /// delta and its subscription and is told `Lagged`, as with session entries.
    fn notice(&mut self, n: Notice) {
        let (topic, change) = match n {
            Notice::Task(run, task) => (Topic::Fleet, Change::Task { run, task }),
            Notice::Attention(i) => (Topic::Attention, Change::Attention(i)),
            Notice::Resolved(r) => (Topic::Attention, Change::Resolved(r)),
            Notice::Settings(v) => (Topic::Settings, Change::Settings(v)),
        };
        let feed = self.feeds.entry(topic.clone()).or_default();
        feed.seq += 1;
        let seq = Seq(feed.seq);
        let conns = &self.conns;
        feed.subs.retain(|c| {
            let Some(conn) = conns.get(c) else {
                return false;
            };
            let ev = Event::Delta {
                topic: topic.clone(),
                seq,
                change: change.clone(),
            };
            match conn.tx.try_send(ev) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    conn.later(Event::Lagged {
                        topic: topic.clone(),
                    });
                    false
                }
                Err(TrySendError::Closed(_)) => false,
            }
        });
    }

    fn submit(&mut self, conn: u64, id: &SessionId, text: String) -> Result<Value, String> {
        let slot = self.slots.get(id).ok_or("no such session")?;
        if slot.phase == Phase::Running {
            return Err(format!("busy: {} is running a turn", id.0));
        }
        let ws = workspace_of(&slot.entries).ok_or("corrupt: the log has no session record")?;
        self.spawn_turn(id.clone(), ws, Act::Submit(text), None, Some(conn));
        Ok(Value::Null)
    }

    fn new_session(
        &mut self,
        conn: u64,
        cmd_id: u64,
        builder: &str,
        workspace: String,
    ) -> Option<Result<Value, String>> {
        if builder != self.cfg.builder.name {
            return Some(Err(format!("unknown builder: {builder}")));
        }
        if !Path::new(&workspace).is_dir() {
            return Some(Err(format!("not a directory: {workspace}")));
        }
        self.made += 1;
        let seed = format!("{:?}{}", std::time::SystemTime::now(), self.made);
        let hex = blake3::hash(seed.as_bytes()).to_hex();
        let id = SessionId(format!("s{}", hex.chars().take(12).collect::<String>()));
        self.slots
            .insert(id.clone(), Slot::new(Vec::new(), Phase::Running));
        // The reply waits for the start entries to be on disk, so a following Submit finds a ready session.
        self.spawn_turn(id, workspace, Act::Open, Some((conn, cmd_id)), None);
        None
    }

    fn subscribe(&mut self, conn: u64, id: &SessionId, from: Option<Seq>) -> Result<Value, String> {
        let slot = self.slots.get_mut(id).ok_or("no such session")?;
        let n = slot.entries.len();
        let skip = from.map_or(0, |f| usize::try_from(f.0).unwrap_or(n)).min(n);
        let state = State::Session(slot.entries.iter().skip(skip).cloned().collect());
        if !slot.subs.contains(&conn) {
            slot.subs.push(conn);
        }
        let topic = Topic::Session(id.clone());
        let seq = Seq(n as u64);
        self.deliver(conn, Event::Snapshot { topic, seq, state });
        Ok(Value::Null)
    }
}

/// Runs one turn on `live`, opening the session first when it is not open yet. With no `text`
/// it only opens (a new session writes its start entries; an old one recovers its open calls).
async fn run_turn<S: Store, M: Model, C: Cell>(
    cfg: &HostCfg<S, M, C>,
    id: &SessionId,
    live: &mut Option<Session<S, M, C>>,
    workspace: String,
    act: Act,
    (tools, sink): (Rc<Toolbox>, Sink),
    cancel: &Cancel,
) -> Result<TurnEnd, Error> {
    if live.is_none() {
        let ports = Ports {
            sleep: crate::model::tokio_sleep(),
            store: cfg.store.clone(),
            model: cfg.model.clone(),
            cell: Rc::new((cfg.make_cell)(Path::new(&workspace))),
        };
        let env = {
            let (w, net, sb) = (workspace.clone(), cfg.net.clone(), cfg.sandbox.clone());
            move || env_text(Path::new(&w), &net, &sb)
        };
        let (builder, params) = (cfg.builder.clone(), cfg.params.clone());
        let s = Session::open_with(
            id.clone(),
            ports,
            tools,
            builder,
            params,
            workspace,
            env,
            Some(sink),
        )
        .await;
        *live = Some(s?);
    }
    match (live.as_mut(), act) {
        (Some(s), Act::Submit(t)) => s.run(Some(t), cancel).await,
        (Some(s), Act::Use(tool)) => s
            .use_tool(&tool)
            .await
            .map(|()| TurnEnd::Done)
            .map_err(Error::NotFound),
        _ => Ok(TurnEnd::Done),
    }
}

/// What a session task does once the session is open.
enum Act {
    /// Only open it (a new session writes its start entries).
    Open,
    Submit(String),
    /// A human's `/use`: load a deferred tool.
    Use(String),
}

/// The host tools an actor gives its sessions, and the MCP servers it starts for them.
pub struct Tooling {
    /// App tools and the gate; MCP tools are added as their servers start.
    pub toolbox: Toolbox,
    pub mcp: Vec<ServerConfig>,
    /// An empty directory outside every workspace: MCP servers run there (and spool there for a
    /// session without a workspace directory).
    pub dir: std::path::PathBuf,
    /// Bounds a server's start and each call.
    pub limit: Duration,
}

/// Starts the approved MCP servers; asks the human (attention, a `Config` effect) for the
/// others when a conductor is there, and starts each one the human allows. An answer is logged in
/// [`conductor::HOST_LOG`], where the next start finds it.
async fn start_mcp<S: Store + 'static, M: Model + 'static, C: Cell + 'static>(
    store: Rc<S>,
    cond: Option<Conductor<S, M, C>>,
    tools: Rc<RefCell<Toolbox>>,
    t: Tooling,
) {
    let host = SessionId(conductor::HOST_LOG.into());
    let log = store.read(&host, Seq(0)).await.unwrap_or_default();
    let (Ok(spawn), Ok(())) = (
        HostSpawn::new(t.dir.join("mcp-cwd")),
        std::fs::create_dir_all(&t.dir),
    ) else {
        return;
    };
    let spool = Rc::new(log10_cell::Tools::new(
        &t.dir,
        "out",
        log10_cell::Shell::detect(),
    ));
    for cfg in t.mcp {
        let hash = cfg.hash();
        let effect = mcp_effect(&cfg.name, &hash);
        let mut ok = approved(&log, &effect);
        if !ok && let Some(c) = &cond {
            let summary = format!(
                "start MCP server {} ({})",
                cfg.name,
                cfg.command.as_deref().unwrap_or("?")
            );
            let grant = c.ask_host(effect.clone(), summary).await;
            ok = grant.is_ok_and(|g| g.redeem(&effect).is_ok());
        }
        if !ok {
            continue;
        }
        let (name, desc) = (cfg.name.clone(), cfg.description.clone());
        let approved = std::collections::BTreeSet::from([hash]);
        let Ok(server) = McpServer::start(cfg, &approved, &spawn, t.limit).await else {
            continue;
        };
        let mut tb = tools.borrow_mut();
        tb.registry.group(&name, &desc);
        for tool in server.host_tools(&spool, t.limit) {
            drop(tb.registry.add(tool));
        }
    }
}

/// The effect a human approves to start a server with this config.
pub fn mcp_effect(name: &str, hash: &str) -> Effect {
    Effect::Config {
        key: format!("mcp:{name}:{hash}"),
    }
}

/// The latest human answer about `effect` in `log` allowed it for longer than one start: a Once
/// answer was spent on the start it was given for.
fn approved(log: &[Entry], effect: &Effect) -> bool {
    let key = effect.key();
    let last = log.iter().rev().find_map(|e| match e {
        Entry::Admin(Admin::Answer { answer, key: k }) if *k == key => Some(answer),
        _ => None,
    });
    last.is_some_and(|a| a.choice == Choice::Allow && a.scope != Scope::Once)
}

mod admin;
mod fork;

#[cfg(test)]
mod tests;
