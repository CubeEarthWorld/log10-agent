import Log10.Statements.Invariants

/-! Proof stubs for the frozen invariants (spec/v2/design.md §6, workplan L1).
`scripts/lean-prove.sh` replaces one `sorry` at a time; the statements and model are frozen
by `statements.sha256`. Each proof body starts on its own line: the loop's outside-body check
protects the theorem signature line. -/

namespace Log10.Proof

theorem effects_bounded_by_grants : Log10.Stmt.effects_bounded_by_grants := by
  sorry

theorem redeem_iff_same_subject : Log10.Stmt.redeem_iff_same_subject := by
  intro s t
  exact beq_iff_eq

theorem authorize_only_on_allow : Log10.Stmt.authorize_only_on_allow := by
  intro s rs ls m g h
  simp only [authorize] at h
  split at h
  · rename_i hd
    exact ⟨beq_iff_eq.mp hd, (Option.some.inj h).symm⟩
  · cases h

theorem answer_grants_only_on_allow : Log10.Stmt.answer_grants_only_on_allow := by
  intro q a r h g hg
  simp only [answer] at h
  split at h
  · cases h
  · rename_i i hi
    split at h
    · simp only [Option.some.injEq] at h
      subst h
      have hhit := List.find?_some hi
      have hmem := List.mem_of_find?_eq_some hi
      simp only [Bool.and_eq_true] at hhit
      have hreq : i.req = a.req := beq_iff_eq.mp hhit.1
      have hinst : mint i.subj = a.inst := beq_iff_eq.mp hhit.2
      change g ∈ (if (a.choice == Choice.allow) = true
        then i.waiters.map (fun _ => mint i.subj) else ([] : List Grant)) at hg
      by_cases hb : (a.choice == Choice.allow) = true
      · rw [hb] at hg
        simp only [ite_true, List.mem_map] at hg
        obtain ⟨_, _, rfl⟩ := hg
        exact ⟨beq_iff_eq.mp hb, hinst, i, hmem, hreq, hinst⟩
      · rw [Bool.not_eq_true] at hb
        rw [hb] at hg
        simp at hg
    · cases h

theorem reviewer_answer_is_once : Log10.Stmt.reviewer_answer_is_once := by
  intro q req inst c r h
  simp only [reviewerAnswer] at h
  simp only [answer] at h
  split at h
  · cases h
  · split at h
    · simp only [Option.some.injEq] at h
      subst h
      simp
    · cases h

theorem tightening_never_loosens : Log10.Stmt.tightening_never_loosens := by
  sorry

theorem developer_deny_final : Log10.Stmt.developer_deny_final := by
  intro s rs ls m w h
  have hjoin : ∀ b : Decision, Decision.join .deny b = .deny := by
    intro b
    cases b <;> rfl
  have hfold : ∀ l : List Rule,
      l.foldl (fun (d : Decision) (r : Rule) => d.join r.value.toDecision) .deny = .deny := by
    intro l
    induction l with
    | nil => rfl
    | cons r t ih =>
      rw [List.foldl_cons, hjoin]
      exact ih
  have hperm : Permit.deny.toDecision = Decision.deny := rfl
  simp only [decideTouch, decideLoose, h]
  cases floor s.target <;> cases restrictedHit rs ls s.target <;>
    simp [hperm, hjoin, hfold, finish]

theorem more_labels_never_loosen : Log10.Stmt.more_labels_never_loosen := by
  intro s rs a b m
  have hsubR : ∀ {x : List Nat}, subset x a = true → subset x (a ++ b) = true := by
    intro x h
    simp only [subset, List.all_eq_true] at h ⊢
    intro z hz
    exact List.contains_iff_mem.mpr (List.mem_append_left b (List.contains_iff_mem.mp (h z hz)))
  have hsubL : ∀ {x : List Nat}, subset (a ++ b) x = true → subset a x = true := by
    intro x h
    simp only [subset, List.all_eq_true] at h ⊢
    intro z hz
    exact h z (List.mem_append_left b hz)
  let gA : Rule → Bool := fun r => r.matches s && (r.value != .allow || subset a r.labels)
  let gC : Rule → Bool := fun r => r.matches s && (r.value != .allow || subset (a++b) r.labels)
  have hpred : ∀ r, gC r = true → gA r = true := by
    intro r h
    simp only [gC, Bool.and_eq_true, Bool.or_eq_true] at h
    simp only [gA, Bool.and_eq_true, Bool.or_eq_true]
    exact ⟨h.1, h.2.elim Or.inl (fun hh => Or.inr (hsubL hh))⟩
  have hrem : ∀ r, gA r = true → gC r = false → r.value = .allow := by
    intro r hA hC
    cases hv : r.value with
    | allow => rfl
    | ask =>
      exfalso
      simp only [gA, gC, hv] at hA hC
      simp_all
    | deny =>
      exfalso
      simp only [gA, gC, hv] at hA hC
      simp_all
  have hgC_of_ne : ∀ r, gA r = true → r.value ≠ .allow → gC r = true := by
    intro r hA hv
    simp only [gA, Bool.and_eq_true] at hA
    obtain ⟨hm, _⟩ := hA
    have hne : (r.value != .allow) = true := by
      cases h : r.value with
      | allow => exact absurd h hv
      | ask => rfl
      | deny => rfl
    simp only [gC, Bool.and_eq_true]
    exact ⟨hm, by simp [hne]⟩
  have hfilterC : ∀ L : List Rule, L.filter gC = (L.filter gA).filter gC := by
    intro L
    rw [List.filter_filter]
    apply List.filter_congr
    intro r _
    cases h1 : gA r with
    | false =>
      cases h2 : gC r with
      | false => simp [h1, h2]
      | true => exact absurd (hpred r h2) (by simp [h1])
    | true => simp [h1]
  -- lexicographic maximum
  have lexLe_refl : ∀ (x : List Nat), lexLe x x = true := by
    intro x
    induction x with
    | nil => rfl
    | cons y ys ih => simp [lexLe, ih]
  have lexLe_trans : ∀ (x y z : List Nat), lexLe x y = true → lexLe y z = true →
      lexLe x z = true := by
    intro x
    induction x with
    | nil => intro y z _ _; rfl
    | cons p ps ih =>
      intro y z h1 h2
      cases y with
      | nil => simp [lexLe] at h1
      | cons q qs =>
        cases z with
        | nil => simp [lexLe] at h2
        | cons r rs =>
          simp only [lexLe, Bool.or_eq_true, decide_eq_true_eq, Bool.and_eq_true,
            beq_iff_eq] at h1 h2 ⊢
          rcases h1 with h1 | ⟨rfl, h1⟩
          · rcases h2 with h2 | ⟨rfl, h2⟩
            · left; omega
            · left; omega
          · rcases h2 with h2 | ⟨h2, h2'⟩
            · left; omega
            · right; exact ⟨h2, ih qs rs h1 h2'⟩
  have lexLe_total : ∀ (x y : List Nat), lexLe x y = true ∨ lexLe y x = true := by
    intro x
    induction x with
    | nil => intro y; left; rfl
    | cons p ps ih =>
      intro y
      cases y with
      | nil => right; rfl
      | cons q qs =>
        simp only [lexLe, Bool.or_eq_true, decide_eq_true_eq, Bool.and_eq_true, beq_iff_eq]
        by_cases h1 : p < q
        · left; left; exact h1
        · by_cases h2 : q < p
          · right; left; exact h2
          · have hpq : p = q := by omega
            subst hpq
            rcases ih qs with h3 | h3
            · left; right; exact ⟨rfl, h3⟩
            · right; right; exact ⟨rfl, h3⟩
  have lexLe_antisym : ∀ (x y : List Nat), lexLe x y = true → lexLe y x = true → x = y := by
    intro x
    induction x with
    | nil => intro y _ h2; cases y with
      | nil => rfl
      | cons q qs => simp [lexLe] at h2
    | cons p ps ih =>
      intro y h1 h2
      cases y with
      | nil => simp [lexLe] at h1
      | cons q qs =>
        simp only [lexLe, Bool.or_eq_true, decide_eq_true_eq, Bool.and_eq_true,
          beq_iff_eq] at h1 h2
        rcases h1 with h1 | ⟨h1, h1'⟩
        · rcases h2 with h2 | ⟨h2, _⟩
          · omega
          · omega
        · subst h1
          rcases h2 with h2 | ⟨h2, h2'⟩
          · omega
          · rw [ih qs h1' h2']
  let maxFold : List Rule → List Nat → List Nat :=
    fun t mx => t.foldl (fun m r => if lexLe m r.spec then r.spec else m) mx
  have mf_ge : ∀ (t : List Rule) (m : List Nat), lexLe m (maxFold t m) = true := by
    intro t
    induction t with
    | nil => intro m; exact lexLe_refl m
    | cons r rs ih =>
      intro m
      simp only [maxFold, List.foldl_cons]
      by_cases h : lexLe m r.spec = true
      · rw [if_pos h]
        exact lexLe_trans _ _ _ h (ih r.spec)
      · rw [if_neg h]
        exact ih m
  have mf_mem : ∀ (t : List Rule) (m : List Nat) (r : Rule), r ∈ t →
      lexLe r.spec (maxFold t m) = true := by
    intro t
    induction t with
    | nil => intro m r hr; exact absurd hr (by simp)
    | cons q qs ih =>
      intro m r hr
      simp only [maxFold, List.foldl_cons]
      rcases List.mem_cons.mp hr with h | hr
      · subst h
        by_cases hh : lexLe m r.spec = true
        · rw [if_pos hh]
          exact mf_ge qs r.spec
        · rw [if_neg hh]
          rcases lexLe_total m r.spec with ht | ht
          · exact absurd ht hh
          · exact lexLe_trans _ _ _ ht (mf_ge qs m)
      · exact ih (if lexLe m q.spec then q.spec else m) r hr
  have mf_ub : ∀ (t : List Rule) (m u : List Nat), lexLe m u = true →
      (∀ r ∈ t, lexLe r.spec u = true) → lexLe (maxFold t m) u = true := by
    intro t
    induction t with
    | nil => intro m u hm _; exact hm
    | cons q qs ih =>
      intro m u hm hq
      simp only [maxFold, List.foldl_cons]
      have hq' : lexLe q.spec u = true := hq q (by simp)
      have hm' : lexLe (if lexLe m q.spec then q.spec else m) u = true := by
        by_cases h : lexLe m q.spec = true
        · rw [if_pos h]; exact hq'
        · rw [if_neg h]; exact hm
      exact ih _ u hm' (fun r hr => hq r (List.mem_cons_of_mem _ hr))
  have spec_le_top : ∀ (h0 : Rule) (t0 : List Rule) (r : Rule), r ∈ h0 :: t0 →
      lexLe r.spec (maxFold t0 h0.spec) = true := by
    intro h0 t0 r hr
    rcases List.mem_cons.mp hr with h | h
    · subst h
      exact mf_ge t0 r.spec
    · exact mf_mem t0 h0.spec r h
  -- permits
  have permit_join_allow : ∀ p : Permit, p.join .allow = p := by
    intro p; cases p <;> rfl
  have permit_join_le : ∀ p q n : Permit, p.rank ≤ n.rank → q.rank ≤ n.rank →
      (p.join q).rank ≤ n.rank := by
    intro p q n h1 h2
    rw [Permit.join]
    split <;> omega
  have permit_join_ge : ∀ p q : Permit, p.rank ≤ (p.join q).rank := by
    intro p q; rw [Permit.join]; split <;> omega
  have permit_join_ge' : ∀ p q : Permit, q.rank ≤ (p.join q).rank := by
    intro p q; rw [Permit.join]; split <;> omega
  have permit_eq_of_rank : ∀ p q : Permit, p.rank = q.rank → p = q := by
    intro p q h; cases p <;> cases q <;> simp_all [Permit.rank]
  have rf_ge : ∀ (l : List Rule) (x : Permit),
      x.rank ≤ (l.foldl (fun v r => v.join r.value) x).rank := by
    intro l
    induction l with
    | nil => intro x; exact Nat.le_refl _
    | cons q qs ih =>
      intro x
      simp only [List.foldl_cons]
      exact Nat.le_trans (permit_join_ge x q.value) (ih _)
  have rf_mem : ∀ (l : List Rule) (x : Permit) (r : Rule), r ∈ l →
      r.value.rank ≤ (l.foldl (fun v r => v.join r.value) x).rank := by
    intro l
    induction l with
    | nil => intro x r hr; exact absurd hr (by simp)
    | cons q qs ih =>
      intro x r hr
      simp only [List.foldl_cons]
      rcases List.mem_cons.mp hr with h | hr
      · subst h
        exact Nat.le_trans (permit_join_ge' x r.value) (rf_ge qs (x.join r.value))
      · exact ih (x.join q.value) r hr
  have rf_le : ∀ (l : List Rule) (x n : Permit),
      (∀ r ∈ l, r.value.rank ≤ n.rank) → x.rank ≤ n.rank →
      (l.foldl (fun v r => v.join r.value) x).rank ≤ n.rank := by
    intro l
    induction l with
    | nil => intro x n _ hx; exact hx
    | cons q qs ih =>
      intro x n hq hx
      simp only [List.foldl_cons]
      exact ih _ n (fun r hr => hq r (List.mem_cons_of_mem _ hr))
        (permit_join_le x q.value n hx (hq q (by simp)))
  have rf_all_allow : ∀ (l : List Rule) (x : Permit), (∀ r ∈ l, r.value = .allow) →
      l.foldl (fun v r => v.join r.value) x = x := by
    intro l
    induction l with
    | nil => intro x _; rfl
    | cons q qs ih =>
      intro x hq
      simp only [List.foldl_cons]
      rw [hq q (by simp), permit_join_allow]
      exact ih x (fun r hr => hq r (List.mem_cons_of_mem _ hr))
  -- roles
  let rolesL : List Rule → Option (List Nat) :=
    fun w => w.foldl (fun x r => meet x (rolesOf r)) none
  let RolesLe : Option (List Nat) → Option (List Nat) → Prop := fun x y =>
    match x, y with
    | none, _ => True
    | some _, none => False
    | some p, some q => ∀ z, z ∈ q → z ∈ p
  let Cmp : Option (Permit × List Rule) → Option (Permit × List Rule) → Prop := fun A B =>
    match A, B with
    | none, none => True
    | none, some _ => False
    | some (v, w), none => v = Permit.allow
    | some (v, w), some (v', w') => v.rank ≤ v'.rank ∧ RolesLe (rolesL w) (rolesL w')
  have meet_none_right : ∀ x : Option (List Nat), meet x none = x := by
    intro x; cases x <;> rfl
  have rolesle_refl : ∀ x : Option (List Nat), RolesLe x x := by
    intro x; cases x with
    | none => trivial
    | some p => intro z hz; exact hz
  have rolesOf_allow : ∀ r : Rule, r.value = .allow → rolesOf r = none := by
    intro r h; simp [rolesOf, h]
  have mfold_all_none : ∀ (l : List Rule), (∀ r ∈ l, rolesOf r = none) →
      l.foldl (fun a r => meet a (rolesOf r)) none = none := by
    intro l
    induction l with
    | nil => intro _; rfl
    | cons q qs ih =>
      intro hq
      simp only [List.foldl_cons, hq q (by simp), meet_none_right]
      exact ih (fun r hr => hq r (List.mem_cons_of_mem _ hr))
  have mfold_eq : ∀ (l : List Rule) (x : Option (List Nat)) (p : Rule → Bool),
      (∀ r ∈ l, p r = false → rolesOf r = none) →
      l.foldl (fun a r => meet a (rolesOf r)) x
        = (l.filter p).foldl (fun a r => meet a (rolesOf r)) x := by
    intro l
    induction l with
    | nil => intro x p _; rfl
    | cons q qs ih =>
      intro x p hq
      by_cases hp : p q = true
      · simp only [List.filter_cons, hp, if_true, List.foldl_cons]
        exact ih _ p (fun r hr h => hq r (List.mem_cons_of_mem _ hr) h)
      · have hp' : p q = false := by
          cases h : p q with
          | false => rfl
          | true => exact absurd h hp
        simp only [List.filter_cons, hp', if_false, List.foldl_cons]
        rw [hq q (by simp) hp', meet_none_right]
        exact ih x p (fun r hr h => hq r (List.mem_cons_of_mem _ hr) h)
  -- layer as a function of the filtered hits
  have filter_swap : ∀ (l : List Rule) (p q : Rule → Bool),
      (l.filter p).filter q = (l.filter q).filter p := by
    intro l p q
    simp only [List.filter_filter]
    apply List.filter_congr
    intro r _
    exact Bool.and_comm ..
  let lay : List Rule → Option (Permit × List Rule) := fun H =>
    match H with
    | [] => none
    | h :: t =>
      let top := maxFold t h.spec
      let win := H.filter (fun r => r.spec == top)
      let v := win.foldl (fun v r => v.join r.value) .allow
      some (v, win.filter fun r => r.value == v)
  have hlayA : ∀ L : List Rule, layer L s a = lay (L.filter gA) := by intro L; rfl
  have hlayC : ∀ L : List Rule, layer L s (a++b) = lay (L.filter gC) := by intro L; rfl
  have hlayer : ∀ L : List Rule, Cmp (layer L s a) (layer L s (a ++ b)) := by
    intro L
    rw [hlayA L, hlayC L]
    have hCAsub : ∀ r, r ∈ L.filter gC → r ∈ L.filter gA := by
      intro r hr
      rw [List.mem_filter] at hr ⊢
      exact ⟨hr.1, hpred r hr.2⟩
    have hCeq : L.filter gC = (L.filter gA).filter gC := hfilterC L
    cases hAh : L.filter gA with
    | nil =>
      have hCn : L.filter gC = [] := by
        cases hCh : L.filter gC with
        | nil => rfl
        | cons y ys =>
          have hy : y ∈ L.filter gC := by rw [hCh]; simp
          have hyA : y ∈ L.filter gA := hCAsub y hy
          rw [hAh] at hyA
          exact absurd hyA (by simp)
      rw [hCn]
      simp only [lay, Cmp]
    | cons h t =>
      cases hCh : L.filter gC with
      | nil =>
        let topA : List Nat := maxFold t h.spec
        let winA : List Rule := (h :: t).filter (fun r => r.spec == topA)
        let vA : Permit := winA.foldl (fun v r => v.join r.value) .allow
        let wA : List Rule := winA.filter fun r => r.value == vA
        have hallA : ∀ r ∈ winA, r.value = .allow := by
          intro r hr
          obtain ⟨hmem, _⟩ := List.mem_filter.mp hr
          have hgA : gA r = true := (List.mem_filter.mp (by rw [hAh]; exact hmem)).2
          have hgC : gC r = false := by
            cases hg : gC r with
            | false => rfl
            | true =>
              have : r ∈ L.filter gC :=
                List.mem_filter.mpr ⟨(List.mem_filter.mp (by rw [hAh]; exact hmem)).1, hg⟩
              rw [hCh] at this
              exact absurd this (by simp)
          exact hrem r hgA hgC
        show Cmp (some (vA, wA)) none
        simp only [Cmp]
        show vA = Permit.allow
        simp only [vA]
        exact rf_all_allow winA .allow hallA
      | cons h' t' =>
        let topA : List Nat := maxFold t h.spec
        let topC : List Nat := maxFold t' h'.spec
        let winA : List Rule := (h :: t).filter (fun r => r.spec == topA)
        let winC : List Rule := (h' :: t').filter (fun r => r.spec == topC)
        let vA : Permit := winA.foldl (fun v r => v.join r.value) .allow
        let vC : Permit := winC.foldl (fun v r => v.join r.value) .allow
        let wA : List Rule := winA.filter fun r => r.value == vA
        let wC : List Rule := winC.filter fun r => r.value == vC
        have hCcons : h' :: t' = (h :: t).filter gC := by
          rw [← hCh, hCeq, hAh]
        have mem_gA : ∀ r, r ∈ h :: t → gA r = true := by
          intro r hr
          exact (List.mem_filter.mp (by rw [hAh]; exact hr)).2
        show Cmp (some (vA, wA)) (some (vC, wC))
        by_cases htop : topA = topC
        · have winC_eq : winC = winA.filter gC := by
            show (h' :: t').filter (fun r => r.spec == topC)
                = ((h :: t).filter (fun r => r.spec == topA)).filter gC
            rw [hCcons, filter_swap, ← htop]
          have hvA : vA.rank ≤ vC.rank := by
            simp only [vA]
            refine rf_le winA .allow vC (fun r hr => ?_) (Nat.zero_le _)
            by_cases hg : gC r = true
            · have hmem : r ∈ winC := by
                rw [winC_eq]
                exact List.mem_filter.mpr ⟨hr, hg⟩
              have hle := rf_mem winC .allow r hmem
              simpa only [vC] using hle
            · have hg' : gC r = false := by
                cases h : gC r with
                | false => rfl
                | true => exact absurd h hg
              have hmemA : r ∈ h :: t := (List.mem_filter.mp hr).1
              have hv := hrem r (mem_gA r hmemA) hg'
              rw [hv]
              exact Nat.zero_le _
          have hvC : vC.rank ≤ vA.rank := by
            simp only [vC]
            refine rf_le winC .allow vA (fun r hr => ?_) (Nat.zero_le _)
            have hrA : r ∈ winA := by
              rw [winC_eq] at hr
              exact (List.mem_filter.mp hr).1
            have hle := rf_mem winA .allow r hrA
            simpa only [vA] using hle
          have hvdeg : vA = vC := permit_eq_of_rank vA vC (Nat.le_antisymm hvA hvC)
          have wC_eq : wC = wA.filter gC := by
            show winC.filter (fun r => r.value == vC)
                = (winA.filter fun r => r.value == vA).filter gC
            rw [winC_eq, hvdeg]
            show (winA.filter gC).filter (fun r => r.value == vC)
                = (winA.filter fun r => r.value == vC).filter gC
            exact (filter_swap winA (fun r => r.value == vC) gC).symm
          have hroles : RolesLe (rolesL wA) (rolesL wC) := by
            have hweq : rolesL wA = rolesL wC := by
              rw [wC_eq]
              refine mfold_eq wA none gC ?_
              intro r hr hg
              have hmemA : r ∈ h :: t := (List.mem_filter.mp (List.mem_filter.mp hr).1).1
              exact rolesOf_allow r (hrem r (mem_gA r hmemA) hg)
            rw [hweq]
            exact rolesle_refl _
          simp only [Cmp]
          exact ⟨hvA, hroles⟩
        · have hallA : ∀ r ∈ winA, r.value = .allow := by
            intro r hr
            by_cases hne : r.value = .allow
            · exact hne
            · exfalso
              have hmemA : r ∈ h :: t := (List.mem_filter.mp hr).1
              have hspec : r.spec = topA := by
                have h : (r.spec == topA) = true := (List.mem_filter.mp hr).2
                simpa using h
              have hgC : gC r = true := hgC_of_ne r (mem_gA r hmemA) hne
              have hrC : r ∈ h' :: t' := by
                rw [hCcons]
                exact List.mem_filter.mpr ⟨hmemA, hgC⟩
              have h1 : lexLe topA topC = true := by
                rw [← hspec]
                exact spec_le_top h' t' r hrC
              have hh' : h' ∈ h :: t := by
                have hmem : h' ∈ (h :: t).filter gC := by rw [← hCcons]; simp
                exact (List.mem_filter.mp hmem).1
              have h2 : lexLe topC topA = true := by
                show lexLe (maxFold t' h'.spec) topA = true
                refine mf_ub t' h'.spec topA (spec_le_top h t h' hh') ?_
                intro r hr
                have hmem : r ∈ (h :: t).filter gC := by
                  rw [← hCcons]
                  exact List.mem_cons_of_mem h' hr
                exact spec_le_top h t r (List.mem_filter.mp hmem).1
              exact absurd (lexLe_antisym topA topC h1 h2) htop
          have hvA_allow : vA = Permit.allow := by
            simp only [vA]
            exact rf_all_allow winA .allow hallA
          have hwA_none : rolesL wA = none := by
            simp only [rolesL]
            exact mfold_all_none wA (fun r hr => rolesOf_allow r (hallA r (List.mem_filter.mp hr).1))
          simp only [Cmp]
          refine ⟨?_, ?_⟩
          · rw [hvA_allow]; exact Nat.zero_le _
          · rw [hwA_none]; trivial
  -- ===== decision fold library =====
  have djoin_rank : ∀ x y : Decision, (x.join y).rank = max x.rank y.rank := by
    intro x y; cases x <;> cases y <;> rfl
  have djoin_le : ∀ p q n : Decision, p ≤ n → q ≤ n → p.join q ≤ n := by
    intro p q n h1 h2
    change (p.join q).rank ≤ n.rank
    rw [djoin_rank]
    exact Nat.max_le.mpr ⟨h1, h2⟩
  have djoin_ge : ∀ p q : Decision, p ≤ p.join q := by
    intro p q
    change p.rank ≤ (p.join q).rank
    rw [djoin_rank]
    exact Nat.le_max_left _ _
  have djoin_ge' : ∀ p q : Decision, q ≤ p.join q := by
    intro p q
    change q.rank ≤ (p.join q).rank
    rw [djoin_rank]
    exact Nat.le_max_right _ _
  have df_ge : ∀ (l : List Decision) (x : Decision), x ≤ l.foldl Decision.join x := by
    intro l
    induction l with
    | nil => intro x; exact Nat.le_refl _
    | cons q qs ih =>
      intro x
      simp only [List.foldl_cons]
      exact Nat.le_trans (djoin_ge x q) (ih _)
  have df_mem : ∀ (l : List Decision) (x y : Decision), y ∈ l → y ≤ l.foldl Decision.join x := by
    intro l
    induction l with
    | nil => intro x y hy; exact absurd hy (by simp)
    | cons q qs ih =>
      intro x y hy
      simp only [List.foldl_cons]
      rcases List.mem_cons.mp hy with h | hy
      · subst h
        exact Nat.le_trans (djoin_ge' x y) (df_ge qs _)
      · exact ih (x.join q) y hy
  have df_le : ∀ (l : List Decision) (x n : Decision), (∀ y ∈ l, y ≤ n) → x ≤ n →
      l.foldl Decision.join x ≤ n := by
    intro l
    induction l with
    | nil => intro x n _ hx; exact hx
    | cons q qs ih =>
      intro x n hq hx
      simp only [List.foldl_cons]
      exact ih _ n (fun y hy => hq y (List.mem_cons_of_mem _ hy))
        (djoin_le x q n hx (hq q (by simp)))
  have fold_map : ∀ (l : List Rule) (d : Decision),
      l.foldl (fun d r => d.join r.value.toDecision) d
        = (l.map (fun r => r.value.toDecision)).foldl Decision.join d := by
    intro l
    induction l with
    | nil => intro d; rfl
    | cons q qs ih =>
      intro d
      simp only [List.foldl_cons, List.map_cons]
      exact ih _
  have le_deny : ∀ d : Decision, d ≤ .deny := by intro d; cases d <;> decide
  have allow_le : ∀ d : Decision, Decision.allow ≤ d := by intro d; cases d <;> decide
  have dfold_deny : ∀ (l : List Rule) (d : Decision), d = .deny →
      l.foldl (fun d r => d.join r.value.toDecision) d = .deny := by
    have dj : ∀ (x : Decision), Decision.join .deny x = .deny := by
      intro x; cases x <;> rfl
    intro l
    induction l with
    | nil => intro d hd; exact hd
    | cons q qs ih =>
      intro d hd
      simp only [List.foldl_cons]
      refine ih _ ?_
      rw [hd]
      exact dj _
  -- ===== finish is monotone =====
  have rolesle_trans : ∀ {x y z : Option (List Nat)}, RolesLe x y → RolesLe y z → RolesLe x z := by
    intro x y z h1 h2
    cases x with
    | none => trivial
    | some p =>
      cases y with
      | none => exfalso; exact h1
      | some q =>
        cases z with
        | none => exfalso; exact h2
        | some r => intro w hw; exact h1 w (h2 w hw)
  have rolesle_meet : ∀ {x x' y y' : Option (List Nat)}, RolesLe x x' → RolesLe y y' →
      RolesLe (meet x y) (meet x' y') := by
    intro x x' y y' hx hy
    cases x with
    | none =>
      cases x' with
      | none =>
        cases y with
        | none => trivial
        | some q =>
          cases y' with
          | none => exact hy
          | some q' => exact hy
      | some p' =>
        cases y with
        | none => trivial
        | some q =>
          cases y' with
          | none => exfalso; exact hy
          | some q' =>
            intro z hz
            exact hy z (List.contains_iff_mem.mp (List.mem_filter.mp hz).2)
    | some p =>
      cases x' with
      | none => exfalso; exact hx
      | some p' =>
        cases y with
        | none =>
          cases y' with
          | none => exact hx
          | some q' => intro z hz; exact hx z (List.mem_filter.mp hz).1
        | some q =>
          cases y' with
          | none => exfalso; exact hy
          | some q' =>
            intro z hz
            obtain ⟨hzp', hzq'⟩ := List.mem_filter.mp hz
            exact List.mem_filter.mpr
              ⟨hx z hzp', List.contains_iff_mem.mpr (hy z (List.contains_iff_mem.mp hzq'))⟩
  have rolesle_meet_left : ∀ (x y : Option (List Nat)), RolesLe x (meet x y) := by
    intro x y
    cases x with
    | none => trivial
    | some p =>
      cases y with
      | none => simpa [meet] using rolesle_refl (some p)
      | some q =>
        intro z hz
        exact (List.mem_filter.mp hz).1
  have rolesle_of_eq : ∀ {x y : Option (List Nat)}, x = y → RolesLe x y := by
    intro x y h; subst h; exact rolesle_refl x
  have rolesle_none_eq : ∀ x' : Option (List Nat), RolesLe (some ([] : List Nat)) x' → x' = some [] := by
    intro x' h
    cases x' with
    | none => exfalso; exact h
    | some q =>
      cases q with
      | nil => rfl
      | cons b bs => exact absurd (h b (by simp)) (by simp)
  have rolesle_none_left : ∀ (a : Nat) (as : List Nat), ¬ RolesLe (some (a :: as)) none := by
    intro a as h
    exact h
  have rolesle_cons_cases : ∀ (a : Nat) (as : List Nat) (x' : Option (List Nat)),
      RolesLe (some (a :: as)) x' → x' = some [] ∨ ∃ b bs, x' = some (b :: bs) := by
    intro a as x' h
    cases x' with
    | none => exact absurd h (rolesle_none_left a as)
    | some q =>
      cases q with
      | nil => exact Or.inl rfl
      | cons b bs => exact Or.inr ⟨b, bs, rfl⟩
  have finish_le : ∀ (d d' : Decision) (x x' : Option (List Nat)) (fl : Bool),
      d ≤ d' → (d' = .deny ∨ d = .allow ∨ d = .deny ∨ RolesLe x x') →
      (finish d x fl).decision ≤ (finish d' x' fl).decision := by
    intro d d' x x' fl hdd hx
    rcases hx with hdn | hal | hd | hx
    · subst hdn
      have h1 : (finish .deny x' fl).decision = .deny := by simp [finish]
      rw [h1]
      exact le_deny _
    · subst hal
      exact allow_le _
    · subst hd
      have hd' : d' = .deny := by cases d' <;> (first | rfl | exact absurd hdd (by decide))
      subst hd'
      have h1 : (finish .deny x fl).decision = .deny := by simp [finish]
      have h2 : (finish .deny x' fl).decision = .deny := by simp [finish]
      rw [h1, h2]
      exact le_deny _
    · cases d with
      | allow => exact allow_le _
      | deny =>
        have hd' : d' = .deny := by cases d' <;> (first | rfl | exact absurd hdd (by decide))
        subst hd'
        have h1 : (finish .deny x fl).decision = .deny := by simp [finish]
        have h2 : (finish .deny x' fl).decision = .deny := by simp [finish]
        rw [h1, h2]
        exact le_deny _
      | ask =>
        cases x with
        | none =>
          cases d' with
          | allow => exact absurd hdd (by decide)
          | ask => cases x' with
            | none => simp [finish] <;> decide
            | some q => cases q with
              | nil => simp [finish] <;> decide <;> decide
              | cons b bs => simp [finish] <;> decide <;> decide
          | askHuman => cases x' with
            | none => simp [finish] <;> decide
            | some q => cases q with
              | nil => simp [finish] <;> decide <;> decide
              | cons b bs => simp [finish] <;> decide <;> decide
          | deny => simp [finish] <;> decide
        | some p =>
          cases p with
          | nil =>
            have hx'' := rolesle_none_eq x' hx
            subst hx''
            cases d' with
            | allow => exact absurd hdd (by decide)
            | ask => simp [finish] <;> decide
            | askHuman => simp [finish] <;> decide
            | deny => simp [finish] <;> decide
          | cons a as =>
            rcases rolesle_cons_cases a as x' hx with h | ⟨b, bs, h⟩
            · subst h
              cases d' with
              | allow => exact absurd hdd (by decide)
              | ask => simp [finish] <;> decide <;> decide
              | askHuman => simp [finish] <;> decide <;> decide
              | deny => simp [finish] <;> decide
            · subst h
              cases d' with
              | allow => exact absurd hdd (by decide)
              | ask => simp [finish] <;> decide <;> decide
              | askHuman => simp [finish] <;> decide <;> decide
              | deny => simp [finish] <;> decide
      | askHuman =>
        cases x with
        | none =>
          cases d' with
          | allow => exact absurd hdd (by decide)
          | ask => exact absurd hdd (by decide)
          | askHuman => cases x' with
            | none => simp [finish] <;> decide
            | some q => cases q with
              | nil => simp [finish] <;> decide <;> decide
              | cons b bs => simp [finish] <;> decide <;> decide
          | deny => simp [finish] <;> decide
        | some p =>
          cases p with
          | nil =>
            have hx'' := rolesle_none_eq x' hx
            subst hx''
            cases d' with
            | allow => exact absurd hdd (by decide)
            | ask => exact absurd hdd (by decide)
            | askHuman => simp [finish] <;> decide
            | deny => simp [finish] <;> decide
          | cons a as =>
            rcases rolesle_cons_cases a as x' hx with h | ⟨b, bs, h⟩
            · subst h
              cases d' with
              | allow => exact absurd hdd (by decide)
              | ask => exact absurd hdd (by decide)
              | askHuman => simp [finish] <;> decide <;> decide
              | deny => simp [finish] <;> decide
            · subst h
              cases d' with
              | allow => exact absurd hdd (by decide)
              | ask => exact absurd hdd (by decide)
              | askHuman => simp [finish] <;> decide <;> decide
              | deny => simp [finish] <;> decide
  -- ===== roles folds =====
  have mfold_mono : ∀ (l : List Rule) (x y : Option (List Nat)), RolesLe x y →
      RolesLe (l.foldl (fun a r => meet a (rolesOf r)) x)
              (l.foldl (fun a r => meet a (rolesOf r)) y) := by
    intro l
    induction l with
    | nil => intro x y h; exact h
    | cons q qs ih =>
      intro x y h
      simp only [List.foldl_cons]
      exact ih _ _ (rolesle_meet h (rolesle_refl _))
  have mfold_filter_le : ∀ (l : List Rule) (x : Option (List Nat)) (p : Rule → Bool),
      RolesLe ((l.filter p).foldl (fun a r => meet a (rolesOf r)) x)
              (l.foldl (fun a r => meet a (rolesOf r)) x) := by
    intro l
    induction l with
    | nil => intro x p; exact rolesle_refl _
    | cons q qs ih =>
      intro x p
      by_cases hp : p q = true
      · simp only [List.filter_cons, hp, if_true, List.foldl_cons]
        exact ih _ p
      · have hp' : p q = false := by
          cases h : p q with
          | false => rfl
          | true => exact absurd h hp
        simp only [List.filter_cons, hp', if_false, Bool.false_eq_true, List.foldl_cons]
        exact rolesle_trans (ih x p) (mfold_mono qs x (meet x (rolesOf q)) (rolesle_meet_left x (rolesOf q)))
  -- ===== restricted hit and tight rules grow with the labels =====
  have rh_mono : ∀ (L L' : Labels), (∀ x ∈ L, x ∈ L') →
      restrictedHit rs L s.target = true → restrictedHit rs L' s.target = true := by
    intro L L' hsub hr
    simp only [restrictedHit, List.any_eq_true] at hr ⊢
    obtain ⟨l, hl, hp⟩ := hr
    exact ⟨l, hsub l hl, hp⟩
  have tight_sub : ∀ r, r ∈ tight s rs a m → r ∈ tight s rs (a ++ b) m := by
    intro r hr
    simp only [tight, List.mem_filter, Bool.and_eq_true] at hr ⊢
    exact ⟨hr.1, hsubR hr.2.1, hr.2.2⟩
  have tight_eq : tight s rs a m
      = (tight s rs (a ++ b) m).filter (fun r => subset r.labels a && r.matches s) := by
    simp only [tight, List.filter_filter]
    apply List.filter_congr
    intro r _
    by_cases h : (subset r.labels a && r.matches s) = true
    · have hc : (subset r.labels (a ++ b) && r.matches s) = true := by
        simp only [Bool.and_eq_true] at h ⊢
        exact ⟨hsubR h.1, h.2⟩
      simp [h, hc]
    · have h' : (subset r.labels a && r.matches s) = false := by
        cases hh : (subset r.labels a && r.matches s) with
        | false => rfl
        | true => exact absurd hh h
      simp [h']
  -- ===== well-formedness of a layer result =====
  let wf : Option (Permit × List Rule) → Prop := fun A =>
    match A with
    | none => True
    | some (v, w) => ∀ r ∈ w, r.value = v
  have wf_lay : ∀ H : List Rule, wf (lay H) := by
    intro H
    cases H with
    | nil => trivial
    | cons hd tl =>
      simp only [lay, wf]
      intro r hr
      exact beq_iff_eq.mp (List.mem_filter.mp hr).2
  have wf_replaceBy : ∀ (x y : Option (Permit × List Rule)), wf x → wf y → wf (replaceBy x y) := by
    intro x y hx hy
    cases y with
    | none => simpa [replaceBy] using hx
    | some z => simpa [replaceBy] using hy
  have rolesL_none_of_wf : ∀ (v : Permit) (w : List Rule), wf (some (v, w)) → v = .allow →
      rolesL w = none := by
    intro v w hw hv
    simp only [wf] at hw
    simp only [rolesL]
    exact mfold_all_none w (fun r hr => rolesOf_allow r (by rw [hw r hr, hv]))
  let CmpTop : Option (Permit × List Rule) → Option (Permit × List Rule) → Prop := fun A B =>
    Cmp A B ∨ ∃ v w, A = some (v, w) ∧ v = Permit.allow
  have replaceBy_cmp : ∀ (x x' y y' : Option (Permit × List Rule)),
      CmpTop x x' → Cmp y y' → CmpTop (replaceBy x y) (replaceBy x' y') := by
    intro x x' y y' hc hy
    cases y with
    | none =>
      cases y' with
      | none => simpa [replaceBy] using hc
      | some z => exfalso; simpa only [Cmp] using hy
    | some z =>
      cases y' with
      | none =>
        simp only [Cmp] at hy
        exact Or.inr ⟨z.1, z.2, rfl, hy⟩
      | some z' => exact Or.inl (by simpa [replaceBy] using hy)
  have toDecision_mono : ∀ p q : Permit, p.rank ≤ q.rank →
      (p.toDecision).rank ≤ (q.toDecision).rank := by
    intro p q h
    cases p <;> cases q <;> first | exact h | decide | (exfalso; exact absurd h (by decide))
  have top_perm : ∀ (topA topC : Option (Permit × List Rule)), CmpTop topA topC → wf topA →
      (if (m.mode == .readOnly && s.cls != .read) = true then Permit.deny
        else (match topA with | some (v, _) => v | none => base m.mode s)).toDecision
      ≤ (if (m.mode == .readOnly && s.cls != .read) = true then Permit.deny
        else (match topC with | some (v, _) => v | none => base m.mode s)).toDecision := by
    intro topA topC htop hwtop
    by_cases hr : (m.mode == .readOnly && s.cls != .read) = true
    · simp only [hr, if_true]
      decide
    · have hr' : (m.mode == .readOnly && s.cls != .read) = false := by
        cases h : (m.mode == .readOnly && s.cls != .read) with
        | false => rfl
        | true => exact absurd h hr
      simp only [hr', Bool.false_eq_true, if_false]
      rcases htop with hc | ⟨v, w, hA, hv⟩
      · cases topA with
        | none =>
          cases topC with
          | none => exact Nat.le_refl _
          | some vw =>
            obtain ⟨v', w'⟩ := vw
            simp only [Cmp] at hc
        | some vw =>
          obtain ⟨v, w⟩ := vw
          cases topC with
          | none =>
            simp only [Cmp] at hc
            rw [hc]
            exact Nat.zero_le _
          | some vw' =>
            obtain ⟨v', w'⟩ := vw'
            simp only [Cmp] at hc
            exact toDecision_mono v v' hc.1
      · subst hA
        rw [hv]
        exact Nat.zero_le _
  have top_roles : ∀ (topA topC : Option (Permit × List Rule)), CmpTop topA topC → wf topA →
      RolesLe (match topA with | some (_, w) => rolesL w | none => none)
              (match topC with | some (_, w) => rolesL w | none => none) := by
    intro topA topC htop hwtop
    rcases htop with hc | ⟨v, w, hA, hv⟩
    · cases topA with
      | none => cases topC <;> trivial
      | some vw =>
        obtain ⟨v, w⟩ := vw
        cases topC with
        | none =>
          simp only [Cmp] at hc
          have hwn : rolesL w = none := rolesL_none_of_wf v w hwtop hc
          change RolesLe (rolesL w) none
          rw [hwn]
          trivial
        | some vw' =>
          obtain ⟨v', w'⟩ := vw'
          simp only [Cmp] at hc
          change RolesLe (rolesL w) (rolesL w')
          exact hc.2
    · subst hA
      have hwn : rolesL w = none := rolesL_none_of_wf v w hwtop hv
      change RolesLe (rolesL w) (match topC with | some (_, w) => rolesL w | none => none)
      rw [hwn]
      trivial
  -- ===== the loose decision =====
  have djoin_mono : ∀ {a a' b b' : Decision}, a ≤ a' → b ≤ b' → a.join b ≤ a'.join b' := by
    intro a a' b b' ha hb
    change (a.join b).rank ≤ (a'.join b').rank
    rw [djoin_rank, djoin_rank]
    exact Nat.max_le.mpr
      ⟨Nat.le_trans ha (Nat.le_max_left _ _), Nat.le_trans hb (Nat.le_max_right _ _)⟩
  have bool_cases : ∀ b : Bool, b = true ∨ b = false := by
    intro b; cases b <;> simp
  have deny_join_human : Decision.deny.join Decision.askHuman = Decision.deny := rfl
  have djdh : ∀ b : Bool,
      (if b = true then Decision.deny.join Decision.askHuman else Decision.deny) = Decision.deny := by
    intro b
    cases b <;> simp [deny_join_human]
  let mark : Option (Permit × List Rule) → Bool := fun d =>
    match d with
    | some (.deny, _) => true
    | _ => false
  let mkLoose : Labels → Bool → Option (Permit × List Rule) → Option (Permit × List Rule) →
      Option (Permit × List Rule) → Decision × Option (List Nat) :=
    fun ls dd dev op ans =>
      if floor s.target then (if dd then .deny else .askHuman, none)
      else
        let top := if dd then dev else replaceBy (replaceBy dev op) ans
        let p := match top with
          | some (v, _) => v
          | none => base m.mode s
        let roles := match top with
          | some (_, w) => w.foldl (fun a r => meet a (rolesOf r)) none
          | none => none
        let p := if m.mode == .readOnly && s.cls != .read then .deny else p
        let d := p.toDecision
        (if restrictedHit rs ls s.target then d.join .askHuman else d, roles)
  have hmk : ∀ (ls : Labels), decideLoose s rs ls m
      = mkLoose ls (mark (layer rs.developer s ls))
          (layer rs.developer s ls) (layer rs.operator s ls) (layer rs.answers s ls) := by
    intro ls
    rfl
  have mkLoose_mono : ∀ (lsA lsC : Labels) (ddA ddC : Bool)
      (devA devC opA opC ansA ansC : Option (Permit × List Rule)),
      mark devA = ddA → mark devC = ddC →
      (∀ x ∈ lsA, x ∈ lsC) → Cmp devA devC → Cmp opA opC → Cmp ansA ansC →
      wf devA → wf opA → wf ansA →
      (mkLoose lsA ddA devA opA ansA).1 ≤ (mkLoose lsC ddC devC opC ansC).1 ∧
      (RolesLe (mkLoose lsA ddA devA opA ansA).2 (mkLoose lsC ddC devC opC ansC).2 ∨
        (mkLoose lsA ddA devA opA ansA).2 = none ∨
        (mkLoose lsA ddA devA opA ansA).1 = .deny ∨
        (mkLoose lsC ddC devC opC ansC).1 = .deny) := by
    intro lsA lsC ddA ddC devA devC opA opC ansA ansC hmA hmC hls hdev hop hans wfd wfo wfa
    have markTrue : ∀ (d d' : Option (Permit × List Rule)),
        mark d = true → Cmp d d' → mark d' = true := by
      intro d d' h hc
      simp only [mark] at h ⊢
      cases d with
      | none => simp at h
      | some vw =>
        obtain ⟨v, w⟩ := vw
        cases d' with
        | none =>
          exfalso
          simp only [Cmp] at hc
          rw [hc] at h
          exact absurd h (by simp)
        | some vw' =>
          obtain ⟨v', w'⟩ := vw'
          simp only [Cmp] at hc
          obtain ⟨hle, _⟩ := hc
          cases v with
          | allow => simp at h
          | ask => simp at h
          | deny =>
            cases v' with
            | allow => simp [Permit.rank] at hle
            | ask => simp [Permit.rank] at hle
            | deny => rfl
    have deny_of_mark : ∀ (d : Option (Permit × List Rule)),
        mark d = true → ∃ w, d = some (.deny, w) := by
      intro d h
      simp only [mark] at h
      cases d with
      | none => simp at h
      | some vw =>
        obtain ⟨v, w⟩ := vw
        cases v with
        | allow => simp at h
        | ask => simp at h
        | deny => exact ⟨w, rfl⟩
    have deny_dec : ∀ (d : Option (Permit × List Rule)),
        mark d = true →
        ((if (m.mode == .readOnly && s.cls != .read) = true then Permit.deny
          else (match d with | some (v, _) => v | none => base m.mode s)).toDecision)
          = Decision.deny := by
      intro d h
      obtain ⟨w, rfl⟩ := deny_of_mark d h
      by_cases hr : (m.mode == .readOnly && s.cls != .read) = true
      · simp only [hr, if_true]
        decide
      · have hr' : (m.mode == .readOnly && s.cls != .read) = false := by
          cases h : (m.mode == .readOnly && s.cls != .read) with
        | false => rfl
        | true => exact absurd h hr
        simp only [hr', Bool.false_eq_true, if_false]
        decide
    have hrh := rh_mono lsA lsC hls
    cases hfloor : floor s.target
    · simp only [mkLoose, hfloor, Bool.false_eq_true, if_false]
      cases hddA : ddA
      · have hmA' : mark devA = false := by rw [hmA, hddA]
        cases hddC : ddC
        · -- neither side denies: the top layers decide
          have hmC' : mark devC = false := by rw [hmC, hddC]
          simp only [hddA, hddC, Bool.false_eq_true, if_false]
          have htop : CmpTop (replaceBy (replaceBy devA opA) ansA)
              (replaceBy (replaceBy devC opC) ansC) :=
            replaceBy_cmp (replaceBy devA opA) (replaceBy devC opC) ansA ansC
              (replaceBy_cmp devA devC opA opC (Or.inl hdev) hop) hans
          have hwtop : wf (replaceBy (replaceBy devA opA) ansA) :=
            wf_replaceBy _ _ (wf_replaceBy _ _ wfd wfo) wfa
          have hp := top_perm _ _ htop hwtop
          have hrl := top_roles _ _ htop hwtop
          refine ⟨?_, Or.inl hrl⟩
          by_cases hra : restrictedHit rs lsA s.target = true
          · have hrc : restrictedHit rs lsC s.target = true := hrh hra
            rw [if_pos hra, if_pos hrc]
            exact djoin_mono hp (Nat.le_refl _)
          · rw [if_neg hra]
            by_cases hrc : restrictedHit rs lsC s.target = true
            · rw [if_pos hrc]
              exact Nat.le_trans hp (djoin_ge _ _)
            · rw [if_neg hrc]
              exact hp
        · -- the C side denies
          have hmC' : mark devC = true := by rw [hmC, hddC]
          simp only [hddA, hddC, Bool.false_eq_true, if_false, if_true]
          rw [deny_dec devC hmC']
          refine ⟨?_, Or.inr (Or.inr (Or.inr ?_))⟩
          · rw [djdh (restrictedHit rs lsC s.target)]
            exact le_deny _
          · rw [djdh (restrictedHit rs lsC s.target)]
      · -- the A side denies, and then so does C
        have hmA' : mark devA = true := by rw [hmA, hddA]
        have hddC : ddC = true := by
          rw [← hmC]
          exact markTrue devA devC hmA' hdev
        have hmC' : mark devC = true := by rw [hmC, hddC]
        simp only [hddA, hddC, if_true]
        rw [deny_dec devA hmA', deny_dec devC hmC']
        refine ⟨?_, Or.inr (Or.inr (Or.inl ?_))⟩
        · rw [djdh (restrictedHit rs lsA s.target), djdh (restrictedHit rs lsC s.target)]
          exact le_deny _
        · rw [djdh (restrictedHit rs lsA s.target)]
    · simp only [mkLoose, hfloor, if_true]
      cases hddA : ddA
      · cases hddC : ddC
        · simp only [hddA, hddC, Bool.false_eq_true, if_false]
          exact ⟨by decide, Or.inl trivial⟩
        · simp only [hddA, hddC, Bool.false_eq_true, if_false, if_true]
          exact ⟨by decide, Or.inl trivial⟩
      · have hddC : ddC = true := by
          rw [← hmC]
          exact markTrue devA devC (by rw [hmA, hddA]) hdev
        simp only [hddA, hddC, if_true]
        exact ⟨by decide, Or.inl trivial⟩
  -- ===== instantiate =====
  obtain ⟨hlD, hlR⟩ := mkLoose_mono a (a ++ b)
    (mark (layer rs.developer s a)) (mark (layer rs.developer s (a ++ b)))
    (layer rs.developer s a) (layer rs.developer s (a ++ b))
    (layer rs.operator s a) (layer rs.operator s (a ++ b))
    (layer rs.answers s a) (layer rs.answers s (a ++ b))
    rfl rfl
    (fun x hx => List.mem_append_left b hx)
    (hlayer rs.developer) (hlayer rs.operator) (hlayer rs.answers)
    (by rw [hlayA rs.developer]; exact wf_lay _)
    (by rw [hlayA rs.operator]; exact wf_lay _)
    (by rw [hlayA rs.answers]; exact wf_lay _)
  have hLA : decideLoose s rs a m
      = mkLoose a (mark (layer rs.developer s a))
          (layer rs.developer s a) (layer rs.operator s a) (layer rs.answers s a) := hmk a
  have hLC : decideLoose s rs (a ++ b) m
      = mkLoose (a ++ b) (mark (layer rs.developer s (a ++ b)))
          (layer rs.developer s (a ++ b)) (layer rs.operator s (a ++ b))
          (layer rs.answers s (a ++ b)) := hmk (a ++ b)
  have hdec : (decideLoose s rs a m).1 ≤ (decideLoose s rs (a ++ b) m).1 := by
    rw [hLA, hLC]; exact hlD
  have hroles : RolesLe (decideLoose s rs a m).2 (decideLoose s rs (a ++ b) m).2
      ∨ (decideLoose s rs a m).2 = none
      ∨ (decideLoose s rs a m).1 = .deny
      ∨ (decideLoose s rs (a ++ b) m).1 = .deny := by
    rw [hLA, hLC]; exact hlR
  -- ===== the tight rules =====
  have hfold_d : (tight s rs a m).foldl (fun d r => d.join r.value.toDecision) (decideLoose s rs a m).1
      ≤ (tight s rs (a ++ b) m).foldl (fun d r => d.join r.value.toDecision)
          (decideLoose s rs (a ++ b) m).1 := by
    rw [fold_map, fold_map]
    refine df_le _ _ _ (fun y hy => ?_) (Nat.le_trans hdec (df_ge _ _))
    obtain ⟨r, hr, rfl⟩ := List.mem_map.mp hy
    exact df_mem _ _ _ (List.mem_map.mpr ⟨r, tight_sub r hr, rfl⟩)
  have hfold_ok : RolesLe
        ((tight s rs a m).foldl (fun a r => meet a (rolesOf r)) (decideLoose s rs a m).2)
        ((tight s rs (a ++ b) m).foldl (fun a r => meet a (rolesOf r)) (decideLoose s rs (a ++ b) m).2)
      ∨ (tight s rs a m).foldl (fun d r => d.join r.value.toDecision) (decideLoose s rs a m).1 = .deny
      ∨ (tight s rs (a ++ b) m).foldl (fun d r => d.join r.value.toDecision)
          (decideLoose s rs (a ++ b) m).1 = .deny := by
    have hstep1 : ∀ (x : Option (List Nat)),
        RolesLe ((tight s rs a m).foldl (fun a r => meet a (rolesOf r)) x)
          ((tight s rs (a ++ b) m).foldl (fun a r => meet a (rolesOf r)) x) := by
      intro x
      have h := mfold_filter_le (tight s rs (a ++ b) m) x
        (fun r => subset r.labels a && r.matches s)
      rw [tight_eq]
      exact h
    rcases hroles with hrl | hnone | hdeny | hcdeny
    · exact Or.inl (rolesle_trans (hstep1 _) (mfold_mono _ _ _ hrl))
    · exact Or.inl (by rw [hnone]; exact rolesle_trans (hstep1 _) (mfold_mono _ _ _ (by trivial)))
    · exact Or.inr (Or.inl (dfold_deny _ _ hdeny))
    · exact Or.inr (Or.inr (dfold_deny _ _ hcdeny))
  -- ===== finish =====
  refine Nat.le_trans (finish_le _ _ _ _ (floor s.target) hfold_d ?_)
    (Nat.le_refl _)
  rcases hfold_ok with h | h | h
  · exact Or.inr (Or.inr (Or.inr h))
  · exact Or.inr (Or.inr (Or.inl h))
  · exact Or.inl h

theorem project_prefix : Log10.Stmt.project_prefix := by
  sorry

theorem lineage_le_root : Log10.Stmt.lineage_le_root := by
  sorry

theorem budget_never_exceeded : Log10.Stmt.budget_never_exceeded := by
  sorry

theorem starts_within_budget : Log10.Stmt.starts_within_budget := by
  sorry

theorem labels_monotone : Log10.Stmt.labels_monotone := by
  sorry

theorem child_labels_inherited : Log10.Stmt.child_labels_inherited := by
  sorry

theorem outside_allow_needs_rule : Log10.Stmt.outside_allow_needs_rule := by
  sorry

theorem restricted_needs_human : Log10.Stmt.restricted_needs_human := by
  sorry

theorem plan_partitions_in_order : Log10.Stmt.plan_partitions_in_order := by
  sorry

theorem plan_no_clash_in_group : Log10.Stmt.plan_no_clash_in_group := by
  sorry

theorem answer_reaches_only_its_instance : Log10.Stmt.answer_reaches_only_its_instance := by
  sorry

theorem answer_rule_is_its_scope_key : Log10.Stmt.answer_rule_is_its_scope_key := by
  sorry

theorem episode_bounded : Log10.Stmt.episode_bounded := by
  sorry

theorem episode_keeps_labels : Log10.Stmt.episode_keeps_labels := by
  intro p x hx
  have key : ∀ (l : List Piece) (z : Piece), z ∈ l → ∀ n, n ∈ z.labels → n ∈ l.flatMap (·.labels) := by
    intro l
    induction l with
    | nil => intro z hz; simp at hz
    | cons y ys ih =>
      intro z hz n hn
      rcases List.mem_cons.mp hz with rfl | hz
      · exact List.mem_flatMap_of_mem (List.mem_cons_self ..) hn
      · exact List.mem_flatMap_of_mem (List.mem_cons_of_mem y hz) hn
  have hmem := key (p.notes ++ p.recalled) x hx
  show subset x.labels (episode p).labels = true
  simp only [episode]
  rw [subset, List.all_eq_true]
  intro n hn
  exact List.contains_iff_mem.mpr (hmem n hn)

end Log10.Proof
