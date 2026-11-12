//! One session: the loop that turns user input into model rounds and tool runs (design §3.4-§3.6).
//!
//! The log (via `Store`) is the only truth; `entries` mirrors it. Everything the model sees comes
//! from `log10_kernel::project`; the request is sent through `Model::send` (the one `encode`).

use crate::cell::{Cell, Output};
use crate::error::{Error, ModelError};
use crate::model::{Event as ModelEvent, Model, Settings, Sleep, missing, with_retry, within};
use crate::prompt::Builder;
use crate::store::Store;
use crate::tools::{HostTool, Toolbox, connector, text as out_text};
use futures_util::future::join_all;
use log10_kernel::batch::{self, Access};
use log10_kernel::catalog::{self, Catalog};
use log10_kernel::compact::compact_at;
use log10_kernel::entry::{Admin, Blob, Call, Entry, Outcome, Source, Usage};
use log10_kernel::policy::{Class, Effect};
use log10_kernel::project::{Message, Part, Request, Role, project};
use log10_kernel::recover::{Recovery, recover};
use log10_kernel::taint::{Taint, taint};
use log10_proto::{Seq, SessionId, TurnEnd};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::watch;

/// Failed stop-checks that send the model back to work; the next failure ends the turn.
const STOP_CHECK_RETRIES: u32 = 3;
const SUMMARY_PROMPT: &str = "Summarize this session so you can continue it from the summary alone: the goal, what you did and learned, the current state, and what remains. Facts only. Do not call tools.";
const SUMMARY_RETRY: &str = "Your last reply had no text. Write the session summary now as plain text, with no tool calls: the goal, what you did and learned, the current state, and what remains.";
/// How long a cell gets to stop its calls after a cancel before they are closed as unknown.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// Cooperative cancel for one session. Cloneable; `fire` is non-blocking.
#[derive(Clone)]
pub struct Cancel(Rc<watch::Sender<bool>>);

impl Cancel {
    pub fn new() -> Self {
        Self(Rc::new(watch::channel(false).0))
    }
    pub fn fire(&self) {
        self.0.send_replace(true);
    }
    pub fn reset(&self) {
        self.0.send_replace(false);
    }
    fn is_fired(&self) -> bool {
        *self.0.borrow()
    }
    async fn fired(&self) {
        let mut rx = self.0.subscribe();
        if rx.wait_for(|v| *v).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl Default for Cancel {
    fn default() -> Self {
        Self::new()
    }
}

/// What a session tells its host as it works.
pub enum Published<'a> {
    /// An entry was appended at this position.
    Entry(Seq, &'a Entry),
    /// A piece of the answer being streamed (screen only; the log gets the finished entry).
    Text(&'a str),
}

/// Called with everything a session publishes (the actor fans it out).
pub type Sink = Rc<dyn Fn(&SessionId, Published<'_>)>;

/// Per-session model parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Params {
    pub settings: Settings,
    /// Context window in tokens.
    pub window: u64,
    /// Price-tier boundary in input tokens, if the model has one.
    pub tier_boundary: Option<u64>,
}

/// Ports a session runs on. `Rc` because a host runs on one `current_thread` runtime.
pub struct Ports<S, M, C> {
    pub store: Rc<S>,
    pub model: Rc<M>,
    pub cell: Rc<C>,
    /// The timer for retry backoff and the cancel grace (`model::tokio_sleep` on a tokio host).
    pub sleep: Sleep,
}

impl<S, M, C> Clone for Ports<S, M, C> {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            model: self.model.clone(),
            cell: self.cell.clone(),
            sleep: self.sleep.clone(),
        }
    }
}

/// What the Builder's stop-check said when the last turn ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Check {
    /// It did not run: the Builder has none, or the turn ended another way.
    #[default]
    NotRun,
    Passed,
    /// It kept failing and the turn ended anyway (`TurnEnd::Done`).
    GaveUp,
}

pub struct Session<S, M, C> {
    pub id: SessionId,
    ports: Ports<S, M, C>,
    builder: Builder,
    pub params: Params,
    workspace: String,
    entries: Vec<Entry>,
    /// Model-facing bodies kept for requests; cleared at a compaction.
    blobs: HashMap<Blob, Vec<u8>>,
    sink: Option<Sink>,
    /// Every call id in the log, so a new id can be made unique.
    ids: HashSet<String>,
    /// Bytes appended since the last Assistant entry (its usage does not include them).
    tail_bytes: u64,
    /// A compaction failed this turn; do not try again until the next turn.
    compact_off: bool,
    check: Check,
    grace: Duration,
    /// Host tools (app and MCP) and who decides their effects.
    tools: Rc<Toolbox>,
    /// Their catalog under the Builder's `tooling`; fixed while the Builder is.
    catalog: Catalog,
}

/// Where one call goes, decided before its batch runs.
enum Plan {
    Cell,
    /// The tool, its arguments, and whether naming it loaded it (an exact deferred name).
    Host(Rc<dyn HostTool>, Value, bool),
    /// A `tool_search` answer (it may load tools).
    Search(String),
    Refuse(String),
}

struct Streamed {
    text: String,
    reasoning: Vec<String>,
    calls: Vec<Call>,
    usage: Usage,
}

/// How one call of a batch ended.
enum Ran {
    NotStarted,
    /// Still running when the cancel grace ran out.
    Hung,
    /// The result, and whether a cancel had fired when it arrived (= it was interrupted).
    Done(Result<Output, Error>, bool),
}

fn call_access(c: &Call) -> Access {
    batch::access(&c.name)
}

fn total_input(u: &Usage) -> u64 {
    u.input + u.cache_read + u.cache_write
}

/// Reasoning since the last Summary that a model other than `model` produced.
fn foreign_reasoning(entries: &[Entry], model: &str) -> bool {
    entries
        .iter()
        .rev()
        .take_while(|e| !matches!(e, Entry::Summary { .. }))
        .any(|e| matches!(e, Entry::Assistant { reasoning, model: m, .. } if !reasoning.is_empty() && m != model))
}

fn part_bytes(p: &Part, size: &dyn Fn(&Blob) -> usize) -> usize {
    match p {
        Part::Text(t) => t.len(),
        Part::Reasoning(b) | Part::Result { body: b, .. } => size(b),
        Part::Call(c) => c.name.len() + c.input.to_string().len(),
    }
}

fn message_bytes(m: &Message, size: &dyn Fn(&Blob) -> usize) -> usize {
    m.parts.iter().map(|p| part_bytes(p, size)).sum()
}

fn bytes(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The tool index the log last showed: a Host observation that is one, or the tail of the
/// first message (`<env>`), or empty.
fn last_index(entries: &[Entry]) -> &str {
    let head = catalog::INDEX_HEAD;
    let later = entries.iter().rev().find_map(|e| match e {
        Entry::Observation {
            source: Source::Host,
            text,
        } if text.starts_with(head) => Some(text.as_str()),
        _ => None,
    });
    let first = || match entries.first() {
        Some(Entry::User { text }) => text.find(head).and_then(|i| text.get(i..)),
        _ => None,
    };
    later.or_else(first).unwrap_or_default()
}

/// The status, model text and display text of a finished call.
fn judge(o: Output) -> (Outcome, String, Option<String>) {
    let bad = o.exit.is_some_and(|x| x != 0) || o.model.starts_with("error:");
    let status = if bad { Outcome::Error } else { Outcome::Ok };
    (status, o.model, o.display)
}

impl<S: Store, M: Model, C: Cell> Session<S, M, C> {
    /// Opens the session's log, or creates it with `env_entry` as its first entry. Calls left
    /// without a Result by a crash are recovered (design §3.3): reads re-run, the rest are closed
    /// as "outcome unknown" and never re-executed. The Builder, model and `workspace` are recorded
    /// as an `Admin::Session` entry unless the latest one already says the same.
    pub async fn open(
        id: SessionId,
        ports: Ports<S, M, C>,
        builder: Builder,
        params: Params,
        workspace: String,
        env_entry: impl FnOnce() -> String,
        sink: Option<Sink>,
    ) -> Result<Self, Error> {
        let tools = Rc::new(Toolbox::default());
        Self::open_with(
            id, ports, tools, builder, params, workspace, env_entry, sink,
        )
        .await
    }

    /// `open` with host tools (an embedding app's own tools, MCP tools). Their index (design 3.4)
    /// follows the `<env>` text of a new session; the tools array stays fixed for the session.
    #[allow(
        clippy::too_many_arguments,
        reason = "one constructor, all parts required"
    )]
    pub async fn open_with(
        id: SessionId,
        ports: Ports<S, M, C>,
        tools: Rc<Toolbox>,
        builder: Builder,
        params: Params,
        workspace: String,
        env_entry: impl FnOnce() -> String,
        sink: Option<Sink>,
    ) -> Result<Self, Error> {
        let catalog = tools.registry.catalog(&builder.tooling);
        let entries = ports.store.read(&id, Seq(0)).await?;
        let fresh = entries.is_empty();
        let mut ids = HashSet::new();
        for e in &entries {
            if let Entry::Assistant { calls, .. } = e {
                ids.extend(calls.iter().map(|c| c.id.clone()));
            }
        }
        let mut s = Self {
            id,
            ports,
            builder,
            params,
            workspace,
            entries,
            blobs: HashMap::new(),
            sink,
            ids,
            tail_bytes: 0,
            compact_off: false,
            check: Check::NotRun,
            grace: CANCEL_GRACE,
            tools,
            catalog,
        };
        if fresh {
            let mut text = env_entry();
            let index = catalog::index(&s.catalog, s.builder.tooling.index_budget);
            if !index.is_empty() {
                text = format!("{text}\n{index}");
            }
            s.push(Entry::User { text }).await?;
        } else {
            s.tail_bytes = s.measure_tail().await;
            s.recover().await?;
            // The tools changed since the index was written (a server approved, config edited):
            // the new index is appended; the first message is never rewritten.
            let index = catalog::index(&s.catalog, s.builder.tooling.index_budget);
            if !index.is_empty() && last_index(&s.entries) != index {
                let text = index;
                s.push(Entry::Observation {
                    source: Source::Host,
                    text,
                })
                .await?;
            }
        }
        s.record_config().await?;
        Ok(s)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The stop-check's answer at the end of the last turn.
    pub fn check(&self) -> Check {
        self.check
    }

    /// Reads the log again, for entries another writer appended (a message from a peer).
    pub async fn refresh(&mut self) -> Result<(), Error> {
        self.entries = self.ports.store.read(&self.id, Seq(0)).await?;
        self.tail_bytes = self.measure_tail().await;
        Ok(())
    }

    /// Switches Builder and model; the change is recorded in the log.
    pub async fn switch(&mut self, builder: Builder, params: Params) -> Result<(), Error> {
        self.catalog = self.tools.registry.catalog(&builder.tooling);
        self.builder = builder;
        self.params = params;
        self.record_config().await
    }

    async fn record_config(&mut self) -> Result<(), Error> {
        let (b, m, w) = (
            &self.builder.name,
            &self.params.settings.model,
            &self.workspace,
        );
        let same = self.entries.iter().rev().find_map(|e| match e {
            Entry::Admin(Admin::Session {
                builder,
                model,
                workspace,
            }) => Some(builder == b && model == m && workspace == w),
            _ => None,
        });
        if same == Some(true) {
            return Ok(());
        }
        let admin = Admin::Session {
            builder: b.clone(),
            model: m.clone(),
            workspace: w.clone(),
        };
        self.push(Entry::Admin(admin)).await.map(drop)
    }

    /// Bytes of the entries after the last Assistant (or Summary) of a log read from the store.
    async fn measure_tail(&self) -> u64 {
        let (mut n, mut blobs) = (0, Vec::new());
        for e in self.entries.iter().rev() {
            match e {
                Entry::Assistant { .. } => break,
                Entry::Summary { text } => {
                    n += bytes(text.len());
                    break;
                }
                Entry::User { text } | Entry::Observation { text, .. } => n += bytes(text.len()),
                Entry::Result { body, .. } => blobs.push(*body),
                Entry::Admin(_) => {}
            }
        }
        for b in blobs {
            n += self
                .ports
                .store
                .get_blob(&b)
                .await
                .map_or(0, |v| bytes(v.len()));
        }
        n
    }

    /// Tokens the next request will carry: the last round's prompt and answer, plus what was
    /// appended since (about 4 bytes a token).
    fn estimate(&self) -> u64 {
        let last = self
            .entries
            .iter()
            .rev()
            .take_while(|e| !matches!(e, Entry::Summary { .. }))
            .find_map(|e| match e {
                Entry::Assistant { usage, .. } => Some(total_input(usage) + usage.output),
                _ => None,
            });
        last.unwrap_or(0) + self.tail_bytes / 4
    }

    async fn push(&mut self, e: Entry) -> Result<Seq, Error> {
        let seq = match self.ports.store.append(&self.id, &e).await {
            Ok(seq) if usize::try_from(seq.0).ok() == Some(self.entries.len()) => seq,
            // A failed append may still have written the entry (the sync failed), and a wrong
            // position means memory is behind: either way memory follows the journal again.
            r => {
                let had = self.entries.len();
                let reread = self.refresh().await;
                if let Some(tx) = &self.sink {
                    for (i, x) in self.entries.iter().enumerate().skip(had) {
                        tx(&self.id, Published::Entry(Seq(i as u64), x));
                    }
                }
                let seq = r?;
                reread?;
                return Ok(seq);
            }
        };
        if let Some(tx) = &self.sink {
            tx(&self.id, Published::Entry(seq, &e));
        }
        match &e {
            Entry::User { text } | Entry::Observation { text, .. } => {
                self.tail_bytes += bytes(text.len());
            }
            Entry::Summary { text } => self.tail_bytes = bytes(text.len()),
            Entry::Assistant { .. } => self.tail_bytes = 0,
            Entry::Result { .. } | Entry::Admin(_) => {}
        }
        self.entries.push(e);
        Ok(seq)
    }

    async fn recover(&mut self) -> Result<(), Error> {
        for (c, how) in recover(&self.entries, call_access) {
            match how {
                Recovery::Unknown => {
                    let msg = "error: outcome unknown: the host stopped before this call finished. It was not re-run; check the current state before repeating it.";
                    self.commit(&c, Outcome::Error, msg.to_owned(), None)
                        .await?;
                }
                // One at a time, so Results land in call order.
                Recovery::Retry => {
                    self.exec(std::slice::from_ref(&c), &Cancel::new()).await?;
                }
            }
        }
        Ok(())
    }

    /// Appends `input` (if any) and runs rounds until the model stops calling tools.
    pub async fn run(&mut self, input: Option<String>, cancel: &Cancel) -> Result<TurnEnd, Error> {
        self.compact_off = false;
        self.check = Check::NotRun;
        let r = self.turn(input, cancel).await;
        if let Err(e) = &r {
            drop(
                self.push(Entry::Observation {
                    source: Source::Host,
                    text: format!("turn failed: {e}"),
                })
                .await,
            );
        }
        r
    }

    async fn turn(&mut self, input: Option<String>, cancel: &Cancel) -> Result<TurnEnd, Error> {
        let fresh = input.is_some();
        if let Some(text) = input {
            // Compact before the message enters the log, so the model reads it verbatim after.
            let go = !cancel.is_fired() && self.maybe_compact(cancel, text.len()).await?;
            self.push(Entry::User { text }).await?;
            if !go {
                return self.cancelled().await;
            }
        }
        self.drive(cancel, fresh).await
    }

    async fn cancelled(&mut self) -> Result<TurnEnd, Error> {
        drop(self.ports.cell.cancel().await);
        self.push(Entry::Observation {
            source: Source::Host,
            text: "turn cancelled by the user".into(),
        })
        .await?;
        Ok(TurnEnd::Cancelled)
    }

    /// `skip_compact`: the first round of a turn follows a compaction check made just before the
    /// new user message was appended.
    async fn drive(&mut self, cancel: &Cancel, mut skip_compact: bool) -> Result<TurnEnd, Error> {
        let (mut failed_checks, mut shrunk) = (0, false);
        loop {
            if cancel.is_fired() || (!skip_compact && !self.maybe_compact(cancel, 0).await?) {
                return self.cancelled().await;
            }
            skip_compact = false;
            let req = project(&self.entries, &self.builder.cfg_with(&self.catalog));
            let s = match self.stream(&req, cancel, true, &HashMap::new()).await {
                Ok(Some(s)) => s,
                Ok(None) => return self.cancelled().await,
                // The estimate was too low or the window is not what we think: shrink, once.
                Err(Error::Model(ModelError::ContextLength(_))) if !shrunk => {
                    shrunk = true;
                    if !self.compact(cancel, true).await? {
                        return self.cancelled().await;
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            shrunk = false;
            let calls = self.unique_ids(s.calls);
            let mut reasoning = Vec::new();
            for r in &s.reasoning {
                reasoning.push(self.put(r.as_bytes()).await?);
            }
            self.push(Entry::Assistant {
                text: s.text,
                reasoning,
                calls: calls.clone(),
                usage: s.usage,
                model: self.params.settings.model.clone(),
            })
            .await?;
            if !calls.is_empty() {
                let ended = self.exec(&calls, cancel).await?;
                if cancel.is_fired() {
                    return self.cancelled().await;
                }
                if ended || self.ports.cell.finished() {
                    return Ok(TurnEnd::Done);
                }
                continue;
            }
            let Some(cmd) = self.builder.stop_check.clone() else {
                return Ok(TurnEnd::Done);
            };
            let cell = self.ports.cell.clone();
            let args = json!({"command": cmd});
            // The check is a command like any other: unconfined, it needs its own grant.
            if let Some(e) = cell.effect("bash", &args) {
                let g = self.tools.authorize(e.clone(), taint(&self.entries)).await;
                if g.ok().and_then(|g| g.redeem(&e).ok()).is_none() {
                    let text = format!("stop-check `{cmd}` was not allowed; it did not run");
                    let source = Source::Host;
                    self.push(Entry::Observation { source, text }).await?;
                    return Ok(TurnEnd::Done);
                }
            }
            let (run, grace) = (cell.run("bash", &args), self.grace);
            tokio::pin!(run);
            let out = tokio::select! {
                o = &mut run => o,
                () = cancel.fired() => {
                    // Let the cell stop the process before the call is dropped.
                    drop(cell.cancel().await);
                    drop(within(&self.ports.sleep, grace, &mut run).await);
                    return self.cancelled().await;
                }
            };
            let text = match out {
                Ok(o) if o.exit == Some(0) => {
                    self.check = Check::Passed;
                    return Ok(TurnEnd::Done);
                }
                Ok(o) => format!("stop-check `{cmd}` failed:\n{}", o.model),
                Err(e) => format!("stop-check `{cmd}` could not run: {e}"),
            };
            self.push(Entry::Observation {
                source: Source::Host,
                text,
            })
            .await?;
            if failed_checks >= STOP_CHECK_RETRIES {
                self.check = Check::GaveUp;
                return Ok(TurnEnd::Done);
            }
            failed_checks += 1;
        }
    }

    /// Gives every call an id that is non-empty and unused in the log, so Results pair with
    /// their own call (a provider may send no id, or reuse one).
    fn unique_ids(&mut self, mut calls: Vec<Call>) -> Vec<Call> {
        for c in &mut calls {
            if !c.id.is_empty() && self.ids.insert(c.id.clone()) {
                continue;
            }
            let mut n = self.ids.len();
            loop {
                n += 1;
                let id = format!("call_{n}");
                if self.ids.insert(id.clone()) {
                    c.id = id;
                    break;
                }
            }
        }
        calls
    }

    /// Stores a body the model will read again, and keeps it for the next requests.
    async fn put(&mut self, bytes: &[u8]) -> Result<Blob, Error> {
        let b = self.ports.store.put_blob(bytes).await?;
        self.blobs.insert(b, bytes.to_vec());
        Ok(b)
    }

    /// Loads into `blobs` every body `req` refers to (except those in `extra`).
    async fn fetch(&mut self, req: &Request, extra: &HashMap<Blob, Vec<u8>>) -> Result<(), Error> {
        let have = |b: &Blob| (self.blobs.contains_key(b) || extra.contains_key(b)).then(Vec::new);
        for b in missing(req, &have) {
            let bytes = self.ports.store.get_blob(&b).await?;
            self.blobs.insert(b, bytes);
        }
        Ok(())
    }

    /// Sends and collects the answer. `live`: pass text to the sink as it arrives. `extra`:
    /// bodies for blobs that are not in the store. `Ok(None)` = cancelled.
    async fn stream(
        &mut self,
        req: &Request,
        cancel: &Cancel,
        live: bool,
        extra: &HashMap<Blob, Vec<u8>>,
    ) -> Result<Option<Streamed>, Error> {
        self.fetch(req, extra).await?;
        let blobs = &self.blobs;
        let resolve = |b: &Blob| extra.get(b).or_else(|| blobs.get(b)).cloned();
        let (model, settings, resolve) = (&*self.ports.model, &self.params.settings, &resolve);
        let sleep = &self.ports.sleep;
        let seed = self.entries.len() as u64;
        let sent = tokio::select! {
            r = with_retry(seed, sleep, move || model.send(req, settings, resolve)) => r,
            () = cancel.fired() => return Ok(None),
        };
        let mut rx = sent?;
        let mut out = Streamed {
            text: String::new(),
            reasoning: Vec::new(),
            calls: Vec::new(),
            usage: Usage::default(),
        };
        loop {
            let item = tokio::select! {
                i = rx.recv() => i,
                () = cancel.fired() => return Ok(None),
            };
            match item {
                None | Some(Ok(ModelEvent::Stop(_))) => return Ok(Some(out)),
                Some(Err(e)) => return Err(e.into()),
                Some(Ok(ModelEvent::Text(t))) => {
                    if let (true, Some(tx)) = (live, &self.sink) {
                        tx(&self.id, Published::Text(&t));
                    }
                    out.text.push_str(&t);
                }
                Some(Ok(ModelEvent::Reasoning(r))) => out.reasoning.push(r),
                Some(Ok(ModelEvent::Call(c))) => out.calls.push(c),
                Some(Ok(ModelEvent::Usage(u))) => out.usage = u,
            }
        }
    }

    /// Compacts when the next request is estimated to reach the threshold (`extra` = bytes about
    /// to be appended) or the model changed under reasoning it cannot read. `Ok(false)` =
    /// cancelled meanwhile.
    async fn maybe_compact(&mut self, cancel: &Cancel, extra: usize) -> Result<bool, Error> {
        let p = &self.params;
        let est = self.estimate() + bytes(extra) / 4;
        let due = p.window > 0 && est >= compact_at(p.window, p.tier_boundary);
        let switched = foreign_reasoning(&self.entries, &p.settings.model);
        if self.compact_off || !(due || switched) {
            return Ok(true);
        }
        self.compact(cancel, false).await
    }

    /// Asks the model for a summary and appends it. The request is the normal projection plus
    /// one instruction, cut down to fit: the largest tool outputs become a one-line trace, then
    /// the oldest messages are left out (the log itself is never rewritten). A reply without
    /// text is asked for once more; if that fails too, the turn goes on uncompacted. `forced`:
    /// the provider refused the context, so aim well below the estimate.
    async fn compact(&mut self, cancel: &Cancel, forced: bool) -> Result<bool, Error> {
        let strip = foreign_reasoning(&self.entries, &self.params.settings.model);
        let window = self.params.window;
        let mut budget = if window > 0 {
            window.saturating_mul(85) / 100
        } else {
            u64::MAX
        };
        if forced {
            budget = budget.min(self.estimate() / 2);
        }
        let (mut ask, mut shrinks) = (SUMMARY_PROMPT, 0);
        for _ in 0..4 {
            let (req, extra, tokens) = self.summary_request(strip, budget, ask).await?;
            let s = match self.stream(&req, cancel, false, &extra).await {
                Ok(Some(s)) => s,
                Ok(None) => return Ok(false),
                Err(Error::Model(ModelError::ContextLength(_))) if shrinks < 2 => {
                    shrinks += 1;
                    budget = budget.min(tokens) / 2;
                    continue;
                }
                Err(e) => return Err(e),
            };
            if !s.text.trim().is_empty() {
                self.push(Entry::Summary { text: s.text }).await?;
                self.blobs.clear();
                return Ok(true);
            }
            if ask == SUMMARY_RETRY {
                break;
            }
            ask = SUMMARY_RETRY;
        }
        self.compact_off = true;
        Ok(true)
    }

    /// The summary request, cut down to `budget` tokens, with the bodies of its traces and its
    /// size in tokens.
    async fn summary_request(
        &mut self,
        strip_reasoning: bool,
        budget: u64,
        ask: &str,
    ) -> Result<(Request, HashMap<Blob, Vec<u8>>, u64), Error> {
        let mut req = project(&self.entries, &self.builder.cfg_with(&self.catalog));
        if strip_reasoning {
            for m in &mut req.messages {
                m.parts.retain(|x| !matches!(x, Part::Reasoning(_)));
            }
        }
        let mut extra = HashMap::new();
        self.fetch(&req, &extra).await?;
        let blobs = &self.blobs;
        let size = |b: &Blob| blobs.get(b).map_or(0, Vec::len);
        let tools = serde_json::to_string(&req.tools).map_or(0, |s| s.len());
        let msgs: usize = req.messages.iter().map(|m| message_bytes(m, &size)).sum();
        let mut total = req.system.len() + tools + msgs;
        let limit = usize::try_from(budget.saturating_mul(4)).unwrap_or(usize::MAX);
        if total > limit {
            // (size, uses) of each distinct tool output; the largest become traces first.
            let mut outputs: HashMap<Blob, (usize, usize)> = HashMap::new();
            for p in req.messages.iter().flat_map(|m| &m.parts) {
                if let Part::Result { body, .. } = p {
                    outputs.entry(*body).or_insert((size(body), 0)).1 += 1;
                }
            }
            let mut order: Vec<_> = outputs.into_iter().collect();
            order.sort_by_key(|(_, (n, _))| Reverse(*n));
            let mut swaps = HashMap::new();
            for (b, (n, uses)) in order {
                let trace = format!("[output omitted: {n} bytes]");
                if total <= limit || trace.len() >= n {
                    break;
                }
                total -= uses * (n - trace.len());
                let nb = Blob::of(trace.as_bytes());
                extra.insert(nb, trace.into_bytes());
                swaps.insert(b, nb);
            }
            for p in req.messages.iter_mut().flat_map(|m| m.parts.iter_mut()) {
                if let Part::Result { body, .. } = p
                    && let Some(nb) = swaps.get(body)
                {
                    *body = *nb;
                }
            }
            // Still too big: summarise a shorter tail. Message 0 is `<env>`.
            while total > limit && req.messages.len() > 2 {
                let m = req.messages.remove(1);
                total = total.saturating_sub(message_bytes(&m, &size));
            }
            while req.messages.get(1).is_some_and(|m| m.role == Role::Tool) {
                req.messages.remove(1);
            }
        }
        req.messages.push(Message {
            role: Role::User,
            parts: vec![Part::Text(ask.into())],
        });
        Ok((req, extra, bytes(total) / 4))
    }

    /// Where a call goes (design 3.4): the Builder's cell tools, direct host tools, and deferred
    /// ones named exactly (that loads them); `tool_call` resolves to the real tool first, so the
    /// gate and the log of effects see the real name. Hidden and masked names stay unknown.
    fn plan(&self, c: &Call, loaded: &BTreeSet<String>) -> Plan {
        let cat = &self.catalog;
        let unknown = |n: &str| Plan::Refuse(format!("error: unknown tool `{n}`"));
        if c.name == catalog::SEARCH && cat.bridged() {
            let schemas = if self.ports.model.search_schemas() {
                catalog::SEARCH_SCHEMAS
            } else {
                0
            };
            return Plan::Search(catalog::search_call(cat, &c.input, schemas));
        }
        let (name, args) = if c.name == catalog::CALL && cat.bridged() {
            match catalog::bridge_call(cat, loaded, &c.input) {
                Ok(x) => x,
                Err(e) => return Plan::Refuse(format!("error: {e}")),
            }
        } else {
            (c.name.clone(), c.input.clone())
        };
        if let Some(t) = self.tools.registry.get(&name) {
            return match catalog::resolve(cat, loaded, &name) {
                Err(e) => Plan::Refuse(format!("error: {e}")),
                // The model never saw this schema: a mistake comes back with it.
                Ok((s, true)) => match catalog::check_args(s, &args) {
                    Err(e) => Plan::Refuse(format!("error: {e}")),
                    Ok(()) => Plan::Host(t.clone(), args, true),
                },
                Ok((_, false)) => Plan::Host(t.clone(), args, false),
            };
        }
        let shown = self.builder.tools.iter();
        if shown
            .filter_map(|t| t.get("name").and_then(Value::as_str))
            .any(|n| n == name)
        {
            Plan::Cell
        } else {
            unknown(&name)
        }
    }

    /// Loads a deferred tool for the rest of the session up to the next compaction (a human's
    /// `/use`). A tool the developer hid cannot be loaded.
    pub async fn use_tool(&mut self, name: &str) -> Result<(), String> {
        if !self.catalog.loadable(name) {
            return Err(format!("unknown tool `{name}`"));
        }
        let tools = vec![name.to_owned()];
        let e = Entry::Admin(Admin::Loaded { tools });
        self.push(e).await.map(drop).map_err(|e| e.to_string())
    }

    /// Runs `calls` in batches from `batch::plan`; commits results in the given order. After a
    /// cancel the cell gets `grace` to stop its calls; calls that finished keep their result,
    /// calls it interrupted are Cancelled, calls it did not stop are closed as outcome unknown.
    /// Returns whether a host tool that ends the turn succeeded.
    async fn exec(&mut self, calls: &[Call], cancel: &Cancel) -> Result<bool, Error> {
        let loaded = catalog::loaded(&self.entries);
        let plans: Vec<Plan> = calls.iter().map(|c| self.plan(c, &loaded)).collect();
        let access: Vec<Access> = calls
            .iter()
            .zip(&plans)
            .map(|(c, p)| match p {
                Plan::Cell => call_access(c),
                Plan::Host(t, ..) if t.spec().class == Class::Read => Access::Read,
                Plan::Host(..) => Access::Exclusive,
                Plan::Search(_) | Plan::Refuse(_) => Access::Read,
            })
            .collect();
        let mut ended = false;
        // Implicit loads recorded in this batch (two calls of one tool record it once).
        let mut fresh = BTreeSet::new();
        for range in batch::plan(&access) {
            let group = calls.get(range.clone()).unwrap_or_default();
            let group_plans = plans.get(range).unwrap_or_default();
            let ran: Vec<RefCell<Ran>> = group
                .iter()
                .map(|_| RefCell::new(Ran::NotStarted))
                .collect();
            let lineage = taint(&self.entries);
            if !cancel.is_fired() {
                let cell = &*self.ports.cell;
                let tools = &*self.tools;
                let ws = std::path::Path::new(&self.workspace);
                for r in &ran {
                    *r.borrow_mut() = Ran::Hung;
                }
                let jobs = group.iter().zip(group_plans).zip(&ran);
                // Nothing crosses a boundary without a grant for exactly that effect, redeemed
                // immediately before it (design 3.3).
                let gate = |name: &str, effect: Option<Effect>| {
                    let refused = format!("error: `{name}` was not allowed");
                    async move {
                        let Some(e) = effect else { return Ok(()) };
                        let g = tools.authorize(e.clone(), lineage).await;
                        g.ok().and_then(|g| g.redeem(&e).ok()).ok_or(refused)
                    }
                };
                let all = join_all(jobs.map(|((c, p), slot)| async move {
                    let r = match p {
                        Plan::Cell => match gate(&c.name, cell.effect(&c.name, &c.input)).await {
                            Ok(()) => cell.run(&c.name, &c.input).await,
                            Err(m) => Ok(out_text(m)),
                        },
                        Plan::Search(body) => Ok(out_text(body.clone())),
                        Plan::Refuse(m) => Ok(out_text(m.clone())),
                        Plan::Host(t, args, _) => match t.validate(args) {
                            Err(e) => Ok(out_text(format!("error: invalid arguments: {e}"))),
                            Ok(()) => match gate(&t.spec().name, Some(connector(t.spec()))).await {
                                Ok(()) => t.call_in(args.clone(), ws).await,
                                Err(m) => Ok(out_text(m)),
                            },
                        },
                    };
                    *slot.borrow_mut() = Ran::Done(r, cancel.is_fired());
                }));
                tokio::pin!(all);
                tokio::select! {
                    _ = &mut all => {}
                    () = cancel.fired() => {
                        let stop = async {
                            drop(cell.cancel().await);
                            (&mut all).await;
                        };
                        within(&self.ports.sleep, self.grace, stop).await;
                    }
                }
            }
            for ((c, p), r) in group.iter().zip(group_plans).zip(ran) {
                let r = r.into_inner();
                if let Plan::Host(t, _, true) = p
                    && fresh.insert(t.spec().name.clone())
                {
                    let tools = vec![t.spec().name.clone()];
                    self.push(Entry::Admin(Admin::Loaded { tools })).await?;
                }
                match (p, &r) {
                    (Plan::Search(body), _) => {
                        let tools = catalog::referenced(body);
                        if !tools.is_empty() {
                            self.push(Entry::Admin(Admin::Loaded { tools })).await?;
                        }
                    }
                    // External text: the lineage is tainted before the model can read it.
                    (Plan::Host(t, ..), Ran::Done(..) | Ran::Hung) if t.external() => {
                        let t = Taint {
                            private: false,
                            external: true,
                        };
                        self.push(Entry::Admin(Admin::Taint(t))).await?;
                    }
                    _ => {}
                }
                if let (Plan::Host(t, ..), Ran::Done(Ok(o), false)) = (p, &r)
                    && t.ends_turn()
                    && judge(o.clone()).0 == Outcome::Ok
                {
                    ended = true;
                }
                let (status, model, display) = match r {
                    Ran::Done(Ok(o), interrupted) => {
                        let (status, m, d) = judge(o);
                        (if interrupted { Outcome::Cancelled } else { status }, m, d)
                    }
                    Ran::Done(Err(e), _) => (Outcome::Error, format!("error: {e}"), None),
                    Ran::NotStarted => (
                        Outcome::Cancelled,
                        "error: cancelled before it started".to_owned(),
                        None,
                    ),
                    Ran::Hung => (
                        Outcome::Error,
                        "error: outcome unknown: the call did not stop after the cancel. It may still be running; check the current state before repeating it.".to_owned(),
                        None,
                    ),
                };
                self.commit(c, status, model, display).await?;
            }
        }
        Ok(ended)
    }

    async fn commit(
        &mut self,
        call: &Call,
        status: Outcome,
        model: String,
        display: Option<String>,
    ) -> Result<(), Error> {
        self.tail_bytes += bytes(model.len());
        let body = self.put(model.as_bytes()).await?;
        // The display body is for screens: stored, not kept in memory.
        let display = match display {
            Some(d) => Some(self.ports.store.put_blob(d.as_bytes()).await?),
            None => None,
        };
        self.push(Entry::Result {
            call: call.id.clone(),
            status,
            body,
            display,
        })
        .await
        .map(drop)
    }
}

#[cfg(feature = "native")]
mod env;
#[cfg(feature = "native")]
pub use env::env_text;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, reason = "tests")]
mod app_tests;
#[cfg(test)]
#[cfg(feature = "native")]
mod tests;
#[cfg(test)]
#[cfg(feature = "native")]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "tests"
)]
mod tool_tests;
