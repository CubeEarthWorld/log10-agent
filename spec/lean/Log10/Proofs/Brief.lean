import Log10.Statements.Brief

/-! Proofs of Log10/Statements/Brief.lean. Replace each `sorry`; never edit the statements. -/

namespace Log10.Proof
open Log10

theorem brief_depends_only_on_present : Stmt.brief_depends_only_on_present := by
  intro h₁ h₂ h
  simp [briefOf, h]

theorem brief_bounded : Stmt.brief_bounded := by
  intro h
  unfold briefOf brief
  dsimp only
  split <;> simp_all [List.length_take] <;> omega

theorem brief_full_when_it_fits : Stmt.brief_full_when_it_fits := by
  intro p h
  simp [brief, h]

end Log10.Proof
