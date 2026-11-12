import Log10.Statements.Project

/-! Proofs of Log10/Statements/Project.lean. Replace each `sorry`; never edit the statements. -/

namespace Log10.Proof
open Log10

theorem project_prefix : Stmt.project_prefix := by
  intro l e cfg hns
  have hidx : ∀ (l₁ l₂ : List Entry) (n : Nat),
      indexed (l₁ ++ l₂) n = indexed l₁ n ++ indexed l₂ (n + l₁.length) := by
    intro l₁
    induction l₁ with
    | nil => intro l₂ n; simp [indexed]
    | cons a as ih =>
        intro l₂ n
        simp only [List.cons_append, indexed, ih, List.length_cons]
        rw [show n + 1 + as.length = n + (as.length + 1) by omega]
  have hidx_single : ∀ (l₁ : List Entry) (n : Nat) (e : Entry),
      indexed (l₁ ++ [e]) n = indexed l₁ n ++ [(n + l₁.length, e)] := by
    intro l₁ n e
    rw [hidx]
    simp [indexed]
  have hlast : lastSummary (l ++ [e]) = lastSummary l := by
    simp only [lastSummary, hidx_single l 0 e, List.filter_append]
    simp
  have index_mem_lt : ∀ (es : List Entry) (k : Nat) (p : Nat × Entry),
      p ∈ indexed es k → p.1 < k + es.length := by
    intro es
    induction es with
    | nil => intro k p hp; simp [indexed] at hp
    | cons a as ih =>
        intro k p hp
        simp only [indexed, List.mem_cons] at hp
        rcases hp with rfl | hp
        · simp
        · have := ih (k + 1) p hp
          simp only [List.length_cons] at this ⊢
          omega
  have foldl_le : ∀ (xs : List (Nat × Entry)) (a n : Nat), a ≤ n →
      (∀ p ∈ xs, p.1 ≤ n) → xs.foldl (fun _ p => p.1) a ≤ n := by
    intro xs
    induction xs with
    | nil => intro a n ha _; simpa using ha
    | cons p ps ih =>
        intro a n ha h
        simp only [List.foldl_cons]
        exact ih p.1 n (h p List.mem_cons_self)
          (fun q hq => h q (List.mem_cons_of_mem p hq))
  have lastSummary_le : ∀ es : List Entry, lastSummary es ≤ es.length := by
    intro es
    simp only [lastSummary]
    refine foldl_le _ 0 es.length (by omega) ?_
    intro p hp
    have hp' : p ∈ indexed es 0 := (List.mem_filter.mp hp).1
    have := index_mem_lt es 0 p hp'
    omega
  have hproj : projected (l ++ [e]) = projected l ++ [e] := by
    simp only [projected, hlast]
    by_cases hk : lastSummary l = 0
    · simp [hk]
    · simp only [if_neg hk]
      have hl_ne : l ≠ [] := by
        intro hl
        apply hk
        rw [hl]
        rfl
      have hl_len : 1 ≤ l.length := by
        cases l with
        | nil => exact absurd rfl hl_ne
        | cons a as => simp
      have hk_le : lastSummary l ≤ l.length := lastSummary_le l
      rw [List.take_append, List.drop_append]
      simp [Nat.sub_eq_zero_of_le hl_len, Nat.sub_eq_zero_of_le hk_le]
  have matchCalls_mono : ∀ (cs : List Nat) (u : List Nat) (ts ts' : List (Nat × Entry))
      (i : Nat) (r : List Part × List Nat),
      ts <+: ts' → matchCalls ts i u cs = some r → matchCalls ts' i u cs = some r := by
    intro cs
    induction cs with
    | nil =>
        intro u ts ts' i r hp h
        simpa [matchCalls] using h
    | cons c cs ih =>
        intro u ts ts' i r hp h
        unfold matchCalls at h ⊢
        split at h
        · simp at h
        · rename_i j st b hf
          have hf' : findResult ts' i u c = some (j, st, b) :=
            List.IsPrefix.findSome?_eq_some hp hf
          cases hcs : matchCalls ts i (j :: u) cs with
          | none => simp [hcs] at h
          | some q =>
              have hq := ih (j :: u) ts ts' i q hp hcs
              simp only [hf', hcs, hq] at h ⊢
              simpa using h
  have go_prefix : ∀ (ts rs : List (Nat × Entry)) (u : List Nat) (n : Nat) (e : Entry),
      rs <:+ ts →
      projectGo ts rs u <+: projectGo (ts ++ [(n, e)]) (rs ++ [(n, e)]) u := by
    intro ts rs
    induction rs generalizing ts with
    | nil =>
        intro u n e h
        simp [projectGo]
    | cons p rest ih =>
        intro u n e h
        obtain ⟨i, e0⟩ := p
        have hrest : rest <:+ ts := (List.suffix_cons (i, e0) rest).trans h
        cases e0 with
        | user t =>
            simp only [List.cons_append, projectGo]
            exact List.cons_prefix_cons.mpr ⟨rfl, ih ts u n e hrest⟩
        | summary t =>
            simp only [List.cons_append, projectGo]
            exact List.cons_prefix_cons.mpr ⟨rfl, ih ts u n e hrest⟩
        | observation s t =>
            simp only [List.cons_append, projectGo]
            exact List.cons_prefix_cons.mpr ⟨rfl, ih ts u n e hrest⟩
        | result c st b d =>
            simp only [List.cons_append, projectGo]
            exact ih ts u n e hrest
        | admin a =>
            simp only [List.cons_append, projectGo]
            exact ih ts u n e hrest
        | assistant t rs0 cs =>
            simp only [List.cons_append, projectGo]
            cases hc : matchCalls ts i u cs with
            | none =>
                simp [hc]
            | some q =>
                obtain ⟨tool, used⟩ := q
                have hc' : matchCalls (ts ++ [(n, e)]) i u cs = some (tool, used) :=
                  matchCalls_mono cs u ts (ts ++ [(n, e)]) i (tool, used)
                    (List.prefix_append ts [(n, e)]) hc
                simp only [hc, hc']
                exact List.cons_prefix_cons.mpr
                  ⟨rfl, (List.prefix_append_right_inj _).mpr (ih ts used n e hrest)⟩
  have hidx_proj : indexed (projected (l ++ [e])) 0 =
      indexed (projected l) 0 ++ [((projected l).length, e)] := by
    rw [hproj]
    simpa using hidx_single (projected l) 0 e
  dsimp only [project]
  rw [hidx_proj]
  exact go_prefix (indexed (projected l) 0) (indexed (projected l) 0) []
    (projected l).length e (List.suffix_refl _)

theorem project_ignores_display : Stmt.project_ignores_display := by
  intro l₁ l₂ cfg h
  have findResult_map : ∀ (ms : List (Nat × Entry)) (i c : Nat) (u : List Nat),
      findResult (ms.map (fun p : Nat × Entry => (p.1, Stmt.eraseDisplay p.2))) i u c
        = findResult ms i u c := by
    intro ms
    induction ms with
    | nil => intro i c u; rfl
    | cons p ps ih =>
        intro i c u
        obtain ⟨j, e⟩ := p
        cases e with
        | user t =>
            simpa only [findResult, List.map_cons, List.findSome?_cons, Stmt.eraseDisplay]
              using ih i c u
        | observation s t =>
            simpa only [findResult, List.map_cons, List.findSome?_cons, Stmt.eraseDisplay]
              using ih i c u
        | assistant t rs cs =>
            simpa only [findResult, List.map_cons, List.findSome?_cons, Stmt.eraseDisplay]
              using ih i c u
        | summary t =>
            simpa only [findResult, List.map_cons, List.findSome?_cons, Stmt.eraseDisplay]
              using ih i c u
        | admin a =>
            simpa only [findResult, List.map_cons, List.findSome?_cons, Stmt.eraseDisplay]
              using ih i c u
        | result c' st b d =>
            simp only [findResult, List.map_cons, List.findSome?_cons, Stmt.eraseDisplay]
            by_cases hc : c' = c ∧ i < j ∧ j ∉ u
            · rw [ite_eq_left hc]
            · rw [ite_eq_right hc]
              exact ih i c u
  have matchCalls_map : ∀ (cs : List Nat) (tail : List (Nat × Entry)) (i : Nat)
      (u : List Nat),
      matchCalls (tail.map (fun p : Nat × Entry => (p.1, Stmt.eraseDisplay p.2))) i u cs
        = matchCalls tail i u cs := by
    intro cs
    induction cs with
    | nil => intro tail i u; rfl
    | cons c cs ih =>
        intro tail i u
        simp only [matchCalls]
        rw [findResult_map]
        cases hq : findResult tail i u c with
        | none => rfl
        | some x =>
            obtain ⟨j, st, b⟩ := x
            simp only [ih tail i (j :: u)]
  have projectGo_map : ∀ (rest tail : List (Nat × Entry)) (u : List Nat),
      projectGo (tail.map (fun p : Nat × Entry => (p.1, Stmt.eraseDisplay p.2)))
          (rest.map (fun p : Nat × Entry => (p.1, Stmt.eraseDisplay p.2))) u
        = projectGo tail rest u := by
    intro rest
    induction rest with
    | nil => intro tail u; rfl
    | cons p rest ih =>
        intro tail u
        obtain ⟨i, e⟩ := p
        cases e with
        | user t =>
            simp only [projectGo, List.map_cons,
              show Stmt.eraseDisplay (Entry.user t) = Entry.user t from rfl, ih tail u]
        | observation s t =>
            simp only [projectGo, List.map_cons,
              show Stmt.eraseDisplay (Entry.observation s t) = Entry.observation s t from rfl,
              ih tail u]
        | summary t =>
            simp only [projectGo, List.map_cons,
              show Stmt.eraseDisplay (Entry.summary t) = Entry.summary t from rfl, ih tail u]
        | result c st b d =>
            simp only [projectGo, List.map_cons,
              show Stmt.eraseDisplay (Entry.result c st b d) = Entry.result c st b none from rfl,
              ih tail u]
        | admin a =>
            simp only [projectGo, List.map_cons,
              show Stmt.eraseDisplay (Entry.admin a) = Entry.admin a from rfl, ih tail u]
        | assistant t rs cs =>
            simp only [projectGo, List.map_cons,
              show Stmt.eraseDisplay (Entry.assistant t rs cs) = Entry.assistant t rs cs from rfl]
            rw [matchCalls_map cs tail i u]
            cases hq : matchCalls tail i u cs with
            | none => rfl
            | some q =>
                obtain ⟨tool, used⟩ := q
                simp only [ih tail used]
  have indexed_map : ∀ (es : List Entry) (n : Nat),
      indexed (es.map Stmt.eraseDisplay) n
        = (indexed es n).map (fun p : Nat × Entry => (p.1, Stmt.eraseDisplay p.2)) := by
    intro es
    induction es with
    | nil => intro n; simp [indexed]
    | cons a as ih =>
        intro n
        cases a <;> simp [indexed, ih, Stmt.eraseDisplay]
  have hfilt : ∀ (es : List Entry) (n : Nat),
      (indexed (es.map Stmt.eraseDisplay) n).filter
          (fun x : Nat × Entry => match x.2 with | .summary _ => true | _ => false)
        = (indexed es n).filter
          (fun x : Nat × Entry => match x.2 with | .summary _ => true | _ => false) := by
    intro es
    induction es with
    | nil => intro n; simp [indexed]
    | cons a as ih =>
        intro n
        cases a <;> simp [indexed, ih, Stmt.eraseDisplay]
  have key : ∀ l : List Entry, project l cfg = project (l.map Stmt.eraseDisplay) cfg := by
    intro l
    have hlast : lastSummary (l.map Stmt.eraseDisplay) = lastSummary l := by
      simp only [lastSummary]
      exact congrArg (fun xs => xs.foldl (fun (_ : Nat) (p : Nat × Entry) => p.1) 0)
        (hfilt l 0)
    have hproj : projected (l.map Stmt.eraseDisplay) = (projected l).map Stmt.eraseDisplay := by
      simp only [projected]
      rw [hlast]
      by_cases hk : lastSummary l = 0
      · simp [hk]
      · simp only [ite_eq_right hk, List.map_append, List.map_take, List.map_drop]
    simp only [project]
    rw [hproj, indexed_map]
    rw [projectGo_map (indexed (projected l) 0) (indexed (projected l) 0) []]
  rw [key l₁, key l₂, h]

theorem project_pins_first : Stmt.project_pins_first := by
  intro l e
  dsimp only [projected]
  split <;> simp

theorem project_fixed_prefix : Stmt.project_fixed_prefix := by
  intro l cfg
  simp [project]

theorem compact_below_window_and_boundary : Stmt.compact_below_window_and_boundary := by
  intro w b
  cases b <;> simp [compactAt] <;> omega

theorem plan_partitions_in_order : Stmt.plan_partitions_in_order := by
  intro cs
  have hflush : ∀ (s i : Nat), s ≤ i →
      (if s < i then [(s, i)] else []).flatMap
        (fun r : Nat × Nat => List.range' r.1 (r.2 - r.1)) = List.range' s (i - s) := by
    intro s i hs
    by_cases h : s < i
    · simp [h]
    · have hsi : s = i := by omega
      simp [hsi]
  have hstep : ∀ (k n : Nat),
      List.range' k 1 ++ (List.range' (k + 1) 0 ++ List.range' (k + 1) n)
        = List.range' k (n + 1) := by
    intro k n
    rw [show List.range' (k + 1) 0 = [] from rfl, List.nil_append]
    rw [List.range'_append_1, Nat.add_comm 1 n]
  have hstep2 : ∀ (s i n : Nat), s ≤ i →
      List.range' s ((i + 1) - s) ++ List.range' (i + 1) n
        = List.range' s (i - s) ++ List.range' i (n + 1) := by
    intro s i n hs
    rw [show i + 1 - s = (i - s) + 1 by omega, List.range'_1_concat]
    rw [show s + (i - s) = i by omega]
    rw [show [i] = List.range' i 1 from rfl]
    rw [List.append_assoc, List.range'_append_1, Nat.add_comm 1 n]
  have key : ∀ (s i : Nat) (cs : List Access), s ≤ i →
      (planGo s i cs).flatMap (fun r : Nat × Nat => List.range' r.1 (r.2 - r.1))
        = List.range' s (i - s) ++ List.range' i cs.length := by
    intro s i cs
    induction cs generalizing s i with
    | nil =>
        intro hs
        by_cases hlt : s < i
        · simp [planGo, hlt]
        · have hsi : s = i := by omega
          simp [planGo, hsi]
    | cons a rest ih =>
        intro hs
        simp only [planGo, List.length_cons]
        by_cases hb : a.barrier = true
        · rw [ite_eq_left hb]
          have h1 := ih (i + 1) (i + 1) (Nat.le_refl (i + 1))
          rw [List.flatMap_append, List.flatMap_append]
          rw [hflush s i hs, h1]
          simp only [List.flatMap_singleton, List.append_nil]
          rw [show i + 1 - i = 1 by omega, show i + 1 - (i + 1) = 0 by omega]
          rw [List.append_assoc, hstep i rest.length]
        · rw [ite_eq_right hb]
          have h1 := ih s (i + 1) (by omega)
          rw [h1]
          exact hstep2 s i rest.length hs
  simpa [plan, List.range_eq_range'] using key 0 0 cs (Nat.zero_le 0)

theorem plan_batches_nonempty : Stmt.plan_batches_nonempty := by
  have key : ∀ (s i : Nat) (cs : List Access), ∀ r ∈ planGo s i cs, r.1 < r.2 := by
    intro s i cs
    induction cs generalizing s i with
    | nil =>
      intro r hr
      simp only [planGo] at hr
      by_cases h : s < i
      · simp [h] at hr
        subst hr
        exact h
      · simp [h] at hr
    | cons a rest ih =>
      intro r hr
      have hflush : ∀ r ∈ (if s < i then [(s, i)] else []), r.1 < r.2 := by
        intro r hr
        by_cases h : s < i
        · simp [h] at hr
          subst hr
          exact h
        · simp [h] at hr
      have hsingle : ∀ r ∈ [(i, i + 1)], r.1 < r.2 := by
        intro r hr
        rw [List.mem_singleton] at hr
        rw [hr]
        omega
      simp only [planGo] at hr
      by_cases hb : a.barrier = true
      · rw [ite_eq_left hb] at hr
        rcases List.mem_append.mp hr with h1 | h3
        · rcases List.mem_append.mp h1 with h1 | h2
          · exact hflush r h1
          · exact hsingle r h2
        · exact ih (i + 1) (i + 1) r h3
      · rw [ite_eq_right hb] at hr
        exact ih s (i + 1) r hr
  intro cs r hr
  exact key 0 0 cs r (by simpa [plan] using hr)

theorem plan_barrier_alone : Stmt.plan_barrier_alone := by
  have key : ∀ (s i : Nat) (cs : List Access), s ≤ i →
      ∀ (j : Nat) (a : Access), cs[j]? = some a → a.barrier = true →
      (i + j, i + j + 1) ∈ planGo s i cs := by
    intro s i cs
    induction cs generalizing s i with
    | nil =>
      intro hs j a hj hb
      simp at hj
    | cons b rest ih =>
      intro hs j a hj hb
      simp only [planGo]
      by_cases hbar : b.barrier = true
      · rw [ite_eq_left hbar]
        cases j with
        | zero =>
          have hmem : (i + 0, i + 0 + 1) ∈ ([(i, i + 1)] : List (Nat × Nat)) := by simp
          simp only [List.mem_append] at hmem ⊢
          exact Or.inl (Or.inr hmem)
        | succ k =>
          have hj' : rest[k]? = some a := by simpa using hj
          have hih := ih (i + 1) (i + 1) (Nat.le_refl _) k a hj' hb
          have e1 : i + (k + 1) = (i + 1) + k := by omega
          rw [e1]
          simp only [List.mem_append]
          exact Or.inr hih
      · rw [ite_eq_right hbar]
        cases j with
        | zero =>
          simp only [List.getElem?_cons_zero, Option.some.injEq] at hj
          rw [hj] at hbar
          exact absurd hb hbar
        | succ k =>
          have hj' : rest[k]? = some a := by simpa using hj
          have hih := ih s (i + 1) (by omega) k a hj' hb
          have e1 : i + (k + 1) = (i + 1) + k := by omega
          rw [e1]
          exact hih
  intro cs i a hi hb
  simpa [plan] using key 0 0 cs (Nat.zero_le 0) i a hi hb

theorem plan_shared_batches_concurrent_only : Stmt.plan_shared_batches_concurrent_only := by
  have key : ∀ (cs : List Access) (p : List Access) (s : Nat),
      s ≤ p.length →
      (∀ k, s ≤ k → k < p.length →
        ∀ a, (p ++ cs)[k]? = some a → a.barrier = false) →
      ∀ r ∈ planGo s p.length cs, r.1 + 1 < r.2 →
        ∀ k, r.1 ≤ k → k < r.2 →
          ∀ a, (p ++ cs)[k]? = some a → a.barrier = false := by
    intro cs
    induction cs with
    | nil =>
      intro p s hs hinv r hr hlen k hk1 hk2 c hc
      simp only [planGo] at hr
      by_cases h : s < p.length
      · rw [ite_eq_left h, List.mem_singleton] at hr
        subst hr
        exact hinv k hk1 (by omega) c hc
      · rw [ite_eq_right h] at hr
        simp at hr
    | cons a rest ih =>
      intro p s hs hinv r hr hlen k hk1 hk2 c hc
      simp only [planGo] at hr
      by_cases hbar : a.barrier = true
      · rw [ite_eq_left hbar] at hr
        rcases List.mem_append.mp hr with h1 | h3
        · rcases List.mem_append.mp h1 with h1 | h2
          · by_cases hlt : s < p.length
            · rw [ite_eq_left hlt, List.mem_singleton] at h1
              subst h1
              exact hinv k hk1 (by omega) c hc
            · rw [ite_eq_right hlt] at h1
              simp at h1
          · rw [List.mem_singleton] at h2
            subst h2
            omega
        · have hp' : p.length + 1 ≤ (p ++ [a]).length := by simp
          have hinv' : ∀ k, p.length + 1 ≤ k → k < (p ++ [a]).length →
              ∀ b, ((p ++ [a]) ++ rest)[k]? = some b → b.barrier = false := by
            intro k hk1' hk2' b hb'
            simp at hk2'
            omega
          have hr' : r ∈ planGo (p.length + 1) (p ++ [a]).length rest := by
            simpa using h3
          have := ih (p ++ [a]) (p.length + 1) hp' hinv' r hr' hlen
            k (by omega) (by omega) c (by simpa using hc)
          simpa using this
      · rw [ite_eq_right hbar] at hr
        have hab : a.barrier = false := by
          cases h : a.barrier
          · rfl
          · exact absurd h hbar
        have hp' : s ≤ (p ++ [a]).length := by simp; omega
        have hinv' : ∀ k, s ≤ k → k < (p ++ [a]).length →
            ∀ b, ((p ++ [a]) ++ rest)[k]? = some b → b.barrier = false := by
          intro k hk1' hk2' b hb'
          by_cases hk : k < p.length
          · exact hinv k hk1' hk b (by simpa using hb')
          · have hke : k = p.length := by
              have hklt : k < p.length + 1 := by simpa using hk2'
              omega
            subst hke
            have hx : ((p ++ [a]) ++ rest)[p.length]? = some a := by
              rw [List.getElem?_append_left (by simp)]
              rw [List.getElem?_append_right (by simp)]
              simp
            rw [hx] at hb'
            have hba : a = b := by simpa using hb'
            rw [← hba]
            exact hab
        have hr' : r ∈ planGo s (p ++ [a]).length rest := by
          simpa using hr
        have := ih (p ++ [a]) s hp' hinv' r hr' hlen k hk1 hk2 c (by simpa using hc)
        simpa using this
  intro cs r hr hlen i a hi1 hi2 hc
  refine key cs [] 0 (by simp) ?_ r (by simpa [plan] using hr) hlen i hi1 hi2 a ?_
  · intro k _ hk
    simp at hk
  · simpa using hc

theorem log_append_order_and_verify : Stmt.log_append_order_and_verify := by
  intro H es
  let chain : Link → List Entry → List Link := fun p es =>
    List.rec (motive := fun _ => Link → List Link)
      (fun _ => [])
      (fun e _ ih p => H p e :: ih (H p e)) es p
  have hnil : ∀ p, chain p [] = [] := fun p => rfl
  have hcons : ∀ (e : Entry) (es : List Entry) (p : Link),
      chain p (e :: es) = H p e :: chain (H p e) es := fun e es p => rfl
  have chain_len : ∀ (es : List Entry) (p : Link), (chain p es).length = es.length := by
    intro es
    induction es with
    | nil => intro p; simp [hnil]
    | cons e rest ih =>
        intro p
        rw [hcons]
        simp [ih]
  have verify_chain : ∀ (es : List Entry) (p : Link) (i : Nat),
      verifyGo H p i es (chain p es) = none := by
    intro es
    induction es with
    | nil => intro p i; simp [verifyGo]
    | cons e es ih =>
        intro p i
        rw [hcons]
        simp only [verifyGo]
        exact ih (H p e) (i + 1)
  have append_links : ∀ (es : List Entry) (pref : List Entry) (pre : List Link) (p : Link),
      es.foldl (Log.append H) ⟨pref, pre ++ [p]⟩ =
        ⟨pref ++ es, pre ++ [p] ++ chain p es⟩ := by
    intro es
    induction es with
    | nil => intro pref pre p; simp [hnil]
    | cons e es ih =>
        intro pref pre p
        rw [List.foldl_cons]
        rw [show Log.append H ⟨pref, pre ++ [p]⟩ e
              = ⟨pref ++ [e], (pre ++ [p]) ++ [H p e]⟩ by
            simp [Log.append, List.append_assoc]]
        rw [ih (pref ++ [e]) (pre ++ [p]) (H p e)]
        simp [hcons, List.append_assoc]
  have fold_empty : es.foldl (Log.append H) ⟨[], []⟩ = ⟨es, chain 0 es⟩ := by
    cases es with
    | nil => simp [hnil]
    | cons e rest =>
        rw [List.foldl_cons]
        rw [show Log.append H ⟨[], []⟩ e = ⟨[e], [] ++ [H 0 e]⟩ by simp [Log.append]]
        rw [append_links rest [e] [] (H 0 e)]
        simp [hcons]
  constructor
  · show (Stmt.appendAll H es).entries = es
    rw [show Stmt.appendAll H es = ⟨es, chain 0 es⟩ from fold_empty]
  · show Log.verify H (Stmt.appendAll H es) = none
    rw [show Stmt.appendAll H es = ⟨es, chain 0 es⟩ from fold_empty]
    simp only [Log.verify]
    rw [verify_chain es 0 0, chain_len]
    simp

end Log10.Proof
