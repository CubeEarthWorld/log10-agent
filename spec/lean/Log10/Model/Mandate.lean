import Log10.Model.Core

/-! The mandate order: crates/log10-kernel/src/mandate.rs. -/

namespace Log10

-- mirrors crates/log10-kernel/src/mandate.rs:le (the deadline: `None` is unlimited)
def deadlineLe : Option Nat → Option Nat → Bool
  | _, none => true
  | some c, some p => decide (c ≤ p)
  | none, some _ => false

-- mirrors crates/log10-kernel/src/mandate.rs:le (the budget)
def Budget.le (a b : Budget) : Bool :=
  deadlineLe a.deadline b.deadline && decide (a.tokens ≤ b.tokens) && decide (a.cost ≤ b.cost)
    && decide (a.agents ≤ b.agents) && decide (a.concurrency ≤ b.concurrency)
    && decide (a.writers ≤ b.writers) && decide (a.questions ≤ b.questions)

-- mirrors crates/log10-kernel/src/mandate.rs:le (the view)
def View.le (a b : View) : Bool :=
  decide (a.workspace ≤ b.workspace) && subset b.hidden a.hidden && subset b.readonly a.readonly
    && b.labelled.all fun pl => a.labelled.any fun qk => qk.1 == pl.1 && subset pl.2 qk.2

-- mirrors crates/log10-kernel/src/mandate.rs:le
def Mandate.le (a b : Mandate) : Bool :=
  a.view.le b.view && a.budget.le b.budget && decide (strictness b.mode ≤ strictness a.mode)
    && b.rules.all (a.rules.contains ·)

-- mirrors crates/log10-kernel/src/mandate.rs:attenuate
def attenuate (parent requested : Mandate) : Option Mandate :=
  if requested.le parent then some requested else none

-- A lineage: each child's mandate is attenuated from its parent's.
def lineage : Mandate → List Mandate → Option Mandate
  | m, [] => some m
  | m, r :: rs => match attenuate m r with
    | none => none
    | some c => lineage c rs

end Log10
