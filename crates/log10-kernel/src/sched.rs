//! Scheduler of one run as a pure state machine (§3.9). The state is never stored: the Host
//! rebuilds it by folding the same events (derived from the logs), so resume is idempotent.

use crate::mandate::Budget;
use log10_proto::Status;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Which kind of model runs the task (§3.9); the Host maps it to a model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Lead,
    #[default]
    Work,
    Scout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub name: String,
    pub tier: Tier,
    pub after: Vec<String>,
    /// Reserved at start; the Host caps the child at this (its mandate's `budget.tokens`).
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub name: String,
    pub tier: Tier,
    /// Indices of `after` tasks; always smaller than this slot's index (tasks are kept in topological order).
    pub after: Vec<usize>,
    pub tokens: u64,
    pub phase: u32,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    budget: Budget,
    tasks: Vec<Slot>,
    limit: u32,
    spent: u64,
    /// Sum of `tokens` over Running tasks.
    reserved: u64,
    running: u32,
    started: u32,
    streak: u32,
    paused: bool,
    stopped: bool,
    human: bool,
    warned: bool,
    starved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    PlanAdded(Vec<Task>),
    /// A fact: the task is running (its session exists). Never refused for capacity or budget.
    Started(String),
    Finished {
        name: String,
        ok: bool,
        tokens: u64,
    },
    /// Tokens the Host spent for the run outside its tasks (the leader's episodes). Charged at
    /// most up to what the budget has left, so `spent + reserved <= tokens` still holds.
    Charged(u64),
    RateLimited,
    Succeeded,
    Paused,
    Resumed,
    Stopped,
    HumanActive(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    Finished,
    Failed,
    BudgetThreshold,
    /// Runnable work exists but capacity is 0 and nothing runs, so nothing would ever start.
    NoCapacity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Duplicate(String),
    Unknown(String),
    Cycle,
    Stopped,
    NotReady(String),
    NotRunning(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Start(String),
    WakeLeader(Wake),
    Refuse(Refusal),
}

fn terminal(s: Status) -> bool {
    matches!(s, Status::Done | Status::Failed | Status::Cancelled)
}

impl State {
    /// A live run.
    pub fn new(budget: Budget) -> Self {
        Self::with_paused(budget, false)
    }

    /// A replay: starts paused, so only `Started` marks a task Running; `Resumed` ends it (§3.3).
    pub fn resuming(budget: Budget) -> Self {
        Self::with_paused(budget, true)
    }

    fn with_paused(budget: Budget, paused: bool) -> Self {
        Self {
            budget,
            tasks: Vec::new(),
            limit: budget.concurrency,
            spent: 0,
            reserved: 0,
            running: 0,
            started: 0,
            streak: 0,
            paused,
            stopped: false,
            human: false,
            warned: false,
            starved: false,
        }
    }

    pub fn tasks(&self) -> &[Slot] {
        &self.tasks
    }

    /// Current AIMD concurrency limit (before holding a slot back for a human).
    pub fn limit(&self) -> u32 {
        self.limit
    }

    pub fn spent(&self) -> u64 {
        self.spent
    }

    pub fn reserved(&self) -> u64 {
        self.reserved
    }

    pub fn running(&self) -> u32 {
        self.running
    }

    /// One slot is held back while a human-interactive session is active.
    pub fn capacity(&self) -> u32 {
        self.limit.saturating_sub(u32::from(self.human))
    }

    fn status(&self, i: usize) -> Option<Status> {
        self.tasks.get(i).map(|t| t.status)
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.tasks.iter().position(|t| t.name == name)
    }

    fn deps_done(&self, t: &Slot) -> bool {
        t.after
            .iter()
            .all(|&j| self.status(j) == Some(Status::Done))
    }

    fn affordable(&self, t: &Slot) -> bool {
        let need = u128::from(self.spent) + u128::from(self.reserved) + u128::from(t.tokens);
        need <= u128::from(self.budget.tokens) && self.started < self.budget.agents
    }

    fn ready(&self, i: usize) -> bool {
        self.tasks.get(i).is_some_and(|t| {
            t.status == Status::Pending
                && self.deps_done(t)
                && self.affordable(t)
                && self.running < self.capacity()
        })
    }

    fn start(&mut self, i: usize) {
        if let Some(t) = self.tasks.get_mut(i) {
            t.status = Status::Running;
            self.started = self.started.saturating_add(1);
            self.running = self.running.saturating_add(1);
            self.reserved = self.reserved.saturating_add(t.tokens);
        }
    }

    fn add(&mut self, tasks: Vec<Task>) -> Result<(), Refusal> {
        if self.stopped {
            return Err(Refusal::Stopped);
        }
        let mut index: HashMap<String, (usize, u32)> = self
            .tasks
            .iter()
            .enumerate()
            .map(|(i, t)| (t.name.clone(), (i, t.phase)))
            .collect();
        let mut seen = std::collections::HashSet::new();
        for t in &tasks {
            if index.contains_key(&t.name) || !seen.insert(t.name.as_str()) {
                return Err(Refusal::Duplicate(t.name.clone()));
            }
        }
        if let Some(a) = tasks
            .iter()
            .flat_map(|t| &t.after)
            .find(|a| !index.contains_key(*a) && !seen.contains(a.as_str()))
        {
            return Err(Refusal::Unknown(a.clone()));
        }
        let mut new = Vec::new();
        let mut rest = tasks;
        while !rest.is_empty() {
            let (now, later): (Vec<Task>, Vec<Task>) = rest
                .into_iter()
                .partition(|t| t.after.iter().all(|a| index.contains_key(a)));
            if now.is_empty() {
                return Err(Refusal::Cycle);
            }
            for t in now {
                let deps: Vec<(usize, u32)> = t
                    .after
                    .iter()
                    .filter_map(|a| index.get(a).copied())
                    .collect();
                let phase = deps
                    .iter()
                    .map(|&(_, p)| p.saturating_add(1))
                    .max()
                    .unwrap_or(0);
                index.insert(t.name.clone(), (self.tasks.len() + new.len(), phase));
                let after = deps.into_iter().map(|(i, _)| i).collect();
                new.push(Slot {
                    name: t.name,
                    tier: t.tier,
                    after,
                    tokens: t.tokens,
                    phase,
                    status: Status::Pending,
                });
            }
            rest = later;
        }
        self.tasks.extend(new);
        self.cancel_orphans();
        Ok(())
    }

    /// Pending tasks that depend on a failed or cancelled task can never run. Returns whether any was cancelled.
    fn cancel_orphans(&mut self) -> bool {
        let mut any = false;
        for i in 0..self.tasks.len() {
            let dead = self.tasks.get(i).is_some_and(|t| {
                t.status == Status::Pending
                    && t.after.iter().any(|&j| {
                        matches!(self.status(j), Some(Status::Failed | Status::Cancelled))
                    })
            });
            if let (true, Some(t)) = (dead, self.tasks.get_mut(i)) {
                t.status = Status::Cancelled;
                any = true;
            }
        }
        any
    }
}

pub fn step(mut s: State, ev: Event) -> (State, Vec<Action>) {
    let mut out = Vec::new();
    match ev {
        Event::PlanAdded(tasks) => {
            let before = s
                .tasks
                .iter()
                .filter(|t| t.status == Status::Cancelled)
                .count();
            match s.add(tasks) {
                Ok(()) => {
                    let after = s
                        .tasks
                        .iter()
                        .filter(|t| t.status == Status::Cancelled)
                        .count();
                    if after > before {
                        out.push(Action::WakeLeader(Wake::Failed));
                    }
                }
                Err(r) => out.push(Action::Refuse(r)),
            }
        }
        Event::Started(name) => match s.find(&name) {
            None => out.push(Action::Refuse(Refusal::Unknown(name))),
            Some(i) => match s.status(i) {
                Some(Status::Running) => {}
                Some(Status::Pending) => s.start(i),
                _ => out.push(Action::Refuse(Refusal::NotReady(name))),
            },
        },
        Event::Finished { name, ok, tokens } => {
            let found = s.find(&name);
            match found.filter(|&i| s.status(i) == Some(Status::Running)) {
                None if found.is_none() => out.push(Action::Refuse(Refusal::Unknown(name))),
                Some(i) => {
                    if let Some(t) = s.tasks.get_mut(i) {
                        // Charged at most the reservation, so spent + reserved never exceeds the budget.
                        s.spent = s.spent.saturating_add(tokens.min(t.tokens));
                        s.reserved = s.reserved.saturating_sub(t.tokens);
                        s.running = s.running.saturating_sub(1);
                        t.status = if ok { Status::Done } else { Status::Failed };
                    }
                    if !ok {
                        s.cancel_orphans();
                        out.push(Action::WakeLeader(Wake::Failed));
                    }
                    if s.tasks.iter().all(|t| terminal(t.status)) {
                        out.push(Action::WakeLeader(Wake::Finished));
                    }
                }
                None => out.push(Action::Refuse(Refusal::NotRunning(name))),
            }
        }
        Event::Charged(n) => {
            let left = s.budget.tokens.saturating_sub(s.spent);
            s.spent = s
                .spent
                .saturating_add(n.min(left.saturating_sub(s.reserved)));
        }
        Event::RateLimited => {
            s.limit = (s.limit / 2).max(1).min(s.budget.concurrency);
            s.streak = 0;
        }
        Event::Succeeded => {
            s.streak = s.streak.saturating_add(1);
            // "Sustained": one full window of successes at the current limit.
            if s.streak >= s.limit.max(1) {
                s.limit = s.limit.saturating_add(1).min(s.budget.concurrency);
                s.streak = 0;
            }
        }
        Event::Paused => s.paused = true,
        Event::Resumed => s.paused = false,
        Event::Stopped => {
            s.stopped = true;
            for t in &mut s.tasks {
                if t.status == Status::Pending {
                    t.status = Status::Cancelled;
                }
            }
        }
        Event::HumanActive(on) => s.human = on,
    }
    if !s.paused && !s.stopped {
        for i in 0..s.tasks.len() {
            if s.running >= s.capacity() {
                break;
            }
            if s.ready(i) {
                s.start(i);
                if let Some(t) = s.tasks.get(i) {
                    out.push(Action::Start(t.name.clone()));
                }
            }
        }
    }
    // While paused (replay) nothing is decided, so a warning is not spent on a discarded action.
    let live = !s.paused && !s.stopped;
    let over = s.spent > 0 && u128::from(s.spent) * 5 >= u128::from(s.budget.tokens) * 4;
    let runnable = |t: &Slot| t.status == Status::Pending && s.deps_done(t);
    let stalled =
        live && s.running() == 0 && s.tasks.iter().any(|t| runnable(t) && !s.affordable(t));
    let starved = live
        && s.running() == 0
        && s.capacity() == 0
        && s.tasks.iter().any(|t| runnable(t) && s.affordable(t));
    if live && !s.warned && (over || stalled) {
        s.warned = true;
        out.push(Action::WakeLeader(Wake::BudgetThreshold));
    }
    if starved && !s.starved {
        out.push(Action::WakeLeader(Wake::NoCapacity));
    }
    s.starved = starved;
    (s, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const NAMES: [&str; 5] = ["a", "b", "c", "d", "e"];

    fn arb_name() -> impl Strategy<Value = String> {
        prop::sample::select(NAMES.to_vec()).prop_map(str::to_owned)
    }

    fn arb_task() -> impl Strategy<Value = Task> {
        (
            arb_name(),
            prop::collection::vec(arb_name(), 0..3),
            0..40u64,
        )
            .prop_map(|(name, after, tokens)| Task {
                name,
                tier: Tier::default(),
                after,
                tokens,
            })
    }

    fn arb_event() -> impl Strategy<Value = Event> {
        prop_oneof![
            3 => prop::collection::vec(arb_task(), 1..4).prop_map(Event::PlanAdded),
            // Started is a fact that may exceed capacity, so it is tested separately.
            6 => (arb_name(), prop::bool::weighted(0.8), 0..60u64).prop_map(|(name, ok, tokens)| Event::Finished { name, ok, tokens }),
            2 => (0..60u64).prop_map(Event::Charged),
            1 => Just(Event::RateLimited),
            3 => Just(Event::Succeeded),
            1 => Just(Event::Paused),
            1 => Just(Event::Resumed),
            1 => Just(Event::Stopped),
            1 => any::<bool>().prop_map(Event::HumanActive),
        ]
    }

    fn arb_budget() -> impl Strategy<Value = Budget> {
        (0..200u64, 0..6u32, 0..4u32).prop_map(|(tokens, agents, concurrency)| Budget {
            tokens,
            agents,
            concurrency,
        })
    }

    fn fold(b: Budget, events: &[Event]) -> State {
        events
            .iter()
            .cloned()
            .fold(State::new(b), |s, e| step(s, e).0)
    }

    proptest! {
        #[test]
        fn invariants_hold(b in arb_budget(), events in prop::collection::vec(arb_event(), 0..40)) {
            let mut s = State::new(b);
            let mut starts: HashMap<String, u32> = HashMap::new();
            for e in events.iter().cloned() {
                let before = s.clone();
                let (next, actions) = step(s, e);
                s = next;
                let running: Vec<_> = s.tasks.iter().filter(|t| t.status == Status::Running).collect();
                prop_assert_eq!(s.running as usize, running.len());
                prop_assert_eq!(s.reserved, running.iter().map(|t| t.tokens).sum::<u64>());
                prop_assert!(s.running() <= b.concurrency);
                prop_assert!(s.limit <= b.concurrency);
                prop_assert!(u128::from(s.spent) + u128::from(s.reserved()) <= u128::from(b.tokens));
                prop_assert!(s.started <= b.agents);
                for a in &actions {
                    if let Action::Start(n) = a {
                        prop_assert!(s.running() <= s.capacity());
                        let i = s.find(n).unwrap();
                        prop_assert!(s.deps_done(&s.tasks[i]));
                        *starts.entry(n.clone()).or_default() += 1;
                        prop_assert_eq!(starts[n], 1, "task started twice");
                    }
                }
                for (old, new) in before.tasks.iter().zip(&s.tasks) {
                    prop_assert!(!terminal(old.status) || old.status == new.status, "terminal task changed");
                }
            }
            prop_assert_eq!(fold(b, &events), s);
        }
    }

    #[test]
    fn plan_runs_in_dependency_order_and_wakes_leader() {
        let b = Budget {
            tokens: 100,
            agents: 10,
            concurrency: 2,
        };
        let t = |n: &str, after: &[&str]| Task {
            name: n.into(),
            tier: Tier::default(),
            after: after.iter().map(|s| s.to_string()).collect(),
            tokens: 10,
        };
        let (s, a) = step(
            State::new(b),
            Event::PlanAdded(vec![t("sum", &["x", "y"]), t("x", &[]), t("y", &[])]),
        );
        assert_eq!(
            a,
            vec![Action::Start("x".into()), Action::Start("y".into())]
        );
        assert_eq!(
            s.tasks().iter().map(|t| t.phase).collect::<Vec<_>>(),
            [0, 0, 1]
        );
        let (s, a) = step(
            s,
            Event::Finished {
                name: "x".into(),
                ok: true,
                tokens: 5,
            },
        );
        assert!(a.is_empty());
        let (s, a) = step(
            s,
            Event::Finished {
                name: "y".into(),
                ok: true,
                tokens: 5,
            },
        );
        assert_eq!(a, vec![Action::Start("sum".into())]);
        let (s, a) = step(
            s,
            Event::Finished {
                name: "sum".into(),
                ok: true,
                tokens: 5,
            },
        );
        assert_eq!(a, vec![Action::WakeLeader(Wake::Finished)]);
        let (_, a) = step(s, Event::PlanAdded(vec![t("p", &["q"]), t("q", &["p"])]));
        assert_eq!(a, vec![Action::Refuse(Refusal::Cycle)]);
    }

    #[test]
    fn aimd_and_human_slot() {
        let b = Budget {
            tokens: 1000,
            agents: 100,
            concurrency: 4,
        };
        let (s, _) = step(State::new(b), Event::RateLimited);
        assert_eq!(s.limit(), 2);
        let s = (0..2).fold(s, |s, _| step(s, Event::Succeeded).0);
        assert_eq!(s.limit(), 3);
        let (s, _) = step(s, Event::HumanActive(true));
        assert_eq!(s.capacity(), 2);
    }

    fn task(n: &str, after: &[&str]) -> Task {
        Task {
            name: n.into(),
            tier: Tier::default(),
            after: after.iter().map(|s| s.to_string()).collect(),
            tokens: 10,
        }
    }

    fn big(concurrency: u32) -> Budget {
        Budget {
            tokens: 10_000,
            agents: 100,
            concurrency,
        }
    }

    fn status(s: &State, n: &str) -> Status {
        s.tasks()[s.find(n).unwrap()].status
    }

    fn fin(name: &str, ok: bool) -> Event {
        Event::Finished {
            name: name.into(),
            ok,
            tokens: 1,
        }
    }

    #[test]
    fn task_added_after_failed_dependency_is_cancelled() {
        let (s, _) = step(State::new(big(2)), Event::PlanAdded(vec![task("x", &[])]));
        let (s, _) = step(s, fin("x", false));
        let (s, a) = step(
            s,
            Event::PlanAdded(vec![task("y", &["x"]), task("z", &["y"])]),
        );
        assert_eq!(status(&s, "y"), Status::Cancelled);
        assert_eq!(status(&s, "z"), Status::Cancelled);
        assert!(a.contains(&Action::WakeLeader(Wake::Failed)));
    }

    #[test]
    fn started_is_a_fact_and_unknown_is_unknown() {
        let (s, _) = step(
            State::resuming(big(1)),
            Event::PlanAdded(vec![task("a", &[]), task("b", &[])]),
        );
        let (s, a) = step(s, Event::Started("a".into()));
        let (s, b) = step(s, Event::Started("b".into())); // over capacity 1: still a fact
        assert!(a.is_empty() && b.is_empty());
        assert_eq!(
            (status(&s, "a"), status(&s, "b")),
            (Status::Running, Status::Running)
        );
        let (s, a) = step(s, fin("b", true));
        assert!(a.is_empty());
        assert_eq!(status(&s, "b"), Status::Done);
        let (_, a) = step(s, Event::Started("nope".into()));
        assert_eq!(a, vec![Action::Refuse(Refusal::Unknown("nope".into()))]);
        let (_, a) = step(State::new(big(1)), fin("nope", true));
        assert_eq!(a, vec![Action::Refuse(Refusal::Unknown("nope".into()))]);
    }

    #[test]
    fn a_charge_stops_at_what_the_budget_has_left() {
        let b = Budget {
            tokens: 100,
            agents: 10,
            concurrency: 2,
        };
        let (s, _) = step(State::new(b), Event::PlanAdded(vec![task("a", &[])]));
        // `a` reserves 10 of the 100.
        let (s, _) = step(s, Event::Charged(50));
        assert_eq!((s.spent(), s.reserved()), (50, 10));
        let (s, _) = step(s, Event::Charged(1_000));
        assert_eq!(s.spent() + s.reserved(), 100);
        let (s, _) = step(s, fin("a", true));
        assert_eq!(s.spent(), 91, "the reservation is given back, `a` used 1");
    }

    #[test]
    fn no_capacity_wakes_the_leader_once() {
        let (s, a) = step(State::new(big(0)), Event::PlanAdded(vec![task("a", &[])]));
        assert_eq!(a, vec![Action::WakeLeader(Wake::NoCapacity)]);
        let (_, a) = step(s, Event::Succeeded);
        assert!(a.is_empty());
    }

    #[test]
    fn replay_starts_paused() {
        let (s, a) = step(
            State::resuming(big(2)),
            Event::PlanAdded(vec![task("a", &[])]),
        );
        assert!(a.is_empty() && status(&s, "a") == Status::Pending);
        let (s, a) = step(s, Event::Resumed);
        assert_eq!(a, vec![Action::Start("a".into())]);
        assert_eq!(status(&s, "a"), Status::Running);
    }

    /// A random live run, logged as only PlanAdded/Started/Finished (what the logs hold), cut at a
    /// step boundary and replayed: the run must resume exactly where it was and still finish.
    #[test]
    fn replay_then_resume_continues_the_live_run() {
        let plan = prop::collection::vec((any::<u8>(), 1..20u64), 1..7);
        let picks = prop::collection::vec((any::<usize>(), prop::bool::weighted(0.85)), 0..20);
        proptest!(|(plan in plan, picks in picks, cut in any::<prop::sample::Index>(), c in 1..4u32)| {
            let b = big(c);
            let tasks: Vec<Task> = plan.iter().enumerate().map(|(i, &(mask, tokens))| {
                let after: Vec<String> = (0..i).filter(|j| mask >> j & 1 == 1).map(|j| format!("t{j}")).collect();
                Task { name: format!("t{i}"), tier: Tier::default(), after, tokens }
            }).collect();
            let mut rec: Vec<Event> = Vec::new();
            let apply = |s: State, ev: Event, rec: &mut Vec<Event>| {
                rec.push(ev.clone());
                let (n, acts) = step(s, ev);
                for a in acts {
                    if let Action::Start(x) = a {
                        rec.push(Event::Started(x));
                    }
                }
                n
            };
            let mut live = apply(State::new(b), Event::PlanAdded(tasks), &mut rec);
            let mut snaps = vec![(State::new(b), 0), (live.clone(), rec.len())];
            for (k, ok) in picks {
                let running: Vec<String> = live.tasks().iter().filter(|t| t.status == Status::Running).map(|t| t.name.clone()).collect();
                if running.is_empty() {
                    break;
                }
                live = apply(live, fin(&running[k % running.len()], ok), &mut rec);
                snaps.push((live.clone(), rec.len()));
            }
            let (at, n) = &snaps[cut.index(snaps.len())];
            let mut s = State::resuming(b);
            for ev in &rec[..*n] {
                let (next, acts) = step(s, ev.clone());
                s = next;
                prop_assert!(!acts.iter().any(|a| matches!(a, Action::Start(_) | Action::Refuse(_))), "replay produced {:?}", acts);
            }
            for t in s.tasks() {
                let started = rec[..*n].contains(&Event::Started(t.name.clone()));
                prop_assert!(t.status != Status::Running || started, "{} Running without Started", t.name);
            }
            for t in at.tasks().iter().filter(|t| t.status == Status::Running) {
                prop_assert_eq!(status(&s, &t.name), Status::Running);
            }
            let (mut s, _) = step(s, Event::Resumed);
            for _ in 0..100 {
                let Some(t) = s.tasks().iter().find(|t| t.status == Status::Running) else { break };
                s = step(s.clone(), fin(&t.name.clone(), true)).0;
            }
            prop_assert!(s.tasks().iter().all(|t| terminal(t.status)), "run did not finish: {:?}", s.tasks());
        });
    }
}
