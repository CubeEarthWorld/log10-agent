import Log10.Model.Core

/-! FROZEN. Invariants 2 (policy strength) and 6 (taint) of spec/design.md §5.
Every `def NAME : Prop` here needs `theorem Log10.Proof.NAME : Log10.Stmt.NAME` in Log10/Proofs. -/

namespace Log10.Stmt
open Log10

/-- Inv 2: the join is the maximum of Deny > Ask > Allow. -/
def join_is_max : Prop :=
  ∀ a b c : Decision, a ≤ a.join b ∧ b ≤ a.join b ∧ (a.join b ≤ c ↔ a ≤ c ∧ b ≤ c)

/-- Inv 2: the join is commutative and associative, so rule order does not matter. -/
def join_comm_assoc : Prop :=
  ∀ a b c : Decision, a.join b = b.join a ∧ (a.join b).join c = a.join (b.join c)

/-- Inv 2: the strictness order on decisions is a total preorder. -/
def decision_le_total_preorder : Prop :=
  (∀ a : Decision, a ≤ a) ∧ (∀ a b c : Decision, a ≤ b → b ≤ c → a ≤ c) ∧
  (∀ a b : Decision, a ≤ b ∨ b ≤ a)

/-- Inv 2: adding a non-human rule never lowers `decide`. -/
def nonhuman_rule_never_loosens : Prop :=
  ∀ (e : Effect) (p : Policy) (t : Taint) (r : Rule), r.origin = .other →
    decision e p t ≤ decision e { p with rules := p.rules ++ [r] } t

/-- Inv 2: every matching non-human rule is a floor of the decision. -/
def nonhuman_rule_is_floor : Prop :=
  ∀ (e : Effect) (p : Policy) (t : Taint) (r : Rule), r ∈ p.rules → r.origin = .other →
    r.matches e = true → r.decision ≤ decision e p t

/-- Inv 2: a stricter mode never loosens the decision. -/
def stricter_mode_never_loosens : Prop :=
  ∀ (e : Effect) (rules : List Rule) (t : Taint) (m₁ m₂ : Mode),
    strictness m₁ ≤ strictness m₂ → decision e ⟨m₁, rules⟩ t ≤ decision e ⟨m₂, rules⟩ t

/-- Inv 2: Escalate and Config are never Allow, whatever the mode, rules or taint. -/
def human_only_never_allowed : Prop :=
  ∀ (e : Effect) (p : Policy) (t : Taint), e.humanOnly = true → decision e p t ≠ .allow

/-- Inv 2/6: more taint never loosens the decision. -/
def taint_never_loosens : Prop :=
  ∀ (e : Effect) (p : Policy) (a b : Taint), decision e p a ≤ decision e p (a.join b)

/-- Inv 6: the taint fold is monotone in the log (appending never removes taint). -/
def taint_monotone : Prop :=
  ∀ l l' : List Entry, (taintOf l).le (taintOf (l ++ l'))

/-- Inv 6: the taint of `l ++ [e]` is the taint of `l` joined with what `e` alone carries. -/
def taint_fold_step : Prop :=
  ∀ (l : List Entry) (e : Entry), taintOf (l ++ [e]) = (taintOf l).join (taintOf [e])

/-- Inv 6: a lineage holding `private` never gets Allow for Net outside the allowlist. -/
def private_unlisted_net_never_allowed : Prop :=
  ∀ (host : Nat) (send : Bool) (p : Policy) (t : Taint), t.priv = true →
    decision (.net host send false) p t ≠ .allow

/-- Inv 6: a lineage holding `external` never auto-allows an irreversible or communicating
connector operation (even under a human "always allow" rule). -/
def external_irreversible_never_allowed : Prop :=
  ∀ (name : Nat) (c : Class) (p : Policy) (t : Taint), t.external = true →
    (c = .irreversible ∨ c = .communicates) → decision (.connector name c) p t ≠ .allow

end Log10.Stmt
