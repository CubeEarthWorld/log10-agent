import Log10.Model.Project
import Log10.Model.Batch

/-! FROZEN. Invariants 3 (projection only grows, except at a Summary) and 7 (commit order is the
model's order) of spec/design.md §5, plus the compaction threshold of §3.4. -/

namespace Log10.Stmt
open Log10

/-- Inv 3: appending a non-Summary entry only appends messages to the projection. -/
def project_prefix : Prop :=
  ∀ (l : List Entry) (e : Entry) (cfg : Cfg), (∀ t, e ≠ .summary t) →
    (project l cfg).messages <+: (project (l ++ [e]) cfg).messages

/-- An entry with its screen-only `display` dropped. -/
def eraseDisplay : Entry → Entry
  | .result c st b _ => .result c st b none
  | e => e

/-- Inv 3: what a screen shows (`display`) never reaches the model. -/
def project_ignores_display : Prop :=
  ∀ (l₁ l₂ : List Entry) (cfg : Cfg), l₁.map eraseDisplay = l₂.map eraseDisplay →
    project l₁ cfg = project l₂ cfg

/-- Inv 3: the first entry (the `<env>` entry) stays the first projected entry even after a
Summary, so the cache prefix survives compaction. -/
def project_pins_first : Prop :=
  ∀ (l : List Entry) (e : Entry), (projected (e :: l)).head? = some e

/-- Inv 3: the system prompt and tools of the projection come from the config alone. -/
def project_fixed_prefix : Prop :=
  ∀ (l : List Entry) (cfg : Cfg),
    (project l cfg).system = cfg.system ∧ (project l cfg).tools = cfg.tools

/-- Inv 3 (§3.4): the compaction threshold is below 3/4 of the window and below the price
tier boundary. -/
def compact_below_window_and_boundary : Prop :=
  ∀ (w : Nat) (b : Option Nat),
    compactAt w b ≤ w * 3 / 4 ∧ ∀ x, b = some x → compactAt w b ≤ x

/-- Inv 7: the batches cover 0..n exactly once, in the model's order. -/
def plan_partitions_in_order : Prop :=
  ∀ cs : List Access, (plan cs).flatMap (fun r => List.range' r.1 (r.2 - r.1)) = List.range cs.length

/-- Inv 7: no batch is empty. -/
def plan_batches_nonempty : Prop :=
  ∀ (cs : List Access) (r : Nat × Nat), r ∈ plan cs → r.1 < r.2

/-- Inv 7: a Write or Exclusive call is a batch of its own. -/
def plan_barrier_alone : Prop :=
  ∀ (cs : List Access) (i : Nat) (a : Access), cs[i]? = some a → a.barrier = true →
    (i, i + 1) ∈ plan cs

/-- Inv 7: a batch with several calls holds only Read and Spawn calls. -/
def plan_shared_batches_concurrent_only : Prop :=
  ∀ (cs : List Access) (r : Nat × Nat), r ∈ plan cs → r.1 + 1 < r.2 →
    ∀ i a, r.1 ≤ i → i < r.2 → cs[i]? = some a → a.barrier = false

/-- The log after appending `es` one by one from empty. -/
def appendAll (H : Link → Entry → Link) (es : List Entry) : Log :=
  es.foldl (Log.append H) ⟨[], []⟩

/-- Inv 7: the log holds entries in append order, and the chain built by appending verifies. -/
def log_append_order_and_verify : Prop :=
  ∀ (H : Link → Entry → Link) (es : List Entry),
    (appendAll H es).entries = es ∧ (appendAll H es).verify H = none

end Log10.Stmt
