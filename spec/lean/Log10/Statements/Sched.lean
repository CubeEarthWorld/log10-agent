import Log10.Model.Sched

/-! FROZEN. Invariant 5 of spec/design.md §5 (budget never exceeded in any reachable state) and
the scheduler rules of §3.3 "W1 で決めた解釈" / §3.9 (start after deps, idempotent resume). -/

namespace Log10.Stmt
open Log10

/-- The Running slots of a state. -/
def runningSlots (s : State) : List Slot := s.tasks.filter (·.status == .running)

/-- The scheduler invariant for a run with budget `b`. -/
structure Inv (b : Budget) (s : State) : Prop where
  budget : s.budget = b
  running : s.running = (runningSlots s).length
  reserved : s.reserved = ((runningSlots s).map (·.tokens)).sum
  limit : s.limit ≤ b.concurrency
  concurrency : s.running ≤ b.concurrency
  tokens : s.spent + s.reserved ≤ b.tokens
  agents : s.started ≤ b.agents
  names : (s.tasks.map (·.name)).Nodup
  topo : ∀ (i : Nat) (t : Slot), s.tasks[i]? = some t → ∀ j ∈ t.after, j < i

/-- Inv 5: a live run starts inside the invariant. -/
def inv_new : Prop := ∀ b : Budget, Inv b (State.new b)

/-- Inv 5: a replay starts inside the invariant. -/
def inv_resuming : Prop := ∀ b : Budget, Inv b (State.resuming b)

/-- Inv 5: every step except the replayed fact `Started` keeps the invariant (spent + reserved
≤ token budget, running ≤ concurrency, started ≤ agents, ...). -/
def inv_step : Prop :=
  ∀ (b : Budget) (s : State) (ev : Event), Inv b s → (∀ n, ev ≠ .started n) →
    Inv b (step s ev).1

/-- The live events: everything except the replay-only `Started` and the replay bracket
`Paused`/`Resumed`. -/
def LiveEvent : Event → Prop
  | .started _ => False
  | .paused => False
  | .resumed => False
  | _ => True

/-- Inv 5: every state reachable from `State.new` by live events keeps spent + reserved within
the token budget. -/
def budget_never_exceeded : Prop :=
  ∀ (b : Budget) (evs : List Event), (∀ ev ∈ evs, LiveEvent ev) →
    let s := evs.foldl (fun s ev => (step s ev).1) (State.new b)
    s.spent + s.reserved ≤ b.tokens ∧ s.running ≤ b.concurrency ∧ s.started ≤ b.agents

/-- §3.9: a task is started only after all its dependencies are Done. -/
def start_after_deps : Prop :=
  ∀ (b : Budget) (s : State) (ev : Event) (n : Nat), Inv b s → .start n ∈ (step s ev).2 →
    ∃ (i : Nat) (t : Slot), (step s ev).1.tasks[i]? = some t ∧ t.name = n ∧ t.status = .running ∧
      (step s ev).1.depsDone t = true

/-- §3.9: the scheduler starts a task only within the current capacity (one slot held back
while a human is active). -/
def start_within_capacity : Prop :=
  ∀ (b : Budget) (s : State) (ev : Event) (n : Nat), Inv b s → .start n ∈ (step s ev).2 →
    (step s ev).1.running ≤ (step s ev).1.capacity

/-- §3.9: a terminal task never changes again. -/
def terminal_is_final : Prop :=
  ∀ (s : State) (ev : Event) (i : Nat) (t : Slot), s.tasks[i]? = some t →
    terminal t.status = true → (step s ev).1.tasks[i]? = some t

/-- The Host's record of a live run: each event, then a `Started` per `Start` it caused
(the leader's Admin::Spawn entries). -/
def record : State → List Event → State × List Event
  | s, [] => (s, [])
  | s, ev :: evs =>
    let (s', acts) := step s ev
    let started := acts.filterMap fun a => match a with
      | .start n => some (Event.started n)
      | _ => none
    let (s'', rest) := record s' evs
    (s'', ev :: started ++ rest)

/-- Folding recorded events, collecting every action. -/
def replay : State → List Event → State × List Action
  | s, [] => (s, [])
  | s, ev :: evs =>
    let (s', a) := step s ev
    let (s'', as) := replay s' evs
    (s'', a ++ as)

/-- The part of the state that replay must reproduce (not the pause/warning bookkeeping). -/
def core (s : State) : List Slot × Nat × Nat × Nat × Nat × Nat × Nat × Bool × Bool :=
  (s.tasks, s.spent, s.reserved, s.running, s.started, s.limit, s.streak, s.stopped, s.human)

/-- §3.3 W1: replaying the recorded events from `State.resuming` reproduces the live state and
decides nothing (no Start). -/
def replay_reproduces_live : Prop :=
  ∀ (b : Budget) (evs : List Event), (∀ ev ∈ evs, LiveEvent ev) →
    let live := record (State.new b) evs
    let rep := replay (State.resuming b) live.2
    core rep.1 = core live.1 ∧ ∀ n, Action.start n ∉ rep.2

/-- §3.3 W1: `Resumed` after the replay starts nothing the live run had not already started:
resume is idempotent. -/
def resume_idempotent : Prop :=
  ∀ (b : Budget) (evs : List Event), (∀ ev ∈ evs, LiveEvent ev) →
    let live := record (State.new b) evs
    let rep := replay (State.resuming b) live.2
    (∀ n, Action.start n ∉ (step rep.1 .resumed).2) ∧ core (step rep.1 .resumed).1 = core live.1

end Log10.Stmt
