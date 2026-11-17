//! What the `agents` and `lead` extensions need of the Host (design §3.9, §3.10). A child is a
//! session whose log starts with a `Fork` at 0 naming its parent, and whose mandate is the
//! `Admin::Spawn` its parent logged for it. It runs by [`Host::run`] like any session; its
//! confirmations go to its root's approver; messages reach it at its own round start.

use super::{Front, Host, Input, Live, Start, root_mandate};
use crate::cell::Cell;
use crate::error::Error;
use crate::model::Model;
use crate::store::Header;
use crate::store::Store;
use log10_proto::{
    Admin, Call, CallId, Change, Entry, Json, Mandate, Outcome, RoleName, Run, RunId, Seq,
    SessionId, Status, Task, Tier, Topic, Usage,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

/// A plan's tasks as its parent's log names them: (child session, name, after, tier).
fn spawns(parent: &Live) -> Vec<(SessionId, String, Vec<String>, Tier)> {
    parent
        .entries
        .borrow()
        .iter()
        .filter_map(|e| match e {
            Entry::Admin(Admin::Spawn {
                session,
                name,
                after,
                tier,
                ..
            }) => Some((session.clone(), name.clone(), after.clone(), *tier)),
            _ => None,
        })
        .collect()
}

/// Each task's DAG depth (0 without `after`); `guard` bounds a cycle a forged log could hold.
fn depth<'a>(
    n: &'a str,
    after: &HashMap<&'a str, &'a [String]>,
    memo: &mut HashMap<&'a str, u32>,
    guard: usize,
) -> u32 {
    if let Some(d) = memo.get(n) {
        return *d;
    }
    let d = match after.get(n) {
        Some(a) if guard > 0 => a
            .iter()
            .map(|x| depth(x, after, memo, guard - 1) + 1)
            .max()
            .unwrap_or(0),
        _ => 0,
    };
    memo.insert(n, d);
    d
}

/// The mandate `parent` logged for `child`, if it spawned it.
fn spawned(parent: &Live, child: &SessionId) -> Option<Mandate> {
    parent.entries.borrow().iter().rev().find_map(|e| match e {
        Entry::Admin(Admin::Spawn {
            session, mandate, ..
        }) if session == child => Some(Mandate::clone(mandate)),
        _ => None,
    })
}

/// The task's tier, and the model, effort and connection its parent chose for it.
type Choice = (Tier, Option<String>, Option<String>, Option<String>);

fn spawned_choice(parent: &Live, child: &SessionId) -> Choice {
    parent
        .entries
        .borrow()
        .iter()
        .rev()
        .find_map(|e| match e {
            Entry::Admin(Admin::Spawn {
                session,
                tier,
                model,
                effort,
                provider,
                ..
            }) if session == child => {
                Some((*tier, model.clone(), effort.clone(), provider.clone()))
            }
            _ => None,
        })
        .unwrap_or_default()
}

/// How a turn that spent its task's budget ends (a retry would only spend it again).
pub const BUDGET_SPENT: &str = "stopped: the task's budget";

/// Bounds the walk to the root (a log can only name a parent that spawned it, so a cycle needs a
/// forged store; this keeps even that finite).
const DEPTH_MAX: usize = 64;

impl<S: Store, M: Model> Host<S, M> {
    /// The fleet topic (§3.7): the plans of this Host's sessions, a fold of their logs (a task
    /// is pending until its child starts here, then its child's header says the rest).
    pub fn fleet(&self) -> Vec<Run> {
        let live: Vec<Rc<Live>> = self.live.borrow().values().cloned().collect();
        let mut runs: Vec<Run> = live
            .iter()
            .filter_map(|p| {
                let tasks = self.tasks_of(p, None);
                (!tasks.is_empty()).then(|| Run {
                    run: RunId(p.id.0.clone()),
                    tasks,
                })
            })
            .collect();
        runs.sort_by(|a, b| a.run.0.cmp(&b.run.0));
        runs
    }

    /// `parent`'s tasks, or only `only`'s.
    fn tasks_of(&self, parent: &Live, only: Option<&SessionId>) -> Vec<Task> {
        let all = spawns(parent);
        let after: HashMap<&str, &[String]> = all
            .iter()
            .map(|(_, n, a, _)| (n.as_str(), a.as_slice()))
            .collect();
        let mut memo = HashMap::new();
        all.iter()
            .filter(|(s, ..)| only.is_none_or(|o| o == s))
            .map(|(session, name, _, tier)| {
                let phase = depth(name, &after, &mut memo, all.len());
                self.task_row(session, name, phase, *tier)
            })
            .collect()
    }

    fn task_row(&self, session: &SessionId, name: &str, phase: u32, tier: Tier) -> Task {
        let child = self.live.borrow().get(session).cloned();
        let model = child
            .as_ref()
            .and_then(|c| c.config().ok())
            .map(|c| c.model)
            .unwrap_or_default();
        let h = child.map(|c| {
            let mut h = Header::new(session.clone());
            for e in c.entries.borrow().iter() {
                h.apply(e);
            }
            h
        });
        let elapsed_ms = self.clocks.borrow().get(session).map_or(0, |(t, end)| {
            end.unwrap_or_else(|| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX))
        });
        Task {
            session: session.clone(),
            name: name.to_owned(),
            phase,
            tier,
            model,
            status: h.as_ref().map_or(Status::Submitted, |h| h.state),
            tokens: h
                .as_ref()
                .map_or(0, |h| h.usage.input.saturating_add(h.usage.output)),
            cost_micros: h.as_ref().map_or(0, |h| h.usage.cost_micros),
            elapsed_ms,
        }
    }

    /// Runs one call in `id` as if its model had asked for it, for a task that a command-line
    /// agent does instead of a model (§3.9): the same tool, gate, mode and cell; the call and its
    /// Result are logged in `id`. Returns the Result's status and what the model would read.
    pub async fn act(
        &self,
        id: &SessionId,
        tool: &str,
        args: Value,
    ) -> Result<(Outcome, String), Error> {
        let live = self.get(id)?;
        if live.busy.replace(true) {
            return Err(Error::Refused(format!("session {} is running", id.0)));
        }
        let _busy = super::Busy(&live.busy);
        live.cancel.send_replace(false);
        let n = live.entries.borrow().len();
        let call = Call {
            id: CallId(format!("act{n}")),
            tool: tool.to_owned(),
            args: Json(args.to_string()),
        };
        let turn = Entry::Turn {
            text: String::new(),
            reasoning: Vec::new(),
            calls: vec![call.clone()],
            usage: Usage::default(),
            model: String::new(),
        };
        self.push(&live, turn).await?;
        self.calls(&live, std::slice::from_ref(&call)).await?;
        let found = live.entries.borrow().iter().rev().find_map(|e| match e {
            Entry::Result {
                call: c,
                status,
                body,
                ..
            } if *c == call.id => Some((*status, *body)),
            _ => None,
        });
        let (status, body) =
            found.ok_or_else(|| Error::Corrupt(format!("no result for {}", call.id.0)))?;
        let text = String::from_utf8_lossy(&self.store.get_blob(&body).await?).into_owned();
        Ok((status, text))
    }

    /// Logs what was said to or by an outside agent that does a task instead of a model (its
    /// prompt, its reply) in the task's own session. Agents and the host only, and never while
    /// the session runs (one writer).
    pub async fn note_said(&self, id: &SessionId, input: Input<'_>) -> Result<(), Error> {
        if matches!(input, Input::Operator(..) | Input::Party(..)) {
            return Err(Error::Refused("only agents and the host are noted".into()));
        }
        let live = self.get(id)?;
        if live.busy.get() {
            return Err(Error::Refused(format!("session {} is running", id.0)));
        }
        self.push(&live, input.entry()).await
    }

    /// Becomes true when `id` is cancelled ([`Host::cancel`]); an outside agent's task waits on it.
    pub fn cancelled(&self, id: &SessionId) -> Result<tokio::sync::watch::Receiver<bool>, Error> {
        let live = self.get(id)?;
        live.cancel.send_replace(false);
        Ok(live.cancel.subscribe())
    }

    /// The connection names a task may choose (`providers.toml`), besides the default.
    pub fn providers(&self) -> Vec<String> {
        self.model.providers()
    }

    /// Why `live` may not go on: its mandate's tokens or cost are spent (a root has no limit).
    pub(super) fn over_budget(&self, live: &Live) -> Result<Option<String>, Error> {
        let b = self.mandate_of(live)?.budget;
        if b.tokens == u64::MAX && b.cost_micros == u64::MAX {
            return Ok(None);
        }
        let mut h = Header::new(live.id.clone());
        for e in live.entries.borrow().iter() {
            h.apply(e);
        }
        let tokens = h.usage.input.saturating_add(h.usage.output);
        Ok(if tokens > b.tokens {
            Some(format!(
                "{BUDGET_SPENT} of {} tokens is spent ({tokens} used)",
                b.tokens
            ))
        } else if h.usage.cost_micros > b.cost_micros {
            Some(format!(
                "{BUDGET_SPENT} of ${:.4} is spent (${:.4} used)",
                b.cost_micros as f64 / 1e6,
                h.usage.cost_micros as f64 / 1e6
            ))
        } else {
            None
        })
    }

    /// Tells the fleet topic how `child` of `parent` stands now.
    fn publish_task(&self, parent: &Live, child: &SessionId) {
        for task in self.tasks_of(parent, Some(child)) {
            let run = RunId(parent.id.0.clone());
            self.publish(Topic::Fleet, Change::Task { run, task });
        }
    }

    /// The live parent of a live child. A branch at 0 also starts with a Fork, but nobody
    /// spawned it, so it is a root.
    fn parent_live(&self, live: &Live) -> Option<Rc<Live>> {
        let parent = match live.entries.borrow().first() {
            Some(Entry::Admin(Admin::Fork { parent, at: Seq(0) })) => parent.clone(),
            _ => return None,
        };
        let p = self.get(&parent).ok()?;
        spawned(&p, &live.id).is_some().then_some(p)
    }

    pub(super) fn root_live(&self, live: &Live) -> Result<Rc<Live>, Error> {
        let mut cur = self.get(&live.id)?;
        for _ in 0..DEPTH_MAX {
            match self.parent_live(&cur) {
                Some(p) => cur = p,
                None => return Ok(cur),
            }
        }
        Err(Error::Corrupt(format!(
            "session {} nests too deep",
            live.id.0
        )))
    }

    /// A root's mandate is its mode over the whole workspace; a child's is its Spawn.
    pub(super) fn mandate_of(&self, live: &Live) -> Result<Mandate, Error> {
        match self.parent_live(live) {
            Some(p) => spawned(&p, &live.id)
                .ok_or_else(|| Error::Corrupt(format!("no spawn for {}", live.id.0))),
            None => Ok(root_mandate(live.config()?.mode)),
        }
    }

    /// The session's root: itself, or its parent's root.
    pub fn root(&self, id: &SessionId) -> Result<SessionId, Error> {
        Ok(self.root_live(&*self.get(id)?)?.id.clone())
    }

    /// The live session that spawned `id`, if any.
    pub fn parent(&self, id: &SessionId) -> Result<Option<SessionId>, Error> {
        Ok(self.parent_live(&*self.get(id)?).map(|p| p.id.clone()))
    }

    pub fn mandate(&self, id: &SessionId) -> Result<Mandate, Error> {
        self.mandate_of(&*self.get(id)?)
    }

    pub fn is_running(&self, id: &SessionId) -> bool {
        self.live.borrow().get(id).is_some_and(|l| l.busy.get())
    }

    /// Messages waiting for the session's next round.
    pub fn has_mail(&self, id: &SessionId) -> bool {
        !self.mail(id).is_empty()
    }

    /// `home/inbox/<session>/`: one file per message, so a message survives a stop.
    fn mail_dir(&self, id: &SessionId) -> Result<PathBuf, Error> {
        let ok = !id.0.is_empty()
            && id
                .0
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok {
            return Err(Error::Refused(format!("no inbox for session {:?}", id.0)));
        }
        Ok(self.home.join("inbox").join(&id.0))
    }

    /// The waiting messages in the order they were delivered.
    fn mail(&self, id: &SessionId) -> Vec<(PathBuf, Entry)> {
        let Some(dir) = self
            .mail_dir(id)
            .ok()
            .and_then(|d| std::fs::read_dir(d).ok())
        else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = dir
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        files.sort();
        files
            .into_iter()
            .filter_map(|p| {
                let e = serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?;
                Some((p, e))
            })
            .collect()
    }

    /// Appends the waiting messages to the session's own log, each file removed only once its
    /// entry is logged (a stop in between delivers it again: at least once).
    pub(super) async fn take_mail(&self, live: &Live) -> Result<(), Error> {
        for (path, e) in self.mail(&live.id) {
            self.push(live, e).await?;
            std::fs::remove_file(&path)?;
        }
        Ok(())
    }

    pub fn store(&self) -> &Rc<S> {
        &self.store
    }

    /// Logs a task of a plan (`Admin::Spawn`, in the parent's log) or a task's end (`Admin::End`,
    /// in the child's). A Spawn whose mandate exceeds the spawner's is refused (§3.3: a child's
    /// mandate is never more than its parent's); one already logged for that session is not
    /// logged again. Nothing else can be written this way (an answer would be authority).
    pub async fn note_task(&self, id: &SessionId, a: Admin) -> Result<(), Error> {
        let live = self.get(id)?;
        match &a {
            Admin::Spawn {
                session, mandate, ..
            } => {
                if !log10_kernel::mandate::le(mandate, &self.mandate_of(&live)?) {
                    return Err(Error::Refused(format!(
                        "the mandate of {} exceeds {}'s",
                        session.0, id.0
                    )));
                }
                if spawned(&live, session).is_some() {
                    return Ok(());
                }
            }
            Admin::End { .. } => {}
            _ => {
                return Err(Error::Refused(
                    "only a task and its end can be noted".into(),
                ));
            }
        }
        let spawn = match &a {
            Admin::Spawn { session, .. } => Some(session.clone()),
            _ => None,
        };
        self.push(&live, Entry::Admin(a)).await?;
        match spawn {
            Some(child) => self.publish_task(&live, &child),
            None => {
                if let Some((t, end)) = self.clocks.borrow_mut().get_mut(id) {
                    *end = Some(u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX));
                }
                if let Some(p) = self.parent_live(&live) {
                    self.publish_task(&p, id);
                }
            }
        }
        Ok(())
    }

    /// Queues a message for `to` in its inbox (a file written whole, then renamed into place);
    /// its own loop appends it at its next round start, so no writer writes another's log
    /// (§3.9). A message has no authority: only agents and the host send them. Nothing drains
    /// the inbox of a session that is not running: the caller runs it.
    pub fn deliver(&self, to: &SessionId, input: Input<'_>) -> Result<(), Error> {
        if matches!(input, Input::Operator(..) | Input::Party(..)) {
            return Err(Error::Refused(
                "only agents and the host deliver messages".into(),
            ));
        }
        self.get(to)?;
        let dir = self.mail_dir(to)?;
        std::fs::create_dir_all(&dir)?;
        let n = self.mail_seq.get() + 1;
        self.mail_seq.set(n);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let name = format!("{nanos:024}-{n:010}");
        let tmp = dir.join(format!("{name}.tmp"));
        let body = serde_json::to_vec(&input.entry())?;
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&body)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, dir.join(format!("{name}.json")))?;
        Ok(())
    }

    /// Starts or resumes a child that `parent` spawned: its log starts with a `Fork` at 0, its
    /// mode is its mandate's, its approver its root's. Not a floor command: the mandate was
    /// checked against the parent's when the Spawn was logged.
    pub async fn start_child(
        &self,
        parent: &SessionId,
        id: SessionId,
        role: RoleName,
        workspace: PathBuf,
        cell: Rc<dyn Cell>,
        cell_kind: &'static str,
    ) -> Result<(), Error> {
        let p = self.get(parent)?;
        let Some(m) = spawned(&p, &id) else {
            return Err(Error::Refused(format!(
                "{} spawned no task {}",
                parent.0, id.0
            )));
        };
        if self.is_running(&id) {
            return Ok(());
        }
        let fork = Entry::Admin(Admin::Fork {
            parent: parent.clone(),
            at: Seq(0),
        });
        match self.store.read(&id, Seq(0)).await?.first() {
            None => {
                self.store.append(&id, &fork).await?;
            }
            Some(e) if *e == fork => {}
            Some(_) => {
                return Err(Error::Refused(format!(
                    "{} is not a child of {}",
                    id.0, parent.0
                )));
            }
        }
        let approver = self.root_live(&p)?.config()?.approver;
        // The model the parent named, else the task's tier picks it from the spawner's role,
        // then the child's; else the parent's own model. Its window and prices come from the
        // model table as for any. Effort and connection are the parent's unless it named others.
        let pc = p.config()?;
        let (tier, named, effort, provider) = spawned_choice(&p, &id);
        let pick = |r: &RoleName| {
            let m = self.role_data(r).models;
            match tier {
                Tier::Lead => m.lead,
                Tier::Work => m.work,
                Tier::Scout => m.scout,
            }
        };
        let model = named
            .or_else(|| pick(&pc.role))
            .or_else(|| pick(&role))
            .unwrap_or_else(|| pc.model.clone());
        let s = Start {
            role,
            model,
            mode: Some(m.mode),
            approver: Some(approver),
            workspace,
            front: Front::Interactive,
            cell,
            cell_kind,
        };
        self.open(id.clone(), s).await?;
        let live = self.get(&id)?;
        let before = live.config()?;
        let cfg = super::Config {
            effort: effort.or(pc.effort),
            provider: provider.or(pc.provider),
            ..before.clone()
        };
        self.record(&live, Some(before), cfg).await?;
        // A finished child that is run again (`send`) starts a new clock.
        let now = (std::time::Instant::now(), None);
        let mut clocks = self.clocks.borrow_mut();
        let c = clocks.entry(id.clone()).or_insert(now);
        if c.1.is_some() {
            *c = now;
        }
        drop(clocks);
        self.publish_task(&p, &id);
        Ok(())
    }
}
