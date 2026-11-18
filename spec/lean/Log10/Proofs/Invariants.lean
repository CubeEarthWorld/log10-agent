import Log10.Statements.Invariants

/-! Proof stubs for the frozen invariants (spec/v2/design.md §6, workplan L1).
`scripts/lean-prove.sh` replaces one `sorry` at a time; the statements and model are frozen
by `statements.sha256`. Each proof body starts on its own line: the loop's outside-body check
protects the theorem signature line. -/

namespace Log10.Proof

theorem takeGrant_countP : ∀ (gs : List Grant) (s : Subject) (gs' : List Grant) (g : Grant),
    takeGrant gs s = some gs' →
      gs'.countP (· == g) + (if mint s == g then 1 else 0) = gs.countP (· == g) := by
  intro gs
  induction gs with
  | nil => intro s gs' g h; cases h
  | cons g0 gs ih =>
    intro s gs' g h
    simp only [takeGrant] at h
    split at h
    · rename_i hr
      simp only [Option.some.injEq] at h
      subst h
      have hg0 : g0 = mint s := beq_iff_eq.mp hr
      subst hg0
      simp [List.countP_cons]
    · cases hh : takeGrant gs s with
      | none => rw [hh] at h; cases h
      | some gs'' =>
        rw [hh] at h
        simp only [Option.map_some, Option.some.injEq] at h
        subst h
        have ih' := ih s gs'' g hh
        simp only [List.countP_cons]
        omega

theorem effects_bounded_by_grants : Log10.Stmt.effects_bounded_by_grants := by
  intro gs rest ss
  induction ss generalizing gs rest with
  | nil =>
    intro h g
    simp only [runPorts, Option.some.injEq] at h
    subst h
    simp
  | cons s ss ih =>
    intro h g
    simp only [runPorts] at h
    cases hh : takeGrant gs s with
    | none => rw [hh] at h; cases h
    | some gs' =>
      rw [hh] at h
      have ih' := ih gs' rest h g
      have hcnt := takeGrant_countP gs s gs' g hh
      simp only [List.countP_cons]
      omega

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

theorem nested_only_outside_allow : Log10.Stmt.nested_only_outside_allow := by
  intro waits s rs ls m g h
  simp only [authorizeNested] at h
  by_cases hw : (waits || inside s.target) = true
  · rw [if_pos hw] at h
    cases h
  · rw [if_neg hw] at h
    have hw1 : waits = false := by
      cases h1 : waits with
      | false => rfl
      | true => rw [h1] at hw; simp at hw
    have hw2 : inside s.target = false := by
      cases h1 : inside s.target with
      | false => rfl
      | true => rw [hw1, h1] at hw; simp at hw
    exact ⟨hw1, hw2, (authorize_only_on_allow s rs ls m g h).1,
      (authorize_only_on_allow s rs ls m g h).2⟩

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

theorem djoin_rank : ∀ x y : Decision, (x.join y).rank = max x.rank y.rank := by
  intro x y; cases x <;> cases y <;> rfl

theorem djoin_mono : ∀ {a a' b b' : Decision}, a ≤ a' → b ≤ b' → a.join b ≤ a'.join b' := by
  intro a a' b b' ha hb
  change (a.join b).rank ≤ (a'.join b').rank
  rw [djoin_rank, djoin_rank]
  exact Nat.max_le.mpr
    ⟨Nat.le_trans ha (Nat.le_max_left _ _), Nat.le_trans hb (Nat.le_max_right _ _)⟩

theorem djoin_ge : ∀ a b : Decision, a ≤ a.join b := by
  intro a b
  cases a <;> cases b <;> decide

theorem djoin_ge' : ∀ a b : Decision, b ≤ a.join b := by
  intro a b
  cases a <;> cases b <;> decide

theorem dfold_ge : ∀ (l : List Rule) (d : Decision),
    d ≤ l.foldl (fun d r => d.join r.value.toDecision) d := by
  intro l
  induction l with
  | nil => intro d; exact Nat.le_refl _
  | cons q qs ih =>
    intro d
    simp only [List.foldl_cons]
    exact Nat.le_trans (djoin_ge d q.value.toDecision) (ih _)

theorem dfold_mono_acc : ∀ (l : List Rule) (d d' : Decision), d ≤ d' →
    l.foldl (fun d r => d.join r.value.toDecision) d ≤
    l.foldl (fun d r => d.join r.value.toDecision) d' := by
  intro l
  induction l with
  | nil => intro d d' h; exact h
  | cons q qs ih =>
    intro d d' h
    simp only [List.foldl_cons]
    exact ih _ _ (djoin_mono h (Nat.le_refl _))

theorem sublist_fold_join : ∀ {l₁ l₂ : List Rule} (d : Decision), List.Sublist l₁ l₂ →
    l₁.foldl (fun d r => d.join r.value.toDecision) d ≤
    l₂.foldl (fun d r => d.join r.value.toDecision) d := by
  intro l₁ l₂ d h
  induction h generalizing d with
  | slnil => exact Nat.le_refl _
  | cons b h ih =>
    simp only [List.foldl_cons]
    exact Nat.le_trans (ih d) (dfold_mono_acc _ _ _ (djoin_ge d b.value.toDecision))
  | cons_cons a h ih =>
    simp only [List.foldl_cons]
    exact ih _

def RolesLe : Option (List Nat) → Option (List Nat) → Prop
  | none, _ => True
  | some _, none => False
  | some p, some q => ∀ z, z ∈ q → z ∈ p

theorem rolesle_refl : ∀ x : Option (List Nat), RolesLe x x := by
  intro x
  cases x with
  | none => trivial
  | some p => intro z hz; exact hz

theorem rolesle_trans : ∀ {x y z : Option (List Nat)}, RolesLe x y → RolesLe y z → RolesLe x z := by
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

theorem rolesle_meet : ∀ {x x' y y' : Option (List Nat)}, RolesLe x x' → RolesLe y y' →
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

theorem rolesle_meet_left : ∀ (x y : Option (List Nat)), RolesLe x (meet x y) := by
  intro x y
  cases x with
  | none => trivial
  | some p =>
    cases y with
    | none => simpa [meet] using rolesle_refl (some p)
    | some q =>
      intro z hz
      exact (List.mem_filter.mp hz).1

theorem mfold_mono : ∀ (l : List Rule) (x y : Option (List Nat)), RolesLe x y →
    RolesLe (l.foldl (fun a r => meet a (rolesOf r)) x)
            (l.foldl (fun a r => meet a (rolesOf r)) y) := by
  intro l
  induction l with
  | nil => intro x y h; exact h
  | cons q qs ih =>
    intro x y h
    simp only [List.foldl_cons]
    exact ih _ _ (rolesle_meet h (rolesle_refl _))

theorem sublist_fold_meet : ∀ {l₁ l₂ : List Rule} (x : Option (List Nat)),
    List.Sublist l₁ l₂ →
    RolesLe (l₁.foldl (fun a r => meet a (rolesOf r)) x)
            (l₂.foldl (fun a r => meet a (rolesOf r)) x) := by
  intro l₁ l₂ x h
  induction h generalizing x with
  | slnil => exact rolesle_refl _
  | cons b h ih =>
    simp only [List.foldl_cons]
    refine rolesle_trans (ih x) ?_
    exact mfold_mono _ x (meet x (rolesOf b)) (rolesle_meet_left x (rolesOf b))
  | cons_cons a h ih =>
    simp only [List.foldl_cons]
    exact ih _

theorem allow_le : ∀ d : Decision, .allow ≤ d := by
  intro d; cases d <;> decide

theorem le_deny : ∀ d : Decision, d ≤ .deny := by
  intro d; cases d <;> decide

theorem finish_ask_mono : ∀ (d : Decision), d = .ask ∨ d = .askHuman →
    ∀ (rolesA rolesC : Option (List Nat)) (fl : Bool), RolesLe rolesA rolesC →
    (finish d rolesA fl).decision ≤ (finish d rolesC fl).decision := by
  intro d hd rolesA rolesC fl h
  rcases hd with rfl | rfl
  · cases rolesA with
    | none =>
      cases rolesC with
      | none => simp [finish] <;> decide
      | some q =>
        cases q with
        | nil => simp [finish] <;> decide
        | cons b bs => simp [finish] <;> decide
    | some p =>
      cases rolesC with
      | none => exact absurd h (by simp [RolesLe])
      | some q =>
        cases p with
        | nil =>
          have hq : q = [] := by
            cases q with
            | nil => rfl
            | cons b bs => exact absurd (h b (by simp)) (by simp)
          rw [hq]
          simp [finish] <;> decide
        | cons a as =>
          cases q with
          | nil => simp [finish] <;> decide
          | cons b bs => simp [finish] <;> decide
  · cases rolesA with
    | none =>
      cases rolesC with
      | none => simp [finish] <;> decide
      | some q =>
        cases q with
        | nil => simp [finish] <;> decide
        | cons b bs => simp [finish] <;> decide
    | some p =>
      cases rolesC with
      | none => exact absurd h (by simp [RolesLe])
      | some q =>
        cases p with
        | nil =>
          have hq : q = [] := by
            cases q with
            | nil => rfl
            | cons b bs => exact absurd (h b (by simp)) (by simp)
          rw [hq]
          simp [finish] <;> decide
        | cons a as =>
          cases q with
          | nil => simp [finish] <;> decide
          | cons b bs => simp [finish] <;> decide

theorem finish_mono : ∀ (d : Decision) (rolesA rolesC : Option (List Nat)) (fl : Bool),
    RolesLe rolesA rolesC →
    (finish d rolesA fl).decision ≤ (finish d rolesC fl).decision := by
  intro d rolesA rolesC fl h
  cases d with
  | allow => exact allow_le _
  | ask => exact finish_ask_mono .ask (Or.inl rfl) rolesA rolesC fl h
  | askHuman => exact finish_ask_mono .askHuman (Or.inr rfl) rolesA rolesC fl h
  | deny => exact le_deny _

theorem finish_le_gen : ∀ (dA dC : Decision) (rolesA rolesC : Option (List Nat)) (fl : Bool),
    dA ≤ dC → RolesLe rolesA rolesC →
    (finish dA rolesA fl).decision ≤ (finish dC rolesC fl).decision := by
  intro dA dC rolesA rolesC fl hd h
  cases dA with
  | allow => exact allow_le _
  | deny =>
    have hdc : dC = .deny := by
      cases dC with
      | allow => exact absurd hd (by decide)
      | ask => exact absurd hd (by decide)
      | askHuman => exact absurd hd (by decide)
      | deny => rfl
    subst hdc
    simp [finish] <;> decide
  | ask =>
    cases dC with
    | allow => exact absurd hd (by decide)
    | deny => exact le_deny _
    | ask => exact finish_mono .ask rolesA rolesC fl h
    | askHuman =>
      cases rolesA with
      | none =>
        cases rolesC with
        | none => simp [finish] <;> decide
        | some q =>
          cases q with
          | nil => simp [finish] <;> decide
          | cons b bs => simp [finish] <;> decide
      | some p =>
        cases rolesC with
        | none => exact absurd h (by simp [RolesLe])
        | some q =>
          cases p with
          | nil =>
            have hq : q = [] := by
              cases q with
              | nil => rfl
              | cons b bs => exact absurd (h b (by simp)) (by simp)
            rw [hq]
            simp [finish] <;> decide
          | cons a as =>
            cases q with
            | nil => simp [finish] <;> decide
            | cons b bs => simp [finish] <;> decide
  | askHuman =>
    cases dC with
    | allow => exact absurd hd (by decide)
    | ask => exact absurd hd (by decide)
    | deny => exact le_deny _
    | askHuman => exact finish_mono .askHuman rolesA rolesC fl h

theorem tightening_never_loosens : Log10.Stmt.tightening_never_loosens := by
  intro s rs ls m p v l
  let rs' : Rules := { rs with project := rs.project ++ p, votes := rs.votes ++ v, labelRules := rs.labelRules ++ l }
  have hsub : List.Sublist (tight s rs ls m) (tight s rs' ls m) := by
    simp only [tight]
    apply List.Sublist.filter
    show List.Sublist (rs.project ++ rs.votes ++ rs.labelRules ++ m.rules)
      (((rs.project ++ p) ++ (rs.votes ++ v) ++ (rs.labelRules ++ l)) ++ m.rules)
    exact List.Sublist.append
      (List.Sublist.append
        (List.Sublist.append (List.sublist_append_left _ _) (List.sublist_append_left _ _))
        (List.sublist_append_left _ _))
      (List.Sublist.refl _)
  have hd : (decideLoose s rs' ls m).1 = (decideLoose s rs ls m).1 := rfl
  have hr0 : (decideLoose s rs' ls m).2 = (decideLoose s rs ls m).2 := rfl
  simp only [decideTouch]
  rw [hd, hr0]
  exact finish_le_gen _ _ _ _ _ (sublist_fold_join _ hsub) (sublist_fold_meet _ hsub)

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

theorem nested_labels_tighten_next : Log10.Stmt.nested_labels_tighten_next := by
  intro waits s next out rs ls ls' m g h
  simp only [stepNested] at h
  cases hz : authorizeNested waits s rs ls m with
  | none => simp [hz] at h
  | some g0 =>
    simp only [hz, Option.map_some, Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨rfl, rfl⟩ := h
    have hsubL : subset ls (ls ++ (externalLabel :: out)) = true := by
      simp only [subset, List.all_eq_true]
      intro n hn
      exact List.contains_iff_mem.mpr (List.mem_append.mpr (Or.inl hn))
    have hsubR : subset out (ls ++ (externalLabel :: out)) = true := by
      simp only [subset, List.all_eq_true]
      intro n hn
      exact List.contains_iff_mem.mpr
        (List.mem_append.mpr (Or.inr (List.mem_cons_of_mem _ hn)))
    exact ⟨hsubL, List.mem_append.mpr (Or.inr (List.mem_cons_self ..)), hsubR,
      more_labels_never_loosen next rs ls (externalLabel :: out) m⟩

theorem project_prefix : Log10.Stmt.project_prefix := by
  intro es e hne
  have indexed_append : ∀ (l₁ l₂ : List Entry) (n : Nat),
      indexed (l₁ ++ l₂) n = indexed l₁ n ++ indexed l₂ (n + l₁.length) := by
    intro l₁
    induction l₁ with
    | nil => intro l₂ n; simp [indexed]
    | cons a as ih =>
      intro l₂ n
      simp only [List.cons_append, indexed, List.length_cons]
      rw [ih l₂ (n + 1)]
      rw [show n + (as.length + 1) = n + 1 + as.length by omega]
  have indexed_snoc : ∀ (l : List Entry) (x : Entry),
      indexed (l ++ [x]) 0 = indexed l 0 ++ [(l.length, x)] := by
    intro l x
    rw [indexed_append]
    simp [indexed]
  have idxBound : ∀ (l : List Entry) (n : Nat) (x : Nat × Entry), x ∈ indexed l n →
      n ≤ x.1 ∧ x.1 < n + l.length := by
    intro l
    induction l with
    | nil => intro n x hx; simp [indexed] at hx
    | cons a as ih =>
      intro n x hx
      simp only [indexed, List.mem_cons] at hx
      rcases hx with rfl | hx
      · simp only [List.length_cons]
        omega
      · have hb := ih (n + 1) x hx
        simp only [List.length_cons]
        omega
  have foldlast : ∀ (F : List (Nat × Entry)) (init : Nat),
      F.foldl (fun _ ie => ie.1) init = init ∨
      ∃ x ∈ F, x.1 = F.foldl (fun _ ie => ie.1) init := by
    intro F
    induction F with
    | nil => intro init; exact Or.inl rfl
    | cons y ys ih =>
      intro init
      simp only [List.foldl_cons]
      rcases ih y.1 with h | ⟨x, hx, hxh⟩
      · exact Or.inr ⟨y, by simp, h.symm⟩
      · exact Or.inr ⟨x, List.mem_cons_of_mem _ hx, hxh⟩
  have lastFold_zero_or_lt : ∀ (l : List Entry), lastFold l = 0 ∨ lastFold l < l.length := by
    intro l
    by_cases h : lastFold l = 0
    · exact Or.inl h
    · right
      unfold lastFold at h
      rcases foldlast _ 0 with h1 | ⟨x, hx, hxh⟩
      · exact absurd h1 h
      · unfold lastFold
        rw [← hxh]
        have hb := (idxBound l 0 x (List.mem_filter.mp hx).1).2
        omega
  have mfind : ∀ (tail extra : List (Nat × Entry)) (i : Nat) (used : List Nat) (c : Nat)
      (r : Nat × Outcome × Nat),
      findResult tail i used c = some r → findResult (tail ++ extra) i used c = some r := by
    intro tail extra i used c r h
    simp only [findResult] at h ⊢
    exact List.IsPrefix.findSome?_eq_some (List.prefix_append tail extra) h
  have mCalls : ∀ (tail extra : List (Nat × Entry)) (i : Nat) (cs : List Nat)
      (used : List Nat) (pu : List Part × List Nat),
      matchCalls tail i used cs = some pu → matchCalls (tail ++ extra) i used cs = some pu := by
    intro tail extra i cs
    induction cs with
    | nil => intro used pu h; simpa only [matchCalls] using h
    | cons c cs ih =>
      intro used pu h
      cases hf : findResult tail i used c with
      | none =>
        simp only [matchCalls, hf] at h
        exact absurd h (by simp)
      | some r =>
        obtain ⟨j, st, b⟩ := r
        have hf' : findResult (tail ++ extra) i used c = some (j, st, b) :=
          mfind tail extra i used c (j, st, b) hf
        simp only [matchCalls, hf, hf'] at h ⊢
        cases hc : matchCalls tail i (j :: used) cs with
        | none => rw [hc] at h; simp at h
        | some q =>
          rw [hc] at h
          have hq := ih (j :: used) q hc
          rw [hq] at ⊢
          simpa using h
  have go : ∀ (tail extra : List (Nat × Entry)) (l : List (Nat × Entry)) (used : List Nat),
      projectGo tail l used <+: projectGo (tail ++ extra) (l ++ extra) used := by
    intro tail extra l
    induction l with
    | nil => intro used; simp only [List.nil_append, projectGo]; exact List.nil_prefix
    | cons hd tl ih =>
      intro used
      obtain ⟨i, ent⟩ := hd
      rw [List.cons_append]
      cases ent with
      | said sp t ls =>
        simp only [projectGo]
        exact List.cons_prefix_cons.mpr ⟨rfl, ih used⟩
      | fold sm =>
        simp only [projectGo]
        exact List.cons_prefix_cons.mpr ⟨rfl, ih used⟩
      | result c st b ls =>
        simp only [projectGo]
        exact ih used
      | admin a =>
        simp only [projectGo]
        exact ih used
      | turn t cs =>
        cases hm : matchCalls tail i used cs with
        | none =>
          simp only [projectGo, hm]
          exact List.nil_prefix
        | some pu =>
          obtain ⟨tool, used'⟩ := pu
          have hm' := mCalls tail extra i cs used (tool, used') hm
          simp only [projectGo, hm, hm']
          exact (List.prefix_append_right_inj _).mpr (ih used')
  have main : ∀ (e : Entry), lastFold (es ++ [e]) = lastFold es →
      project es <+: project (es ++ [e]) := by
    intro e hlastFold
    have hproj : projected (es ++ [e]) = projected es ++ [e] := by
      cases es with
      | nil =>
        have h1 : lastFold ([] : List Entry) = 0 := by
          unfold lastFold
          simp [indexed]
        have h0 : lastFold [e] = 0 := by
          unfold lastFold
          simp only [indexed, List.filter_cons, List.filter_nil]
          split <;> rfl
        have hp1 : projected ([] : List Entry) = [] := by simp [projected, h1]
        have hp2 : projected [e] = [e] := by simp [projected, h0]
        simp only [List.nil_append, hp1, hp2]
      | cons a as =>
        unfold projected
        rw [hlastFold]
        by_cases hz : lastFold (a :: as) = 0
        · rw [if_pos hz, if_pos hz]
        · rw [if_neg hz, if_neg hz]
          rcases lastFold_zero_or_lt (a :: as) with h0 | hlt
          · exact absurd h0 hz
          · rw [List.append_assoc, List.drop_append_of_le_length (Nat.le_of_lt hlt)]
            congr 1
    have key := go (indexed (projected es) 0) [((projected es).length, e)]
      (indexed (projected es) 0) []
    simp only [project]
    rw [hproj, indexed_snoc]
    exact key
  revert hne
  cases e with
  | fold t => intro h; exact absurd rfl (h t)
  | said sp tx ls =>
    intro _
    refine main _ ?_
    unfold lastFold
    rw [indexed_snoc, List.filter_append]
    simp
  | turn t cs =>
    intro _
    refine main _ ?_
    unfold lastFold
    rw [indexed_snoc, List.filter_append]
    simp
  | result c st b ls =>
    intro _
    refine main _ ?_
    unfold lastFold
    rw [indexed_snoc, List.filter_append]
    simp
  | admin a =>
    intro _
    refine main _ ?_
    unfold lastFold
    rw [indexed_snoc, List.filter_append]
    simp

theorem subset_refl : ∀ x : List Nat, subset x x = true := by
  intro x
  simp only [subset, List.all_eq_true]
  intro z hz
  exact List.contains_iff_mem.mpr hz

theorem subset_trans : ∀ a b c : List Nat, subset a b = true → subset b c = true →
    subset a c = true := by
  intro a b c h1 h2
  simp only [subset, List.all_eq_true] at h1 h2 ⊢
  intro z hz
  exact h2 z (List.contains_iff_mem.mp (h1 z hz))

theorem deadlineLe_trans : ∀ a b c : Option Nat, deadlineLe a b = true →
    deadlineLe b c = true → deadlineLe a c = true := by
  intro a b c
  cases a <;> cases b <;> cases c <;> simp [deadlineLe] at * <;> omega

theorem deadlineLe_refl : ∀ a : Option Nat, deadlineLe a a = true := by
  intro a
  cases a with
  | none => rfl
  | some x => simp [deadlineLe]

theorem contains_le_trans : ∀ (a b c : List Rule), b.all (a.contains ·) = true →
    c.all (b.contains ·) = true → c.all (a.contains ·) = true := by
  intro a b c h1 h2
  simp only [List.all_eq_true] at h1 h2 ⊢
  intro r hr
  exact h1 r (List.contains_iff_mem.mp (h2 r hr))

theorem contains_refl : ∀ l : List Rule, l.all (l.contains ·) = true := by
  intro l
  simp only [List.all_eq_true]
  intro r hr
  exact List.contains_iff_mem.mpr hr

theorem labelled_le_trans : ∀ (la lb lc : List (Nat × Labels)),
    lb.all (fun pl => la.any fun qk => qk.1 == pl.1 && subset pl.2 qk.2) = true →
    lc.all (fun pl => lb.any fun qk => qk.1 == pl.1 && subset pl.2 qk.2) = true →
    lc.all (fun pl => la.any fun qk => qk.1 == pl.1 && subset pl.2 qk.2) = true := by
  intro la lb lc h1 h2
  simp only [List.all_eq_true] at h1 h2 ⊢
  intro pl hpl
  obtain ⟨qk, hqk, hq⟩ := List.any_eq_true.mp (h2 pl hpl)
  obtain ⟨rk, hrk, hr⟩ := List.any_eq_true.mp (h1 qk hqk)
  simp only [Bool.and_eq_true] at hq hr
  exact List.any_eq_true.mpr ⟨rk, hrk, by
    simp only [Bool.and_eq_true]
    refine ⟨?_, subset_trans _ _ _ hq.2 hr.2⟩
    simp only [beq_iff_eq] at hr hq ⊢
    rw [hr.1, hq.1]⟩

theorem labelled_refl : ∀ l : List (Nat × Labels),
    l.all (fun pl => l.any fun qk => qk.1 == pl.1 && subset pl.2 qk.2) = true := by
  intro l
  simp only [List.all_eq_true]
  intro pl hpl
  exact List.any_eq_true.mpr ⟨pl, hpl, by simp [subset_refl]⟩

theorem view_le_trans : ∀ a b c : View, a.le b = true → b.le c = true → a.le c = true := by
  intro a b c h1 h2
  simp only [View.le, Bool.and_eq_true, decide_eq_true_eq] at h1 h2 ⊢
  obtain ⟨⟨⟨w1, s1⟩, r1⟩, l1⟩ := h1
  obtain ⟨⟨⟨w2, s2⟩, r2⟩, l2⟩ := h2
  exact ⟨⟨⟨by omega, subset_trans _ _ _ s2 s1⟩, subset_trans _ _ _ r2 r1⟩,
    labelled_le_trans _ _ _ l1 l2⟩

theorem view_le_refl : ∀ a : View, a.le a = true := by
  intro a
  simp only [View.le, Bool.and_eq_true, decide_eq_true_eq]
  exact ⟨⟨⟨by omega, subset_refl _⟩, subset_refl _⟩, labelled_refl _⟩

theorem budget_le_trans : ∀ a b c : Budget, a.le b = true → b.le c = true → a.le c = true := by
  intro a b c h1 h2
  simp only [Budget.le, Bool.and_eq_true, decide_eq_true_eq] at h1 h2 ⊢
  obtain ⟨⟨⟨⟨⟨⟨d1, t1⟩, c1⟩, a1⟩, k1⟩, w1⟩, q1⟩ := h1
  obtain ⟨⟨⟨⟨⟨⟨d2, t2⟩, c2⟩, a2⟩, k2⟩, w2⟩, q2⟩ := h2
  exact ⟨⟨⟨⟨⟨⟨deadlineLe_trans _ _ _ d1 d2, by omega⟩, by omega⟩, by omega⟩, by omega⟩,
    by omega⟩, by omega⟩

theorem budget_le_refl : ∀ a : Budget, a.le a = true := by
  intro a
  simp only [Budget.le, Bool.and_eq_true, decide_eq_true_eq]
  exact ⟨⟨⟨⟨⟨⟨deadlineLe_refl _, by omega⟩, by omega⟩, by omega⟩, by omega⟩, by omega⟩,
    by omega⟩

theorem mandate_le_trans : ∀ a b c : Mandate, a.le b = true → b.le c = true → a.le c = true := by
  intro a b c h1 h2
  simp only [Mandate.le, Bool.and_eq_true, decide_eq_true_eq] at h1 h2 ⊢
  obtain ⟨⟨⟨v1, b1⟩, m1⟩, r1⟩ := h1
  obtain ⟨⟨⟨v2, b2⟩, m2⟩, r2⟩ := h2
  exact ⟨⟨⟨view_le_trans _ _ _ v1 v2, budget_le_trans _ _ _ b1 b2⟩, by omega⟩,
    contains_le_trans _ _ _ r1 r2⟩

theorem mandate_le_refl : ∀ a : Mandate, a.le a = true := by
  intro a
  simp only [Mandate.le, Bool.and_eq_true, decide_eq_true_eq]
  exact ⟨⟨⟨view_le_refl _, budget_le_refl _⟩, by omega⟩, contains_refl _⟩

theorem lineage_le_root : Log10.Stmt.lineage_le_root := by
  intro root m reqs
  induction reqs generalizing root with
  | nil =>
    intro h
    simp only [lineage, Option.some.injEq] at h
    subst h
    exact mandate_le_refl root
  | cons r rs ih =>
    intro h
    simp only [lineage] at h
    cases ha : attenuate root r with
    | none => rw [ha] at h; cases h
    | some c =>
      rw [ha] at h
      have hcr : c.le root = true := by
        simp only [attenuate] at ha
        split at ha
        · rename_i hle
          simp only [Option.some.injEq] at ha
          subst ha
          exact hle
        · cases ha
      exact mandate_le_trans m c root (ih c h) hcr

theorem budget_never_exceeded : Log10.Stmt.budget_never_exceeded := by
  have writersRunning_set_nonrunning (l : List Slot) (i : Nat) (u : Slot)
      (hu : u.status ≠ .running) :
      (((l.set i u).filter (·.status == .running)).filter (·.write)).length ≤
        ((l.filter (·.status == .running)).filter (·.write)).length := by
    induction l generalizing i with
    | nil => exact Nat.le_refl _
    | cons x xs ih =>
      cases i with
      | zero =>
        have huf : (u.status == .running) = false := beq_false_of_ne hu
        simp only [List.set, List.filter_cons, huf, Bool.false_eq_true, ite_false]
        cases x.status == .running with
        | false => exact Nat.le_refl _
        | true =>
          simp only [ite_true, List.filter_cons]
          cases x.write <;> simp [Nat.le_succ]
      | succ k =>
        simp only [List.set, List.filter_cons]
        split
        · simp only [List.filter_cons]
          split
          · simp only [List.length_cons]
            exact Nat.succ_le_succ (ih k)
          · exact ih k
        · exact ih k

  have writersRunning_cancelOrphans (ts : List Slot) :
      (((cancelOrphans ts).filter (·.status == .running)).filter (·.write)).length ≤
        ((ts.filter (·.status == .running)).filter (·.write)).length := by
    unfold cancelOrphans
    have aux : ∀ (idxs : List Nat) (acc : List Slot),
        (((idxs.foldl (fun ts i =>
          match ts[i]? with
          | none => ts
          | some t =>
            let dead := t.status == .pending && t.after.any fun j => match ts[j]? with
              | some u => u.status == .failed || u.status == .cancelled
              | none => false
            if dead then ts.set i { t with status := .cancelled } else ts) acc).filter
          (·.status == .running)).filter (·.write)).length ≤
        ((acc.filter (·.status == .running)).filter (·.write)).length := by
      intro idxs
      induction idxs with
      | nil => intro acc; exact Nat.le_refl _
      | cons i is ih =>
        intro acc
        rw [List.foldl_cons]
        refine Nat.le_trans (ih _) ?_
        dsimp only
        split
        · exact Nat.le_refl _
        · split
          · exact writersRunning_set_nonrunning acc i _ (fun h => by cases h)
          · exact Nat.le_refl _
    exact aux (List.range ts.length) ts

  have set_running_stats (l : List Slot) (i : Nat) (t u : Slot)
      (hget : l[i]? = some t) (ht : t.status ≠ .running) (hu : u.status = .running) :
      (((l.set i u).filter (·.status == .running)).filter (·.write)).length =
          ((l.filter (·.status == .running)).filter (·.write)).length + (if u.write then 1 else 0) ∧
        (((l.set i u).filter (·.status == .running)).map (·.tokens)).sum =
          ((l.filter (·.status == .running)).map (·.tokens)).sum + u.tokens ∧
        (((l.set i u).filter (·.status == .running)).map (·.cost)).sum =
          ((l.filter (·.status == .running)).map (·.cost)).sum + u.cost := by
    induction l generalizing i with
    | nil => simp at hget
    | cons x xs ih =>
      cases i with
      | zero =>
        simp only [List.getElem?_cons_zero, Option.some.injEq] at hget
        subst hget
        have htf : (x.status == .running) = false := beq_false_of_ne ht
        have hut : (u.status == .running) = true := beq_iff_eq.mpr hu
        simp only [List.set, List.filter_cons, htf, hut, ite_true, Bool.false_eq_true, ite_false,
          List.map_cons, List.sum_cons]
        cases u.write <;> simp [Nat.add_comm]
      | succ k =>
        simp only [List.getElem?_cons_succ] at hget
        obtain ⟨ihw, iht, ihc⟩ := ih k hget
        simp only [List.set, List.filter_cons]
        cases hxr : (x.status == .running) with
        | false =>
          simp only [Bool.false_eq_true, ite_false]
          exact ⟨ihw, iht, ihc⟩
        | true =>
          simp only [ite_true, List.filter_cons, List.map_cons, List.sum_cons]
          cases x.write with
          | false =>
            simp only [Bool.false_eq_true, ite_false]
            exact ⟨ihw, by omega, by omega⟩
          | true =>
            simp only [ite_true, List.length_cons]
            exact ⟨by omega, by omega, by omega⟩

  have placeAll_pending (base : Nat) (acc : List (Nat × Nat × Nat) × List Slot) (ts : List Task)
      (hacc : ∀ s ∈ acc.2, s.status = .pending) :
      ∀ s ∈ (placeAll base acc ts).2, s.status = .pending := by
    induction ts generalizing acc with
    | nil => exact hacc
    | cons t ts ih =>
      obtain ⟨index, new⟩ := acc
      simp only [placeAll]
      apply ih
      intro s hs
      simp only [List.mem_append, List.mem_singleton] at hs
      rcases hs with hs | rfl
      · exact hacc s hs
      · rfl

  have addRounds_pending (base fuel : Nat) (index : List (Nat × Nat × Nat))
      (new : List Slot) (rest : List Task) (res : List Slot)
      (hnew : ∀ s ∈ new, s.status = .pending)
      (h : addRounds base fuel index new rest = .ok res) :
      ∀ s ∈ res, s.status = .pending := by
    induction fuel generalizing index new rest with
    | zero =>
      cases rest with
      | nil => simp only [addRounds, Except.ok.injEq] at h; subst h; exact hnew
      | cons _ _ => simp only [addRounds] at h; cases h
    | succ f ih =>
      cases rest with
      | nil => simp only [addRounds, Except.ok.injEq] at h; subst h; exact hnew
      | cons r rs =>
        simp only [addRounds] at h
        split at h
        · cases h
        · exact ih _ _ _ (placeAll_pending base (index, new) _ hnew) h


  have schedInv_stop {b : Budget} {s : State}
      (hb : s.budget = b) (hw : s.writersRunning ≤ b.writers) (hl : s.limit ≤ b.concurrency) :
      ((s.stop).budget = b ∧ (((s.stop).spent ≤ b.tokens ∧ (s.stop).spentCost ≤ b.cost) ∨ (s.stop).stopped = true) ∧ (s.stop).writersRunning ≤ b.writers ∧ (s.stop).limit ≤ b.concurrency) := by
    refine ⟨hb, Or.inr rfl, ?_, hl⟩
    have hfilt : (s.stop.tasks.filter (·.status == .running)) =
        (s.tasks.filter (·.status == .running)) := by
      simp only [State.stop]
      induction s.tasks with
      | nil => rfl
      | cons x xs ih =>
        simp only [List.map_cons, List.filter_cons]
        have h_eq : ((if x.status == .pending then { x with status := .cancelled } else x).status == .running) =
            (x.status == .running) := by
          obtain ⟨_, _, _, _, _, _, st⟩ := x
          cases st <;> rfl
        simp only [List.map_cons, List.filter_cons, h_eq]
        cases hxr : (x.status == .running) with
        | false => simp only [hxr, Bool.false_eq_true, ite_false]; exact ih
        | true =>
          have hnp : (x.status == .pending) = false := by
            cases hx : x.status <;> rw [hx] at hxr <;> first | rfl | cases hxr
          simp only [hxr, hnp, Bool.false_eq_true, ite_false, ite_true]
          exact congrArg (x :: ·) ih
    simpa [State.writersRunning, State.runningSlots, hfilt] using hw

  have stepEvent_preserves {b : Budget} {s : State} (h : ((s).budget = b ∧ (((s).spent ≤ b.tokens ∧ (s).spentCost ≤ b.cost) ∨ (s).stopped = true) ∧ (s).writersRunning ≤ b.writers ∧ (s).limit ≤ b.concurrency)) (ev : Event) :
      let (s1, out0) := stepEvent s ev
      s1.budget = b ∧ s1.writersRunning ≤ b.writers ∧ s1.limit ≤ b.concurrency ∧
        ∀ a ∈ out0, ∀ n, a ≠ .start n := by
    obtain ⟨hb, _, hw, hl⟩ := h
    cases ev with
    | planAdded ts =>
      simp only [stepEvent]
      cases ha : s.add ts with
      | error r =>
        refine ⟨hb, hw, hl, ?_⟩
        intro a ha_mem n hne
        simp only [List.mem_singleton] at ha_mem
        rw [ha_mem] at hne; cases hne
      | ok s' =>
        refine ⟨?_, ?_, ?_, ?_⟩
        · simp only [State.add] at ha
          split at ha
          · cases ha
          · split at ha
            · cases ha
            · split at ha
              · cases ha
              · split at ha
                · cases ha
                · simp only [Except.ok.injEq] at ha; subst ha; exact hb
        · simp only [State.add] at ha
          split at ha
          · cases ha
          · split at ha
            · cases ha
            · split at ha
              · cases ha
              · rename_i res hrounds
                split at ha
                · cases ha
                · rename_i new hnew
                  simp only [Except.ok.injEq] at ha
                  subst ha
                  have hpend := addRounds_pending s.tasks.length ts.length _ [] ts new
                    (fun _ hx => by simp at hx) hnew
                  have hfilt : ((s.tasks ++ new).filter (·.status == .running)) =
                      (s.tasks.filter (·.status == .running)) := by
                    rw [List.filter_append]
                    have hnil : new.filter (·.status == .running) = [] := by
                      rw [List.filter_eq_nil_iff]
                      intro x hx
                      simp [hpend x hx]
                    rw [hnil, List.append_nil]
                  have hco := writersRunning_cancelOrphans (s.tasks ++ new)
                  simp only [State.writersRunning, State.runningSlots] at hw ⊢
                  rw [hfilt] at hco
                  exact Nat.le_trans hco hw
        · simp only [State.add] at ha
          split at ha
          · cases ha
          · split at ha
            · cases ha
            · split at ha
              · cases ha
              · split at ha
                · cases ha
                · simp only [Except.ok.injEq] at ha; subst ha; exact hl
        · intro a ha_mem n hne
          by_cases hc : countCancelled s'.tasks > countCancelled s.tasks
          · simp only [hc, ite_true, List.mem_singleton] at ha_mem
            subst ha_mem; cases hne
          · simp only [hc, ite_false, List.not_mem_nil] at ha_mem
    | finished n ok tokens cost =>
      simp only [stepEvent]
      cases hf : s.find n with
      | none =>
        dsimp only
        refine ⟨hb, hw, hl, fun a ha n' hne => by
          simp only [List.mem_singleton] at ha; rw [ha] at hne; cases hne⟩
      | some i =>
        dsimp only
        cases hg : s.tasks[i]? with
        | none =>
          dsimp only
          refine ⟨hb, hw, hl, fun a ha n' hne => by
            simp only [List.mem_singleton] at ha; rw [ha] at hne; cases hne⟩
        | some t =>
          dsimp only
          by_cases hrun : (t.status == .running || (s.replaying && t.status == .pending)) = true
          · simp only [hrun, ite_true, finishSlot]
            refine ⟨hb, ?_, hl, ?_⟩
            · simp only [State.writersRunning, State.runningSlots] at hw ⊢
              have hco := writersRunning_cancelOrphans
                (s.tasks.set i { t with status := if ok then .done else .failed })
              have hset := writersRunning_set_nonrunning s.tasks i
                { t with status := if ok then .done else .failed } (by cases ok <;> intro h <;> cases h)
              exact Nat.le_trans hco (Nat.le_trans hset hw)
            · intro a ha _ hne
              simp only [List.mem_append] at ha
              rcases ha with ha | ha
              · cases ok <;> simp at ha
                rw [ha] at hne; cases hne
              · subst hne
                cases ok <;> first
                  | (simp at ha; done)
                  | (split at ha <;> simp at ha)
                  | (simp_all)
          · simp only [hrun, Bool.false_eq_true, ite_false]
            refine ⟨hb, hw, hl, fun a ha n' hne => by
              simp only [List.mem_singleton] at ha; rw [ha] at hne; cases hne⟩
    | charged tokens cost => exact ⟨hb, hw, hl, fun a ha => by simp at ha⟩
    | replayed => exact ⟨hb, hw, hl, fun a ha => by simp at ha⟩
    | clock now =>
      simp only [stepEvent]
      split
      · have hs := schedInv_stop hb hw hl
        exact ⟨hs.1, hs.2.2.1, hs.2.2.2,
          fun a ha n hne => by simp only [List.mem_singleton] at ha; rw [ha] at hne; cases hne⟩
      · exact ⟨hb, hw, hl, fun a ha => by simp at ha⟩
    | rateLimited =>
      exact ⟨hb, hw, Nat.le_trans (Nat.min_le_right _ _) (hb ▸ Nat.le_refl _),
        fun a ha => by simp at ha⟩
    | succeeded =>
      simp only [stepEvent]
      split
      · exact ⟨hb, hw, Nat.le_trans (Nat.min_le_right _ _) (hb ▸ Nat.le_refl _),
          fun a ha => by simp at ha⟩
      · exact ⟨hb, hw, hl, fun a ha => by simp at ha⟩
    | paused => exact ⟨hb, hw, hl, fun a ha => by simp at ha⟩
    | resumed => exact ⟨hb, hw, hl, fun a ha => by simp at ha⟩
    | stopped =>
      have hs := schedInv_stop hb hw hl
      exact ⟨hs.1, hs.2.2.1, hs.2.2.2, fun a ha => by simp at ha⟩
    | humanActive on => exact ⟨hb, hw, hl, fun a ha => by simp at ha⟩

  have startLoop_preserves {b : Budget} {s : State}
      (hb : s.budget = b) (hs : (s.spent ≤ b.tokens ∧ s.spentCost ≤ b.cost) ∨ s.stopped = true)
      (hw : s.writersRunning ≤ b.writers) (hl : s.limit ≤ b.concurrency) :
      let (s', out) := startLoop s
      ((s').budget = b ∧ (((s').spent ≤ b.tokens ∧ (s').spentCost ≤ b.cost) ∨ (s').stopped = true) ∧ (s').writersRunning ≤ b.writers ∧ (s').limit ≤ b.concurrency) ∧ (out ≠ [] → s'.spent + s'.reserved ≤ b.tokens ∧ s'.spentCost + s'.reservedCost ≤ b.cost) := by
    unfold startLoop
    have aux : ∀ (idxs : List Nat) (acc : State × List Action),
        ((acc.1).budget = b ∧ (((acc.1).spent ≤ b.tokens ∧ (acc.1).spentCost ≤ b.cost) ∨ (acc.1).stopped = true) ∧ (acc.1).writersRunning ≤ b.writers ∧ (acc.1).limit ≤ b.concurrency) →
        (acc.2 ≠ [] → acc.1.spent + acc.1.reserved ≤ b.tokens ∧ acc.1.spentCost + acc.1.reservedCost ≤ b.cost) →
        let res := idxs.foldl (fun sa i =>
          match sa.1.tasks[i]? with
          | some t =>
            if sa.1.ready t then
              ({ sa.1 with tasks := sa.1.tasks.set i { t with status := .running } },
               sa.2 ++ [.start t.name])
            else sa
          | none => sa) acc
        ((res.1).budget = b ∧ (((res.1).spent ≤ b.tokens ∧ (res.1).spentCost ≤ b.cost) ∨ (res.1).stopped = true) ∧ (res.1).writersRunning ≤ b.writers ∧ (res.1).limit ≤ b.concurrency) ∧ (res.2 ≠ [] → res.1.spent + res.1.reserved ≤ b.tokens ∧ res.1.spentCost + res.1.reservedCost ≤ b.cost) := by
      intro idxs
      induction idxs with
      | nil => intro acc hinv hbud; exact ⟨hinv, hbud⟩
      | cons i is ih =>
        intro acc hinv hbud
        rw [List.foldl_cons]
        apply ih
        · dsimp only
          cases hget : acc.1.tasks[i]? with
          | none => exact hinv
          | some t =>
            dsimp only
            by_cases hready : acc.1.ready t = true
            · rw [ite_eq_left hready]
              obtain ⟨hb1, hs1, hw1, hl1⟩ := hinv
              simp only [State.ready, Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true',
                decide_eq_true_eq, beq_iff_eq] at hready
              obtain ⟨⟨⟨⟨ht_pend, _⟩, haff⟩, _⟩, hwr⟩ := hready
              have ht_ne : t.status ≠ .running := by rw [ht_pend]; intro h; cases h
              have hstats := set_running_stats acc.1.tasks i t { t with status := .running } hget ht_ne rfl
              refine ⟨hb1, hs1, ?_, hl1⟩
              simp only [State.writersRunning, State.runningSlots] at hw1 ⊢
              rw [hstats.1]
              rcases hwr with hnw | hwr
              · simp only [hnw, Bool.false_eq_true, ite_false, Nat.add_zero]
                exact hw1
              · rw [hb1] at hwr
                simp only [State.writersRunning, State.runningSlots] at hwr
                cases htw : t.write
                · simp only [Bool.false_eq_true, ite_false, Nat.add_zero]
                  omega
                · simp only [ite_true]
                  omega
            · rw [ite_eq_right hready]; exact hinv
        · dsimp only
          cases hget : acc.1.tasks[i]? with
          | none => exact hbud
          | some t =>
            dsimp only
            by_cases hready : acc.1.ready t = true
            · rw [ite_eq_left hready]
              intro _
              obtain ⟨hb1, _, _, _⟩ := hinv
              simp only [State.ready, State.affordable, Bool.and_eq_true, decide_eq_true_eq,
                beq_iff_eq] at hready
              obtain ⟨⟨⟨⟨ht_pend, _⟩, ⟨⟨htok, hcost⟩, _⟩⟩, _⟩, _⟩ := hready
              have ht_ne : t.status ≠ .running := by rw [ht_pend]; intro h; cases h
              have hstats := set_running_stats acc.1.tasks i t { t with status := .running } hget ht_ne rfl
              simp only [State.reserved, State.reservedCost, State.runningSlots] at htok hcost ⊢
              rw [hstats.2.1, hstats.2.2, ← hb1]
              exact ⟨Nat.add_assoc _ _ _ ▸ htok, Nat.add_assoc _ _ _ ▸ hcost⟩
            · rw [ite_eq_right hready]; exact hbud
    exact aux (List.range s.tasks.length) (s, []) ⟨hb, hs, hw, hl⟩ (fun h => absurd rfl h)

  have step_tail {b : Budget} {s2 : State} {out2 : List Action}
      (hinv : ((s2).budget = b ∧ (((s2).spent ≤ b.tokens ∧ (s2).spentCost ≤ b.cost) ∨ (s2).stopped = true) ∧ (s2).writersRunning ≤ b.writers ∧ (s2).limit ≤ b.concurrency))
      (hout : ∀ n, Action.start n ∈ out2 →
        s2.spent + s2.reserved ≤ b.tokens ∧ s2.spentCost + s2.reservedCost ≤ b.cost)
      (c1 : Bool) (c2 : Bool) (st : Bool) :
      let (s3, out3) := if c1 then ({ s2 with warned := true }, out2 ++ [Action.wake .budgetThreshold]) else (s2, out2)
      let out4 := if c2 then out3 ++ [Action.wake .noCapacity] else out3
      (({ s3 with starved := st }).budget = b ∧ ((({ s3 with starved := st }).spent ≤ b.tokens ∧ ({ s3 with starved := st }).spentCost ≤ b.cost) ∨ ({ s3 with starved := st }).stopped = true) ∧ ({ s3 with starved := st }).writersRunning ≤ b.writers ∧ ({ s3 with starved := st }).limit ≤ b.concurrency) ∧
        (∀ n, Action.start n ∈ out4 →
          { s3 with starved := st }.spent + { s3 with starved := st }.reserved ≤ b.tokens ∧
          { s3 with starved := st }.spentCost + { s3 with starved := st }.reservedCost ≤ b.cost) := by
    by_cases hc1 : c1 = true <;> by_cases hc2 : c2 = true <;>
      simp only [hc1, hc2, ite_true, Bool.false_eq_true, ite_false] <;>
      refine ⟨hinv, fun n hn => ?_⟩ <;>
      try simp only [List.mem_append, List.mem_singleton] at hn
    · rcases hn with (hn | hne) | hne
      · exact hout n hn
      · cases hne
      · cases hne
    · rcases hn with hn | hne
      · exact hout n hn
      · cases hne
    · rcases hn with hn | hne
      · exact hout n hn
      · cases hne
    · exact hout n hn

  have step_preserves {b : Budget} {s : State} (h : ((s).budget = b ∧ (((s).spent ≤ b.tokens ∧ (s).spentCost ≤ b.cost) ∨ (s).stopped = true) ∧ (s).writersRunning ≤ b.writers ∧ (s).limit ≤ b.concurrency)) (ev : Event) :
      (((step s ev).1).budget = b ∧ ((((step s ev).1).spent ≤ b.tokens ∧ ((step s ev).1).spentCost ≤ b.cost) ∨ ((step s ev).1).stopped = true) ∧ ((step s ev).1).writersRunning ≤ b.writers ∧ ((step s ev).1).limit ≤ b.concurrency) ∧
        (∀ n, Action.start n ∈ (step s ev).2 →
          (step s ev).1.spent + (step s ev).1.reserved ≤ b.tokens ∧
          (step s ev).1.spentCost + (step s ev).1.reservedCost ≤ b.cost) := by
    have hse := stepEvent_preserves h ev
    unfold step
    rw [show stepEvent s ev = ((stepEvent s ev).1, (stepEvent s ev).2) from rfl]
    dsimp only
    let s1 := (stepEvent s ev).1
    let out0 := (stepEvent s ev).2
    have hb1 := hse.1
    have hw1 := hse.2.1
    have hl1 := hse.2.2.1
    have hout0 := hse.2.2.2
    have hs1' : (((if !s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))
        then s1.stop else s1)).budget = b ∧ ((((if !s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))
        then s1.stop else s1)).spent ≤ b.tokens ∧ ((if !s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))
        then s1.stop else s1)).spentCost ≤ b.cost) ∨ ((if !s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))
        then s1.stop else s1)).stopped = true) ∧ ((if !s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))
        then s1.stop else s1)).writersRunning ≤ b.writers ∧ ((if !s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))
        then s1.stop else s1)).limit ≤ b.concurrency) ∧
        ∀ a ∈ (if !s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))
          then out0 ++ [Action.wake .budgetThreshold] else out0), ∀ n, a ≠ .start n := by
      by_cases hover : (!s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))) = true
      · rw [ite_eq_left hover, ite_eq_left hover]
        refine ⟨schedInv_stop hb1 hw1 hl1, ?_⟩
        intro a ha n hne
        simp only [List.mem_append, List.mem_singleton] at ha
        rcases ha with ha | rfl
        · exact hout0 a ha n hne
        · cases hne
      · rw [ite_eq_right hover, ite_eq_right hover]
        refine ⟨⟨hb1, ?_, hw1, hl1⟩, hout0⟩
        by_cases hst : s1.stopped = true
        · exact Or.inr hst
        · left
          simp only [Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true', decide_eq_true_eq, not_and,
            not_or] at hover
          have hstf : s1.stopped = false := Bool.eq_false_iff.mpr hst
          have hnot := hover hstf
          rw [show s1.budget = b from hb1] at hnot
          exact ⟨Nat.le_of_not_lt hnot.1, Nat.le_of_not_lt hnot.2⟩
    let s1' := if !s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))
        then s1.stop else s1
    let out1 := if !s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))
        then out0 ++ [Action.wake .budgetThreshold] else out0
    have hloop : (((if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1')).budget = b ∧ ((((if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1')).spent ≤ b.tokens ∧ ((if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1')).spentCost ≤ b.cost) ∨ ((if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1')).stopped = true) ∧ ((if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1')).writersRunning ≤ b.writers ∧ ((if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1')).limit ≤ b.concurrency) ∧
        (∀ n, Action.start n ∈ (if !s1'.paused && !s1'.replaying && !s1'.stopped then out1 ++ (startLoop s1').2 else out1) →
          (if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1').spent +
            (if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1').reserved ≤ b.tokens ∧
          (if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1').spentCost +
            (if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1').reservedCost ≤ b.cost) := by
      by_cases hlive : (!s1'.paused && !s1'.replaying && !s1'.stopped) = true
      · simp only [hlive, ite_true]
        obtain ⟨hinv_sl, hbud_sl⟩ := startLoop_preserves hs1'.1.1 hs1'.1.2.1 hs1'.1.2.2.1 hs1'.1.2.2.2
        refine ⟨hinv_sl, ?_⟩
        intro n hn
        simp only [List.mem_append] at hn
        rcases hn with hn | hn
        · exact absurd rfl (hs1'.2 _ hn n)
        · exact hbud_sl (List.ne_nil_of_mem hn)
      · simp only [hlive, Bool.false_eq_true, ite_false]
        refine ⟨hs1'.1, ?_⟩
        intro n hn
        exact absurd rfl (hs1'.2 _ hn n)
    have h_if1 : (if (!s1.stopped && (decide (s1.spent > s1.budget.tokens) || decide (s1.spentCost > s1.budget.cost))) = true
        then (s1.stop, out0 ++ [Action.wake .budgetThreshold]) else (s1, out0)) = (s1', out1) := by
      dsimp only [s1', out1]
      split <;> rfl
    dsimp only [s1, out0] at h_if1
    rw [h_if1]
    dsimp only
    have h_if2 : (if (!s1'.paused && !s1'.replaying && !s1'.stopped) = true
        then ((startLoop s1').1, out1 ++ (startLoop s1').2) else (s1', out1)) =
        ((if !s1'.paused && !s1'.replaying && !s1'.stopped then (startLoop s1').1 else s1'),
         (if !s1'.paused && !s1'.replaying && !s1'.stopped then out1 ++ (startLoop s1').2 else out1)) := by
      split <;> rfl
    rw [h_if2]
    dsimp only
    exact step_tail hloop.1 hloop.2 _ _ _

  have run_preserves (b : Budget) (s : State) (evs : List Event) (h : ((s).budget = b ∧ (((s).spent ≤ b.tokens ∧ (s).spentCost ≤ b.cost) ∨ (s).stopped = true) ∧ (s).writersRunning ≤ b.writers ∧ (s).limit ≤ b.concurrency)) :
      (((run s evs)).budget = b ∧ ((((run s evs)).spent ≤ b.tokens ∧ ((run s evs)).spentCost ≤ b.cost) ∨ ((run s evs)).stopped = true) ∧ ((run s evs)).writersRunning ≤ b.writers ∧ ((run s evs)).limit ≤ b.concurrency) := by
    unfold run
    induction evs generalizing s with
    | nil => exact h
    | cons e es ih =>
      rw [List.foldl_cons]
      exact ih _ (step_preserves h e).1

  intro b replay evs
  have h0 : (((if replay then State.resuming b else State.new b)).budget = b ∧ ((((if replay then State.resuming b else State.new b)).spent ≤ b.tokens ∧ ((if replay then State.resuming b else State.new b)).spentCost ≤ b.cost) ∨ ((if replay then State.resuming b else State.new b)).stopped = true) ∧ ((if replay then State.resuming b else State.new b)).writersRunning ≤ b.writers ∧ ((if replay then State.resuming b else State.new b)).limit ≤ b.concurrency) := by
    cases replay <;>
      refine ⟨rfl, Or.inl ⟨Nat.zero_le _, Nat.zero_le _⟩, ?_, Nat.le_refl _⟩ <;>
      simp [State.writersRunning, State.runningSlots, State.resuming, State.new]
  exact (run_preserves b _ evs h0).2

theorem starts_within_budget : Log10.Stmt.starts_within_budget := by
  intro b replay evs e n
  dsimp only
  intro hmem
  -- what the scheduler has reserved for the slots it is running
  let capT : List Slot → Nat :=
    fun L => (L.map (fun t => if t.status == .running then t.tokens else 0)).sum
  let capC : List Slot → Nat :=
    fun L => (L.map (fun t => if t.status == .running then t.cost else 0)).sum
  let Safe : State → Prop := fun s =>
    s.spent + capT s.tasks ≤ s.budget.tokens ∧
      s.spentCost + capC s.tasks ≤ s.budget.cost
  have mem_sum : ∀ (L : List Slot) (f : Slot → Nat),
      ((L.filter (fun t => t.status == .running)).map f).sum
        = (L.map (fun t => if t.status == .running then f t else 0)).sum := by
    intro L f
    induction L with
    | nil => rfl
    | cons t ts ih =>
      cases h : (t.status == .running) with
      | false =>
        simp only [List.filter_cons, h, Bool.false_eq_true, if_false, List.map_cons,
          List.sum_cons, ih]
        omega
      | true =>
        simp only [List.filter_cons, h, if_true, List.map_cons, List.sum_cons, ih]
  have resT : ∀ (s : State), s.reserved = capT s.tasks := fun s =>
    mem_sum s.tasks (fun t => t.tokens)
  have resC : ∀ (s : State), s.reservedCost = capC s.tasks := fun s =>
    mem_sum s.tasks (fun t => t.cost)
  have capT_cons : ∀ (t : Slot) (ts : List Slot),
      capT (t :: ts) = (if t.status == .running then t.tokens else 0) + capT ts := by
    intro t ts
    dsimp only [capT]
    simp only [List.map_cons, List.sum_cons]
  have capC_cons : ∀ (t : Slot) (ts : List Slot),
      capC (t :: ts) = (if t.status == .running then t.cost else 0) + capC ts := by
    intro t ts
    dsimp only [capC]
    simp only [List.map_cons, List.sum_cons]
  -- running one pending slot adds exactly its tokens and its cost
  have capT_set : ∀ (L : List Slot) (i : Nat) (t : Slot),
      L[i]? = some t → t.status = .pending →
      capT (L.set i { t with status := .running }) = capT L + t.tokens := by
    intro L
    induction L with
    | nil => intro i t h; simp at h
    | cons x xs ih =>
      intro i t h ht
      cases i with
      | zero =>
        simp only [List.getElem?_cons_zero, Option.some.injEq] at h
        subst h
        rw [List.set_cons_zero, capT_cons, capT_cons]
        have h0 : (x.status == .running) = false := by rw [ht]; rfl
        have h1 : (({ x with status := .running } : Slot).status == .running) = true := rfl
        have h2 : (({ x with status := .running } : Slot).tokens) = x.tokens := rfl
        rw [h0, h1, h2]
        simp only [Bool.false_eq_true, if_true, if_false]
        omega
      | succ k =>
        simp only [List.getElem?_cons_succ] at h
        rw [List.set_cons_succ, capT_cons, capT_cons, ih k t h ht]
        omega
  have capC_set : ∀ (L : List Slot) (i : Nat) (t : Slot),
      L[i]? = some t → t.status = .pending →
      capC (L.set i { t with status := .running }) = capC L + t.cost := by
    intro L
    induction L with
    | nil => intro i t h; simp at h
    | cons x xs ih =>
      intro i t h ht
      cases i with
      | zero =>
        simp only [List.getElem?_cons_zero, Option.some.injEq] at h
        subst h
        rw [List.set_cons_zero, capC_cons, capC_cons]
        have h0 : (x.status == .running) = false := by rw [ht]; rfl
        have h1 : (({ x with status := .running } : Slot).status == .running) = true := rfl
        have h2 : (({ x with status := .running } : Slot).cost) = x.cost := rfl
        rw [h0, h1, h2]
        simp only [Bool.false_eq_true, if_true, if_false]
        omega
      | succ k =>
        simp only [List.getElem?_cons_succ] at h
        rw [List.set_cons_succ, capC_cons, capC_cons, ih k t h ht]
        omega
  -- a ready slot is pending and fits in the budget
  have ready_pending : ∀ (s : State) (t : Slot), s.ready t = true → t.status = .pending := by
    intro s t h
    have h' := h
    simp only [State.ready, Bool.and_eq_true, beq_iff_eq] at h'
    exact h'.1.1.1.1
  have ready_aff : ∀ (s : State) (t : Slot), s.ready t = true →
      s.spent + capT s.tasks + t.tokens ≤ s.budget.tokens ∧
        s.spentCost + capC s.tasks + t.cost ≤ s.budget.cost := by
    intro s t h
    have h' := h
    simp only [State.ready, State.affordable, Bool.and_eq_true, decide_eq_true_eq] at h'
    obtain ⟨⟨⟨⟨-, -⟩, ⟨⟨hF, hG⟩, -⟩⟩, -⟩, -⟩ := h'
    refine ⟨?_, ?_⟩
    · rw [resT s] at hF; exact hF
    · rw [resC s] at hG; exact hG
  -- the inner step of `startLoop`, as a function of the accumulator
  let stepAt : State × List Action → Nat → State × List Action := fun sa i =>
    match sa.1.tasks[i]? with
    | some t =>
      if sa.1.ready t then
        ({ sa.1 with tasks := sa.1.tasks.set i { t with status := .running } },
          sa.2 ++ [Action.start t.name])
      else sa
    | none => sa
  have stepAt_eq : ∀ (sa : State × List Action) (i : Nat), stepAt sa i =
      (match sa.1.tasks[i]? with
       | some t =>
         if sa.1.ready t then
           ({ sa.1 with tasks := sa.1.tasks.set i { t with status := .running } },
             sa.2 ++ [Action.start t.name])
         else sa
       | none => sa) := fun _ _ => rfl
  have stepAt_spent : ∀ (sa : State × List Action) (i : Nat),
      (stepAt sa i).1.spent = sa.1.spent := by
    intro sa i
    rw [stepAt_eq]
    split <;> (try split) <;> rfl
  have stepAt_cost : ∀ (sa : State × List Action) (i : Nat),
      (stepAt sa i).1.spentCost = sa.1.spentCost := by
    intro sa i
    rw [stepAt_eq]
    split <;> (try split) <;> rfl
  have stepAt_budget : ∀ (sa : State × List Action) (i : Nat),
      (stepAt sa i).1.budget = sa.1.budget := by
    intro sa i
    rw [stepAt_eq]
    split <;> (try split) <;> rfl
  have stepAt_len : ∀ (sa : State × List Action) (i : Nat),
      (stepAt sa i).1.tasks.length = sa.1.tasks.length := by
    intro sa i
    rw [stepAt_eq]
    split <;> (try split) <;> simp
  have stepAt_state : ∀ (sa : State × List Action) (i : Nat),
      (stepAt (sa.1, []) i).1 = (stepAt sa i).1 := by
    intro sa i
    rw [stepAt_eq, stepAt_eq]
    dsimp only
    split <;> (try split) <;> rfl
  have stepAt_acc_out : ∀ (sa : State × List Action) (i : Nat),
      (stepAt sa i).2 = sa.2 ++ (stepAt (sa.1, []) i).2 := by
    intro sa i
    rw [stepAt_eq, stepAt_eq]
    try dsimp only
    split <;> (try split) <;> simp
  have started_safe : ∀ (s : State) (i : Nat) (t : Slot), s.tasks[i]? = some t →
      s.ready t = true →
      Safe { s with tasks := s.tasks.set i { t with status := .running } } := by
    intro s i t heq hr
    have hp := ready_pending s t hr
    have haff := ready_aff s t hr
    have hT := capT_set s.tasks i t heq hp
    have hC := capC_set s.tasks i t heq hp
    constructor
    · show s.spent + capT (s.tasks.set i { t with status := .running }) ≤ s.budget.tokens
      rw [hT]; omega
    · show s.spentCost + capC (s.tasks.set i { t with status := .running }) ≤ s.budget.cost
      rw [hC]; omega
  have stepAt_safe : ∀ (sa : State × List Action) (i : Nat),
      Safe sa.1 → Safe (stepAt sa i).1 := by
    intro sa i hs
    rw [stepAt_eq]
    split
    · rename_i t heq
      split
      · rename_i hr
        exact started_safe sa.1 i t heq hr
      · exact hs
    · exact hs
  -- a step that starts a slot implies the state it was started from was within budget
  have stepAt_start_safe : ∀ (sa : State × List Action) (i : Nat),
      (∀ m, Action.start m ∉ sa.2) →
      (∃ m, Action.start m ∈ (stepAt sa i).2) → Safe (stepAt sa i).1 := by
    intro sa i hacc ⟨m, hm⟩
    rw [stepAt_acc_out sa i] at hm
    rcases List.mem_append.mp hm with h1 | h2
    · exact absurd h1 (hacc m)
    · rw [stepAt_eq] at h2
      dsimp only at h2
      split at h2
      · rename_i t heq
        split at h2
        · rename_i hr
          rw [stepAt_eq]
          dsimp only
          split
          · rename_i t' heq'
            split
            · rename_i hr'
              exact started_safe sa.1 i t' heq' hr'
            · simp_all
          · simp_all
        · simp at h2
      · simp at h2
  have acc_state : ∀ (is : List Nat) (sa : State × List Action),
      (is.foldl stepAt (sa.1, [])).1 = (is.foldl stepAt sa).1 := by
    intro is
    induction is with
    | nil => intro sa; rfl
    | cons i rest ih =>
      intro sa
      simp only [List.foldl_cons]
      rw [← ih (stepAt sa i), ← ih (stepAt (sa.1, []) i), stepAt_state sa i]
  have fold_safe : ∀ (is : List Nat) (sa : State × List Action),
      (∀ i ∈ is, i < sa.1.tasks.length) → Safe sa.1 → Safe (is.foldl stepAt sa).1 := by
    intro is
    induction is with
    | nil => intro sa _ hs; exact hs
    | cons i rest ih =>
      intro sa hb hs
      simp only [List.foldl_cons]
      refine ih (stepAt sa i) ?_ (stepAt_safe sa i hs)
      intro j hj
      rw [stepAt_len sa i]
      exact hb j (List.mem_cons_of_mem _ hj)
  have fold_start_safe : ∀ (is : List Nat) (sa : State × List Action),
      (∀ i ∈ is, i < sa.1.tasks.length) →
      (∀ m, Action.start m ∉ sa.2) →
      (∃ n, Action.start n ∈ (is.foldl stepAt sa).2) → Safe (is.foldl stepAt sa).1 := by
    intro is
    induction is with
    | nil =>
      intro sa _ hacc ⟨n, hn⟩
      simp only [List.foldl_nil] at hn
      exact absurd hn (hacc n)
    | cons i rest ih =>
      intro sa hb hacc ⟨n, hn⟩
      simp only [List.foldl_cons] at hn ⊢
      by_cases hnow : ∃ m, Action.start m ∈ (stepAt sa i).2
      · refine fold_safe rest (stepAt sa i) ?_ (stepAt_start_safe sa i hacc hnow)
        intro j hj
        rw [stepAt_len sa i]
        exact hb j (List.mem_cons_of_mem _ hj)
      · refine ih (stepAt sa i) ?_ ?_ ⟨n, hn⟩
        · intro j hj
          rw [stepAt_len sa i]
          exact hb j (List.mem_cons_of_mem _ hj)
        · intro m hm
          exact hnow ⟨m, hm⟩
  have startLoop_eq : ∀ s : State,
      startLoop s = (List.range s.tasks.length).foldl stepAt (s, []) := fun _ => rfl
  have startLoop_start_safe : ∀ (s : State) (n : Nat),
      Action.start n ∈ (startLoop s).2 → Safe (startLoop s).1 := by
    intro s n h
    rw [startLoop_eq] at h ⊢
    exact fold_start_safe (List.range s.tasks.length) (s, [])
      (fun i hi => by simpa using List.mem_range.mp hi)
      (fun m hm => by simpa using hm)
      ⟨n, h⟩
  -- `step`, phase by phase, with the pairs kept so that the equation holds by definition
  let overOf : State → Bool := fun s =>
    !s.stopped && (decide (s.spent > s.budget.tokens) || decide (s.spentCost > s.budget.cost))
  let p1Of : State → List Action → State × List Action := fun s1 out0 =>
    if overOf s1 then (s1.stop, out0 ++ [Action.wake .budgetThreshold]) else (s1, out0)
  let liveOf : State → Bool := fun s => !s.paused && !s.replaying && !s.stopped
  let p2Of : State → List Action → State × List Action := fun s2 out1 =>
    if liveOf s2 then (let p := startLoop s2; (p.1, out1 ++ p.2)) else (s2, out1)
  let warnOf : State → Bool → Bool := fun s live =>
    live && !s.warned && ((decide (s.spent > 0) && decide (s.budget.tokens * 4 ≤ s.spent * 5)) ||
      (live && s.runningCount == 0 &&
        s.tasks.any (fun t => (t.status == .pending && s.depsDone t) && !s.affordable t)))
  let p3Of : State × List Action → Bool → State × List Action := fun p2 live =>
    if warnOf p2.1 live then ({ p2.1 with warned := true }, p2.2 ++ [Action.wake .budgetThreshold])
    else p2
  let starvedOf : State → Bool → Bool := fun s live =>
    live && s.runningCount == 0 && s.capacity == 0 &&
      s.tasks.any (fun t => (t.status == .pending && s.depsDone t) && s.affordable t)
  have step_eq : ∀ (s0 : State) (ev : Event), step s0 ev =
      (let p0 := stepEvent s0 ev
       let p1 := p1Of p0.1 p0.2
       let p2 := p2Of p1.1 p1.2
       let live := liveOf p1.1
       let p3 := p3Of p2 live
       let st := starvedOf p2.1 live
       let out4 := if st && !p3.1.starved then p3.2 ++ [Action.wake .noCapacity] else p3.2
       ({ p3.1 with starved := st }, out4)) := fun _ _ => rfl
  have p1Of_eq : ∀ (s1 : State) (out0 : List Action), p1Of s1 out0 =
      (if overOf s1 then (s1.stop, out0 ++ [Action.wake .budgetThreshold]) else (s1, out0)) :=
    fun _ _ => rfl
  have p2Of_eq : ∀ (s2 : State) (out1 : List Action), p2Of s2 out1 =
      (if liveOf s2 then (let p := startLoop s2; (p.1, out1 ++ p.2)) else (s2, out1)) :=
    fun _ _ => rfl
  have p3Of_eq : ∀ (p2 : State × List Action) (live : Bool), p3Of p2 live =
      (if warnOf p2.1 live then
        ({ p2.1 with warned := true }, p2.2 ++ [Action.wake .budgetThreshold]) else p2) :=
    fun _ _ => rfl
  -- the event handler never starts anything
  have stepEvent_no_start : ∀ (s : State) (ev : Event) (a : Nat),
      Action.start a ∉ (stepEvent s ev).2 := by
    intro s ev a
    cases ev with
    | planAdded ts =>
      simp only [stepEvent]
      split
      · split <;> simp
      · simp
    | finished name ok tokens cost =>
      simp only [stepEvent]
      split
      · simp
      · split
        · split
          · simp [finishSlot]
          · simp
        · simp
    | charged tokens cost => simp [stepEvent]
    | replayed => simp [stepEvent]
    | clock now => simp only [stepEvent]; split <;> simp
    | rateLimited => simp [stepEvent]
    | succeeded => simp only [stepEvent]; split <;> simp
    | paused => simp [stepEvent]
    | resumed => simp [stepEvent]
    | stopped => simp only [stepEvent]; simp
    | humanActive on => simp [stepEvent]
  have add_budget : ∀ (s : State) (ts : List Task) (s' : State),
      s.add ts = .ok s' → s'.budget = s.budget := by
    intro s ts s' h
    simp only [State.add] at h
    split at h
    · cases h
    · split at h
      · cases h
      · split at h
        · cases h
        · split at h
          · cases h
          · simp only [Except.ok.injEq] at h
            subst h
            simp
  have stepEvent_budget : ∀ (s : State) (ev : Event),
      (stepEvent s ev).1.budget = s.budget := by
    intro s ev
    cases ev with
    | planAdded ts =>
      simp only [stepEvent]
      split
      · rename_i s' hok
        exact add_budget s ts s' hok
      · simp
    | finished name ok tokens cost =>
      simp only [stepEvent]
      split
      · simp
      · split
        · split
          · simp [finishSlot]
          · simp
        · simp
    | charged tokens cost => simp [stepEvent]
    | replayed => simp [stepEvent]
    | clock now => simp only [stepEvent]; split <;> simp [State.stop]
    | rateLimited => simp [stepEvent]
    | succeeded => simp only [stepEvent]; split <;> simp
    | paused => simp [stepEvent]
    | resumed => simp [stepEvent]
    | stopped => simp only [stepEvent]; simp [State.stop]
    | humanActive on => simp [stepEvent]
  have fold_budget : ∀ (is : List Nat) (sa : State × List Action),
      (is.foldl stepAt sa).1.budget = sa.1.budget := by
    intro is
    induction is with
    | nil => intro sa; rfl
    | cons i rest ih =>
      intro sa
      simp only [List.foldl_cons]
      rw [ih (stepAt sa i), stepAt_budget sa i]
  have startLoop_budget : ∀ (s : State), (startLoop s).1.budget = s.budget := by
    intro s
    rw [startLoop_eq]
    exact fold_budget (List.range s.tasks.length) (s, [])
  have p1Of_budget : ∀ (s1 : State) (out0 : List Action),
      (p1Of s1 out0).1.budget = s1.budget := by
    intro s1 out0
    rw [p1Of_eq]
    split <;> rfl
  have p2Of_budget : ∀ (s2 : State) (out1 : List Action),
      (p2Of s2 out1).1.budget = s2.budget := by
    intro s2 out1
    rw [p2Of_eq]
    split
    · dsimp only
      exact startLoop_budget s2
    · rfl
  have p3Of_budget : ∀ (p2 : State × List Action) (live : Bool),
      (p3Of p2 live).1.budget = p2.1.budget := by
    intro p2 live
    rw [p3Of_eq]
    split <;> rfl
  have step_budget : ∀ (s : State) (ev : Event), (step s ev).1.budget = s.budget := by
    intro s ev
    rw [step_eq]
    dsimp only
    simp only [p3Of_budget, p2Of_budget, p1Of_budget, stepEvent_budget]
  have run_budget : ∀ (s : State) (le : List Event), (run s le).budget = s.budget := by
    intro s le
    show (le.foldl (fun s e => (step s e).1) s).budget = s.budget
    induction le generalizing s with
    | nil => rfl
    | cons ev rest ih =>
      simp only [List.foldl_cons]
      rw [ih (step s ev).1, step_budget s ev]
  -- membership of a start in the actions the phases append
  have mem_wake_left : ∀ (l : List Action) (w : Wake) (a : Nat),
      Action.start a ∈ l ++ [Action.wake w] → Action.start a ∈ l := by
    intro l w a h
    rcases List.mem_append.mp h with h | h
    · exact h
    · simp only [List.mem_singleton] at h
      exact absurd h (by intro hh; cases hh)
  have out4_mem : ∀ (p3 : State × List Action) (st : Bool) (a : Nat),
      Action.start a ∈
        (if st && !p3.1.starved then p3.2 ++ [Action.wake .noCapacity] else p3.2) →
      Action.start a ∈ p3.2 := by
    intro p3 st a h
    split at h
    · exact mem_wake_left _ _ a h
    · exact h
  have p3_mem : ∀ (p2 : State × List Action) (live : Bool) (a : Nat),
      Action.start a ∈ (p3Of p2 live).2 → Action.start a ∈ p2.2 := by
    intro p2 live a h
    rw [p3Of_eq] at h
    split at h
    · exact mem_wake_left _ _ a h
    · exact h
  have p1_no_start : ∀ (s1 : State) (out0 : List Action) (a : Nat),
      Action.start a ∉ out0 → Action.start a ∉ (p1Of s1 out0).2 := by
    intro s1 out0 a h0 h
    rw [p1Of_eq] at h
    split at h
    · exact h0 (mem_wake_left _ _ a h)
    · exact h0 h
  have p2_start : ∀ (s2 : State) (out1 : List Action) (a : Nat),
      (∀ m, Action.start m ∉ out1) →
      Action.start a ∈ (p2Of s2 out1).2 → Safe (p2Of s2 out1).1 := by
    intro s2 out1 a h1 h
    rw [p2Of_eq] at h ⊢
    by_cases hl : liveOf s2 = true
    · have h' : Action.start a ∈ out1 ++ (startLoop s2).2 := by
        simpa only [hl, if_true] using h
      rcases List.mem_append.mp h' with h'' | h''
      · exact absurd h'' (h1 a)
      · rw [hl]
        simp only [if_true]
        exact startLoop_start_safe s2 a h''
    · have hl' : liveOf s2 = false := by
        cases hv : liveOf s2 with
        | false => rfl
        | true => exact absurd hv hl
      have h' : Action.start a ∈ out1 := by
        simpa only [hl', Bool.false_eq_true, if_false] using h
      exact absurd h' (h1 a)
  have tail_safe : ∀ (p2 : State × List Action) (live st : Bool),
      Safe p2.1 → Safe { (p3Of p2 live).1 with starved := st } := by
    intro p2 live st hs
    rw [p3Of_eq]
    split <;> dsimp only <;> exact hs
  have step_start_safe : ∀ (s0 : State) (ev : Event) (n : Nat),
      Action.start n ∈ (step s0 ev).2 → Safe (step s0 ev).1 := by
    intro s0 ev n h
    rw [step_eq] at h ⊢
    dsimp only at h ⊢
    refine tail_safe _ _ _ ?_
    refine p2_start _ _ n ?_ ?_
    · intro m hm
      exact p1_no_start _ _ m (stepEvent_no_start s0 ev m) hm
    · exact p3_mem _ _ n (out4_mem _ _ n h)
  -- finally: the state after the step, with the budget of the run
  have hS := step_start_safe (run (if replay then State.resuming b else State.new b) evs) e n hmem
  have hb : (step (run (if replay then State.resuming b else State.new b) evs) e).1.budget = b := by
    rw [step_budget, run_budget]
    cases replay <;> rfl
  refine ⟨?_, ?_⟩
  · simpa [resT, hb] using hS.1
  · simpa [resC, hb] using hS.2

theorem labelsOf_append : ∀ l l' : List Entry, labelsOf (l ++ l') = labelsOf l ++ labelsOf l' := by
  intro l l'
  simp only [labelsOf, List.flatMap_append]

theorem subset_append_self_left : ∀ x y : List Nat, subset x (x ++ y) = true := by
  intro x y
  simp only [subset, List.all_eq_true]
  intro z hz
  exact List.contains_iff_mem.mpr (List.mem_append_left y hz)

theorem subset_append_self_right : ∀ x y : List Nat, subset y (x ++ y) = true := by
  intro x y
  simp only [subset, List.all_eq_true]
  intro z hz
  exact List.contains_iff_mem.mpr (List.mem_append_right x hz)

theorem labels_monotone : Log10.Stmt.labels_monotone := by
  intro l l'
  rw [labelsOf_append]
  exact subset_append_self_left _ _

theorem child_labels_inherited : Log10.Stmt.child_labels_inherited := by
  intro parent child text
  rw [labelsOf_append]
  have h : labelsOf [report child text] = labelsOf child := by simp [labelsOf, report]
  rw [h]
  exact subset_append_self_right _ _

theorem toDecision_allow : ∀ p : Permit, p.toDecision = .allow → p = .allow := by
  intro p h
  cases p <;> simp [Permit.toDecision] at h ⊢

theorem join_decision_allow_both : ∀ a b : Decision, a.join b = .allow → a = .allow ∧ b = .allow := by
  intro a b h
  cases a <;> cases b <;> simp [Decision.join, Decision.rank] at h ⊢

theorem join_allow : ∀ a b : Permit, a.join b = .allow → a = .allow ∧ b = .allow := by
  intro a b h
  cases a <;> cases b <;> simp [Permit.join, Permit.rank] at h ⊢

theorem fold_join_permit_allow : ∀ (l : List Rule) (v : Permit),
    l.foldl (fun a r => a.join r.value) v = .allow →
    v = .allow ∧ ∀ r ∈ l, r.value = .allow := by
  intro l
  induction l with
  | nil => intro v h; exact ⟨h, by simp⟩
  | cons q qs ih =>
    intro v h
    simp only [List.foldl_cons] at h
    obtain ⟨hvq, hqs⟩ := ih (v.join q.value) h
    obtain ⟨hv, hq⟩ := join_allow v q.value hvq
    refine ⟨hv, ?_⟩
    intro r hr
    rcases List.mem_cons.mp hr with h | hr
    · rw [h]; exact hq
    · exact hqs r hr

theorem maxSpec_mem : ∀ (t : List Rule) (m : List Nat) (r0 : Rule), r0.spec = m →
    ∃ r ∈ r0 :: t, r.spec = t.foldl (fun m r => if lexLe m r.spec then r.spec else m) m := by
  intro t
  induction t with
  | nil => intro m r0 hr0; exact ⟨r0, by simp, hr0⟩
  | cons q qs ih =>
    intro m r0 hr0
    simp only [List.foldl_cons]
    by_cases h : lexLe m q.spec = true
    · rw [if_pos h]
      obtain ⟨r, hmem, hspec⟩ := ih q.spec q rfl
      exact ⟨r, List.mem_cons_of_mem _ hmem, hspec⟩
    · rw [if_neg h]
      obtain ⟨r, hmem, hspec⟩ := ih m r0 hr0
      refine ⟨r, ?_, hspec⟩
      rcases List.mem_cons.mp hmem with h' | h'
      · rw [h']
        exact List.mem_cons_self ..
      · exact List.mem_cons_of_mem _ (List.mem_cons_of_mem _ h')

theorem layer_allow_rule : ∀ (L : List Rule) (s : Subject) (ls : Labels) (v : Permit) (w : List Rule),
    layer L s ls = some (v, w) → v = .allow →
      ∃ r ∈ L, r.value = .allow ∧ r.matches s = true ∧ subset ls r.labels = true := by
  intro L s ls v w h hv
  simp only [layer] at h
  cases hh : L.filter (fun r => r.matches s && (r.value != .allow || subset ls r.labels)) with
  | nil => rw [hh] at h; cases h
  | cons h0 t =>
    rw [hh] at h
    have htop := maxSpec_mem t h0.spec h0 rfl
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨hfold, -⟩ := h
    obtain ⟨r, hmem, hspec⟩ := htop
    have hinwin : r ∈ (h0 :: t).filter
        (fun r => r.spec == t.foldl (fun m r => if lexLe m r.spec then r.spec else m) h0.spec) := by
      refine List.mem_filter.mpr ⟨hmem, ?_⟩
      simp only [beq_iff_eq]
      exact hspec
    have hvall := (fold_join_permit_allow _ _ (by rw [hfold, hv])).2
    have hmemhits : r ∈ L.filter
        (fun r => r.matches s && (r.value != .allow || subset ls r.labels)) := by
      rw [hh]
      exact (List.mem_filter.mp hinwin).1
    obtain ⟨hrL, hcond⟩ := List.mem_filter.mp hmemhits
    simp only [Bool.and_eq_true] at hcond
    have hrval : r.value = .allow := hvall r hinwin
    refine ⟨r, hrL, hrval, hcond.1, ?_⟩
    have h2 := hcond.2
    rw [hrval] at h2
    simpa using h2

theorem replaceBy_some : ∀ (A B : Option (Permit × List Rule)) (v : Permit) (w : List Rule),
    replaceBy A B = some (v, w) → A = some (v, w) ∨ B = some (v, w) := by
  intro A B v w h
  cases B with
  | none => exact Or.inl (by simpa [replaceBy] using h)
  | some x => exact Or.inr (by simpa [replaceBy] using h)

theorem mem_of_layer_rule : ∀ (rs : Rules) (s : Subject) (ls : Labels) (L : List Rule)
    (v : Permit) (w : List Rule),
    (L = rs.developer ∨ L = rs.operator ∨ L = rs.answers) →
    layer L s ls = some (v, w) → v = .allow →
    ∃ r ∈ rs.developer ++ rs.operator ++ rs.answers,
      r.value = .allow ∧ r.matches s = true ∧ subset ls r.labels = true := by
  intro rs s ls L v w hL h hv
  obtain ⟨r, hrL, hv', hm, hs⟩ := layer_allow_rule L s ls v w h hv
  refine ⟨r, ?_, hv', hm, hs⟩
  rcases hL with rfl | rfl | rfl
  · exact List.mem_append_left _ (List.mem_append_left _ hrL)
  · exact List.mem_append_left _ (List.mem_append_right _ hrL)
  · exact List.mem_append_right _ hrL

theorem decideLoose_allow : ∀ (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate),
    inside s.target = false → (decideLoose s rs ls m).1 = .allow →
      m.mode = .full ∨ ∃ r ∈ rs.developer ++ rs.operator ++ rs.answers,
        r.value = .allow ∧ r.matches s = true ∧ subset ls r.labels = true := by
  intro s rs ls m hin hd
  simp only [decideLoose] at hd
  by_cases hf : floor s.target = true
  · rw [if_pos hf] at hd
    split at hd <;> simp at hd
  · rw [if_neg hf] at hd
    by_cases hr : restrictedHit rs ls s.target = true
    · rw [if_pos hr] at hd
      exact absurd (join_decision_allow_both _ _ hd).2 (by decide)
    · rw [if_neg hr] at hd
      by_cases hro : (m.mode == .readOnly && s.cls != .read) = true
      · rw [if_pos hro] at hd
        simp [Permit.toDecision] at hd
      · rw [if_neg hro] at hd
        split at hd
        · rename_i v w heq
          have hv : v = .allow := toDecision_allow v (by simpa using hd)
          split at heq
          · rename_i snd hdev
            rw [hdev] at heq
            simp only [if_true, Option.some.injEq, Prod.mk.injEq] at heq
            exact absurd (hv.symm.trans heq.1.symm) (by decide)
          · rename_i hne heq
            simp only [Bool.false_eq_true, if_false] at heq
            rcases replaceBy_some _ _ v w heq with hop | hans
            · rcases replaceBy_some _ _ v w hop with hdev | hop2
              · exact Or.inr (mem_of_layer_rule rs s ls rs.developer v w (Or.inl rfl) hdev hv)
              · exact Or.inr (mem_of_layer_rule rs s ls rs.operator v w (Or.inr (Or.inl rfl)) hop2 hv)
            · exact Or.inr (mem_of_layer_rule rs s ls rs.answers v w (Or.inr (Or.inr rfl)) hans hv)
        · rename_i heq
          have hb : base m.mode s = .allow := toDecision_allow _ (by simpa using hd)
          cases hm : m.mode with
          | full => exact Or.inl rfl
          | normal =>
            rw [hm] at hb
            cases hs : s.cls <;> simp [base, hin, hm, hs, Permit.toDecision] at hb
          | readOnly =>
            rw [hm] at hb
            cases hs : s.cls <;> simp [base, hin, hm, hs, Permit.toDecision] at hb

theorem foldl_decision_allow : ∀ (l : List Rule) (d : Decision),
    l.foldl (fun d r => d.join r.value.toDecision) d = .allow → d = .allow := by
  intro l
  induction l with
  | nil => intro d h; exact h
  | cons q qs ih =>
    intro d h
    simp only [List.foldl_cons] at h
    exact (join_decision_allow_both d q.value.toDecision (ih _ h)).1

theorem finish_allow_inv : ∀ (d : Decision) (roles : Option (List Nat)) (fl : Bool),
    (finish d roles fl).decision = .allow → d = .allow := by
  intro d roles fl h
  cases d with
  | allow => rfl
  | ask =>
    cases roles with
    | none => simp [finish] at h
    | some rs =>
      cases rs with
      | nil => simp [finish] at h
      | cons r rs => simp [finish, Decision.join, Decision.rank] at h
  | askHuman =>
    cases roles with
    | none => simp [finish] at h
    | some rs =>
      cases rs with
      | nil => simp [finish] at h
      | cons r rs => simp [finish, Decision.join, Decision.rank] at h
  | deny => simp [finish] at h

theorem outside_allow_needs_rule : Log10.Stmt.outside_allow_needs_rule := by
  intro s rs ls m hin hdec
  have hd : (decideLoose s rs ls m).1 = .allow := by
    refine foldl_decision_allow (tight s rs ls m) (decideLoose s rs ls m).1 ?_
    apply finish_allow_inv (roles := (tight s rs ls m).foldl (fun a r => meet a (rolesOf r))
      (decideLoose s rs ls m).2) (fl := floor s.target)
    simpa only [decideTouch] using hdec
  exact decideLoose_allow s rs ls m hin hd

theorem finish_ge_human : ∀ (d : Decision) (roles : Option (List Nat)) (fl : Bool),
    Decision.askHuman ≤ d → Decision.askHuman ≤ (finish d roles fl).decision := by
  intro d roles fl h
  cases d with
  | allow => exact absurd h (by decide)
  | ask =>
    cases roles with
    | none => simpa [finish] using h
    | some rs =>
      cases rs with
      | nil =>
        show Decision.askHuman ≤ Decision.deny
        decide
      | cons r rs =>
        show Decision.askHuman ≤ Decision.askHuman
        decide
  | askHuman =>
    cases roles with
    | none => simpa [finish] using h
    | some rs =>
      cases rs with
      | nil =>
        show Decision.askHuman ≤ Decision.deny
        decide
      | cons r rs =>
        show Decision.askHuman ≤ Decision.askHuman
        decide
  | deny =>
    cases roles with
    | none => simpa [finish] using h
    | some rs =>
      cases rs with
      | nil =>
        show Decision.askHuman ≤ Decision.deny
        decide
      | cons r rs =>
        show Decision.askHuman ≤ Decision.deny
        decide

theorem decideLoose_restricted : ∀ (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate),
    restrictedHit rs ls s.target = true → Decision.askHuman ≤ (decideLoose s rs ls m).1 := by
  intro s rs ls m hr
  simp only [decideLoose]
  by_cases hf : floor s.target = true
  · rw [if_pos hf]
    split
    · exact (by decide : Decision.askHuman ≤ Decision.deny)
    · exact (by decide : Decision.askHuman ≤ Decision.askHuman)
  · rw [if_neg hf, if_pos hr]
    exact djoin_ge' _ _

theorem restricted_needs_human : Log10.Stmt.restricted_needs_human := by
  intro s rs ls m hr
  have hd : Decision.askHuman ≤ (decideLoose s rs ls m).1 :=
    decideLoose_restricted s rs ls m hr
  have hf : Decision.askHuman ≤ (tight s rs ls m).foldl
      (fun d r => d.join r.value.toDecision) (decideLoose s rs ls m).1 :=
    Nat.le_trans hd (dfold_ge _ _)
  simpa only [decideTouch] using finish_ge_human _ _ _ hf

theorem planGo_flatten : ∀ (cur cs : List (List Touch)),
    (planGo cur cs).flatten = cur ++ cs := by
  intro cur cs
  induction cs generalizing cur with
  | nil => cases cur <;> simp [planGo]
  | cons c cs ih =>
    simp only [planGo]
    by_cases h : conflicts cur c = true
    · rw [if_pos h, List.flatten_cons, ih [c]]
      simp
    · rw [if_neg h, ih (cur ++ [c])]
      simp [List.append_assoc]

theorem planGo_group_ne_nil : ∀ (cur cs : List (List Touch)), cur ≠ [] →
    ∀ g ∈ planGo cur cs, g ≠ [] := by
  intro cur cs
  induction cs generalizing cur with
  | nil =>
    intro hc g hg
    cases cur with
    | nil => exact absurd rfl hc
    | cons c cs' =>
      simp only [planGo, List.isEmpty_cons, Bool.false_eq_true, if_false,
        List.mem_singleton] at hg
      subst hg
      simp
  | cons c cs ih =>
    intro hc g hg
    simp only [planGo] at hg
    by_cases h : conflicts cur c = true
    · rw [if_pos h] at hg
      rcases List.mem_cons.mp hg with rfl | hg
      · exact hc
      · exact ih [c] (by simp) g hg
    · rw [if_neg h] at hg
      exact ih (cur ++ [c]) (by simp) g hg

theorem plan_partitions_in_order : Log10.Stmt.plan_partitions_in_order := by
  intro cs
  refine ⟨?_, ?_⟩
  · have h := planGo_flatten [] cs
    simpa only [plan, List.nil_append] using h
  · intro g hg
    simp only [plan] at hg
    cases cs with
    | nil => simp [planGo] at hg
    | cons c cs =>
      have h : planGo [] (c :: cs) = planGo [c] cs := by simp [planGo, conflicts]
      rw [h] at hg
      exact planGo_group_ne_nil [c] cs (by simp) g hg

theorem conflicts_false_mem : ∀ (cur : List (List Touch)) (c a : List Touch),
    a ∈ cur → conflicts cur c = false → conflicts [a] c = false := by
  intro cur c a ha h
  simp only [conflicts, List.any_eq_false] at h
  simpa [conflicts] using h a ha

theorem planGo_pairwise : ∀ (cur cs : List (List Touch)),
    cur.Pairwise (fun a b => conflicts [a] b = false) →
    ∀ g ∈ planGo cur cs, g.Pairwise (fun a b => conflicts [a] b = false) := by
  intro cur cs
  induction cs generalizing cur with
  | nil =>
    intro hc g hg
    cases cur with
    | nil => simp [planGo] at hg
    | cons c cs' =>
      simp only [planGo, List.isEmpty_cons, Bool.false_eq_true, if_false,
        List.mem_singleton] at hg
      subst hg
      exact hc
  | cons c cs ih =>
    intro hc g hg
    simp only [planGo] at hg
    by_cases h : conflicts cur c = true
    · rw [if_pos h] at hg
      rcases List.mem_cons.mp hg with rfl | hg
      · exact hc
      · exact ih [c] (by simp) g hg
    · rw [if_neg h] at hg
      have hcf : conflicts cur c = false := by
        cases hh : conflicts cur c with
        | false => rfl
        | true => exact absurd hh h
      refine ih (cur ++ [c]) ?_ g hg
      rw [List.pairwise_append]
      refine ⟨hc, by simp, ?_⟩
      intro a ha b hb
      simp only [List.mem_singleton] at hb
      rw [hb]
      exact conflicts_false_mem cur c a ha hcf

theorem plan_no_clash_in_group : Log10.Stmt.plan_no_clash_in_group := by
  intro cs g hg
  simp only [plan] at hg
  exact planGo_pairwise [] cs (by simp) g hg

theorem answer_reaches_only_its_instance : Log10.Stmt.answer_reaches_only_its_instance := by
  intro q a r h
  simp only [answer] at h
  split at h
  · cases h
  · rename_i i hi
    split at h
    · simp only [Option.some.injEq] at h
      subst h
      have hhit := List.find?_some hi
      simp only [Bool.and_eq_true] at hhit
      have hinst : mint i.subj = a.inst := beq_iff_eq.mp hhit.2
      constructor
      · intro g hg
        change g ∈ (if (a.choice == Choice.allow) = true
          then i.waiters.map (fun _ => mint i.subj) else ([] : List Grant)) at hg
        by_cases hb : (a.choice == Choice.allow) = true
        · rw [hb] at hg
          simp only [ite_true, List.mem_map] at hg
          obtain ⟨_, _, rfl⟩ := hg
          exact hinst
        · rw [Bool.not_eq_true] at hb
          rw [hb] at hg
          simp at hg
      · rfl
    · cases h

theorem answer_rule_is_its_scope_key : Log10.Stmt.answer_rule_is_its_scope_key := by
  intro q a r rule h
  simp only [answer] at h
  split at h
  · cases h
  · rename_i i hi
    split at h
    · simp only [Option.some.injEq] at h
      subst h
      intro hr
      have hhit := List.find?_some hi
      simp only [Bool.and_eq_true] at hhit
      have hinst : mint i.subj = a.inst := beq_iff_eq.mp hhit.2
      refine ⟨i, List.mem_of_find?_eq_some hi, hinst, ?_⟩
      change (if a.scope == Scope.once then (none : Option Rule)
        else some (answerRule i.subj.scope i.labels a.choice)) = some rule at hr
      by_cases hs : (a.scope == Scope.once) = true
      · rw [hs] at hr
        simp at hr
      · have hs' : (a.scope == Scope.once) = false := by
          cases hh : (a.scope == Scope.once) with
          | false => rfl
          | true => exact absurd hh hs
        rw [hs'] at hr
        simp only [Bool.false_eq_true, if_false, Option.some.injEq] at hr
        exact hr.symm
    · cases h

theorem episode_bounded : Log10.Stmt.episode_bounded := by
  intro p
  simp only [episode]
  exact Nat.min_le_right _ _

theorem episode_keeps_labels : Log10.Stmt.episode_keeps_labels := by
  intro p x hx
  show subset x.labels (episode p).labels = true
  simp only [episode]
  rw [subset, List.all_eq_true]
  intro n hn
  exact List.contains_iff_mem.mpr (List.mem_flatMap_of_mem hx hn)

end Log10.Proof
