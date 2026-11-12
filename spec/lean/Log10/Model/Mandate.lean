import Log10.Model.Core

/-! Mandates and their order. -/

namespace Log10

-- mirrors crates/log10-kernel/src/mandate.rs:Workspace
inductive Workspace
  | none | ro | rw
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/mandate.rs:Workspace (derived Ord: None < Ro < Rw)
def Workspace.rank : Workspace → Nat
  | .none => 0
  | .ro => 1
  | .rw => 2

-- mirrors crates/log10-kernel/src/mandate.rs:View (BTreeSet modelled as List, compared as sets)
structure View where
  workspace : Workspace
  net : List Nat
  connectors : List Nat
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/mandate.rs:Budget
structure Budget where
  tokens : Nat
  agents : Nat
  concurrency : Nat
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/mandate.rs:Mandate
structure Mandate where
  view : View
  policy : Policy
  budget : Budget
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/mandate.rs:le (`BTreeSet::is_subset`)
def subset (a b : List Nat) : Bool := a.all (b.contains ·)

-- mirrors crates/log10-kernel/src/mandate.rs:le (`human`)
def humanRules (p : Policy) : List Rule := p.rules.filter (·.origin == .human)

-- mirrors crates/log10-kernel/src/mandate.rs:le
def Mandate.le (a b : Mandate) : Bool :=
  let ha := humanRules a.policy
  let hb := humanRules b.policy
  let othersKept := (b.policy.rules.filter (·.origin != .human)).all (a.policy.rules.contains ·)
  let view := decide (a.view.workspace.rank ≤ b.view.workspace.rank)
    && subset a.view.net b.view.net && subset a.view.connectors b.view.connectors
  let budget := decide (a.budget.tokens ≤ b.budget.tokens)
    && decide (a.budget.agents ≤ b.budget.agents)
    && decide (a.budget.concurrency ≤ b.budget.concurrency)
  let policy := decide (strictness b.policy.mode ≤ strictness a.policy.mode)
    && othersKept
    && ha.all (hb.contains ·)
    && hb.all (fun r => ha.contains r || r.decision == .allow)
  view && budget && policy

-- mirrors crates/log10-kernel/src/mandate.rs:Exceeds
structure Exceeds where
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/mandate.rs:attenuate
def attenuate (parent requested : Mandate) : Except Exceeds Mandate :=
  if requested.le parent then .ok requested else .error ⟨⟩

end Log10
