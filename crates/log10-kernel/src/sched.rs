//! Scheduler of one run as a pure state machine (§3.9). The state is never stored: the Host
//! rebuilds it by folding the logged events, so resuming is idempotent. It keeps no counter it can
//! derive from the tasks (running, reserved, started) and has no Started event: `Start` is the
//! decision, and the Host carries it out idempotently (a task whose session exists is reattached).

use crate::mandate::Budget;
use log10_proto::Status;
pub use log10_proto::Tier;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub name: String,
    pub tier: Tier,
    pub after: Vec<String>,
    /// Reserved at start; the Host caps the child at these (its mandate's budget).
    pub tokens: u64,
    /// Counts against `Budget::writers`.
    pub write: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub task: Task,
    /// Indices of `after` tasks; always smaller than this slot's (tasks stay topologically sorted).
    pub deps: Vec<usize>,
    pub phase: u32,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    budget: Budget,
    tasks: Vec<Slot>,
    index: HashMap<String, usize>,
    limit: u32,
    spent: u64,
    streak: u32,
    /// The Operator paused the run (the `course` of the root log's Config).
    paused: bool,
    /// Rebuilding from the log: nothing starts, finishes of unstarted tasks are facts.
    replaying: bool,
    stopped: bool,
    human: bool,
    /// Edge flags: each wake is sent once.
    warned: bool,
    starved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    PlanAdded(Vec<Task>),
    /// A fact, also for a task a replay has not started. The spend is recorded as it was.
    Finished {
        name: String,
        ok: bool,
        tokens: u64,
    },
    /// Spent outside the tasks (the leader's turns), recorded as it was.
    Charged {
        tokens: u64,
    },
    /// The end of a replay: from here on the run is live.
    Replayed,
    /// The Host's clock, in milliseconds since the Unix epoch.
    Clock(u64),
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
    Deadline,
    /// Runnable work exists but capacity is 0 and nothing runs, so nothing would ever start.
    NoCapacity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Duplicate(String),
    Unknown(String),
    Cycle,
    Stopped,
    NotRunning(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Start(String),
    WakeLeader(Wake),
    Refuse(Refusal),
}

fn terminal(s: Status) -> bool {
    matches!(s, Status::Completed | Status::Failed | Status::Canceled)
}

impl State {
    /// A live run.
    pub fn new(budget: Budget) -> Self {
        Self {
            budget,
            tasks: Vec::new(),
            index: HashMap::new(),
            limit: budget.concurrency,
            spent: 0,
            streak: 0,
            paused: false,
            replaying: false,
            stopped: false,
            human: false,
            warned: false,
            starved: false,
        }
    }

    /// A replay: nothing starts until `Replayed`, so the logged events only rebuild the state.
    /// The Operator's pause is a separate flag and survives the replay.
    pub fn resuming(budget: Budget) -> Self {
        Self {
            replaying: true,
            ..Self::new(budget)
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

    fn running(&self) -> impl Iterator<Item = &Task> {
        self.tasks
            .iter()
            .filter(|t| t.status == Status::Working)
            .map(|t| &t.task)
    }

    /// Tokens reserved by running tasks.
    pub fn reserved(&self) -> u64 {
        self.running().fold(0, |a, t| a.saturating_add(t.tokens))
    }

    pub fn running_count(&self) -> u32 {
        u32::try_from(self.running().count()).unwrap_or(u32::MAX)
    }

    /// Started in all: every task that left Pending other than by cancellation.
    pub fn started(&self) -> u32 {
        let n = self.tasks.iter().filter(|t| {
            matches!(
                t.status,
                Status::Working | Status::Completed | Status::Failed
            )
        });
        u32::try_from(n.count()).unwrap_or(u32::MAX)
    }

    /// One slot is held back while a human-interactive session is active.
    pub fn capacity(&self) -> u32 {
        self.limit.saturating_sub(u32::from(self.human))
    }

    fn status(&self, i: usize) -> Option<Status> {
        self.tasks.get(i).map(|t| t.status)
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }

    fn deps_done(&self, t: &Slot) -> bool {
        t.deps
            .iter()
            .all(|&j| self.status(j) == Some(Status::Completed))
    }

    fn add(&mut self, tasks: Vec<Task>) -> Result<(), Refusal> {
        if self.stopped {
            return Err(Refusal::Stopped);
        }
        let mut seen = HashSet::with_capacity(tasks.len());
        for t in &tasks {
            if self.index.contains_key(&t.name) || !seen.insert(t.name.as_str()) {
                return Err(Refusal::Duplicate(t.name.clone()));
            }
        }
        if let Some(a) = tasks
            .iter()
            .flat_map(|t| &t.after)
            .find(|a| !self.index.contains_key(*a) && !seen.contains(a.as_str()))
        {
            return Err(Refusal::Unknown(a.clone()));
        }
        let base = self.tasks.len();
        let mut batch_index: HashMap<String, (usize, u32)> = HashMap::with_capacity(tasks.len());
        let lookup = |name: &str,
                      existing: &HashMap<String, usize>,
                      slots: &[Slot],
                      batch: &HashMap<String, (usize, u32)>| {
            if let Some(&i) = existing.get(name) {
                slots.get(i).map(|s| (i, s.phase))
            } else {
                batch.get(name).copied()
            }
        };
        let mut new = Vec::with_capacity(tasks.len());
        let mut rest = tasks;
        while !rest.is_empty() {
            let (now, later): (Vec<Task>, Vec<Task>) = rest.into_iter().partition(|t| {
                t.after
                    .iter()
                    .all(|a| self.index.contains_key(a) || batch_index.contains_key(a))
            });
            if now.is_empty() {
                return Err(Refusal::Cycle);
            }
            for task in now {
                let mut deps = Vec::with_capacity(task.after.len());
                let mut phase = 0u32;
                for a in &task.after {
                    if let Some((i, p)) = lookup(a, &self.index, &self.tasks, &batch_index) {
                        deps.push(i);
                        phase = phase.max(p.saturating_add(1));
                    }
                }
                batch_index.insert(task.name.clone(), (base + new.len(), phase));
                new.push(Slot {
                    deps,
                    task,
                    phase,
                    status: Status::Submitted,
                });
            }
            rest = later;
        }
        for (offset, slot) in new.iter().enumerate() {
            self.index.insert(slot.task.name.clone(), base + offset);
        }
        self.tasks.extend(new);
        self.cancel_orphans_from(base);
        Ok(())
    }

    /// Pending tasks that depend on a failed or cancelled task can never run.
    /// Tasks are topologically ordered (`deps` always `< i`), so scanning from `start` suffices.
    fn cancel_orphans_from(&mut self, start: usize) {
        for i in start..self.tasks.len() {
            let dead = self.tasks.get(i).is_some_and(|t| {
                t.status == Status::Submitted
                    && t.deps
                        .iter()
                        .any(|&j| matches!(self.status(j), Some(Status::Failed | Status::Canceled)))
            });
            if let (true, Some(t)) = (dead, self.tasks.get_mut(i)) {
                t.status = Status::Canceled;
            }
        }
    }

    fn stop(&mut self) {
        self.stopped = true;
        for t in &mut self.tasks {
            if t.status == Status::Submitted {
                t.status = Status::Canceled;
            }
        }
    }

    fn cancelled(&self) -> usize {
        let c = self.tasks.iter().filter(|t| t.status == Status::Canceled);
        c.count()
    }
}

pub fn step(mut s: State, ev: Event) -> (State, Vec<Action>) {
    let out = step_mut(&mut s, ev);
    (s, out)
}

pub fn step_mut(s: &mut State, ev: Event) -> Vec<Action> {
    let mut out = Vec::new();
    match ev {
        Event::PlanAdded(tasks) => {
            let before = s.cancelled();
            if let Err(r) = s.add(tasks) {
                out.push(Action::Refuse(r));
            } else if s.cancelled() > before {
                out.push(Action::WakeLeader(Wake::Failed));
            }
        }
        Event::Finished { name, ok, tokens } => {
            let i = s.find(&name);
            let st = i.and_then(|i| s.status(i));
            // A replay also takes finishes of tasks it has not started: they are facts.
            let fact =
                st == Some(Status::Working) || (s.replaying && st == Some(Status::Submitted));
            match (i, fact) {
                (None, _) => out.push(Action::Refuse(Refusal::Unknown(name))),
                (Some(i), true) => {
                    if let Some(t) = s.tasks.get_mut(i) {
                        t.status = if ok {
                            Status::Completed
                        } else {
                            Status::Failed
                        };
                    }
                    s.spent = s.spent.saturating_add(tokens);
                    if !ok {
                        out.push(Action::WakeLeader(Wake::Failed));
                        s.cancel_orphans_from(i.saturating_add(1));
                    }
                    if s.tasks.iter().all(|t| terminal(t.status)) {
                        out.push(Action::WakeLeader(Wake::Finished));
                    }
                }
                _ => out.push(Action::Refuse(Refusal::NotRunning(name))),
            }
        }
        Event::Charged { tokens } => {
            s.spent = s.spent.saturating_add(tokens);
        }
        Event::Replayed => s.replaying = false,
        Event::Clock(now) => {
            if !s.stopped && s.budget.deadline_ms.is_some_and(|d| now >= d) {
                s.stop();
                out.push(Action::WakeLeader(Wake::Deadline));
            }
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
        Event::Stopped => s.stop(),
        Event::HumanActive(on) => s.human = on,
    }
    // A true spend beyond the budget stops the run: nothing more starts or is reserved.
    if !s.stopped && s.spent > s.budget.tokens {
        s.stop();
        out.push(Action::WakeLeader(Wake::BudgetThreshold));
    }
    let live = !s.paused && !s.replaying && !s.stopped;
    if live {
        // The start loop's only in-loop mutations are the Working transitions, so the four counts it
        // reads are maintained incrementally in a single pass instead of re-folding per candidate.
        let cap = s.capacity();
        let writers_max = s.budget.writers as usize;
        let mut running = 0u32;
        let mut writers = 0usize;
        let mut reserved = 0u64;
        let mut started = 0u32;
        for t in &s.tasks {
            match t.status {
                Status::Working => {
                    running = running.saturating_add(1);
                    started = started.saturating_add(1);
                    writers += usize::from(t.task.write);
                    reserved = reserved.saturating_add(t.task.tokens);
                }
                Status::Completed | Status::Failed => {
                    started = started.saturating_add(1);
                }
                Status::Submitted | Status::Canceled => {}
            }
        }
        let sum = |a: u64, b: u64, c: u64| u128::from(a) + u128::from(b) + u128::from(c);
        let fits = |t: &Task, r: u64, started: u32| {
            sum(s.spent, r, t.tokens) <= u128::from(s.budget.tokens) && started < s.budget.agents
        };
        for i in 0..s.tasks.len() {
            if running >= cap || started >= s.budget.agents {
                break;
            }
            let ok = s.tasks.get(i).is_some_and(|t| {
                t.status == Status::Submitted
                    && s.deps_done(t)
                    && fits(&t.task, reserved, started)
                    && (!t.task.write || writers < writers_max)
            });
            if ok && let Some(t) = s.tasks.get_mut(i) {
                t.status = Status::Working;
                out.push(Action::Start(t.task.name.clone()));
                running += 1;
                started += 1;
                writers += usize::from(t.task.write);
                reserved = reserved.saturating_add(t.task.tokens);
            }
        }
        let over = s.spent > 0 && u128::from(s.spent) * 5 >= u128::from(s.budget.tokens) * 4;
        let runnable = |t: &Slot| t.status == Status::Submitted && s.deps_done(t);
        let idle = running == 0;
        let stalled = idle
            && s.tasks
                .iter()
                .any(|t| runnable(t) && !fits(&t.task, reserved, started));
        let starved = idle
            && cap == 0
            && s.tasks
                .iter()
                .any(|t| runnable(t) && fits(&t.task, reserved, started));
        if !s.warned && (over || stalled) {
            s.warned = true;
            out.push(Action::WakeLeader(Wake::BudgetThreshold));
        }
        if starved && !s.starved {
            out.push(Action::WakeLeader(Wake::NoCapacity));
        }
        s.starved = starved;
    } else {
        s.starved = false;
    }
    out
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
            any::<bool>(),
        )
            .prop_map(|(name, after, tokens, write)| Task {
                name,
                tier: Tier::default(),
                after,
                tokens,
                write,
            })
    }

    fn arb_event() -> impl Strategy<Value = Event> {
        prop_oneof![
            3 => prop::collection::vec(arb_task(), 1..4).prop_map(Event::PlanAdded),
            6 => (arb_name(), prop::bool::weighted(0.8), 0..60u64)
                .prop_map(|(name, ok, tokens)| Event::Finished { name, ok, tokens }),
            2 => (0..60u64).prop_map(|tokens| Event::Charged { tokens }),
            1 => (0..400u64).prop_map(Event::Clock),
            1 => Just(Event::RateLimited),
            3 => Just(Event::Succeeded),
            1 => Just(Event::Paused),
            1 => Just(Event::Resumed),
            1 => Just(Event::Replayed),
            1 => Just(Event::Stopped),
            1 => any::<bool>().prop_map(Event::HumanActive),
        ]
    }

    fn arb_budget() -> impl Strategy<Value = Budget> {
        (
            0..200u64,
            prop::option::of(0..400u64),
            0..6u32,
            0..4u32,
            0..3u32,
        )
            .prop_map(
                |(tokens, deadline_ms, agents, concurrency, writers)| Budget {
                    tokens,
                    deadline_ms,
                    agents,
                    concurrency,
                    writers,
                    questions: 0,
                },
            )
    }

    fn fold(s: State, events: &[Event]) -> State {
        events.iter().cloned().fold(s, |s, e| step(s, e).0)
    }

    proptest! {
        /// Budget bounds hold in every reachable state; a task starts once; a terminal task stays.
        #[test]
        fn budget_and_capacity_bounds(b in arb_budget(), events in prop::collection::vec(arb_event(), 0..40)) {
            let mut s = State::new(b);
            let mut starts: HashMap<String, u32> = HashMap::new();
            for e in &events {
                let before = s.clone();
                let (next, actions) = step(s, e.clone());
                s = next;
                let r = s.reserved();
                prop_assert!(s.limit <= b.concurrency);
                prop_assert!(s.running().filter(|t| t.write).count() <= b.writers as usize);
                // An overspend (true spend beyond the budget) stops the run.
                prop_assert!(s.spent <= b.tokens || s.stopped);
                let started = actions.iter().any(|a| matches!(a, Action::Start(_)));
                if started {
                    // Nothing starts or is reserved beyond the budget.
                    prop_assert!(u128::from(s.spent) + u128::from(r) <= u128::from(b.tokens));
                }
                for a in &actions {
                    if let Action::Start(n) = a {
                        prop_assert!(s.running_count() <= s.capacity());
                        prop_assert!(s.started() <= b.agents);
                        prop_assert!(!s.stopped && !s.paused && !s.replaying);
                        *starts.entry(n.clone()).or_default() += 1;
                        prop_assert_eq!(starts[n], 1, "task started twice");
                    }
                }
                for (old, new) in before.tasks.iter().zip(&s.tasks) {
                    prop_assert!(!terminal(old.status) || old.status == new.status, "terminal task changed");
                }
            }
            prop_assert_eq!(fold(State::new(b), &events), s);
        }

        /// Resuming is idempotent: replaying the logged events (plans, finishes, charges) twice
        /// gives the same state, starts nothing, and ending the replay twice starts nothing more.
        #[test]
        fn resume_is_idempotent(b in arb_budget(), events in prop::collection::vec(arb_event(), 0..30)) {
            let logged: Vec<Event> = events.into_iter().filter(|e| matches!(e,
                Event::PlanAdded(_) | Event::Finished { .. } | Event::Charged { .. } | Event::Stopped)).collect();
            let once = fold(State::resuming(b), &logged);
            prop_assert_eq!(&once, &fold(State::resuming(b), &logged));
            prop_assert!(once.tasks.iter().all(|t| t.status != Status::Working));
            let (resumed, _) = step(once.clone(), Event::Replayed);
            let (again, acts) = step(resumed.clone(), Event::Replayed);
            prop_assert_eq!(&again, &resumed);
            prop_assert!(!acts.iter().any(|a| matches!(a, Action::Start(_))));
        }
    }

    fn task(n: &str, after: &[&str]) -> Task {
        Task {
            name: n.into(),
            tier: Tier::default(),
            after: after.iter().map(|s| s.to_string()).collect(),
            tokens: 10,
            write: false,
        }
    }

    fn big(concurrency: u32) -> Budget {
        Budget {
            tokens: 10_000,
            deadline_ms: Some(1_000),
            agents: 100,
            concurrency,
            writers: 1,
            questions: 0,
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
    fn plan_runs_in_dependency_order_and_wakes_leader() {
        let plan = vec![task("sum", &["x", "y"]), task("x", &[]), task("y", &[])];
        let (s, a) = step(State::new(big(2)), Event::PlanAdded(plan));
        assert_eq!(
            a,
            vec![Action::Start("x".into()), Action::Start("y".into())]
        );
        assert_eq!(
            s.tasks().iter().map(|t| t.phase).collect::<Vec<_>>(),
            [0, 0, 1]
        );
        let (s, a) = step(s, fin("x", true));
        assert!(a.is_empty());
        let (s, a) = step(s, fin("y", true));
        assert_eq!(a, vec![Action::Start("sum".into())]);
        let (s, a) = step(s, fin("sum", true));
        assert_eq!(a, vec![Action::WakeLeader(Wake::Finished)]);
        let (_, a) = step(
            s,
            Event::PlanAdded(vec![task("p", &["q"]), task("q", &["p"])]),
        );
        assert_eq!(a, vec![Action::Refuse(Refusal::Cycle)]);
    }

    #[test]
    fn writers_deadline_and_tokens() {
        let w = |n: &str| Task {
            write: true,
            ..task(n, &[])
        };
        let (s, a) = step(
            State::new(big(3)),
            Event::PlanAdded(vec![w("a"), w("b"), task("r", &[])]),
        );
        assert_eq!(
            a,
            vec![Action::Start("a".into()), Action::Start("r".into())]
        );
        let (s, a) = step(s, Event::Clock(999));
        assert!(a.is_empty());
        let (s, a) = step(s, Event::Clock(1_000));
        assert_eq!(a, vec![Action::WakeLeader(Wake::Deadline)]);
        assert_eq!(status(&s, "b"), Status::Canceled);
        let (_, a) = step(s, Event::PlanAdded(vec![task("late", &[])]));
        assert_eq!(a, vec![Action::Refuse(Refusal::Stopped)]);
        let poor = Budget {
            tokens: 15,
            ..big(3)
        };
        let (s, a) = step(
            State::new(poor),
            Event::PlanAdded(vec![task("a", &[]), task("b", &[])]),
        );
        assert_eq!(a[0], Action::Start("a".into()));
        assert_eq!(
            status(&s, "b"),
            Status::Submitted,
            "the token budget holds b back"
        );
    }

    #[test]
    fn aimd_and_human_slot() {
        let (s, _) = step(State::new(big(4)), Event::RateLimited);
        assert_eq!(s.limit(), 2);
        let s = (0..2).fold(s, |s, _| step(s, Event::Succeeded).0);
        assert_eq!(s.limit(), 3);
        let (s, _) = step(s, Event::HumanActive(true));
        assert_eq!(s.capacity(), 2);
    }

    #[test]
    fn task_added_after_failed_dependency_is_cancelled() {
        let (s, _) = step(State::new(big(2)), Event::PlanAdded(vec![task("x", &[])]));
        let (s, _) = step(s, fin("x", false));
        let (s, a) = step(
            s,
            Event::PlanAdded(vec![task("y", &["x"]), task("z", &["y"])]),
        );
        assert_eq!(status(&s, "y"), Status::Canceled);
        assert_eq!(status(&s, "z"), Status::Canceled);
        assert!(a.contains(&Action::WakeLeader(Wake::Failed)));
    }

    #[test]
    fn a_replay_rebuilds_without_starting_and_finishes_are_facts() {
        let (s, a) = step(
            State::resuming(big(1)),
            Event::PlanAdded(vec![task("a", &[]), task("b", &[])]),
        );
        assert!(a.is_empty() && status(&s, "a") == Status::Submitted);
        let (s, a) = step(s, fin("b", true));
        assert!(a.is_empty());
        assert_eq!((status(&s, "b"), s.started()), (Status::Completed, 1));
        // The Operator's pause is not the replay: it survives `Replayed`.
        let (s, _) = step(s, Event::Paused);
        let (s, a) = step(s, Event::Replayed);
        assert!(a.is_empty());
        let (s, a) = step(s, Event::Resumed);
        assert_eq!(a, vec![Action::Start("a".into())]);
        let (_, a) = step(s, fin("b", true));
        assert_eq!(a, vec![Action::Refuse(Refusal::NotRunning("b".into()))]);
        let (_, a) = step(State::new(big(1)), fin("nope", true));
        assert_eq!(a, vec![Action::Refuse(Refusal::Unknown("nope".into()))]);
    }

    /// Spend is recorded as it was; going over the budget stops the run.
    #[test]
    fn an_overspend_is_recorded_and_stops_the_run() {
        let b = Budget {
            tokens: 100,
            ..big(2)
        };
        let plan = vec![task("a", &[]), task("b", &["a"])];
        let (s, _) = step(State::new(b), Event::PlanAdded(plan));
        let charge = |tokens| Event::Charged { tokens };
        let (s, _) = step(s, charge(50));
        assert_eq!((s.spent(), s.reserved()), (50, 10));
        let (s, a) = step(s, charge(60));
        assert_eq!(s.spent(), 110);
        assert_eq!(a, vec![Action::WakeLeader(Wake::BudgetThreshold)]);
        assert_eq!(status(&s, "b"), Status::Canceled);
        let (s, a) = step(s, fin("a", true));
        assert_eq!(s.spent(), 111);
        assert!(!a.iter().any(|a| matches!(a, Action::Start(_))));
    }

    #[test]
    fn no_capacity_wakes_the_leader_once() {
        let (s, a) = step(State::new(big(0)), Event::PlanAdded(vec![task("a", &[])]));
        assert_eq!(a, vec![Action::WakeLeader(Wake::NoCapacity)]);
        let (_, a) = step(s, Event::Succeeded);
        assert!(a.is_empty());
    }
}
