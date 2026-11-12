import Log10.Model.Mandate

/-! FROZEN. Invariant 4 of spec/design.md §5: a child's mandate is at most its parent's, so no
descendant exceeds the root. -/

namespace Log10.Stmt
open Log10

/-- Inv 4: `le` is reflexive. -/
def mandate_le_refl : Prop :=
  ∀ m : Mandate, m.le m = true

/-- Inv 4: `le` is transitive. -/
def mandate_le_trans : Prop :=
  ∀ a b c : Mandate, a.le b = true → b.le c = true → a.le c = true

/-- Inv 4: `attenuate` only issues mandates `le` the parent, and returns them unchanged. -/
def attenuate_le_parent : Prop :=
  ∀ (parent requested child : Mandate), attenuate parent requested = .ok child →
    child = requested ∧ child.le parent = true

/-- A path from a mandate down to a descendant, each step issued by `attenuate`. -/
def Descends : Mandate → List Mandate → Prop
  | _, [] => True
  | parent, child :: rest => attenuate parent child = .ok child ∧ Descends child rest

/-- Inv 4: every descendant on an issued path is `le` the root. -/
def descendant_le_root : Prop :=
  ∀ (root : Mandate) (path : List Mandate), Descends root path → ∀ m ∈ path, m.le root = true

/-- Inv 4: `le` is sound for policy: the smaller mandate decides every effect at least as
strictly as the larger one, under any taint. -/
def mandate_le_policy_sound : Prop :=
  ∀ (a b : Mandate), a.le b = true →
    ∀ (e : Effect) (t : Taint), decision e b.policy t ≤ decision e a.policy t

/-- Inv 4: `le` bounds the view and every budget component. -/
def mandate_le_bounds_view_and_budget : Prop :=
  ∀ (a b : Mandate), a.le b = true →
    a.view.workspace.rank ≤ b.view.workspace.rank ∧
    (∀ h ∈ a.view.net, h ∈ b.view.net) ∧ (∀ c ∈ a.view.connectors, c ∈ b.view.connectors) ∧
    a.budget.tokens ≤ b.budget.tokens ∧ a.budget.agents ≤ b.budget.agents ∧
    a.budget.concurrency ≤ b.budget.concurrency

end Log10.Stmt
