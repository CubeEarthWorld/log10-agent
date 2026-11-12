import Log10.Model.Mandate
import Log10.Model.Project

/-! The scheduler of one run as a pure state machine. Task names are `Nat` ids. -/

namespace Log10

-- mirrors crates/log10-proto/src/lib.rs:Status
inductive Status
  | pending | running | done | failed | cancelled
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Tier
inductive Tier
  | lead | work | scout
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Task
structure Task where
  name : Nat
  tier : Tier
  after : List Nat
  tokens : Nat
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Slot
structure Slot where
  name : Nat
  tier : Tier
  after : List Nat
  tokens : Nat
  phase : Nat
  status : Status
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:State
structure State where
  budget : Budget
  tasks : List Slot
  limit : Nat
  spent : Nat
  reserved : Nat
  running : Nat
  started : Nat
  streak : Nat
  paused : Bool
  stopped : Bool
  human : Bool
  warned : Bool
  starved : Bool
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Event
inductive Event
  | planAdded (ts : List Task)
  | started (name : Nat)
  | finished (name : Nat) (ok : Bool) (tokens : Nat)
  | charged (tokens : Nat)
  | rateLimited
  | succeeded
  | paused
  | resumed
  | stopped
  | humanActive (on : Bool)
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Wake
inductive Wake
  | finished | failed | budgetThreshold | noCapacity
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/sched.rs:Refusal
inductive Refusal
  | duplicate (n : Nat) | unknown (n : Nat) | cycle | stopped | notReady (n : Nat)
  | notRunning (n : Nat)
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

-- mirrors crates/log10-kernel/src/sched.rs:State::with_paused
def withPaused (b : Budget) (p : Bool) : State :=
  { budget := b, tasks := [], limit := b.concurrency, spent := 0, reserved := 0, running := 0,
    started := 0, streak := 0, paused := p, stopped := false, human := false, warned := false,
    starved := false }

-- mirrors crates/log10-kernel/src/sched.rs:State::new
def new (b : Budget) : State := withPaused b false

-- mirrors crates/log10-kernel/src/sched.rs:State::resuming
def resuming (b : Budget) : State := withPaused b true

-- mirrors crates/log10-kernel/src/sched.rs:State::capacity
def capacity (s : State) : Nat := s.limit - (if s.human then 1 else 0)

-- mirrors crates/log10-kernel/src/sched.rs:State::status
def status (s : State) (i : Nat) : Option Status := s.tasks[i]?.map (·.status)

-- mirrors crates/log10-kernel/src/sched.rs:State::find
def find (s : State) (n : Nat) : Option Nat := s.tasks.findIdx? (·.name == n)

-- mirrors crates/log10-kernel/src/sched.rs:State::deps_done
def depsDone (s : State) (t : Slot) : Bool := t.after.all fun j => s.status j == some .done

-- mirrors crates/log10-kernel/src/sched.rs:State::affordable
def affordable (s : State) (t : Slot) : Bool :=
  decide (s.spent + s.reserved + t.tokens ≤ s.budget.tokens) && decide (s.started < s.budget.agents)

-- mirrors crates/log10-kernel/src/sched.rs:State::ready
def ready (s : State) (i : Nat) : Bool :=
  match s.tasks[i]? with
  | none => false
  | some t => t.status == .pending && s.depsDone t && s.affordable t && decide (s.running < s.capacity)

-- mirrors crates/log10-kernel/src/sched.rs:State::start
def start (s : State) (i : Nat) : State :=
  match s.tasks[i]? with
  | none => s
  | some t =>
    { s with tasks := s.tasks.set i { t with status := .running }, started := s.started + 1,
             running := s.running + 1, reserved := s.reserved + t.tokens }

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

-- mirrors crates/log10-kernel/src/sched.rs:State::add (`for t in now`)
def placeAll (base : Nat) : List (Nat × Nat × Nat) × List Slot → List Task →
    List (Nat × Nat × Nat) × List Slot
  | acc, [] => acc
  | (index, new), t :: ts =>
    let deps := t.after.filterMap (lookup index)
    let phase := (deps.map (·.2 + 1)).foldl max 0
    placeAll base ((t.name, base + new.length, phase) :: index,
      new ++ [{ name := t.name, tier := t.tier, after := deps.map (·.1), tokens := t.tokens,
                phase := phase, status := .pending }]) ts

-- mirrors crates/log10-kernel/src/sched.rs:State::add (`while !rest.is_empty()`; `fuel` bounds
-- the rounds, each of which places at least one task, so `fuel = tasks.length` never runs out)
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
    let index := (indexed s.tasks 0).map fun (i, t) => (t.name, i, t.phase)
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

-- mirrors crates/log10-kernel/src/sched.rs:step (the PlanAdded arm's counts)
def countCancelled (ts : List Slot) : Nat := ts.countP (·.status == .cancelled)

-- mirrors crates/log10-kernel/src/sched.rs:step (the `match ev`)
def stepEvent (s : State) : Event → State × List Action
  | .planAdded ts =>
    match s.add ts with
    | .ok s' => (s', if countCancelled s'.tasks > countCancelled s.tasks then [.wake .failed] else [])
    | .error r => (s, [.refuse r])
  | .started n =>
    match s.find n with
    | none => (s, [.refuse (.unknown n)])
    | some i =>
      match s.status i with
      | some .running => (s, [])
      | some .pending => (s.start i, [])
      | _ => (s, [.refuse (.notReady n)])
  | .finished n ok tokens =>
    match s.find n with
    | none => (s, [.refuse (.unknown n)])
    | some i =>
      match s.tasks[i]? with
      | some t =>
        if t.status = .running then
          let s1 := { s with spent := s.spent + min tokens t.tokens,
                             reserved := s.reserved - t.tokens,
                             running := s.running - 1,
                             tasks := s.tasks.set i
                               { t with status := if ok then .done else .failed } }
          let s2 := if ok then s1 else { s1 with tasks := cancelOrphans s1.tasks }
          let a1 : List Action := if ok then [] else [.wake .failed]
          let a2 : List Action :=
            if s2.tasks.all (fun t => terminal t.status) then [.wake .finished] else []
          (s2, a1 ++ a2)
        else (s, [.refuse (.notRunning n)])
      | none => (s, [.refuse (.notRunning n)])
  | .charged n => ({ s with spent := s.spent + min n (s.budget.tokens - s.spent - s.reserved) }, [])
  | .rateLimited => ({ s with limit := min (max (s.limit / 2) 1) s.budget.concurrency, streak := 0 }, [])
  | .succeeded =>
    let st := s.streak + 1
    if st ≥ max s.limit 1 then
      ({ s with limit := min (s.limit + 1) s.budget.concurrency, streak := 0 }, [])
    else ({ s with streak := st }, [])
  | .paused => ({ s with paused := true }, [])
  | .resumed => ({ s with paused := false }, [])
  | .stopped =>
    ({ s with stopped := true,
               tasks := s.tasks.map fun t =>
                 if t.status = .pending then { t with status := .cancelled } else t }, [])
  | .humanActive on => ({ s with human := on }, [])

-- mirrors crates/log10-kernel/src/sched.rs:step (`for i in 0..s.tasks.len()`)
def startLoop (s : State) : List Nat → State × List Action
  | [] => (s, [])
  | i :: is =>
    if s.running ≥ s.capacity then (s, [])
    else if s.ready i then
      let s' := s.start i
      let (s'', acts) := startLoop s' is
      (s'', (match s'.tasks[i]? with
        | some t => [Action.start t.name]
        | none => []) ++ acts)
    else startLoop s is

-- mirrors crates/log10-kernel/src/sched.rs:step
def step (s0 : State) (ev : Event) : State × List Action :=
  let (s1, out1) := stepEvent s0 ev
  let (s, out2) :=
    if !s1.paused && !s1.stopped then
      let (s', a) := startLoop s1 (List.range s1.tasks.length)
      (s', out1 ++ a)
    else (s1, out1)
  let live := !s.paused && !s.stopped
  let over := decide (s.spent > 0) && decide (s.spent * 5 ≥ s.budget.tokens * 4)
  let runnable := fun t : Slot => t.status == .pending && s.depsDone t
  let stalled := live && s.running == 0 && s.tasks.any fun t => runnable t && !s.affordable t
  let starved := live && s.running == 0 && s.capacity == 0
    && s.tasks.any fun t => runnable t && s.affordable t
  let (s, out3) :=
    if live && !s.warned && (over || stalled) then
      ({ s with warned := true }, out2 ++ [Action.wake .budgetThreshold])
    else (s, out2)
  let out4 := if starved && !s.starved then out3 ++ [Action.wake .noCapacity] else out3
  ({ s with starved := starved }, out4)

end Log10
