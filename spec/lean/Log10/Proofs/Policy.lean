import Log10.Statements.Policy

/-! Proofs of Log10/Statements/Policy.lean. Replace each `sorry`; never edit the statements. -/

namespace Log10.Proof
open Log10

theorem join_is_max : Stmt.join_is_max := by
  intro a b c
  cases a <;> cases b <;> cases c <;> decide

theorem join_comm_assoc : Stmt.join_comm_assoc := by
  intro a b c
  cases a <;> cases b <;> cases c <;> decide

theorem decision_le_total_preorder : Stmt.decision_le_total_preorder := by
  refine ⟨fun a => ?_, fun a b c => ?_, fun a b => ?_⟩ <;>
    cases a <;> (try cases b) <;> (try cases c) <;> decide

theorem nonhuman_rule_never_loosens : Stmt.nonhuman_rule_never_loosens := by
  intro e p t r ho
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
              exact Nat.le_trans hdm (hjoin_max a m m).2.1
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
  let p' : Policy := { p with rules := p.rules ++ [r] }
  change decision e p t ≤ decision e p' t
  have hp'rules : p'.rules = p.rules ++ [r] := rfl
  have hp'mode : p'.mode = p.mode := rfl
  have hhuman :
      ((p'.rules.filter (Rule.matches e)).filter (fun x => x.origin == Origin.human)).map
        Rule.decision =
      ((p.rules.filter (Rule.matches e)).filter (fun x => x.origin == Origin.human)).map
        Rule.decision := by
    rw [hp'rules]
    simp [List.filter_append, ho]
  have hother_sub : ∀ d ∈
      ((p.rules.filter (Rule.matches e)).filter (fun x => x.origin != Origin.human)).map
        Rule.decision,
      d ∈ ((p'.rules.filter (Rule.matches e)).filter
        (fun x => x.origin != Origin.human)).map Rule.decision := by
    intro d hd
    obtain ⟨x, hx, rfl⟩ := List.mem_map.mp hd
    obtain ⟨hx1, hxo⟩ := List.mem_filter.mp hx
    obtain ⟨hxr, hxm⟩ := List.mem_filter.mp hx1
    have hxo' : x.origin ≠ Origin.human := by simpa using hxo
    refine List.mem_map.mpr ⟨x, ?_, rfl⟩
    rw [hp'rules]
    simp [List.filter_append, hxr, hxm, hxo']
  simp only [decision]
  let H := (maxDecision (((p.rules.filter (Rule.matches e)).filter
    (fun x => x.origin == Origin.human)).map Rule.decision)).getD (modeDefault p.mode e)
  let O := (maxDecision (((p.rules.filter (Rule.matches e)).filter
    (fun x => x.origin != Origin.human)).map Rule.decision)).getD Decision.allow
  let H' := (maxDecision (((p'.rules.filter (Rule.matches e)).filter
    (fun x => x.origin == Origin.human)).map Rule.decision)).getD (modeDefault p'.mode e)
  let O' := (maxDecision (((p'.rules.filter (Rule.matches e)).filter
    (fun x => x.origin != Origin.human)).map Rule.decision)).getD Decision.allow
  change (if (tainted e t || Effect.humanOnly e) = true then
      (H.join O).join Decision.ask else H.join O) ≤
    (if (tainted e t || Effect.humanOnly e) = true then
      (H'.join O').join Decision.ask else H'.join O')
  have hH : H ≤ H' := by
    simp only [H, H', hhuman, hp'mode]
    exact Nat.le_refl _
  have hO : O ≤ O' := by
    simp only [O, O']
    exact hmax_le _ Decision.allow _
      (fun d hd => hmax_mem _ Decision.allow d (hother_sub d hd))
      (hallow_le _)
  have hd : H.join O ≤ H'.join O' := hjoin_mono hH hO
  by_cases hc : (tainted e t || Effect.humanOnly e) = true
  · simp only [hc, ite_true]
    exact hjoin_mono hd (Nat.le_refl Decision.ask.rank)
  · simp only [hc]
    exact hd

theorem nonhuman_rule_is_floor : Stmt.nonhuman_rule_is_floor := by
  intro e p t r hr ho hm
  have hjoin_max : ∀ a b c : Decision,
      a ≤ a.join b ∧ b ≤ a.join b ∧ (a.join b ≤ c ↔ a ≤ c ∧ b ≤ c) := by
    intro a b c
    cases a <;> cases b <;> cases c <;> decide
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
              exact Nat.le_trans hdm (hjoin_max a m m).2.1
  unfold decision
  let H := (maxDecision (((p.rules.filter (Rule.matches e)).filter
    (fun x => x.origin == Origin.human)).map Rule.decision)).getD (modeDefault p.mode e)
  let O := (maxDecision (((p.rules.filter (Rule.matches e)).filter
    (fun x => x.origin != Origin.human)).map Rule.decision)).getD Decision.allow
  change r.decision ≤ (if (tainted e t || Effect.humanOnly e) = true then
      (H.join O).join Decision.ask else H.join O)
  have hmem : r.decision ∈ ((p.rules.filter (Rule.matches e)).filter
      (fun x => x.origin != Origin.human)).map Rule.decision := by
    refine List.mem_map.mpr ⟨r, ?_, rfl⟩
    simp [hr, hm, ho]
  have hO : r.decision ≤ O := by
    simp only [O]
    exact hmax_mem _ Decision.allow _ hmem
  have hd : r.decision ≤ H.join O :=
    Nat.le_trans hO (hjoin_max H O (H.join O)).2.1
  by_cases hc : (tainted e t || Effect.humanOnly e) = true
  · simp only [hc, ite_true]
    exact Nat.le_trans hd (hjoin_max (H.join O) Decision.ask (H.join O)).1
  · simp only [hc]
    exact hd

theorem stricter_mode_never_loosens : Stmt.stricter_mode_never_loosens := by
  intro e rules t m₁ m₂ h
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
  have hmd : ∀ (e : Effect) (m₁ m₂ : Mode), strictness m₁ ≤ strictness m₂ →
      modeDefault m₁ e ≤ modeDefault m₂ e := by
    intro e m₁ m₂ h
    cases e with
    | net host send listed =>
        cases send <;> cases listed <;> cases m₁ <;> cases m₂ <;>
          simp_all [strictness, modeDefault] <;> decide
    | protectedWrite path =>
        cases m₁ <;> cases m₂ <;> simp_all [strictness, modeDefault] <;> decide
    | escalate command =>
        cases m₁ <;> cases m₂ <;> simp_all [strictness, modeDefault] <;> decide
    | spawn mandate within =>
        cases within <;> cases m₁ <;> cases m₂ <;>
          simp_all [strictness, modeDefault] <;> decide
    | connector name cls =>
        cases cls <;> cases m₁ <;> cases m₂ <;> simp_all [strictness, modeDefault] <;> decide
    | config key =>
        cases m₁ <;> cases m₂ <;> simp_all [strictness, modeDefault] <;> decide
  simp only [decision]
  let A := (maxDecision (((rules.filter (Rule.matches e)).filter
    (fun x => x.origin == Origin.human)).map Rule.decision)).getD (modeDefault m₁ e)
  let B := (maxDecision (((rules.filter (Rule.matches e)).filter
    (fun x => x.origin == Origin.human)).map Rule.decision)).getD (modeDefault m₂ e)
  let O := (maxDecision (((rules.filter (Rule.matches e)).filter
    (fun x => x.origin != Origin.human)).map Rule.decision)).getD Decision.allow
  change (if (tainted e t || Effect.humanOnly e) = true then
      (A.join O).join Decision.ask else A.join O) ≤
    (if (tainted e t || Effect.humanOnly e) = true then
      (B.join O).join Decision.ask else B.join O)
  have hAB : A ≤ B := by
    simp only [A, B]
    cases hmax : maxDecision (((rules.filter (Rule.matches e)).filter
        (fun x => x.origin == Origin.human)).map Rule.decision) with
    | none => simpa using hmd e m₁ m₂ h
    | some d => exact Nat.le_refl d.rank
  have hd : A.join O ≤ B.join O := hjoin_mono hAB (Nat.le_refl O.rank)
  by_cases hc : (tainted e t || Effect.humanOnly e) = true
  · simp only [hc, ite_true]
    exact hjoin_mono hd (Nat.le_refl Decision.ask.rank)
  · simp only [hc]
    exact hd

theorem human_only_never_allowed : Stmt.human_only_never_allowed := by
  intro e p t h
  unfold decision
  simp only [h, Bool.or_true, ite_true]
  generalize Decision.join (Option.getD _ _) _ = d
  cases d <;> decide

theorem taint_never_loosens : Stmt.taint_never_loosens := by
  intro e p a b
  unfold decision
  dsimp only
  generalize Decision.join (Option.getD _ _) _ = d
  obtain ⟨p₁, x₁⟩ := a
  obtain ⟨p₂, x₂⟩ := b
  cases p₁ <;> cases x₁ <;> cases p₂ <;> cases x₂ <;> cases d <;> cases e <;>
    (try rename_i c; cases c) <;> (try rename_i l; cases l) <;> simp [tainted, Effect.humanOnly, Taint.join] <;> decide

theorem taint_monotone : Stmt.taint_monotone := by
  have hle_trans : ∀ {a b c : Taint}, a.le b → b.le c → a.le c := by
    intro a b c hab hbc
    exact ⟨fun h => hbc.1 (hab.1 h), fun h => hbc.2 (hab.2 h)⟩
  have hstep : ∀ (t u : Taint), t.le (t.join u) := by
    intro t u
    obtain ⟨p₁, e₁⟩ := t
    obtain ⟨p₂, e₂⟩ := u
    cases p₁ <;> cases e₁ <;> cases p₂ <;> cases e₂ <;> simp [Taint.join, Taint.le]
  have hfold : ∀ (l : List Entry) (t : Taint),
      t.le (l.foldl (fun t e => match e with
        | .observation .external _ => t.join ⟨false, true⟩
        | .admin (.taint x) => t.join x
        | _ => t) t) := by
    intro l
    induction l with
    | nil => intro t; exact ⟨fun h => h, fun h => h⟩
    | cons e es ih =>
        intro t
        cases e with
        | observation s _ =>
            cases s with
            | external =>
                exact hle_trans (hstep t ⟨false, true⟩) (ih (t.join ⟨false, true⟩))
            | child => simpa only [List.foldl_cons] using ih t
            | peer => simpa only [List.foldl_cons] using ih t
            | host => simpa only [List.foldl_cons] using ih t
        | admin a =>
            cases a with
            | taint x => exact hle_trans (hstep t x) (ih (t.join x))
            | other => simpa only [List.foldl_cons] using ih t
        | user _ => simpa only [List.foldl_cons] using ih t
        | assistant _ _ _ => simpa only [List.foldl_cons] using ih t
        | result _ _ _ _ => simpa only [List.foldl_cons] using ih t
        | summary _ => simpa only [List.foldl_cons] using ih t
  intro l l'
  simp only [taintOf, List.foldl_append]
  exact hfold l' (taintOf l)

theorem taint_fold_step : Stmt.taint_fold_step := by
  intro l e
  simp only [taintOf, List.foldl_append, List.foldl_cons, List.foldl_nil]
  cases e <;> (try rename_i s _; cases s) <;> (try rename_i a; cases a) <;>
    simp [Taint.join, Taint.clean]

theorem private_unlisted_net_never_allowed : Stmt.private_unlisted_net_never_allowed := by
  intro host send p t h
  unfold decision
  simp only [tainted, h, Bool.not_false, Bool.and_true, Bool.true_or, ite_true]
  generalize Decision.join (Option.getD _ _) _ = d
  cases d <;> decide

theorem external_irreversible_never_allowed : Stmt.external_irreversible_never_allowed := by
  intro name c p t h hc
  unfold decision
  rcases hc with rfl | rfl <;>
    simp only [tainted, h, Bool.true_or, ite_true] <;>
    generalize Decision.join (Option.getD _ _) _ = d <;>
    cases d <;> decide

end Log10.Proof
