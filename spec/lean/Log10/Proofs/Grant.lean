import Log10.Statements.Grant

/-! Proofs of Log10/Statements/Grant.lean. Replace each `sorry`; never edit the statements. -/

namespace Log10.Proof
open Log10

theorem authorize_only_on_allow : Stmt.authorize_only_on_allow := by
  intro e p t g h
  unfold authorize at h
  split at h <;> cases h <;> simp_all

theorem answer_grant_only_on_allow : Stmt.answer_grant_only_on_allow := by
  intro e k a g h
  unfold fromAnswer at h
  split at h <;> cases h <;> simp_all

theorem redeem_iff_key : Stmt.redeem_iff_key := by
  intro g e
  unfold Grant.redeem
  rw [beq_iff_eq]
  exact eq_comm

theorem effects_bounded_by_grants : Stmt.effects_bounded_by_grants := by
  have spend_count : ∀ (gs : List Grant) (e : Effect) (gs' : List Grant) (k : Effect),
      spend gs e = some gs' →
      gs'.countP (·.key == k) + (if e.key == k then 1 else 0) = gs.countP (·.key == k) := by
    intro gs
    induction gs with
    | nil =>
      intro e gs' k h
      simp only [spend] at h
      cases h
    | cons g gs ih =>
      intro e gs' k h
      simp only [spend] at h
      cases hr : g.redeem e with
      | true =>
        simp [hr] at h
        subst h
        unfold Grant.redeem at hr
        rw [beq_iff_eq] at hr
        rw [hr, List.countP_cons]
      | false =>
        simp [hr] at h
        obtain ⟨gs'', hsp, hgs⟩ := h
        subst hgs
        have ih' := ih e gs'' k hsp
        rw [List.countP_cons, List.countP_cons]
        omega
  intro gs rest es
  induction es generalizing gs with
  | nil =>
    intro h k
    simp only [runEffects, Option.some.injEq] at h
    subst h
    simp only [List.countP_nil, Nat.zero_add]
  | cons e es ih =>
    cases hsp : spend gs e with
    | none =>
      intro h k
      simp only [runEffects, hsp] at h
      cases h
    | some gs' =>
      intro h k
      simp only [runEffects, hsp] at h
      have h1 := ih gs' h k
      have h2 := spend_count gs e gs' k hsp
      rw [List.countP_cons]
      omega

theorem recover_retries_only_reads : Stmt.recover_retries_only_reads := by
  intro es acc c h
  simp only [recover, List.mem_map, List.mem_filter] at h
  obtain ⟨_, _, h2⟩ := h
  split at h2 <;> simp_all

theorem recover_exactly_unanswered : Stmt.recover_exactly_unanswered := by
  intro es acc c
  simp only [recover, callIds, resultIds, List.mem_map, List.mem_filter, List.contains_eq_mem,
    decide_eq_false_iff_not, Bool.not_eq_true', Prod.mk.injEq]
  constructor
  · rintro ⟨_, a, ⟨⟨ha, hn⟩, rfl, _⟩⟩
    exact ⟨ha, hn⟩
  · rintro ⟨hc, hn⟩
    exact ⟨_, c, ⟨⟨hc, hn⟩, rfl, rfl⟩⟩

theorem answer_reaches_same_key_and_root : Stmt.answer_reaches_same_key_and_root := by
  intro qs a rest r h
  let pair : Item -> Nat × Effect := fun it => (it.root, it.effect.key)
  let pairQ : Stmt.AskCall -> Nat × Effect := fun q => (q.root, q.effect.key)
  let pred : Item -> Stmt.AskCall -> Bool := fun it q =>
    q.effect.key == it.effect.key && q.root == it.root
  let Inv : Attention -> List Stmt.AskCall -> Prop := fun att ps =>
    (∀ it ∈ att, it.waiters = (ps.filter (pred it)).map (·.waiter)) ∧
    (att.map pair).Nodup ∧
    (∀ q ∈ ps, pairQ q ∈ att.map pair)
  have askJoin_none : ∀ (att : Attention) (effect : Effect) (root waiter : Nat),
      askJoin effect root waiter att = none →
      ∀ a ∈ att, ¬(a.root = root ∧ a.effect.key = effect.key) := by
    intro att
    induction att with
    | nil =>
      intro effect root waiter h a ha
      simp at ha
    | cons it rest ih =>
      intro effect root waiter h a ha
      by_cases hc : it.root = root ∧ it.effect.key = effect.key
      · simp only [askJoin, if_pos hc] at h
        cases h
      · have h' : Option.map (fun x : Attention × Nat => (it :: x.1, x.2))
            (askJoin effect root waiter rest) = none := by
          simpa only [askJoin, if_neg hc] using h
        have hrest : askJoin effect root waiter rest = none := by
          cases hh : askJoin effect root waiter rest with
          | none => rfl
          | some r => rw [hh] at h'; simp at h'
        rcases List.mem_cons.mp ha with rfl | hmem
        · exact hc
        · exact ih effect root waiter hrest a hmem

  have askJoin_spec : ∀ (att : Attention) (effect : Effect) (root waiter : Nat)
      (att' : Attention) (id : Nat),
      askJoin effect root waiter att = some (att', id) →
      (att.map pair).Nodup →
      att'.map pair = att.map pair ∧
      (∃ a ∈ att, pair a = (root, effect.key)) ∧
      (∀ b ∈ att', pair b = (root, effect.key) →
          ∃ a ∈ att, pair a = (root, effect.key) ∧ b.waiters = a.waiters ++ [waiter]) ∧
      (∀ b ∈ att', pair b ≠ (root, effect.key) →
          ∃ a ∈ att, pair a = pair b ∧ b.waiters = a.waiters) := by
    intro att
    induction att with
    | nil =>
      intro effect root waiter att' id h
      simp only [askJoin] at h
      cases h
    | cons it rest ih =>
      intro effect root waiter att' id h hnd
      by_cases hc : it.root = root ∧ it.effect.key = effect.key
      · simp only [askJoin, if_pos hc] at h
        simp only [Option.some.injEq, Prod.mk.injEq] at h
        obtain ⟨rfl, rfl⟩ := h
        refine ⟨?_, ?_, ?_, ?_⟩
        · simp only [List.map_cons, pair]
        · exact ⟨it, List.mem_cons_self, by simp only [pair, hc]⟩
        · intro b hb hbp
          rcases List.mem_cons.mp hb with rfl | hb
          · exact ⟨it, List.mem_cons_self, by simp only [pair, hc], rfl⟩
          · exfalso
            have hnd' : (pair it :: rest.map pair).Nodup := by simpa only [List.map_cons] using hnd
            have hnot : pair it ∉ rest.map pair := (List.nodup_cons.mp hnd').1
            have hitp : pair it = (root, effect.key) := by simp only [pair, hc]
            exact hnot (List.mem_map.mpr ⟨b, hb, hbp.trans hitp.symm⟩)
        · intro b hb hbp
          rcases List.mem_cons.mp hb with rfl | hb
          · exfalso
            apply hbp
            simp only [pair, hc]
          · exact ⟨b, List.mem_cons_of_mem _ hb, rfl, rfl⟩
      · simp only [askJoin, if_neg hc] at h
        cases hrest : askJoin effect root waiter rest with
        | none =>
          rw [hrest] at h
          simp at h
        | some res =>
          obtain ⟨att'', id''⟩ := res
          rw [hrest] at h
          simp only [Option.map_some, Option.some.injEq, Prod.mk.injEq] at h
          obtain ⟨rfl, rfl⟩ := h
          have hnd' : (rest.map pair).Nodup := by
            have := hnd
            simp only [List.map_cons] at this
            exact (List.nodup_cons.mp this).2
          obtain ⟨ihpairs, ihex, ihw1, ihw2⟩ := ih effect root waiter att'' id'' hrest hnd'
          refine ⟨?_, ?_, ?_, ?_⟩
          · simp only [List.map_cons, ihpairs]
          · obtain ⟨a, ha, hap⟩ := ihex
            exact ⟨a, List.mem_cons_of_mem _ ha, hap⟩
          · intro b hb hbp
            rcases List.mem_cons.mp hb with rfl | hb
            · exfalso
              apply hc
              simpa only [pair, Prod.mk.injEq] using hbp
            · obtain ⟨a, ha, hap, hw⟩ := ihw1 b hb hbp
              exact ⟨a, List.mem_cons_of_mem _ ha, hap, hw⟩
          · intro b hb hbp
            rcases List.mem_cons.mp hb with rfl | hb
            · exact ⟨b, List.mem_cons_self, rfl, rfl⟩
            · obtain ⟨a, ha, hap, hw⟩ := ihw2 b hb hbp
              exact ⟨a, List.mem_cons_of_mem _ ha, hap, hw⟩

  have filter_append_singleton (ps : List Stmt.AskCall) (q : Stmt.AskCall) (it : Item) :
      ((ps ++ [q]).filter (pred it)).map (·.waiter) =
        (ps.filter (pred it)).map (·.waiter) ++
          (if pred it q = true then [q.waiter] else []) := by
    rw [List.filter_append, List.map_append]
    congr 1
    by_cases h : pred it q = true
    · simp [h]
    · simp [h]

  have pred_eq_of_pair {a b : Item} (h : pair a = pair b) : pred a = pred b := by
    funext q
    simp only [pair, Prod.mk.injEq] at h
    simp only [pred, h.1, h.2]

  have ask_step (acc : Attention × List Stmt.AskCall) (q : Stmt.AskCall)
      (hInv : Inv acc.1 acc.2) : Inv (Stmt.askStep acc q).1 (Stmt.askStep acc q).2 := by
    obtain ⟨att, ps⟩ := acc
    obtain ⟨hw, hnd, hcov⟩ := hInv
    unfold Stmt.askStep
    cases hres : askJoin q.effect q.root q.waiter att with
    | none =>
      by_cases hdup : att.any (·.request == q.request) = true
      · simp only [ask, hres, hdup, if_true]
        exact ⟨hw, hnd, hcov⟩
      simp only [ask, hres, hdup, Bool.false_eq_true, if_false]
      have hno := askJoin_none att q.effect q.root q.waiter hres
      refine ⟨?_, ?_, ?_⟩
      · intro b hb
        rcases List.mem_append.mp hb with hb | hb
        · have hpred : pred b q = false := by
            cases hp : pred b q with
            | false => rfl
            | true =>
              exfalso
              apply hno b hb
              simp only [pred, Bool.and_eq_true, beq_iff_eq] at hp
              exact ⟨hp.2.symm, hp.1.symm⟩
          rw [filter_append_singleton, hpred]
          simp only [Bool.false_eq_true, if_false, List.append_nil]
          exact hw b hb
        · rw [List.mem_singleton] at hb
          subst hb
          have hpnew : pred ⟨q.request, q.effect, q.root, [q.waiter]⟩ q = true := by
            simp [pred]
          have hpsnil : ps.filter (pred ⟨q.request, q.effect, q.root, [q.waiter]⟩) = [] := by
            rw [List.filter_eq_nil_iff]
            intro q' hq' hp
            have hpq : pairQ q' = pair ⟨q.request, q.effect, q.root, [q.waiter]⟩ := by
              simp only [pred, Bool.and_eq_true, beq_iff_eq] at hp
              simp only [pairQ, pair, hp.1, hp.2]
            have hmem : pairQ q' ∈ att.map pair := hcov q' hq'
            obtain ⟨a, ha, hap⟩ := List.mem_map.mp hmem
            apply hno a ha
            have : pair a = (q.root, q.effect.key) := by
              rw [hap]
              simpa [pair, pairQ] using hpq
            simpa only [pair, Prod.mk.injEq] using this
          rw [filter_append_singleton, hpnew, hpsnil]
          simp
      · rw [List.map_append, List.nodup_append]
        refine ⟨hnd, by simp, ?_⟩
        intro a ha b hb hab
        simp only [List.map_cons, List.map_nil] at hb
        rw [List.mem_singleton] at hb
        subst hb
        obtain ⟨it, hit, hitp⟩ := List.mem_map.mp ha
        apply hno it hit
        have : pair it = (q.root, q.effect.key) := by
          rw [hitp]
          simpa [pair] using hab
        simpa only [pair, Prod.mk.injEq] using this
      · intro q' hq'
        rw [List.mem_append] at hq'
        rcases hq' with hq' | hq'
        · rw [List.map_append]
          exact List.mem_append.mpr (Or.inl (hcov q' hq'))
        · rw [List.mem_singleton] at hq'
          subst hq'
          rw [List.map_append]
          exact List.mem_append.mpr (Or.inr (by simp [pair, pairQ]))
    | some res =>
      obtain ⟨att', id⟩ := res
      simp only [ask, hres]
      show Inv att' (ps ++ [q])
      obtain ⟨hpair, hex, hw1, hw2⟩ := askJoin_spec att q.effect q.root q.waiter att' id hres hnd
      refine ⟨?_, ?_, ?_⟩
      · intro b hb
        by_cases hbp : pair b = (q.root, q.effect.key)
        · obtain ⟨a, ha, hap, hwa⟩ := hw1 b hb hbp
          have hpred : pred b q = true := by
            simp only [pred, Bool.and_eq_true, beq_iff_eq]
            simp only [pair, Prod.mk.injEq] at hbp
            exact ⟨hbp.2.symm, hbp.1.symm⟩
          have hab : pair a = pair b := hap.trans hbp.symm
          have hfilter : ps.filter (pred a) = ps.filter (pred b) := by
            rw [pred_eq_of_pair hab]
          rw [filter_append_singleton, hpred]
          simp only [if_true]
          rw [hwa, hw a ha, hfilter]
        · obtain ⟨a, ha, hap, hwa⟩ := hw2 b hb hbp
          have hpred : pred b q = false := by
            cases hp : pred b q with
            | false => rfl
            | true =>
              exfalso
              apply hbp
              simp only [pred, Bool.and_eq_true, beq_iff_eq] at hp
              simp only [pair, Prod.mk.injEq]
              exact ⟨hp.2.symm, hp.1.symm⟩
          have hab : pair a = pair b := hap
          have hfilter : ps.filter (pred a) = ps.filter (pred b) := by
            rw [pred_eq_of_pair hab]
          rw [filter_append_singleton, hpred]
          simp only [Bool.false_eq_true, if_false, List.append_nil]
          rw [hwa, hw a ha, hfilter]
      · rw [hpair]
        exact hnd
      · intro q' hq'
        rw [List.mem_append] at hq'
        rcases hq' with hq' | hq'
        · rw [hpair]
          exact hcov q' hq'
        · rw [List.mem_singleton] at hq'
          subst hq'
          obtain ⟨a, ha, hap⟩ := hex
          rw [hpair]
          exact List.mem_map.mpr ⟨a, ha, by simpa [pairQ] using hap⟩

  have fold_inv : ∀ (qs : List Stmt.AskCall) (acc : Attention × List Stmt.AskCall),
      Inv acc.1 acc.2 → Inv (qs.foldl Stmt.askStep acc).1 (qs.foldl Stmt.askStep acc).2 := by
    intro qs
    induction qs with
    | nil =>
      intro acc h
      simpa using h
    | cons q qs ih =>
      intro acc h
      simp only [List.foldl_cons]
      exact ih _ (ask_step acc q h)

  have askAll_inv (qs : List Stmt.AskCall) : Inv (Stmt.askAll qs).1 (Stmt.askAll qs).2 :=
    fold_inv qs ([], []) (by simp [Inv])

  obtain ⟨hw, -, -⟩ := askAll_inv qs
  cases hfind : (Stmt.askAll qs).1.findIdx? (fun it => it.request == a.request) with
  | none =>
    simp only [answer, hfind] at h
    cases h
  | some i =>
    cases hit : (Stmt.askAll qs).1[i]? with
    | none =>
      simp only [answer, hfind, hit] at h
      cases h
    | some it =>
      by_cases hscope : a.scope ∈ scopes it.effect
      · simp only [answer, hfind, hit, if_pos hscope, Except.ok.injEq, Prod.mk.injEq] at h
        obtain ⟨-, hr⟩ := h
        have hmem : it ∈ (Stmt.askAll qs).1 := List.mem_of_getElem? hit
        have hw' := hw it hmem
        rw [← hr]
        exact hw'
      · simp only [answer, hfind, hit, if_neg hscope] at h
        cases h

theorem answer_leaves_other_cards : Stmt.answer_leaves_other_cards := by
  intro att rest a r h
  unfold answer at h
  split at h
  · cases h
  · rename_i i hfind
    split at h
    · cases h
    · rename_i it hit
      split at h
      · rename_i _
        simp only [Except.ok.injEq, Prod.mk.injEq] at h
        obtain ⟨hrest, hr⟩ := h
        subst hrest
        have hitem : r.item = it := (congrArg Resolved.item hr).symm
        have hlt : i < att.length := (List.getElem?_eq_some_iff.1 hit).1
        rw [hitem]
        refine ⟨by rw [List.length_eraseIdx_of_lt hlt]; omega, ?_⟩
        intro y hy hyne
        rw [List.mem_eraseIdx_iff_getElem?]
        obtain ⟨j, hj⟩ := List.mem_iff_getElem?.1 hy
        refine ⟨j, ?_, hj⟩
        rintro rfl
        have hyit : y = it := by
          rw [hit] at hj
          exact (Option.some.inj hj).symm
        exact hyne hyit
      · cases h

theorem answer_grants_match_card : Stmt.answer_grants_match_card := by
  intro att rest a r h
  unfold answer at h
  split at h
  · cases h
  · rename_i i hfind
    split at h
    · cases h
    · rename_i it hit
      split at h
      · rename_i hscope
        simp only [Except.ok.injEq, Prod.mk.injEq] at h
        obtain ⟨hrest, hr⟩ := h
        subst hrest
        cases hr
        dsimp only
        have hmap : ∀ (l : List Nat), (l.filterMap fun _ => fromAnswer it.effect it.effect.key a)
            = (if a.choice = .allow then l.map (fun _ => ⟨it.effect.key⟩) else []) := by
          intro l
          by_cases hc : a.choice = .allow
          · induction l with
            | nil => simp [hc]
            | cons x xs ih => simp [fromAnswer, hc]
          · induction l with
            | nil => simp [hc]
            | cons x xs ih => simp [fromAnswer, hc]
        have hb : (it.request == a.request) = true := by
          have hq := List.of_findIdx?_eq_some hfind
          rw [hit] at hq
          exact hq
        refine ⟨beq_iff_eq.mp hb, ?_, ?_⟩
        · intro g hg
          rw [hmap it.waiters] at hg
          by_cases hc : a.choice = .allow
          · rw [ite_eq_left hc] at hg
            simp only [List.mem_map] at hg
            obtain ⟨w, -, rfl⟩ := hg
            rfl
          · simp [hc] at hg
        · rw [hmap it.waiters]
          by_cases hc : a.choice = .allow
          · simp [hc]
          · simp [hc]
      · cases h

theorem answer_rule_is_human_and_keyed : Stmt.answer_rule_is_human_and_keyed := by
  intro att rest a r h
  unfold answer at h
  split at h
  · cases h
  · rename_i i hfind
    split at h
    · cases h
    · rename_i it hit
      split at h
      · rename_i hscope
        simp only [Except.ok.injEq, Prod.mk.injEq] at h
        obtain ⟨hrest, hr⟩ := h
        subst hrest
        cases hr
        constructor
        · intro ru hru
          by_cases hne : a.scope ≠ .once
          · rw [if_pos hne] at hru
            simp only [Option.some.injEq] at hru
            subst hru
            exact ⟨rfl, rfl⟩
          · rw [if_neg hne] at hru
            cases hru
        · intro ho
          by_cases hne : a.scope ≠ .once
          · exfalso
            apply hne
            simpa [scopes, ho] using hscope
          · rw [if_neg hne]
      · cases h

end Log10.Proof
