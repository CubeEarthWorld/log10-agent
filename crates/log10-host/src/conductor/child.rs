//! One task (§3.9): what surrounds a child session (its model with a budget cap and a 429 signal,
//! its cell read-only at the tool layer until the OS cell exists, its git worktree "書き手の分離"),
//! the driver that runs it to its end, and the report it leaves.
//!
//! The end is recorded as an `Admin::End` in the child's log before anything else is done with it:
//! that entry, not a file and not a note, is what a restart and the leader read.

use super::*;
use crate::cell::Output;
use crate::error::ModelError;
use crate::model::{Event as ModelEvent, Item, Resolve, Settings};
use crate::session::{Check, Ports, Session, env_text};
use crate::tools::{Gate, Toolbox};
use log10_kernel::entry::Source;
use log10_kernel::mandate::{Budget, Workspace};
use log10_kernel::policy::Policy;
use log10_kernel::project::{Part, Request};
use log10_kernel::taint::taint;
use log10_proto::{Mode, TurnEnd};
use serde_json::json;
use tokio::sync::mpsc::{Receiver, channel};

/// Tokens kept free for the answer when deciding whether a request fits what is left.
const OUT_RESERVE: u64 = 256;
/// What a task's prompt may carry of its predecessors: heads (1 KB each) while this much is left,
/// then references only, then a pointer to the directory.
const HEADS_MAX: usize = 4 * 1024;
const REFS_MAX: usize = 8 * 1024;
/// The text a child's log ends with when its reservation ran out.
const BUDGET_OUT: &str = "budget exhausted";

pub(super) fn child_id(run: &RunId, name: &str) -> SessionId {
    SessionId(format!("{}-{name}", run.0))
}

/// The policy of a child: the run's, in `ReadOnly` mode when the task does not write.
pub(super) fn child_policy(run: &Mandate, write: bool) -> Policy {
    let mut p = run.policy.clone();
    if !write {
        p.mode = Mode::ReadOnly;
    }
    p
}

/// The mandate of a child: the run's, with the workspace and mode cut to what the task needs.
pub(super) fn child_mandate(run: &Mandate, write: bool, tokens: u64) -> Mandate {
    let mut m = run.clone();
    m.view.workspace = if write { Workspace::Rw } else { Workspace::Ro };
    m.policy = child_policy(run, write);
    m.budget = Budget {
        tokens,
        agents: 0,
        concurrency: 0,
    };
    m
}

/// Tokens a request will carry, at about 4 bytes a token.
pub fn estimate(req: &Request, resolve: Resolve<'_>) -> u64 {
    let size = |b| resolve(b).map_or(0, |v| v.len());
    let tools = serde_json::to_string(&req.tools).map_or(0, |s| s.len());
    let msgs: usize = req
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .map(|p| match p {
            Part::Text(t) => t.len(),
            Part::Reasoning(b) | Part::Result { body: b, .. } => size(b),
            Part::Call(c) => c.name.len() + c.input.to_string().len(),
        })
        .sum();
    u64::try_from(req.system.len() + tools + msgs).unwrap_or(u64::MAX) / 4
}

/// The child's model: it never sends a request that would take the child past its reservation
/// ("予算切れ"), asks the provider for no longer an answer than the reservation has room for, and
/// tells the scheduler about 429s and successes (AIMD, §3.9).
pub struct Metered<M> {
    pub inner: Rc<M>,
    pub cap: u64,
    /// Tokens used so far (shared with the Host, which reports it).
    pub spent: Rc<Count<u64>>,
    /// Set when a request was refused because the reservation was used up.
    pub out: Rc<Count<bool>>,
    /// `false` = a 429, `true` = a request the provider accepted.
    pub note: Box<dyn Fn(bool)>,
}

impl<M: Model> Model for Metered<M> {
    async fn send(
        &self,
        req: &Request,
        settings: &Settings,
        resolve: Resolve<'_>,
    ) -> Result<Receiver<Item>, Error> {
        let input = estimate(req, resolve);
        let left = self.cap.saturating_sub(self.spent.get());
        if input.saturating_add(OUT_RESERVE) > left {
            self.out.set(true);
            return Err(ModelError::Fatal(BUDGET_OUT.into()).into());
        }
        // The answer may take what is left after the request, and no more.
        let room = u32::try_from(left - input).unwrap_or(u32::MAX);
        let settings = Settings {
            max_output: Some(settings.max_output.map_or(room, |m| m.min(room))),
            ..settings.clone()
        };
        let sent = self.inner.send(req, &settings, resolve).await;
        match &sent {
            Err(Error::Model(ModelError::RateLimited { .. })) => (self.note)(false),
            Ok(_) => (self.note)(true),
            Err(_) => {}
        }
        let mut rx = sent?;
        let (tx, out) = channel(64);
        let spent = self.spent.clone();
        // The tokens are counted before the consumer sees the item, so the next check sees them.
        tokio::task::spawn_local(async move {
            while let Some(item) = rx.recv().await {
                if let Ok(ModelEvent::Usage(u)) = &item {
                    let n = u.input + u.cache_read + u.cache_write + u.output;
                    spent.set(spent.get().saturating_add(n));
                }
                if tx.send(item).await.is_err() {
                    break;
                }
            }
        });
        Ok(out)
    }

    fn search_schemas(&self) -> bool {
        self.inner.search_schemas()
    }
}

/// A child's cell. A read-only child may read and search; everything else (write, edit, bash) is
/// refused here, and the count goes into its report.
pub struct Guard<C> {
    pub inner: C,
    pub read_only: bool,
    pub blocked: Count<u32>,
}

impl<C: Cell> Cell for Guard<C> {
    async fn run(&self, name: &str, args: &Value) -> Result<Output, Error> {
        if self.read_only && !matches!(name, "read" | "grep" | "glob") {
            self.blocked.set(self.blocked.get() + 1);
            return Ok(Output {
                model: format!(
                    "error: this task is read-only, so `{name}` is not available. Say in your report what you would have changed."
                ),
                display: None,
                exit: None,
            });
        }
        self.inner.run(name, args).await
    }

    async fn cancel(&self) -> Result<(), Error> {
        self.inner.cancel().await
    }

    /// A call `run` refuses has no effect to ask about.
    fn effect(&self, name: &str, args: &Value) -> Option<Effect> {
        if self.read_only && !matches!(name, "read" | "grep" | "glob") {
            return None;
        }
        self.inner.effect(name, args)
    }
}

/// A writer's own checkout: `git worktree add -b log10/<run>/<task>` under `.log10/worktrees`.
/// An existing directory is reused (resume). Nothing that reaches git may look like an option.
pub async fn worktree(workspace: &Path, run: &str, task: &str) -> Result<PathBuf, Error> {
    if !workspace.is_absolute() || run.starts_with('-') || task.starts_with('-') {
        return Err(Error::Cell(format!(
            "no worktree for {run}/{task} in {}",
            workspace.display()
        )));
    }
    let dir = workspace.join(".log10/worktrees").join(run).join(task);
    if dir.exists() {
        return Ok(dir);
    }
    if let Some(parent) = dir.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let branch = format!("log10/{run}/{task}");
    // A branch left by a crashed attempt is checked out instead of created.
    for create in [true, false] {
        let mut git = tokio::process::Command::new("git");
        git.arg("-C").arg(workspace).args(["worktree", "add"]);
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

fn uri(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

/// References and heads of the reports a task follows, within `REFS_MAX`.
fn predecessors(r: &Run, name: &str) -> (String, Taint) {
    let Some(t) = r.task(name) else {
        return (String::new(), Taint::default());
    };
    if t.spec.after.is_empty() {
        return (String::new(), Taint::default());
    }
    let dir = format!(".log10/runs/{}", r.id.0);
    let mut o = String::from("Reports of the tasks you follow (the files hold the detail):\n");
    let (mut heads, mut taint) = (0, Taint::default());
    for (i, p) in t.spec.after.iter().enumerate() {
        let line = format!("- {p}: {dir}/{p}/report.json\n");
        if o.len() + line.len() > REFS_MAX {
            o += &format!(
                "- and {} more: {dir}/<task>/report.json\n",
                t.spec.after.len() - i
            );
            break;
        }
        o += &line;
        if let Some(x) = r.task(p)
            && let Some(rep) = &x.end
        {
            taint = taint.join(x.taint);
            if heads + rep.summary.len() <= HEADS_MAX {
                heads += rep.summary.len();
                let status = serde_json::to_string(&rep.status).unwrap_or_default();
                o += &format!("  {status} {}\n", rep.summary);
            }
        }
    }
    (o, taint)
}

/// How a task ended, before it is recorded.
struct Ended {
    status: Status,
    verified: bool,
    text: String,
    /// Calls a read-only task made that its guard refused.
    blocked: u32,
}

fn peers(entries: &[Entry]) -> usize {
    let peer = |e: &&Entry| {
        matches!(
            e,
            Entry::Observation {
                source: Source::Peer,
                ..
            }
        )
    };
    entries.iter().filter(peer).count()
}

impl<S: Store + 'static, M: Model + 'static, C: Cell + 'static> Core<S, M, C> {
    /// Runs one task to its end, then records it and reports it to the scheduler.
    pub(super) async fn drive(self: Rc<Self>, run: RunId, name: String) {
        let outcome = self.run_child(&run, &name).await;
        self.finish(&run, &name, outcome).await;
    }

    async fn run_child(self: &Rc<Self>, run_id: &RunId, name: &str) -> Result<Ended, Error> {
        let (spec, sid, cap, used, cancel, ws, mandate, preds, t0) = {
            let mut st = self.st.borrow_mut();
            let r = st
                .run_mut(run_id)
                .ok_or_else(|| Error::NotFound("run".into()))?;
            let cap = self.cfg.task_tokens.min(r.mandate.budget.tokens);
            let write = r.task(name).is_some_and(|t| t.spec.write);
            let mandate = child_mandate(&r.mandate, write, cap);
            let (preds, pt) = predecessors(r, name);
            let (run_taint, ws) = (r.taint, r.workspace.clone());
            let t = r.task(name).ok_or_else(|| Error::NotFound("task".into()))?;
            let (spec, sid) = (t.spec.clone(), t.session.clone());
            let (used, cancel) = (t.used.clone(), t.cancel.clone());
            (
                spec,
                sid,
                cap,
                used,
                cancel,
                ws,
                mandate,
                preds,
                run_taint.join(pt),
            )
        };
        let path = if spec.write {
            worktree(Path::new(&ws), &run_id.0, name).await?
        } else {
            PathBuf::from(&ws)
        };
        let workspace = path.to_string_lossy().into_owned();
        let guard = Rc::new(Guard {
            inner: (self.host.make_cell)(&path),
            read_only: !spec.write,
            blocked: Count::new(0),
        });
        let note = {
            let (this, run) = (self.clone(), run_id.clone());
            Box::new(move |ok: bool| {
                let ev = if ok {
                    Event::Succeeded
                } else {
                    Event::RateLimited
                };
                this.apply(&run, ev, "");
            })
        };
        let out = Rc::new(Count::new(false));
        let model = Rc::new(Metered {
            inner: self.host.model.clone(),
            cap,
            spent: used,
            out: out.clone(),
            note,
        });
        let ports = Ports {
            sleep: crate::model::tokio_sleep(),
            store: self.host.store.clone(),
            model,
            cell: guard.clone(),
        };
        let builder = self.cfg.builders.iter().find(|b| b.name == spec.builder);
        let mut builder = builder
            .cloned()
            .ok_or_else(|| Error::NotFound(format!("builder {}", spec.builder)))?;
        // A read-only task cannot run a command, so it has no check to pass.
        if !spec.write {
            builder.stop_check = None;
        }
        let (net, sandbox, w) = (
            self.host.net.clone(),
            self.host.sandbox.clone(),
            workspace.clone(),
        );
        let env = move || env_text(Path::new(&w), &net, &sandbox);
        let params = self.cfg.tiers.get(spec.tier).clone();
        // What the child's tools ask about is decided by its own mandate (a card if need be).
        let gate: Gate = {
            let (core, asker) = (self.clone(), sid.clone());
            Rc::new(move |e, _| {
                let (core, asker) = (core.clone(), asker.clone());
                Box::pin(async move { core.authorize(&asker, e).await.ok() })
            })
        };
        let tools = Rc::new(Toolbox {
            gate: Some(gate),
            ..Toolbox::default()
        });
        let mut s = Session::open_with(
            sid.clone(),
            ports,
            tools,
            builder,
            params,
            workspace,
            env,
            None,
        )
        .await?;
        {
            let mut st = self.st.borrow_mut();
            if let Some(t) = st.run_mut(run_id).and_then(|r| r.task_mut(name)) {
                t.live = true;
            }
        }
        let users = s
            .entries()
            .iter()
            .filter(|e| matches!(e, Entry::User { .. }))
            .count();
        let mut input = None;
        if users < 2 {
            self.log(&sid, Entry::Admin(Admin::Mandate(mandate)))
                .await?;
            if t0 != Taint::default() {
                self.log(&sid, Entry::Admin(Admin::Taint(t0))).await?;
            }
            input = Some([spec.prompt.as_str(), preds.as_str()].join("\n\n"));
        }
        let mut retried = false;
        let status = loop {
            // Counted before the turn: an append mid-turn may already have read a peer's message
            // into memory (the session follows the log when another writer moved it).
            let seen = peers(s.entries());
            match s.run(input.take(), &cancel).await {
                Ok(TurnEnd::Cancelled) => break Status::Cancelled,
                Ok(_) => {
                    // A message a peer sent meanwhile is in the log: read it in another turn.
                    s.refresh().await?;
                    if peers(s.entries()) == seen {
                        break Status::Done;
                    }
                }
                Err(_) if out.get() || retried => break Status::Failed,
                Err(e) => {
                    retried = true;
                    input = Some(format!("Your previous attempt failed: {e}. Try again."));
                }
            }
        };
        let answer = last_text(s.entries());
        let failure = s.entries().iter().rev().find_map(|e| match e {
            Entry::Observation {
                source: Source::Host,
                text,
            } => Some(text.as_str()),
            _ => None,
        });
        let pick = if status == Status::Done {
            answer
        } else {
            failure.or(answer)
        };
        Ok(Ended {
            status,
            verified: status == Status::Done && s.check() == Check::Passed,
            text: pick.unwrap_or("(no answer)").to_owned(),
            blocked: guard.blocked.get(),
        })
    }

    /// Records the end in the task's log, writes the report files, tells the scheduler, and starts
    /// what the end of this task frees.
    async fn finish(self: &Rc<Self>, run_id: &RunId, name: &str, outcome: Result<Ended, Error>) {
        let ended = outcome.unwrap_or_else(|e| Ended {
            status: Status::Failed,
            verified: false,
            text: format!("error: {e}"),
            blocked: 0,
        });
        let info = {
            let st = self.st.borrow();
            st.runs.iter().find(|r| r.id == *run_id).and_then(|r| {
                let t = r.task(name)?;
                let tokens = t.used.get();
                Some((
                    r.dir(),
                    r.root.clone(),
                    t.spec.clone(),
                    t.session.clone(),
                    tokens,
                    r.workspace.clone(),
                ))
            })
        };
        let Some((dir, root, spec, sid, tokens, ws)) = info else {
            return;
        };
        let head = match ended.blocked {
            0 => String::new(),
            n => format!("[read-only task: {n} write/edit/bash call(s) were refused] "),
        };
        let rep = Report::new(
            ended.status,
            ended.verified,
            &format!("{head}{}", ended.text),
        );
        // First the end itself: it is what a restart and the leader read.
        let end = Admin::End {
            status: rep.status,
            verified: rep.verified,
            summary: rep.summary.clone(),
        };
        drop(self.log(&sid, Entry::Admin(end)).await);
        let entries = self.host.store.read(&sid, Seq(0)).await.unwrap_or_default();
        let t = taint(&entries);
        // The files are bodies for people and successors to read; nothing reads them back.
        let tdir = dir.join(name);
        let answer = tdir.join("answer.txt");
        let wt = Path::new(&ws)
            .join(".log10/worktrees")
            .join(&run_id.0)
            .join(name);
        let mut files = vec![(uri(&answer), "answer.txt".to_owned())];
        if spec.write {
            files.push((uri(&wt), "worktree".to_owned()));
        }
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(u, n)| (u.as_str(), n.as_str()))
            .collect();
        let mut artifact = a2a::artifact(&rep, &refs);
        artifact.metadata = Some(HashMap::from([
            ("external".to_owned(), json!(t.external)),
            ("private".to_owned(), json!(t.private)),
        ]));
        if tokio::fs::create_dir_all(&tdir).await.is_ok() {
            drop(tokio::fs::write(&answer, &ended.text).await);
            let json = serde_json::to_vec_pretty(&artifact).unwrap_or_default();
            drop(tokio::fs::write(tdir.join("report.json"), json).await);
        }
        let status = serde_json::to_string(&rep.status).unwrap_or_default();
        let line = format!("report {name}: {status} {}", rep.summary);
        let note = Entry::Observation {
            source: Source::Child,
            text: line,
        };
        drop(self.log(&root, note).await);
        if t != Taint::default() {
            drop(self.log(&root, Entry::Admin(Admin::Taint(t))).await);
        }
        {
            let mut st = self.st.borrow_mut();
            if let Some(r) = st.run_mut(run_id) {
                r.taint = r.taint.join(t);
                if let Some(task) = r.task_mut(name) {
                    task.end = Some(rep.clone());
                    task.ended = Some(Instant::now());
                    task.taint = task.taint.join(t);
                }
            }
        }
        let ok = rep.status == Status::Done;
        self.apply(
            run_id,
            Event::Finished {
                name: name.to_owned(),
                ok,
                tokens,
            },
            name,
        );
    }
}
