import Log10.Statements.Mandate

/-! Proofs of Log10/Statements/Mandate.lean. Replace each `sorry`; never edit the statements. -/

namespace Log10.Proof
open Log10

theorem mandate_le_refl : Stmt.mandate_le_refl := by
  intro m
  simp [Mandate.le, subset, humanRules]
  refine ⟨⟨?_, ?_⟩, ?_⟩
  · intro x hx
    exact Or.inr hx
  · intro x hx
    by_cases h : x.origin = Origin.human <;> simp [h, hx]
  · intro x hx
    by_cases h : x.origin = Origin.human <;> simp [h, hx]

theorem mandate_le_trans : Stmt.mandate_le_trans := by
  intro a b c hab hbc
  simp only [Mandate.le, subset, humanRules, Bool.and_eq_true, decide_eq_true_eq,
    Bool.or_eq_true, List.all_eq_true, List.contains_iff_mem, List.mem_filter] at hab hbc ⊢
  obtain ⟨⟨⟨⟨hr1, hn1⟩, hc1⟩, ⟨ht1, ha1⟩, hcc1⟩, ⟨⟨hs1, ho1⟩, hh1⟩, hall1⟩ := hab
  obtain ⟨⟨⟨⟨hr2, hn2⟩, hc2⟩, ⟨ht2, ha2⟩, hcc2⟩, ⟨⟨hs2, ho2⟩, hh2⟩, hall2⟩ := hbc
  repeat' constructor
  · exact Nat.le_trans hr1 hr2
  · exact fun x hx => hn2 x (hn1 x hx)
  · exact fun x hx => hc2 x (hc1 x hx)
  · exact Nat.le_trans ht1 ht2
  · exact Nat.le_trans ha1 ha2
  · exact Nat.le_trans hcc1 hcc2
  · exact Nat.le_trans hs2 hs1
  · exact fun x hx => ho1 x ⟨ho2 x hx, hx.2⟩
  · exact fun x hx => hh2 x (hh1 x hx)
  · exact fun x hx => match hall2 x hx with
      | Or.inl hb => match hall1 x hb with
        | Or.inl ha => Or.inl ha
        | Or.inr h => Or.inr h
      | Or.inr h => Or.inr h

theorem attenuate_le_parent : Stmt.attenuate_le_parent := by
  intro parent requested child h
  unfold attenuate at h
  split at h <;> simp_all

theorem descendant_le_root : Stmt.descendant_le_root := by
  intro root path
  induction path generalizing root with
  | nil =>
    intro _ m hm
    cases hm
  | cons child rest ih =>
    intro h m hm
    obtain ⟨hstep, hdesc⟩ := h
    have hle : child.le root = true := (attenuate_le_parent root child child hstep).2
    rcases List.mem_cons.mp hm with rfl | hm
    · exact hle
    · exact mandate_le_trans m child root (ih child hdesc m hm) hle

theorem mandate_le_policy_sound : Stmt.mandate_le_policy_sound := by
  have hmode_mono : ∀ (m₁ m₂ : Mode), strictness m₁ ≤ strictness m₂ →
      ∀ e : Effect, modeDefault m₁ e ≤ modeDefault m₂ e := by
    intro m₁ m₂ hs e
    cases m₁ <;> cases m₂ <;> simp only [strictness] at hs
    all_goals try (exfalso; omega)
    all_goals cases e <;> dsimp only [modeDefault, Decision.join]
    all_goals repeat' split
    all_goals (try simp_all)
    all_goals decide
  have hle_trans : ∀ {x y z : Decision}, x ≤ y → y ≤ z → x ≤ z := by
    intro x y z hxy hyz
    exact Nat.le_trans hxy hyz
  have hjoin_max : ∀ a b c : Decision,
      a ≤ a.join b ∧ b ≤ a.join b ∧ (a.join b ≤ c ↔ a ≤ c ∧ b ≤ c) := by
    intro a b c
    cases a <;> cases b <;> cases c <;> decide
  have hjoin_rank : ∀ a b : Decision, (a.join b).rank = max a.rank b.rank := by
    intro a b
    cases a <;> cases b <;> decide
  have hjoin_mono : ∀ {a a' b b' : Decision}, a ≤ a' → b ≤ b' →
      a.join b ≤ a'.join b' := by
    intro a a' b b' ha hb
    change (a.join b).rank ≤ (a'.join b').rank
    rw [hjoin_rank, hjoin_rank]
    exact Nat.max_le.mpr
      ⟨Nat.le_trans ha (Nat.le_max_left _ _), Nat.le_trans hb (Nat.le_max_right _ _)⟩
  have hallow_le : ∀ d : Decision, Decision.allow ≤ d := by
    intro d; cases d <;> decide
  have hmax_mem : ∀ (l : List Decision) (x d : Decision), d ∈ l →
      d ≤ (maxDecision l).getD x := by
    intro l
    induction l with
    | nil =>
        intro x d hd
        cases hd
    | cons a as ih =>
        intro x d hd
        rw [List.mem_cons] at hd
        rcases hd with rfl | hd
        · simp only [maxDecision]
          cases h : maxDecision as with
          | none => exact Nat.le_refl d.rank
          | some m =>
              simp only [Option.getD_some]
              exact (hjoin_max d m d).1
        · have htail := ih x d hd
          simp only [maxDecision]
          cases h : maxDecision as with
          | none =>
              have has : as = [] := by
                cases as with
                | nil => rfl
                | cons b bs => simp [maxDecision] at h
              rw [has] at hd
              cases hd
          | some m =>
              simp only [Option.getD_some]
              have hdm : d ≤ m := by simpa [h] using htail
              exact hle_trans hdm (hjoin_max a m m).2.1
  have hmax_le : ∀ (l : List Decision) (x c : Decision),
      (∀ d ∈ l, d ≤ c) → x ≤ c → (maxDecision l).getD x ≤ c := by
    intro l
    induction l with
    | nil =>
        intro x c _ hxc
        simpa [maxDecision] using hxc
    | cons a as ih =>
        intro x c hall hxc
        simp only [maxDecision]
        cases h : maxDecision as with
        | none =>
            simp only [Option.getD_some]
            exact hall a (by simp)
        | some m =>
            simp only [Option.getD_some]
            refine (hjoin_max a m c).2.2.mpr ⟨hall a (by simp), ?_⟩
            simpa [h] using ih x c (fun d hd => hall d (by simp [hd])) hxc
  have hmax_le_ne : ∀ (l : List Decision) (x c : Decision),
      l ≠ [] → (∀ d ∈ l, d ≤ c) → (maxDecision l).getD x ≤ c := by
    intro l
    induction l with
    | nil =>
        intro x c hne _
        exact absurd rfl hne
    | cons a as ih =>
        intro x c _ hall
        simp only [maxDecision]
        cases h : maxDecision as with
        | none =>
            simp only [Option.getD_some]
            exact hall a (by simp)
        | some m =>
            simp only [Option.getD_some]
            refine (hjoin_max a m c).2.2.mpr ⟨hall a (by simp), ?_⟩
            have has : as ≠ [] := by
              intro has0
              rw [has0] at h
              simp [maxDecision] at h
            simpa [h] using ih x c has (fun d hd => hall d (by simp [hd]))
  intro a b hle e t
  simp only [Mandate.le, subset, Bool.and_eq_true, decide_eq_true_eq,
    Bool.or_eq_true, List.all_eq_true, List.contains_iff_mem, List.mem_filter] at hle
  obtain ⟨⟨⟨⟨_, _⟩, _⟩, ⟨⟨_, _⟩, _⟩⟩,
    ⟨⟨⟨hstrict, hothers⟩, hha⟩, hhb⟩⟩ := hle
  have mem_human : ∀ (p : Policy) (r : Rule), r ∈ p.rules →
      r.origin = Origin.human → r ∈ humanRules p := by
    intro p r hr ho
    simp [humanRules, List.mem_filter, hr, ho]
  have mem_dec_human : ∀ (p : Policy) (r : Rule), r ∈ p.rules →
      r.origin = Origin.human → Rule.matches e r = true →
      r.decision ∈
        ((p.rules.filter (Rule.matches e)).filter (fun r => r.origin == Origin.human)).map
          Rule.decision := by
    intro p r hr ho hm
    exact List.mem_map.mpr ⟨r, by simp [List.mem_filter, hr, hm, ho], rfl⟩
  have mem_dec_other : ∀ (p : Policy) (r : Rule), r ∈ p.rules →
      r.origin ≠ Origin.human → Rule.matches e r = true →
      r.decision ∈
        ((p.rules.filter (Rule.matches e)).filter (fun r => r.origin != Origin.human)).map
          Rule.decision := by
    intro p r hr ho hm
    exact List.mem_map.mpr ⟨r, by simp [List.mem_filter, hr, hm, ho], rfl⟩
  simp only [decision]
  let LbH := ((b.policy.rules.filter (Rule.matches e)).filter
    (fun r => r.origin == Origin.human)).map Rule.decision
  let LaH := ((a.policy.rules.filter (Rule.matches e)).filter
    (fun r => r.origin == Origin.human)).map Rule.decision
  let LbO := ((b.policy.rules.filter (Rule.matches e)).filter
    (fun r => r.origin != Origin.human)).map Rule.decision
  let LaO := ((a.policy.rules.filter (Rule.matches e)).filter
    (fun r => r.origin != Origin.human)).map Rule.decision
  let HB := (maxDecision LbH).getD (modeDefault b.policy.mode e)
  let HA := (maxDecision LaH).getD (modeDefault a.policy.mode e)
  let OB := (maxDecision LbO).getD Decision.allow
  let OA := (maxDecision LaO).getD Decision.allow
  change (if (tainted e t || Effect.humanOnly e) = true then
      (HB.join OB).join Decision.ask else HB.join OB) ≤
    (if (tainted e t || Effect.humanOnly e) = true then
      (HA.join OA).join Decision.ask else HA.join OA)
  have hmode : modeDefault b.policy.mode e ≤ modeDefault a.policy.mode e :=
    hmode_mono _ _ hstrict e
  have hbH_elem : ∀ d ∈ LbH, d ≤ HA := by
    intro d hd
    have hd' : d ∈ ((b.policy.rules.filter (Rule.matches e)).filter
        (fun r => r.origin == Origin.human)).map Rule.decision := by
      simpa [LbH] using hd
    obtain ⟨r, hr, rfl⟩ := List.mem_map.mp hd'
    obtain ⟨hrb, hrh⟩ := List.mem_filter.mp hr
    obtain ⟨hrb_rules, hmatch⟩ := List.mem_filter.mp hrb
    have ho : r.origin = Origin.human := by simpa using hrh
    have hrbH : r ∈ humanRules b.policy := mem_human b.policy r hrb_rules ho
    have hsplit := hhb r hrbH
    rcases hsplit with hra | hallow
    · have hra' : r ∈ a.policy.rules.filter (fun r => r.origin == Origin.human) := by
        simpa [humanRules] using hra
      obtain ⟨hra_rules, hra_origin⟩ := List.mem_filter.mp hra'
      have hoa : r.origin = Origin.human := by simpa using hra_origin
      have hmem : r.decision ∈ LaH := by
        simpa [LaH] using mem_dec_human a.policy r hra_rules hoa hmatch
      exact hmax_mem LaH (modeDefault a.policy.mode e) r.decision hmem
    · have hdec : r.decision = Decision.allow := by simpa using hallow
      rw [hdec]
      exact hallow_le HA
  have hLa_sub_hb : ∀ d ∈ LaH, d ∈ LbH := by
    intro d hd
    have hd' : d ∈ ((a.policy.rules.filter (Rule.matches e)).filter
        (fun r => r.origin == Origin.human)).map Rule.decision := by
      simpa [LaH] using hd
    obtain ⟨r, hr, rfl⟩ := List.mem_map.mp hd'
    obtain ⟨hra, hrh⟩ := List.mem_filter.mp hr
    obtain ⟨hra_rules, hmatch⟩ := List.mem_filter.mp hra
    have ho : r.origin = Origin.human := by simpa using hrh
    have hrbH : r ∈ humanRules b.policy := hha r (mem_human a.policy r hra_rules ho)
    have hrb' : r ∈ b.policy.rules.filter (fun r => r.origin == Origin.human) := by
      simpa [humanRules] using hrbH
    obtain ⟨hrb_rules, _⟩ := List.mem_filter.mp hrb'
    simpa [LbH] using mem_dec_human b.policy r hrb_rules ho hmatch
  have hHB : HB ≤ HA := by
    by_cases hLaH : LaH = []
    · have hb_le : ∀ d ∈ LbH, d ≤ modeDefault a.policy.mode e := by
        intro d hd
        simpa [HA, hLaH, maxDecision] using hbH_elem d hd
      simpa [HB, HA, hLaH, maxDecision] using
        hmax_le LbH (modeDefault b.policy.mode e) (modeDefault a.policy.mode e) hb_le hmode
    · have hne : LbH ≠ [] := by
        intro hnil
        obtain ⟨d, hd⟩ := List.exists_mem_of_ne_nil LaH hLaH
        have hdL := hLa_sub_hb d hd
        rw [hnil] at hdL
        cases hdL
      simpa [HB] using hmax_le_ne LbH (modeDefault b.policy.mode e) HA hne hbH_elem
  have hbO_elem : ∀ d ∈ LbO, d ≤ OA := by
    intro d hd
    have hd' : d ∈ ((b.policy.rules.filter (Rule.matches e)).filter
        (fun r => r.origin != Origin.human)).map Rule.decision := by
      simpa [LbO] using hd
    obtain ⟨r, hr, rfl⟩ := List.mem_map.mp hd'
    obtain ⟨hrb, hrh⟩ := List.mem_filter.mp hr
    obtain ⟨hrb_rules, hmatch⟩ := List.mem_filter.mp hrb
    have ho : r.origin ≠ Origin.human := by simpa using hrh
    have hra_rules : r ∈ a.policy.rules :=
      hothers r ⟨hrb_rules, by simp [ho]⟩
    have hmem : r.decision ∈ LaO := by
      simpa [LaO] using mem_dec_other a.policy r hra_rules ho hmatch
    exact hmax_mem LaO Decision.allow r.decision hmem
  have hOB : OB ≤ OA := by
    simpa [OB] using hmax_le LbO Decision.allow OA hbO_elem (hallow_le OA)
  have hd : HB.join OB ≤ HA.join OA := hjoin_mono hHB hOB
  by_cases hc : (tainted e t || Effect.humanOnly e) = true
  · simp only [hc, ite_true]
    exact hjoin_mono hd (by decide : Decision.ask ≤ Decision.ask)
  · simp only [hc]
    exact hd

theorem mandate_le_bounds_view_and_budget : Stmt.mandate_le_bounds_view_and_budget := by
  intro a b hab
  simp only [Mandate.le, subset, humanRules, Bool.and_eq_true, decide_eq_true_eq,
    Bool.or_eq_true, List.all_eq_true, List.contains_iff_mem, List.mem_filter] at hab
  obtain ⟨⟨⟨⟨hr, hn⟩, hc⟩, ⟨ht, ha⟩, hcc⟩, _⟩ := hab
  exact ⟨hr, hn, hc, ht, ha, hcc⟩

end Log10.Proof
