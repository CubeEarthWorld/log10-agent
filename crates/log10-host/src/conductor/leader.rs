//! The leader (§3.9): the Builder `lead`, its five tools, and its episodes. The leader has no tool
//! that does work or writes a standing instruction, and each episode starts from `brief(state)`
//! and nothing else: no old information and no free text a model wrote in an earlier episode.

use super::child::{child_id, child_mandate};
use super::recall::{passages, search};
use super::*;
use crate::cell::Output;
use crate::prompt::COMMON;
use crate::session::{Ports, Session, env_text};
use log10_kernel::brief::{CardView, NAME_MAX, Present, RunView, SUMMARY_MAX, brief, cut};
use log10_kernel::entry::Source;
use log10_kernel::mandate::attenuate;
use log10_kernel::sched::{Refusal, Task as PlanTask};
use log10_kernel::taint::taint;
use serde_json::json;
use std::path::Component;

/// Design §3.9, verbatim.
const LEAD: &str = "You are the conductor. You do not do the work; you staff it. Turn the goal into the smallest plan whose tasks can run independently, and launch it with one spawn call: the tasks, their dependencies, a task that verifies, a task that synthesizes. Then stop; you are woken when the plan finishes or needs a decision. Give every task its objective, output format, scope and done-criteria. Use one agent when one context is enough; add agents only when separate contexts shorten the work. Do not ask the human what you can decide within the mandate.";

const PROMPT_MAX: usize = 32 * 1024;
const PROPOSALS_MAX: usize = 8;
const RECALL_MAX: usize = 2 * 1024;
const READ_MAX: usize = 16 * 1024;
const WITHHELD: &str = "(withheld: written after reading external or private content)";

pub fn builder() -> Builder {
    let t = |name: &str, desc: &str, props: Value, req: &[&str]| {
        json!({"name": name, "description": desc,
               "parameters": {"type": "object", "properties": props, "required": req}})
    };
    let (s, b) = (json!({"type": "string"}), json!({"type": "boolean"}));
    let task = json!({"type": "object", "properties": {
        "name": s, "prompt": s, "after": {"type": "array", "items": s}, "write": b,
        "tier": {"type": "string", "enum": ["lead", "work", "scout"]}, "builder": s},
        "required": ["name", "prompt"]});
    Builder {
        name: "lead".into(),
        system: format!("{COMMON}\n{LEAD}"),
        tools: vec![
            t(
                "spawn",
                "Start tasks (a plan), once per response. `after` names tasks that must finish first; write:true gives the task its own git branch. Pass `run` to add to a run.",
                json!({"tasks": {"type": "array", "items": task}, "run": s}),
                &["tasks"],
            ),
            t(
                "send",
                "Send a message to a task that is still running.",
                json!({"to": s, "text": s}),
                &["to", "text"],
            ),
            t(
                "recall",
                "Search past runs and conversations. The result is in this episode only.",
                json!({"query": s}),
                &["query"],
            ),
            t(
                "read",
                "Read a run's report or file, path relative to the runs directory: <run>/<task>/report.json.",
                json!({"path": s}),
                &["path"],
            ),
            t(
                "propose",
                "Propose a standing instruction. It takes effect only if the human approves.",
                json!({"text": s}),
                &["text"],
            ),
        ],
        stop_check: None,
        tooling: Default::default(),
    }
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= NAME_MAX
        && !n.starts_with('-')
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn parse_spec(v: &Value, builders: &[Builder]) -> Result<Spec, String> {
    let name = v.get("name").and_then(Value::as_str).unwrap_or_default();
    if !valid_name(name) {
        return Err(format!(
            "task name `{name}` must be 1-{NAME_MAX} characters of letters, digits, - and _, and not begin with -"
        ));
    }
    let prompt = v.get("prompt").and_then(Value::as_str).unwrap_or_default();
    if prompt.is_empty() || prompt.len() > PROMPT_MAX {
        return Err(format!(
            "task `{name}` needs a prompt of 1-{PROMPT_MAX} bytes"
        ));
    }
    let after = match v.get("after") {
        None => Vec::new(),
        Some(a) => serde_json::from_value(a.clone())
            .map_err(|_| format!("`after` of `{name}` must be a list of task names"))?,
    };
    let tier = match v.get("tier").and_then(Value::as_str) {
        None => Tier::default(),
        Some(t) => a2a::parse_tier(t).ok_or_else(|| format!("unknown tier `{t}`"))?,
    };
    let builder = v.get("builder").and_then(Value::as_str).unwrap_or("coding");
    if !builders.iter().any(|b| b.name == builder) {
        return Err(format!("unknown builder `{builder}`"));
    }
    Ok(Spec {
        name: name.to_owned(),
        prompt: prompt.to_owned(),
        after,
        write: v.get("write").and_then(Value::as_bool).unwrap_or(false),
        tier,
        builder: builder.to_owned(),
    })
}

fn explain(r: &Refusal) -> String {
    match r {
        Refusal::Duplicate(n) => format!("task name `{n}` is used twice"),
        Refusal::Unknown(n) => format!("`after` names `{n}`, which is not a task"),
        Refusal::Cycle => "the tasks depend on each other in a cycle".into(),
        Refusal::Stopped => "the run was stopped".into(),
        Refusal::NotReady(n) | Refusal::NotRunning(n) => {
            format!("task `{n}` is not in the right state")
        }
    }
}

/// What the next episode may read of a reply: nothing, if it was written after tainted content.
pub(super) fn shown(reply: Option<&str>, t: Taint) -> String {
    match (reply, t != Taint::default()) {
        (_, true) => WITHHELD.to_owned(),
        (Some(r), false) => cut(r, SUMMARY_MAX).to_owned(),
        (None, false) => "(started work)".to_owned(),
    }
}

/// What the leader's tools need to know about the episode they run in.
pub(super) struct Ep {
    session: SessionId,
    run: Option<RunId>,
    workspace: String,
    /// The human's words when the episode was started by them: the request of a new run.
    human: Option<String>,
    taint: Count<Taint>,
    done: Count<bool>,
    /// A plan was accepted: a second `spawn` in the same response is refused.
    spawned: Count<bool>,
    /// The run a `spawn` of this episode made.
    made: RefCell<Option<RunId>>,
}

impl<S: Store + 'static, M: Model + 'static, C: Cell + 'static> Core<S, M, C> {
    // ---- the leader's tools --------------------------------------------------------------

    async fn spawn(self: &Rc<Self>, ep: &Ep, args: &Value) -> Result<String, String> {
        if ep.spawned.get() {
            return Err("one spawn per response: put every task in one plan".into());
        }
        let list = args.get("tasks").and_then(Value::as_array);
        let list = list.ok_or("`tasks` must be a list of tasks")?;
        if list.is_empty() || list.len() > MAX_TASKS {
            return Err(format!("a plan has 1-{MAX_TASKS} tasks"));
        }
        let (run_id, new) = self.run_for(ep, args).await?;
        match self.add_plan(ep, &run_id, list).await {
            Ok(text) => {
                ep.done.set(true);
                ep.spawned.set(true);
                Ok(text)
            }
            Err(e) => {
                if new {
                    self.forget(&run_id).await;
                    ep.made.take();
                }
                Err(e)
            }
        }
    }

    /// The run a `spawn` adds to: the named one, the episode's, or a new one for the human's request.
    async fn run_for(&self, ep: &Ep, args: &Value) -> Result<(RunId, bool), String> {
        let named = args
            .get("run")
            .and_then(Value::as_str)
            .map(|s| RunId(s.to_owned()));
        if let Some(id) = named.or_else(|| ep.run.clone()) {
            let known = self.st.borrow().runs.iter().any(|r| r.id == id);
            return if known {
                Ok((id, false))
            } else {
                Err("no such run".into())
            };
        }
        let request = ep.human.clone().ok_or("there is no run to add to")?;
        let id = RunId(format!("r{}", self.id("run")));
        let root = SessionId(format!("root-{}", id.0));
        let mandate = self.cfg.mandate.clone();
        let entries = [
            Entry::User {
                text: request.clone(),
            },
            Entry::Admin(Admin::Mandate(mandate.clone())),
            Entry::Admin(Admin::Session {
                builder: "lead".into(),
                model: self.lead_model(),
                workspace: ep.workspace.clone(),
            }),
        ];
        for e in entries {
            self.log(&root, e).await.map_err(|e| e.to_string())?;
        }
        let human = self.st.borrow().human;
        let sched = step(Sched::new(mandate.budget), Event::HumanActive(human)).0;
        let run = Run {
            sched,
            id: id.clone(),
            root,
            workspace: ep.workspace.clone(),
            request,
            mandate,
            tasks: Vec::new(),
            rules: Vec::new(),
            taint: Taint::default(),
        };
        self.st.borrow_mut().runs.push(run);
        *ep.made.borrow_mut() = Some(id.clone());
        Ok((id, true))
    }

    /// Takes a run that never got a plan out of memory and marks its root as done with.
    async fn forget(&self, run: &RunId) {
        let root = {
            let mut st = self.st.borrow_mut();
            let i = st.runs.iter().position(|r| r.id == *run);
            i.map(|i| st.runs.remove(i).root)
        };
        if let Some(root) = root {
            let e = Entry::Admin(Admin::Control(Control::Reported));
            drop(self.log(&root, e).await);
        }
    }

    async fn add_plan(
        self: &Rc<Self>,
        ep: &Ep,
        run_id: &RunId,
        list: &[Value],
    ) -> Result<String, String> {
        let (mandate, root, cap) = {
            let st = self.st.borrow();
            let r = st
                .runs
                .iter()
                .find(|r| r.id == *run_id)
                .ok_or("no such run")?;
            if r.tasks.len() + list.len() > MAX_TASKS {
                return Err(format!("a run has at most {MAX_TASKS} tasks"));
            }
            let cap = self.cfg.task_tokens.min(r.mandate.budget.tokens);
            (r.mandate.clone(), r.root.clone(), cap)
        };
        let specs: Result<Vec<Spec>, String> = list
            .iter()
            .map(|v| parse_spec(v, &self.cfg.builders))
            .collect();
        let specs = specs?;
        let mut plan = Vec::new();
        for s in &specs {
            attenuate(&mandate, child_mandate(&mandate, s.write, cap)).map_err(|_| {
                format!("REJECTED: task `{}` would exceed the run's mandate", s.name)
            })?;
            plan.push(PlanTask {
                name: s.name.clone(),
                tier: s.tier,
                after: s.after.clone(),
                tokens: cap,
            });
        }
        // The scheduler judges the plan once, here. Nothing starts until the plan is in the log.
        let t = ep.taint.get();
        let launch = {
            let mut st = self.st.borrow_mut();
            let St { runs, queue, .. } = &mut *st;
            let r = runs
                .iter_mut()
                .find(|r| r.id == *run_id)
                .ok_or("no such run")?;
            let before = r.tasks.len();
            for s in &specs {
                let sid = child_id(run_id, &s.name);
                r.tasks.push(TaskInfo::new(s.clone(), sid, 0, t));
            }
            let (acts, changed) = r.step(Event::PlanAdded(plan));
            let refused = acts.iter().find_map(|a| match a {
                Action::Refuse(x) => Some(explain(x)),
                _ => None,
            });
            if let Some(why) = refused {
                r.tasks.truncate(before);
                return Err(why);
            }
            r.taint = r.taint.join(t);
            self.act(r, queue, acts, &changed, "")
        };
        if let Err(e) = self.log_plan(ep, &root, run_id, &specs, t).await {
            self.abort_plan(run_id, &launch);
            return Err(e);
        }
        self.wake.notify_one();
        for name in launch {
            self.launch(run_id.clone(), name);
        }
        let names: Vec<&str> = specs.iter().take(8).map(|s| s.name.as_str()).collect();
        let accepted = specs.len();
        Ok(json!({"run": run_id.0, "accepted": accepted, "tasks": names}).to_string())
    }

    /// The plan, in the run's root log (where a restart reads it) and without prompts in the
    /// leader's own.
    async fn log_plan(
        &self,
        ep: &Ep,
        root: &SessionId,
        run_id: &RunId,
        specs: &[Spec],
        t: Taint,
    ) -> Result<(), String> {
        for s in specs {
            let spawn = |prompt: &str| {
                Entry::Admin(Admin::Spawn {
                    session: child_id(run_id, &s.name),
                    name: s.name.clone(),
                    after: s.after.clone(),
                    prompt: prompt.to_owned(),
                    write: s.write,
                    tier: s.tier,
                    builder: s.builder.clone(),
                })
            };
            let (full, bare) = (spawn(&s.prompt), spawn(""));
            self.log(root, full).await.map_err(|e| e.to_string())?;
            self.log(&ep.session, bare)
                .await
                .map_err(|e| e.to_string())?;
        }
        if t != Taint::default() {
            let e = Entry::Admin(Admin::Taint(t));
            self.log(root, e).await.map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// The plan could not be logged, so a restart would not know it: the run is stopped and the
    /// tasks that were about to start end as failed.
    fn abort_plan(self: &Rc<Self>, run_id: &RunId, started: &[String]) {
        let mut st = self.st.borrow_mut();
        let St { runs, queue, .. } = &mut *st;
        let Some(r) = runs.iter_mut().find(|r| r.id == *run_id) else {
            return;
        };
        let (acts, changed) = r.step(Event::Stopped);
        self.act(r, queue, acts, &changed, "");
        let why = "the plan could not be written to the log";
        for name in started {
            if let Some(t) = r.task_mut(name) {
                t.end = Some(Report::new(Status::Failed, false, why));
            }
            let ev = Event::Finished {
                name: name.clone(),
                ok: false,
                tokens: 0,
            };
            let (acts, changed) = r.step(ev);
            self.act(r, queue, acts, &changed, name);
        }
        drop(st);
        self.wake.notify_one();
    }

    /// The message goes into the task's log as a peer's observation, where it survives a restart;
    /// the task reads it when its turn ends (or when it is started again).
    async fn send(&self, ep: &Ep, args: &Value) -> Result<String, String> {
        let to = args.get("to").and_then(Value::as_str).unwrap_or_default();
        let text = args.get("text").and_then(Value::as_str).unwrap_or_default();
        if text.is_empty() || text.len() > PROMPT_MAX {
            return Err(format!("a message is 1-{PROMPT_MAX} bytes"));
        }
        let session = {
            // The episode's run, or the one run with an open task of that name.
            let st = self.st.borrow();
            let open = |r: &&Run| {
                let in_run = ep.run.as_ref().is_none_or(|x| *x == r.id);
                in_run && r.task(to).is_some_and(|t| t.live && t.end.is_none())
            };
            let mut found = st.runs.iter().filter(open);
            let (Some(r), None) = (found.next(), found.next()) else {
                return Err(format!("there is not exactly one running task `{to}`"));
            };
            r.task(to).map(|t| t.session.clone())
        };
        let session = session.ok_or("task vanished")?;
        let note = Entry::Observation {
            source: Source::Peer,
            text: text.to_owned(),
        };
        self.log(&session, note).await.map_err(|e| e.to_string())?;
        ep.done.set(true);
        Ok(format!("sent to {to}"))
    }

    /// Searches the past (the roots and the thread). Only short passages are kept from each log;
    /// the result carries the taint of the logs it was found in.
    async fn recall(&self, ep: &Ep, args: &Value) -> Result<String, String> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let store = &self.host.store;
        let mut logs = Vec::new();
        let mut taints = Vec::new();
        for id in store.sessions().await.map_err(|e| e.to_string())? {
            if id.0.starts_with("root-") || id.0 == THREAD {
                let es = store.read(&id, Seq(0)).await.map_err(|e| e.to_string())?;
                let thread = id.0 == THREAD;
                taints.push(if thread { Taint::default() } else { taint(&es) });
                logs.push((id.0, passages(&es)));
            }
        }
        let mut out = String::new();
        let mut t = Taint::default();
        for (i, p) in search(&logs, query, 5) {
            let (src, _) = logs.get(i).ok_or("recall: bad index")?;
            t = t.join(taints.get(i).copied().unwrap_or_default());
            let line = format!("[{src}] {}\n", cut(p, 300));
            if out.len() + line.len() > RECALL_MAX {
                break;
            }
            out += &line;
        }
        self.tainted(ep, t).await?;
        Ok(if out.is_empty() {
            "nothing found".into()
        } else {
            out
        })
    }

    /// Reads from a run: `report.json` is the task's typed end, taken from its log, and any other
    /// file under the runs directory is a body. The leader has no way to write.
    async fn read(&self, ep: &Ep, args: &Value) -> Result<String, String> {
        let rel = args.get("path").and_then(Value::as_str).unwrap_or_default();
        let path = Path::new(rel);
        if !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err("path must stay inside the runs directory".into());
        }
        let mut parts = rel.split(['/', '\\']);
        let (Some(run), Some(task), Some(file)) = (parts.next(), parts.next(), parts.next()) else {
            return Err("path is <run>/<task>/<file>".into());
        };
        let sid = child_id(&RunId(run.to_owned()), task);
        let es = self
            .host
            .store
            .read(&sid, Seq(0))
            .await
            .map_err(|e| e.to_string())?;
        if es.is_empty() {
            return Err("no such task".into());
        }
        let text = if file == "report.json" && rel.matches(['/', '\\']).count() == 2 {
            let end = es.iter().rev().find_map(|e| match e {
                Entry::Admin(Admin::End {
                    status,
                    verified,
                    summary,
                }) => Some(json!({"status": status, "verified": verified, "summary": summary})),
                _ => None,
            });
            end.ok_or("that task has not ended")?.to_string()
        } else {
            let path = Path::new(&ep.workspace).join(".log10/runs").join(rel);
            let bytes = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
            String::from_utf8_lossy(&bytes).into_owned()
        };
        self.tainted(ep, taint(&es)).await?;
        Ok(cut(&text, READ_MAX).to_owned())
    }

    /// A proposal goes to the human as a card. It is not kept in any brief (only how many wait
    /// is), and an episode that read tainted content cannot make one: the proposal would carry
    /// that content to the human's approval and into every later brief.
    fn propose(&self, ep: &Ep, args: &Value) -> Result<String, String> {
        if ep.taint.get() != Taint::default() {
            return Err(
                "this episode read external or private content, so it cannot propose".into(),
            );
        }
        let text = args
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if text.is_empty() || text.len() > approvals::STANDING_MAX {
            let max = approvals::STANDING_MAX;
            return Err(format!("a standing instruction is 1-{max} bytes"));
        }
        let id = RequestId(format!("p{}", self.id("proposal")));
        let item = {
            let mut st = self.st.borrow_mut();
            if st.proposals.len() >= PROPOSALS_MAX {
                return Err("too many proposals are waiting for the human".into());
            }
            st.proposals.push((id.clone(), text.to_owned()));
            approvals::proposal_item(&id, text)
        };
        (self.notice)(Notice::Attention(item));
        Ok("proposed; it takes effect only if the human approves".into())
    }

    /// Marks the episode as having read tainted data: recorded before the result is committed.
    async fn tainted(&self, ep: &Ep, t: Taint) -> Result<(), String> {
        let now = ep.taint.get().join(t);
        if now != ep.taint.get() {
            ep.taint.set(now);
            let e = Entry::Admin(Admin::Taint(t));
            self.log(&ep.session, e).await.map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    // ---- the leader's episodes -----------------------------------------------------------

    /// The brief's input: what a human wrote and what the Host counts from the present state.
    fn present(&self, cause: &Cause) -> Present {
        let st = self.st.borrow();
        let runs = st.runs.iter().filter(|r| r.active()).map(|r| {
            let slots = r.sched.tasks();
            let mut counts = [0u32; 5];
            for s in slots {
                let i = match s.status {
                    Status::Pending => 0,
                    Status::Running => 1,
                    Status::Done => 2,
                    Status::Failed => 3,
                    Status::Cancelled => 4,
                };
                if let Some(c) = counts.get_mut(i) {
                    *c += 1;
                }
            }
            let open = || slots.iter().filter(|s| !terminal(s.status));
            RunView {
                id: r.id.0.clone(),
                request: r.request.clone(),
                phase: open().map(|s| s.phase).min().unwrap_or(0),
                counts,
                budget_left: r.budget_left(),
                task_names: open().take(12).map(|s| s.name.clone()).collect(),
            }
        });
        let card = |i: &log10_kernel::attention::Item| CardView {
            run: i.root.0.trim_start_matches("root-").to_owned(),
            kind: i.effect.kind(),
            count: u32::try_from(i.waiters.len()).unwrap_or(u32::MAX),
        };
        Present {
            standing: st.standing.iter().map(|(_, t)| t.clone()).collect(),
            runs: runs.collect(),
            cards: st.attention.items().iter().map(card).collect(),
            proposals: u32::try_from(st.proposals.len()).unwrap_or(u32::MAX),
            trigger: match cause {
                Cause::Human { text, .. } => Trigger::Human(text.clone()),
                Cause::Wake { trigger, .. } => trigger.clone(),
            },
            last_exchange: st.last.clone(),
        }
    }

    /// One episode: a new session whose first entries are `<env>` and the brief. It ends after a
    /// `spawn` or `send`, or when the model answers without a call. Nothing carries over.
    pub(super) async fn episode(self: &Rc<Self>, cause: Cause) {
        let (ws, run, human, taint0) = match &cause {
            Cause::Human { workspace, text } => (
                workspace.clone(),
                None,
                Some(text.clone()),
                Taint::default(),
            ),
            Cause::Wake { run, taint, .. } => {
                let st = self.st.borrow();
                let ws = st
                    .runs
                    .iter()
                    .find(|r| r.id == *run)
                    .map(|r| r.workspace.clone());
                (ws.unwrap_or_default(), Some(run.clone()), None, *taint)
            }
        };
        // Set once the leader has answered a finished run, so a crash in between wakes it again.
        let mut finished = None;
        if let Cause::Wake {
            run, wake, event, ..
        } = &cause
        {
            let root = self
                .st
                .borrow()
                .runs
                .iter()
                .find(|r| r.id == *run)
                .map(|r| r.root.clone());
            if let Some(root) = root {
                let text = serde_json::to_string(event).unwrap_or_default();
                let note = Entry::Observation {
                    source: Source::Host,
                    text,
                };
                drop(self.log(&root, note).await);
                finished = (*wake == Wake::Finished).then(|| run.clone());
            }
        }
        let text = brief(&self.present(&cause));
        let ep = Rc::new(Ep {
            session: SessionId(format!("ep-{}", self.id("episode"))),
            run,
            workspace: ws.clone(),
            human: human.clone(),
            taint: Count::new(taint0),
            done: Count::new(false),
            spawned: Count::new(false),
            made: RefCell::new(None),
        });
        let (net, sandbox) = (self.host.net.clone(), self.host.sandbox.clone());
        let ports = Ports {
            sleep: crate::model::tokio_sleep(),
            store: self.host.store.clone(),
            model: self.host.model.clone(),
            cell: Rc::new(LeaderCell {
                core: self.clone(),
                ep: ep.clone(),
            }),
        };
        let w = ws.clone();
        let env = move || env_text(Path::new(&w), &net, &sandbox);
        let params = self.cfg.tiers.lead.clone();
        let opened = Session::open(ep.session.clone(), ports, builder(), params, ws, env, None);
        let Ok(mut s) = opened.await else {
            return;
        };
        if taint0 != Taint::default() {
            let e = Entry::Admin(Admin::Taint(taint0));
            drop(self.log(&ep.session, e).await);
        }
        let ended = s.run(Some(text), &Cancel::new()).await;
        // What the episode cost is the run's: a leader that wakes often spends the run's budget.
        let charged = ep.run.clone().or_else(|| ep.made.borrow().clone());
        if let Some(run) = charged {
            self.charge(&run, tokens_of(s.entries())).await;
        }
        if let (Some(run), Ok(_)) = (finished, &ended) {
            self.reported(&run).await;
        }
        if let (Some(h), Ok(_)) = (human, ended) {
            self.thread(&h, last_text(s.entries()), ep.taint.get())
                .await;
        }
    }

    /// The leader has been told how a run ended: say so in its root log and let the run go from
    /// memory. A run that has work again (the leader added a plan) is not done and stays.
    async fn reported(&self, run: &RunId) {
        let root = {
            let st = self.st.borrow();
            let done = st.runs.iter().find(|r| r.id == *run && !r.active());
            done.map(|r| r.root.clone())
        };
        let Some(root) = root else {
            return;
        };
        let e = Entry::Admin(Admin::Control(Control::Reported));
        drop(self.log(&root, e).await);
        self.st
            .borrow_mut()
            .runs
            .retain(|r| r.id != *run || r.active());
    }

    /// The human's thread: the exchange as the human reads it, with the taint of the episode that
    /// wrote the reply. The next episode reads the pair as `shown` makes it.
    async fn thread(&self, human: &str, reply: Option<&str>, t: Taint) {
        let thread = SessionId(THREAD.into());
        drop(
            self.log(
                &thread,
                Entry::User {
                    text: human.to_owned(),
                },
            )
            .await,
        );
        let text = reply.map_or("(started work)", |r| cut(r, SUMMARY_MAX));
        let a = Entry::Assistant {
            text: text.to_owned(),
            reasoning: Vec::new(),
            calls: Vec::new(),
            usage: Default::default(),
            model: self.lead_model(),
        };
        drop(self.log(&thread, a).await);
        if t != Taint::default() {
            drop(self.log(&thread, Entry::Admin(Admin::Taint(t))).await);
        }
        self.st.borrow_mut().last = Some((cut(human, SUMMARY_MAX).to_owned(), shown(reply, t)));
    }
}

/// The cell of a leader episode: its tools are the conductor's, not the sandbox's.
struct LeaderCell<S, M, C> {
    core: Rc<Core<S, M, C>>,
    ep: Rc<Ep>,
}

impl<S: Store + 'static, M: Model + 'static, C: Cell + 'static> Cell for LeaderCell<S, M, C> {
    async fn run(&self, name: &str, args: &Value) -> Result<Output, Error> {
        let (c, ep) = (&self.core, &*self.ep);
        let r = match name {
            "spawn" => c.spawn(ep, args).await,
            "send" => c.send(ep, args).await,
            "recall" => c.recall(ep, args).await,
            "read" => c.read(ep, args).await,
            "propose" => c.propose(ep, args),
            other => Err(format!("the conductor has no tool `{other}`")),
        };
        let model = r.unwrap_or_else(|e| format!("error: {e}"));
        Ok(Output {
            model,
            display: None,
            exit: None,
        })
    }

    async fn cancel(&self) -> Result<(), Error> {
        Ok(())
    }

    /// The conductor's tools act inside the host and decide their own effects (a spawn's mandate).
    fn effect(&self, _: &str, _: &Value) -> Option<Effect> {
        None
    }

    fn finished(&self) -> bool {
        self.ep.done.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lead_has_the_paragraph_and_no_working_tool() {
        let b = builder();
        assert!(b.system.contains("You are the conductor."));
        let names: Vec<&str> = b.tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, ["spawn", "send", "recall", "read", "propose"]);
    }

    #[test]
    fn names_cannot_look_like_an_option() {
        assert!(valid_name("scan_1") && valid_name("a-b"));
        assert!(!valid_name("-rf") && !valid_name("") && !valid_name("a b"));
    }
}
