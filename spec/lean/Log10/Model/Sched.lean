import Log10.Model.Core
import Log10.Model.Project

/-! The scheduler of one run: crates/log10-kernel/src/sched.rs. Task names are `Nat` ids; the
tier is dropped (it decides nothing); a slot holds its task's fields flat. -/

namespace Log10

-- mirrors crates/log10-proto/src/lib.rs:Status
inductive Status
  | pending | running | done | failed | cancelled
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Task (`cost` = cost_micros)
structure Task where
  name : Nat
  after : List Nat
  tokens : Nat
  cost : Nat
  write : Bool
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Slot (`after`: indices of the dependencies)
structure Slot where
  name : Nat
  after : List Nat
  tokens : Nat
  cost : Nat
  write : Bool
  phase : Nat
  status : Status
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:State (no derivable counter)
structure State where
  budget : Budget
  tasks : List Slot
  limit : Nat
  spent : Nat
  spentCost : Nat
  streak : Nat
  paused : Bool
  replaying : Bool
  stopped : Bool
  human : Bool
  warned : Bool
  starved : Bool
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Event (no Started)
inductive Event
  | planAdded (ts : List Task)
  | finished (name : Nat) (ok : Bool) (tokens cost : Nat)
  | charged (tokens cost : Nat)
  | replayed
  | clock (now : Nat)
  | rateLimited
  | succeeded
  | paused
  | resumed
  | stopped
  | humanActive (on : Bool)
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Wake
inductive Wake
  | finished | failed | budgetThreshold | deadline | noCapacity
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Refusal
inductive Refusal
  | duplicate (n : Nat) | unknown (n : Nat) | cycle | stopped | notRunning (n : Nat)
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Action
inductive Action
  | start (name : Nat)
  | wake (w : Wake)
  | refuse (r : Refusal)
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:terminal
def terminal : Status → Bool
  | .done => true
  | .failed => true
  | .cancelled => true
  | _ => false

namespace State

-- mirrors crates/log10-kernel/src/sched.rs:State::new
def new (b : Budget) : State :=
  { budget := b, tasks := [], limit := b.concurrency, spent := 0, spentCost := 0, streak := 0,
    paused := false, replaying := false, stopped := false, human := false, warned := false,
    starved := false }

-- mirrors crates/log10-kernel/src/sched.rs:State::resuming
def resuming (b : Budget) : State := { new b with replaying := true }

def runningSlots (s : State) : List Slot := s.tasks.filter (·.status == .running)

-- mirrors crates/log10-kernel/src/sched.rs:State::reserved (derived)
def reserved (s : State) : Nat := (s.runningSlots.map (·.tokens)).sum
def reservedCost (s : State) : Nat := (s.runningSlots.map (·.cost)).sum

-- mirrors crates/log10-kernel/src/sched.rs:State::running_count (derived)
def runningCount (s : State) : Nat := s.runningSlots.length

def writersRunning (s : State) : Nat := (s.runningSlots.filter (·.write)).length

-- mirrors crates/log10-kernel/src/sched.rs:State::started (derived)
def started (s : State) : Nat :=
  s.tasks.countP fun t => t.status == .running || t.status == .done || t.status == .failed

-- mirrors crates/log10-kernel/src/sched.rs:State::capacity
def capacity (s : State) : Nat := s.limit - (if s.human then 1 else 0)

def status (s : State) (i : Nat) : Option Status := s.tasks[i]?.map (·.status)

def find (s : State) (n : Nat) : Option Nat := s.tasks.findIdx? (·.name == n)

def depsDone (s : State) (t : Slot) : Bool := t.after.all fun j => s.status j == some .done

-- mirrors crates/log10-kernel/src/sched.rs:State::affordable
def affordable (s : State) (t : Slot) : Bool :=
  decide (s.spent + s.reserved + t.tokens ≤ s.budget.tokens)
    && decide (s.spentCost + s.reservedCost + t.cost ≤ s.budget.cost)
    && decide (s.started < s.budget.agents)

-- mirrors crates/log10-kernel/src/sched.rs:State::ready
def ready (s : State) (t : Slot) : Bool :=
  t.status == .pending && s.depsDone t && s.affordable t && decide (s.runningCount < s.capacity)
    && (!t.write || decide (s.writersRunning < s.budget.writers))

-- mirrors crates/log10-kernel/src/sched.rs:State::stop
def stop (s : State) : State :=
  { s with stopped := true,
           tasks := s.tasks.map fun t => if t.status == .pending then { t with status := .cancelled } else t }

end State

-- mirrors crates/log10-kernel/src/sched.rs:State::add (`index`: name ↦ (position, phase))
def lookup (index : List (Nat × Nat × Nat)) (n : Nat) : Option (Nat × Nat) :=
  (index.find? (·.1 == n)).map (·.2)

-- mirrors crates/log10-kernel/src/sched.rs:State::add (the duplicate check)
def firstDup (index : List (Nat × Nat × Nat)) : List Task → List Nat → Option Nat
  | [], _ => none
  | t :: ts, seen =>
    if (lookup index t.name).isSome || seen.contains t.name then some t.name
    else firstDup index ts (t.name :: seen)

-- mirrors crates/log10-kernel/src/sched.rs:State::add (`for task in now`)
def placeAll (base : Nat) : List (Nat × Nat × Nat) × List Slot → List Task →
    List (Nat × Nat × Nat) × List Slot
  | acc, [] => acc
  | (index, new), t :: ts =>
    let deps := t.after.filterMap (lookup index)
    let phase := (deps.map (·.2 + 1)).foldl max 0
    placeAll base ((t.name, base + new.length, phase) :: index,
      new ++ [{ name := t.name, after := deps.map (·.1), tokens := t.tokens, cost := t.cost,
                write := t.write, phase := phase, status := .pending }]) ts

-- mirrors crates/log10-kernel/src/sched.rs:State::add (the rounds; `fuel = tasks.length`)
def addRounds (base : Nat) : Nat → List (Nat × Nat × Nat) → List Slot → List Task →
    Except Refusal (List Slot)
  | _, _, new, [] => .ok new
  | 0, _, _, _ :: _ => .error .cycle
  | fuel + 1, index, new, rest@(_ :: _) =>
    let ok := fun t : Task => t.after.all fun a => (lookup index a).isSome
    let now := rest.filter ok
    let later := rest.filter fun t => !ok t
    if now.isEmpty then .error .cycle
    else
      let (index', new') := placeAll base (index, new) now
      addRounds base fuel index' new' later

-- mirrors crates/log10-kernel/src/sched.rs:State::cancel_orphans (in place, ascending)
def cancelOrphans (ts : List Slot) : List Slot :=
  (List.range ts.length).foldl (fun ts i =>
    match ts[i]? with
    | none => ts
    | some t =>
      let dead := t.status == .pending && t.after.any fun j => match ts[j]? with
        | some u => u.status == .failed || u.status == .cancelled
        | none => false
      if dead then ts.set i { t with status := .cancelled } else ts) ts

-- mirrors crates/log10-kernel/src/sched.rs:State::add
def State.add (s : State) (tasks : List Task) : Except Refusal State :=
  if s.stopped then .error .stopped
  else
    let index := (indexed s.tasks 0).map fun it => (it.2.name, it.1, it.2.phase)
    match firstDup index tasks [] with
    | some n => .error (.duplicate n)
    | none =>
      match (tasks.flatMap (·.after)).find? (fun a =>
          (lookup index a).isNone && !(tasks.map (·.name)).contains a) with
      | some a => .error (.unknown a)
      | none =>
        match addRounds s.tasks.length tasks.length index [] tasks with
        | .error r => .error r
        | .ok new => .ok { s with tasks := cancelOrphans (s.tasks ++ new) }

def countCancelled (ts : List Slot) : Nat := ts.countP (·.status == .cancelled)

-- mirrors crates/log10-kernel/src/sched.rs:step (the Finished arm: the spend is recorded as
-- it was; a replay also takes a Pending task's finish as a fact)
def finishSlot (s : State) (i : Nat) (t : Slot) (ok : Bool) (tokens cost : Nat) :
    State × List Action :=
  let s1 := { s with spent := s.spent + tokens, spentCost := s.spentCost + cost,
                     tasks := cancelOrphans (s.tasks.set i
                       { t with status := if ok then .done else .failed }) }
  (s1, (if ok then [] else [.wake .failed])
    ++ (if s1.tasks.all (fun t => terminal t.status) then [.wake .finished] else []))

-- mirrors crates/log10-kernel/src/sched.rs:step (the `match ev`)
def stepEvent (s : State) : Event → State × List Action
  | .planAdded ts =>
    match s.add ts with
    | .ok s' => (s', if countCancelled s'.tasks > countCancelled s.tasks then [.wake .failed] else [])
    | .error r => (s, [.refuse r])
  | .finished n ok tokens cost =>
    match s.find n with
    | none => (s, [.refuse (.unknown n)])
    | some i =>
      match s.tasks[i]? with
      | some t =>
        if t.status == .running || (s.replaying && t.status == .pending) then
          finishSlot s i t ok tokens cost
        else (s, [.refuse (.notRunning n)])
      | none => (s, [.refuse (.notRunning n)])
  | .charged tokens cost => ({ s with spent := s.spent + tokens, spentCost := s.spentCost + cost }, [])
  | .replayed => ({ s with replaying := false }, [])
  | .clock now =>
    if !s.stopped && s.budget.deadline.any (· ≤ now) then (s.stop, [.wake .deadline]) else (s, [])
  | .rateLimited => ({ s with limit := min (max (s.limit / 2) 1) s.budget.concurrency, streak := 0 }, [])
  | .succeeded =>
    let st := s.streak + 1
    if st ≥ max s.limit 1 then
      ({ s with limit := min (s.limit + 1) s.budget.concurrency, streak := 0 }, [])
    else ({ s with streak := st }, [])
  | .paused => ({ s with paused := true }, [])
  | .resumed => ({ s with paused := false }, [])
  | .stopped => (s.stop, [])
  | .humanActive on => ({ s with human := on }, [])

-- mirrors crates/log10-kernel/src/sched.rs:step (the start loop, ascending)
def startLoop (s : State) : State × List Action :=
  (List.range s.tasks.length).foldl (fun sa i =>
    match sa.1.tasks[i]? with
    | some t =>
      if sa.1.ready t then
        ({ sa.1 with tasks := sa.1.tasks.set i { t with status := .running } },
         sa.2 ++ [.start t.name])
      else sa
    | none => sa) (s, [])

-- mirrors crates/log10-kernel/src/sched.rs:step
def step (s0 : State) (ev : Event) : State × List Action :=
  let (s1, out0) := stepEvent s0 ev
  -- a true spend beyond the budget stops the run
  let over := !s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))
  let (s1, out1) := if over then (s1.stop, out0 ++ [Action.wake .budgetThreshold]) else (s1, out0)
  let live := !s1.paused && !s1.replaying && !s1.stopped
  let (s, out2) := if live then
      let (s', a) := startLoop s1
      (s', out1 ++ a)
    else (s1, out1)
  let over := decide (s.spent > 0) && decide (s.budget.tokens * 4 ≤ s.spent * 5)
  let runnable := fun t : Slot => t.status == .pending && s.depsDone t
  let idle := live && s.runningCount == 0
  let stalled := idle && s.tasks.any fun t => runnable t && !s.affordable t
  let starved := idle && s.capacity == 0 && s.tasks.any fun t => runnable t && s.affordable t
  let (s, out3) :=
    if live && !s.warned && (over || stalled) then
      ({ s with warned := true }, out2 ++ [Action.wake .budgetThreshold])
    else (s, out2)
  let out4 := if starved && !s.starved then out3 ++ [Action.wake .noCapacity] else out3
  ({ s with starved := starved }, out4)

-- The state after a sequence of events (the Host's fold).
def run (s : State) (evs : List Event) : State := evs.foldl (fun s e => (step s e).1) s

end Log10
