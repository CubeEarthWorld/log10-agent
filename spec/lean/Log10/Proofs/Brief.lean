import Log10.Statements.Brief

/-! Proofs of Log10/Statements/Brief.lean. Replace each `sorry`; never edit the statements. -/

namespace Log10.Proof
open Log10

theorem brief_depends_only_on_present : Stmt.brief_depends_only_on_present := by
  intro h₁ h₂ h
  simp [briefOf, h]

theorem brief_bounded : Stmt.brief_bounded := by
  intro h
  unfold briefOf brief cut
  dsimp only
  split <;> simp_all [List.length_take] <;> omega

theorem brief_full_when_it_fits : Stmt.brief_full_when_it_fits := by
  intro p h
  simp [brief, h]

theorem brief_keeps_trigger_and_exchange : Stmt.brief_keeps_trigger_and_exchange := by
  intro p
  have hhead : (renderHead p).length ≤ BOUND := by
    unfold renderHead
    have ht : (renderTrigger p.trigger).length ≤ 2100 := by
      cases p.trigger with
      | human t => simp [renderTrigger, lit, cut, sep, TRIGGER_MAX]; omega
      | message t => simp [renderTrigger, lit, cut, sep, TRIGGER_MAX]; omega
      | report st ok s =>
        cases st <;> cases ok <;> simp [renderTrigger, statusWord, lit, cut, sep, SUMMARY_MAX] <;>
          omega
    have he : (renderExchange p.lastExchange).length ≤ 1100 := by
      cases p.lastExchange with
      | none => simp [renderExchange]
      | some x =>
        obtain ⟨h, l⟩ := x
        simp [renderExchange, lit, cut, sep, EXCHANGE_MAX]; omega
    simp only [List.length_append, BOUND]
    omega
  unfold brief
  dsimp only
  split
  · simp only [render, List.append_assoc]
    exact List.prefix_append _ _
  · unfold cut
    simp only [render, List.append_assoc]
    exact (List.prefix_take_iff.mpr ⟨List.prefix_append _ _, hhead⟩)

theorem standing_within_cap : Stmt.standing_within_cap := by
  have h : ∀ (room : Nat) (ss : List Bytes), (renderStanding room ss).length ≤ room := by
    intro room ss
    induction ss generalizing room with
    | nil => simp [renderStanding]
    | cons s ss ih =>
      unfold renderStanding
      split
      · rename_i hr
        have := ih (room - standingCost (cut s (room - standingCost [])))
        simp only [standingCost, cut, List.length_append, List.length_take, List.length_nil,
          sep, List.length_cons] at this hr ⊢
        omega
      · simp
  intro ss
  exact h _ ss

end Log10.Proof
