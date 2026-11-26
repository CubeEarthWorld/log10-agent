//! The role `lead` (design §3.10): a conductor that lives in rounds. Each round is a child
//! session of the lead's own (root) session, started from the fixed part and a [`brief`] the
//! Host computes from the present state, so a finished run or an earlier round never reaches
//! it, and its labels are exactly those of what the brief was made from. The lead's session
//! holds one `Admin::Spawn` per round (the person's words, when they woke it); a round holds its
//! plan, and ends with `Admin::End` (the lead's answer).
//!
//! A round starts when the person speaks ([`Lead::tell`]), a plan ends or fails after its retry
//! (failures close together are told at once, [`Lead::with_gap`]), the budget runs low, an agent
//! asks or writes to the lead, or a schedule fires. The lead proposes standing instructions with
//! `propose`; it is a floor touch, so only a person can approve it (the card shows the round's
//! labels), and only then is the line added to `roles/lead/AGENTS.md`.

pub mod brief;

use crate::agents::{Agents, Cells, Wake, child_id};
use brief::{Brief, CardView, Present, RunView, Trigger};
use futures_util::future::LocalBoxFuture;
use log10_host::error::Error;
use log10_host::model::Model;
use log10_host::store::Store;
use log10_host::tool::{Cx, Extension, Output, Tool};
use log10_host::{Host, Input};
use log10_kernel::grant::Grant;
use log10_kernel::seal::Operator;
use log10_proto::{
    Admin, Callers, Class, Entry, Json, Labels, Part, RoleName, Seq, SessionId, Status, Target,
    Tier, ToolSpec, Touch, TurnEnd,
};
use serde_json::{Value, json};
use std::cell::{Cell as Flag, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;
use tokio::sync::mpsc;

/// The lead-only instructions, in the home.
pub const INSTRUCTIONS: &str = "roles/lead/AGENTS.md";
/// The target a proposal touches: under `config:`, so only a person answers it.
pub const PROPOSAL: &str = "config:roles/lead/AGENTS.md";
const ROLE: &str = "lead";

/// Why a round starts.
#[derive(Debug, Clone, PartialEq)]
enum Wakeup {
    Human(String),
    Plan(Wake),
    Said { text: String, labels: Labels },
}

/// Lists the owner's schedules for the brief (the `schedule` extension's `upcoming`).
pub type Upcoming = Rc<dyn Fn(&SessionId) -> Vec<(String, Labels)>>;

struct Inner<S: Store + 'static, M: Model + 'static> {
    host: RefCell<Weak<Host<S, M>>>,
    agents: Agents<S, M>,
    cells: Cells,
    id: SessionId,
    tx: mpsc::UnboundedSender<Wakeup>,
    rx: RefCell<Option<mpsc::UnboundedReceiver<Wakeup>>>,
    later: RefCell<VecDeque<Wakeup>>,
    gap: Flag<Duration>,
    upcoming: RefCell<Option<Upcoming>>,
}

/// The lead of one root session `id` (started by an Operator with role `lead`).
pub struct Lead<S: Store + 'static, M: Model + 'static>(Rc<Inner<S, M>>);

impl<S: Store + 'static, M: Model + 'static> Clone for Lead<S, M> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<S: Store + 'static, M: Model + 'static> Lead<S, M> {
    /// Takes the plan and message wakes of `agents` that belong to this lead's rounds.
    pub fn new(agents: &Agents<S, M>, cells: Cells, id: SessionId) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let me = Self(Rc::new(Inner {
            host: RefCell::new(Weak::new()),
            agents: agents.clone(),
            cells,
            id,
            tx,
            rx: RefCell::new(Some(rx)),
            later: RefCell::default(),
            gap: Flag::new(Duration::from_secs(30)),
            upcoming: RefCell::default(),
        }));
        let weak = Rc::downgrade(&me.0);
        agents.on_wake(Rc::new(move |w: Wake| {
            let Some(me) = weak.upgrade() else {
                return false;
            };
            let target = match &w {
                Wake::Plan { parent, .. } => parent,
                Wake::Message { to, .. } => to,
            };
            if !me.is_round(target) {
                return false;
            }
            me.tx.send(Wakeup::Plan(w)).is_ok()
        }));
        me
    }

    pub fn bind(&self, host: &Rc<Host<S, M>>) {
        *self.0.host.borrow_mut() = Rc::downgrade(host);
    }

    /// The shortest wait before failures are told, so close ones go in one round.
    #[must_use]
    pub fn with_gap(self, gap: Duration) -> Self {
        self.0.gap.set(gap);
        self
    }

    pub fn with_schedules(self, f: Upcoming) -> Self {
        *self.0.upcoming.borrow_mut() = Some(f);
        self
    }

    /// The person speaks to the lead.
    pub fn tell(&self, _op: &Operator, text: impl Into<String>) {
        drop(self.0.tx.send(Wakeup::Human(text.into())));
    }

    /// A fired schedule (for `Schedules::on_fire`): true when it is this lead's.
    pub fn fired(&self, owner: &SessionId, text: &str, labels: &Labels) -> bool {
        if *owner != self.0.id {
            return false;
        }
        let w = Wakeup::Said {
            text: format!("schedule: {text}"),
            labels: labels.clone(),
        };
        self.0.tx.send(w).is_ok()
    }

    /// Makes the rounds with unfinished plans live again and carries on with their plans
    /// (after a restart). shortcut: reads every round's log once; upgrade when rounds that
    /// planned are marked in the lead's log.
    pub async fn resume(&self) -> Result<(), Error> {
        let host = self.0.host()?;
        for (e, _) in self.0.rounds(&host)? {
            if host.view(&e).is_err() {
                self.0.open(&host, &e).await?;
            }
            self.0.agents.resume(&e).await?;
        }
        Ok(())
    }

    /// Waits for the next wake and runs one round for it. `None` when nothing can wake it.
    pub async fn step(&self) -> Result<Option<SessionId>, Error> {
        let Some(first) = self.0.next().await else {
            return Ok(None);
        };
        let (trigger, labels, human) = self.0.trigger(first).await;
        self.round(trigger, labels, human).await.map(Some)
    }

    /// Rounds until the Host goes away. Runs in the Host's `LocalSet`.
    pub async fn serve(&self) -> Result<(), Error> {
        while self.step().await?.is_some() {}
        Ok(())
    }

    /// The brief the next round would start with.
    pub async fn brief(&self, trigger: Trigger, labels: Labels) -> Result<Brief, Error> {
        let host = self.0.host()?;
        let p = self.0.present(&host, trigger, labels).await?;
        Ok(brief::brief(&p))
    }

    /// One round: a new child session of the lead started from the brief.
    pub async fn round(
        &self,
        trigger: Trigger,
        labels: Labels,
        human: Option<String>,
    ) -> Result<SessionId, Error> {
        let host = self.0.host()?;
        let b = self.brief(trigger, labels).await?;
        let n = self.0.rounds(&host)?.len();
        let name = format!("e{n}");
        let e = child_id(&self.0.id, &name, 1);
        let spawn = Admin::Spawn {
            session: e.clone(),
            name,
            after: Vec::new(),
            prompt: human.unwrap_or_default(),
            write: false,
            tier: Tier::Lead,
            role: RoleName(ROLE.into()),
            mandate: Box::new(host.mandate(&self.0.id)?),
            model: None,
            effort: None,
            provider: None,
            agent: None,
            command: None,
        };
        host.note_task(&self.0.id, spawn).await?;
        self.0.open(&host, &e).await?;
        let input = Input::System {
            from: "lead".into(),
            parts: vec![Part::Text(b.text)],
            labels: b.labels,
        };
        let mut end = host.run(&e, Some(input)).await;
        while end.is_ok() && host.has_mail(&e) {
            end = host.run(&e, None).await;
        }
        let reply = host
            .entries(&e)?
            .iter()
            .rev()
            .find_map(|x| match x {
                Entry::Turn { text, .. } if !text.trim().is_empty() => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let status = match &end {
            Ok(TurnEnd::Done) => Status::Completed,
            Ok(TurnEnd::Cancelled) => Status::Canceled,
            _ => Status::Failed,
        };
        let summary = brief::cut(&reply, brief::EXCHANGE_MAX).to_owned();
        let fin = Admin::End {
            status,
            verified: false,
            summary,
        };
        host.note_task(&e, fin).await?;
        end?;
        Ok(e)
    }
}

impl<S: Store + 'static, M: Model + 'static> Inner<S, M> {
    fn host(&self) -> Result<Rc<Host<S, M>>, Error> {
        self.host
            .borrow()
            .upgrade()
            .ok_or_else(|| Error::Refused("the lead is not bound to a host".into()))
    }

    fn is_round(&self, s: &SessionId) -> bool {
        self.host()
            .ok()
            .and_then(|h| h.parent(s).ok().flatten())
            .is_some_and(|p| p == self.id)
    }

    /// (round, the person's words that started it) in order.
    fn rounds(&self, host: &Host<S, M>) -> Result<Vec<(SessionId, String)>, Error> {
        Ok(host
            .entries(&self.id)?
            .into_iter()
            .filter_map(|e| match e.admin() {
                Some(Admin::Spawn {
                    session, prompt, ..
                }) => Some((session.clone(), prompt.clone())),
                _ => None,
            })
            .collect())
    }

    async fn open(&self, host: &Host<S, M>, e: &SessionId) -> Result<(), Error> {
        let ws = host
            .view(&self.id)?
            .config
            .map(|c| PathBuf::from(c.workspace))
            .unwrap_or_default();
        let cell = (self.cells)(&ws);
        host.start_child(&self.id, e.clone(), RoleName(ROLE.into()), ws, cell, "none")
            .await
    }

    async fn next(&self) -> Option<Wakeup> {
        if let Some(w) = self.later.borrow_mut().pop_front() {
            return Some(w);
        }
        let mut rx = self.rx.borrow_mut().take()?;
        let w = rx.recv().await;
        *self.rx.borrow_mut() = Some(rx);
        w
    }

    /// Failures waiting in the queue after the gap join the first one; anything else waits.
    async fn failures(&self, first: Wake) -> Vec<Wake> {
        tokio::time::sleep(self.gap.get()).await;
        let mut all = vec![first];
        let mut rx = self.rx.borrow_mut().take();
        if let Some(r) = rx.as_mut() {
            while let Ok(w) = r.try_recv() {
                match w {
                    Wakeup::Plan(
                        f @ Wake::Plan {
                            why: log10_kernel::sched::Wake::Failed,
                            ..
                        },
                    ) => all.push(f),
                    other => self.later.borrow_mut().push_back(other),
                }
            }
        }
        *self.rx.borrow_mut() = rx;
        all
    }

    async fn trigger(&self, w: Wakeup) -> (Trigger, Labels, Option<String>) {
        match w {
            Wakeup::Human(t) => (Trigger::Human(t.clone()), Labels::default(), Some(t)),
            Wakeup::Said { text, labels } => (Trigger::Message(text), labels, None),
            Wakeup::Plan(Wake::Message {
                from, text, labels, ..
            }) => (Trigger::Message(format!("{from}: {text}")), labels, None),
            Wakeup::Plan(Wake::Plan {
                report: Some(r),
                why: log10_kernel::sched::Wake::Finished,
                ..
            }) => {
                let t = Trigger::Report {
                    status: r.status(),
                    passed: r.verified(),
                    summary: r.summary(),
                };
                (t, r.labels, None)
            }
            Wakeup::Plan(
                f @ Wake::Plan {
                    why: log10_kernel::sched::Wake::Failed,
                    ..
                },
            ) => {
                let all = self.failures(f).await;
                let runs: Vec<String> = all
                    .iter()
                    .filter_map(|w| match w {
                        Wake::Plan { parent, .. } => Some(self.run_name(parent)),
                        Wake::Message { .. } => None,
                    })
                    .collect();
                let text = format!(
                    "{} task failure(s), after a retry each, in run(s) {}",
                    all.len(),
                    runs.join(", ")
                );
                (Trigger::Message(text), Labels::default(), None)
            }
            Wakeup::Plan(Wake::Plan { parent, why, .. }) => {
                let text = format!("run {}: {why:?}", self.run_name(&parent));
                (Trigger::Message(text), Labels::default(), None)
            }
        }
    }

    fn run_name(&self, round: &SessionId) -> String {
        round.0.clone()
    }

    async fn present(
        &self,
        host: &Host<S, M>,
        trigger: Trigger,
        trigger_labels: Labels,
    ) -> Result<Present, Error> {
        let data = host.role_data(&RoleName(ROLE.into()));
        let want = |item: &str| data.brief.is_empty() || data.brief.iter().any(|b| b == item);
        let rounds = self.rounds(host)?;
        let mut p = Present {
            trigger,
            trigger_labels,
            last_exchange: None,
            exchange_labels: Labels::default(),
            standing: Vec::new(),
            runs: Vec::new(),
            cards: Vec::new(),
            proposals: 0,
            schedules: Vec::new(),
        };
        if want("exchange")
            && let Some((e, words)) = rounds.iter().rev().find(|(_, w)| !w.is_empty())
        {
            let log = host.store().read(e, Seq(0)).await?;
            let answer = log.iter().rev().find_map(|x| match x.admin() {
                Some(Admin::End { summary, .. }) => Some(summary.clone()),
                _ => None,
            });
            if let Some(a) = answer {
                p.last_exchange = Some((words.clone(), a));
                p.exchange_labels = log10_kernel::labels::labels(&log);
            }
        }
        // The instructions extension puts them in every round's <env> when the role has it.
        if want("standing") && !data.extensions.iter().any(|x| x == "instructions") {
            let text = std::fs::read_to_string(host.home().join(INSTRUCTIONS)).unwrap_or_default();
            p.standing = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if want("runs") {
            for (e, words) in &rounds {
                let Some(g) = self.agents.progress(e) else {
                    continue;
                };
                let labels = host.view(e).map(|v| v.labels).unwrap_or_default();
                let request = if words.is_empty() {
                    "(planned in a round the host started)".into()
                } else {
                    words.clone()
                };
                p.runs.push(RunView {
                    id: e.0.clone(),
                    request,
                    phase: g.phase,
                    counts: g.counts,
                    budget_left: g.budget_left,
                    task_names: g.names,
                    labels,
                });
            }
        }
        for c in host.cards().into_iter().filter(|c| c.root == self.id) {
            for i in &c.instances {
                if i.touch.target.0 == PROPOSAL {
                    p.proposals += i.count;
                } else if want("attention") {
                    p.cards.push(CardView {
                        run: c.request.0.clone(),
                        kind: i.touch.class,
                        count: i.count,
                    });
                }
            }
        }
        if want("schedules")
            && let Some(f) = self.upcoming.borrow().clone()
        {
            p.schedules = f(&self.id);
        }
        Ok(p)
    }
}

struct Propose {
    spec: ToolSpec,
    home: Rc<RefCell<Option<PathBuf>>>,
}

impl Tool for Propose {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// A floor touch: in every mode only a person approves it (§3.5 step 1), seeing the labels
    /// of the round that proposed it.
    fn touches(&self, _args: &Value) -> Vec<Touch> {
        vec![Touch {
            target: Target(PROPOSAL.into()),
            class: Class::Change,
        }]
    }

    fn run<'a>(&'a self, args: Value, _: Vec<Grant>, _cx: Cx<'a>) -> LocalBoxFuture<'a, Output> {
        Box::pin(async move {
            let text = args.get("text").and_then(Value::as_str).unwrap_or_default();
            let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let Some(home) = self.home.borrow().clone() else {
                return Output::error("error: the lead is not bound to a host");
            };
            if line.is_empty() {
                return Output::error("error: text: the instruction to add");
            }
            let path = home.join(INSTRUCTIONS);
            let add = || -> std::io::Result<()> {
                if let Some(d) = path.parent() {
                    std::fs::create_dir_all(d)?;
                }
                let mut f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)?;
                std::io::Write::write_all(&mut f, format!("{line}\n").as_bytes())
            };
            match add() {
                Ok(()) => Output::ok(format!("added to {INSTRUCTIONS}: {line}")),
                Err(e) => Output::error(format!("error: {INSTRUCTIONS}: {e}")),
            }
        })
    }
}

/// The `propose` tool's extension (id `lead`).
pub struct Proposals {
    home: Rc<RefCell<Option<PathBuf>>>,
}

impl Proposals {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home: Rc::new(RefCell::new(Some(home))),
        }
    }
}

impl Extension for Proposals {
    fn id(&self) -> &str {
        "lead"
    }

    fn tools(&self) -> Vec<Rc<dyn Tool>> {
        let spec = ToolSpec {
            name: "propose".into(),
            summary: "Propose a standing instruction for the lead. It is added only if the person approves.".into(),
            schema: Json(
                json!({"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]})
                    .to_string(),
            ),
            callers: Callers::Both,
            retryable: false,
            paths: Vec::new(),
        };
        vec![Rc::new(Propose {
            spec,
            home: Rc::clone(&self.home),
        })]
    }
}

#[cfg(test)]
mod tests;
