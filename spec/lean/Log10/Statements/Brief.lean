import Log10.Model.Brief

/-! FROZEN. Invariant 9 of spec/design.md §5: one leader episode is built only from the present
state (standing instructions, current runs, open cards, waiting proposals, trigger, last
exchange); past episodes do not enter, and the size does not grow with the history. -/

namespace Log10.Stmt
open Log10

/-- Inv 9: two histories with the same present state give the same brief, whatever their logs,
past episodes and finished runs. -/
def brief_depends_only_on_present : Prop :=
  ∀ h₁ h₂ : History, h₁.present = h₂.present → briefOf h₁ = briefOf h₂

/-- Inv 9: the brief is at most `BOUND` (8KB), independent of the length of the history. -/
def brief_bounded : Prop :=
  ∀ h : History, (briefOf h).length ≤ BOUND

/-- Inv 9: when everything fits, the brief is the full rendering (nothing is summarised away). -/
def brief_full_when_it_fits : Prop :=
  ∀ p : Present, (render p true).length ≤ BOUND → brief p = render p true

/-- Inv 9 (brief.rs): the cut at `BOUND` takes from the end, so the trigger and the last
exchange always reach the leader whole (each is capped well below `BOUND`). -/
def brief_keeps_trigger_and_exchange : Prop :=
  ∀ p : Present, renderHead p <+: brief p

/-- Inv 9 (brief.rs): all standing instructions together take at most `STANDING_MAX` bytes. -/
def standing_within_cap : Prop :=
  ∀ ss : List Bytes, (renderStanding STANDING_MAX ss).length ≤ STANDING_MAX

end Log10.Stmt
