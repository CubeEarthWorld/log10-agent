import Log10.Model.Sched
import Log10.Statements.Sched

/-! FROZEN. Lemmas that split the four scheduler statements of Log10/Statements/Sched.lean
(`inv_step`, `budget_never_exceeded`, `replay_reproduces_live`, `resume_idempotent`). Their
proofs are `Log10.Proof.NAME` in Log10/Proofs/SchedLemmas.lean; a proof may use the lemmas
above it (`Log10.Proof.NAME`). The four statements are proved from these in
Log10/Proofs/Sched.lean. -/

namespace Log10.Stmt
open Log10

/-! ## The invariant: `inv_step` and `budget_never_exceeded` -/

/-- The warning flags are outside the invariant. -/
def sched_inv_flags : Prop :=
  ∀ (b : Budget) (s : State) (w st : Bool), Inv b s → Inv b { s with warned := w, starved := st }

/-- Starting a ready task keeps the invariant. -/
def sched_inv_start : Prop :=
  ∀ (b : Budget) (s : State) (i : Nat), Inv b s → s.ready i = true → Inv b (s.start i)

/-- The start loop keeps the invariant. -/
def sched_inv_startLoop : Prop :=
  ∀ (b : Budget) (s : State) (is : List Nat), Inv b s → Inv b (startLoop s is).1

/-- `cancelOrphans` keeps every slot and changes a status only from Pending to Cancelled. -/
def sched_cancelOrphans_slots : Prop :=
  ∀ ts : List Slot, (cancelOrphans ts).length = ts.length ∧
    ∀ (i : Nat) (t : Slot), ts[i]? = some t → ∃ st : Status,
      (cancelOrphans ts)[i]? = some { t with status := st } ∧
      (st = t.status ∨ (t.status = .pending ∧ st = .cancelled))

/-- Changing statuses only from Pending to Cancelled keeps the invariant. -/
def sched_inv_retag : Prop :=
  ∀ (b : Budget) (s : State) (ts : List Slot), ts.length = s.tasks.length →
    (∀ (i : Nat) (t : Slot), s.tasks[i]? = some t → ∃ st : Status,
      ts[i]? = some { t with status := st } ∧
      (st = t.status ∨ (t.status = .pending ∧ st = .cancelled))) →
    Inv b s → Inv b { s with tasks := ts }

/-- What `firstDup = none` says: the new names are distinct, unseen and not on the index. -/
def sched_firstDup_none : Prop :=
  ∀ (index : List (Nat × Nat × Nat)) (ts : List Task) (seen : List Nat),
    firstDup index ts seen = none →
    (ts.map (·.name)).Nodup ∧ ∀ t ∈ ts, lookup index t.name = none ∧ t.name ∉ seen

/-- The index `State.add` builds: a name not on it is not a slot name, and every position on it
is a slot index. -/
def sched_index_of_tasks : Prop :=
  ∀ (ts : List Slot) (n : Nat),
    let index := (indexed ts 0).map fun (i, t) => (t.name, i, t.phase)
    (lookup index n = none → n ∉ ts.map (·.name)) ∧ ∀ e ∈ index, e.2.1 < ts.length

/-- `placeAll` appends Pending slots, in order, whose dependencies are earlier positions. -/
def sched_placeAll : Prop :=
  ∀ (base : Nat) (index : List (Nat × Nat × Nat)) (new : List Slot) (now : List Task),
    (∀ e ∈ index, e.2.1 < base + new.length) →
    (∀ (i : Nat) (t : Slot), new[i]? = some t → ∀ j ∈ t.after, j < base + i) →
    (∀ t ∈ new, t.status = .pending) →
    let r := placeAll base (index, new) now
    (∀ e ∈ r.1, e.2.1 < base + r.2.length) ∧
    (∀ (i : Nat) (t : Slot), r.2[i]? = some t → ∀ j ∈ t.after, j < base + i) ∧
    (∀ t ∈ r.2, t.status = .pending) ∧
    r.2.map (·.name) = new.map (·.name) ++ now.map (·.name)

/-- A successful `addRounds` places every task once, Pending, after its dependencies. -/
def sched_addRounds : Prop :=
  ∀ (base fuel : Nat) (index : List (Nat × Nat × Nat)) (new : List Slot) (rest : List Task)
    (out : List Slot),
    addRounds base fuel index new rest = .ok out →
    (∀ e ∈ index, e.2.1 < base + new.length) →
    (∀ (i : Nat) (t : Slot), new[i]? = some t → ∀ j ∈ t.after, j < base + i) →
    (∀ t ∈ new, t.status = .pending) →
    (out.map (·.name)).Perm (new.map (·.name) ++ rest.map (·.name)) ∧
    (∀ (i : Nat) (t : Slot), out[i]? = some t → ∀ j ∈ t.after, j < base + i) ∧
    (∀ t ∈ out, t.status = .pending)

/-- Adding a plan keeps the invariant. -/
def sched_inv_add : Prop :=
  ∀ (b : Budget) (s s' : State) (ts : List Task), Inv b s → s.add ts = .ok s' → Inv b s'

/-- Finishing a task keeps the invariant. -/
def sched_inv_finished : Prop :=
  ∀ (b : Budget) (s : State) (n : Nat) (ok : Bool) (tokens : Nat),
    Inv b s → Inv b (stepEvent s (.finished n ok tokens)).1

/-- Every event but `Started` keeps the invariant before the start loop. -/
def sched_inv_stepEvent : Prop :=
  ∀ (b : Budget) (s : State) (ev : Event), Inv b s → (∀ n, ev ≠ .started n) →
    Inv b (stepEvent s ev).1

/-- The state after `step`: the start loop's (when live) or the event's, with new flags. -/
def sched_step_shape : Prop :=
  ∀ (s : State) (ev : Event),
    let s1 := (stepEvent s ev).1
    ∃ w st : Bool, (step s ev).1 =
      { (if (!s1.paused && !s1.stopped) = true then (startLoop s1 (List.range s1.tasks.length)).1
         else s1) with warned := w, starved := st }

/-! ## Replay: `replay_reproduces_live` and `resume_idempotent` -/

/-- `r` is `s` up to the pause and warning bookkeeping. -/
def sameCore (s r : State) : Prop :=
  r = { s with paused := r.paused, warned := r.warned, starved := r.starved }

/-- The `Started` events the Host records for a list of actions (as in `record`). -/
def startedOf (acts : List Action) : List Event :=
  acts.filterMap fun a => match a with
    | .start n => some (Event.started n)
    | _ => none

/-- `record` of one more event. -/
def sched_record_cons : Prop :=
  ∀ (s : State) (ev : Event) (evs : List Event),
    record s (ev :: evs) =
      ((record (step s ev).1 evs).1, ev :: startedOf (step s ev).2 ++ (record (step s ev).1 evs).2)

/-- Replaying a concatenation. -/
def sched_replay_append : Prop :=
  ∀ (r : State) (xs ys : List Event),
    replay r (xs ++ ys) = ((replay (replay r xs).1 ys).1, (replay r xs).2 ++ (replay (replay r xs).1 ys).2)

/-- The event arm ignores the pause and warning bookkeeping (except `Paused`/`Resumed`, which
set it). -/
def sched_stepEvent_flags : Prop :=
  ∀ (s : State) (ev : Event) (p w st : Bool), ev ≠ .paused → ev ≠ .resumed →
    stepEvent { s with paused := p, warned := w, starved := st } ev =
      ({ (stepEvent s ev).1 with paused := p, warned := w, starved := st }, (stepEvent s ev).2)

/-- The `Started` events of a step are those of its start loop, and only when it ran. -/
def sched_step_started : Prop :=
  ∀ (s : State) (ev : Event),
    let s1 := (stepEvent s ev).1
    startedOf (step s ev).2 =
      if (!s1.paused && !s1.stopped) = true then
        startedOf (startLoop s1 (List.range s1.tasks.length)).2
      else []

/-- Replaying one recorded `Started` of a Pending task starts it, and decides nothing. -/
def sched_replay_started : Prop :=
  ∀ (s r : State) (i : Nat) (t : Slot), sameCore s r → r.paused = true →
    (s.tasks.map (·.name)).Nodup → s.tasks[i]? = some t → t.status = .pending →
    let x := step r (.started t.name)
    sameCore (s.start i) x.1 ∧ x.1.paused = true ∧ x.2 = []

/-- Replaying the `Started` events of a start loop reproduces it, and decides nothing. -/
def sched_replay_startLoop : Prop :=
  ∀ (s r : State) (is : List Nat), sameCore s r → r.paused = true →
    (s.tasks.map (·.name)).Nodup →
    let l := startLoop s is
    let rep := replay r (startedOf l.2)
    sameCore l.1 rep.1 ∧ rep.1.paused = true ∧ rep.2 = []

/-- Starting any task never makes a not-ready task ready. -/
def sched_ready_start_mono : Prop :=
  ∀ (s : State) (i j : Nat), s.ready i = false → (s.start j).ready i = false

/-- After the start loop, no index it visited is ready. -/
def sched_startLoop_saturates : Prop :=
  ∀ (s : State) (is : List Nat) (i : Nat), i ∈ is → (startLoop s is).1.ready i = false

/-- After a live step nothing is ready: the start loop has started all it could. -/
def sched_step_saturated : Prop :=
  ∀ (s : State) (ev : Event),
    let x := (step s ev).1
    x.paused = false → x.stopped = false → ∀ i, x.ready i = false

/-- One live step, recorded and replayed. -/
def sched_replay_live_step : Prop :=
  ∀ (b : Budget) (s r : State) (ev : Event), Inv b s → s.paused = false → sameCore s r →
    r.paused = true → LiveEvent ev →
    let x := step s ev
    let rep := replay r (ev :: startedOf x.2)
    sameCore x.1 rep.1 ∧ rep.1.paused = true ∧ (∀ n, Action.start n ∉ rep.2) ∧
      Inv b x.1 ∧ x.1.paused = false

/-- A recorded live run, replayed: the same core, no Start, and the live end state is
saturated (or stopped). -/
def sched_record_replay : Prop :=
  ∀ (b : Budget) (evs : List Event) (s r : State), Inv b s → s.paused = false → sameCore s r →
    r.paused = true → (s.stopped = true ∨ ∀ i, s.ready i = false) →
    (∀ ev ∈ evs, LiveEvent ev) →
    let live := record s evs
    let rep := replay r live.2
    sameCore live.1 rep.1 ∧ rep.1.paused = true ∧ (∀ n, Action.start n ∉ rep.2) ∧
      Inv b live.1 ∧ live.1.paused = false ∧ (live.1.stopped = true ∨ ∀ i, live.1.ready i = false)

/-- `Resumed` on a replayed state whose live twin is saturated (or stopped) starts nothing and
keeps the core. -/
def sched_resume_noop : Prop :=
  ∀ (s r : State), sameCore s r → (s.stopped = true ∨ ∀ i, s.ready i = false) →
    (∀ n, Action.start n ∉ (step r .resumed).2) ∧ core (step r .resumed).1 = core s

end Log10.Stmt
