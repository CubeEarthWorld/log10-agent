import Log10.Statements.SchedLemmas

/-! Proofs of Log10/Statements/SchedLemmas.lean. Replace each `sorry`; never edit the statements.
A proof may use the theorems above it. -/

namespace Log10.Proof
open Log10

theorem sched_inv_flags : Stmt.sched_inv_flags := by
  intro b s w st h
  exact ⟨h.budget, h.running, h.reserved, h.limit, h.concurrency, h.tokens, h.agents,
    h.names, h.topo⟩

theorem sched_inv_start : Stmt.sched_inv_start := by
  intro b s i h hr
  obtain ⟨t, hv⟩ : ∃ t, s.tasks[i]? = some t := by
    cases hh : s.tasks[i]? with
    | none => simp [State.ready, hh] at hr
    | some t => exact ⟨t, rfl⟩
  have hready := hr
  unfold State.ready at hready
  rw [hv] at hready
  simp only [Bool.and_eq_true] at hready
  obtain ⟨⟨⟨hpend, -⟩, hafford⟩, hcap⟩ := hready
  have hp : t.status = .pending := beq_iff_eq.mp hpend
  unfold State.affordable at hafford
  simp only [Bool.and_eq_true, decide_eq_true_eq] at hafford
  obtain ⟨htok, hagents⟩ := hafford
  have hlt : i < s.tasks.length := (List.getElem?_eq_some_iff.mp hv).1
  have hget : s.tasks[i] = t := (List.getElem?_eq_some_iff.mp hv).2
  have hs : s.start i =
      { s with tasks := s.tasks.set i { t with status := .running },
               started := s.started + 1, running := s.running + 1,
               reserved := s.reserved + t.tokens } := by
    unfold State.start
    rw [hv]
  have aux : ∀ (l : List Slot) (j : Nat) (v : Slot),
      l[j]? = some v → v.status = .pending →
      let a : Slot := { v with status := .running }
      ((l.set j a).filter (fun x => x.status == .running)).length
          = (l.filter (fun x => x.status == .running)).length + 1 ∧
        (((l.set j a).filter (fun x => x.status == .running)).map (·.tokens)).sum
          = (((l.filter (fun x => x.status == .running)).map (·.tokens)).sum) + a.tokens := by
    intro l
    induction l with
    | nil =>
      intro j v hv _
      simp at hv
    | cons b rest ih =>
      intro j v hv hpv
      cases j with
      | zero =>
        simp only [List.set_cons_zero, List.filter_cons]
        have hvb : v = b := by simpa using hv
        subst hvb
        have hpb : (b.status == Status.running) = false := by simp [hpv]
        simp only [hpb, Bool.false_eq_true, if_false]
        constructor <;> simp <;> omega
      | succ k =>
        simp only [List.set_cons_succ, List.filter_cons]
        have hv' : rest[k]? = some v := by simpa using hv
        obtain ⟨h1, h2⟩ := ih k v hv' hpv
        constructor
        · split <;> simp only [List.length_cons] <;> omega
        · split <;> simp only [List.sum_cons] <;> omega
  obtain ⟨hlen, hsum⟩ := aux s.tasks i t hv hp
  have hrun : (s.tasks.filter (fun x => x.status == .running)).length = s.running := by
    rw [h.running]
    rfl
  have hres : (((s.tasks.filter (fun x => x.status == .running)).map (·.tokens)).sum) =
      s.reserved := by
    rw [h.reserved]
    rfl
  rw [hs]
  refine ⟨h.budget, ?_, ?_, h.limit, ?_, ?_, ?_, ?_, ?_⟩
  · show s.running + 1 =
      ((s.tasks.set i { t with status := .running }).filter
        (fun x => x.status == .running)).length
    rw [hlen, hrun]
  · show s.reserved + t.tokens =
      (((s.tasks.set i { t with status := .running }).filter
        (fun x => x.status == .running)).map (·.tokens)).sum
    rw [hsum, hres]
    simp
  · have hcap' : s.running < s.capacity := of_decide_eq_true hcap
    have hcap_le : s.capacity ≤ s.limit := by
      unfold State.capacity
      exact Nat.sub_le _ _
    omega
  · have htok' : s.spent + s.reserved + t.tokens ≤ b.tokens := by
      rw [← h.budget]
      exact htok
    omega
  · have hag' : s.started < b.agents := by
      rw [← h.budget]
      exact hagents
    omega
  · show ((s.tasks.set i { t with status := .running }).map (·.name)).Nodup
    have hmap : (s.tasks.set i { t with status := .running }).map (·.name) =
        s.tasks.map (·.name) := by
      rw [List.map_set]
      show (s.tasks.map (·.name)).set i t.name = s.tasks.map (·.name)
      have h1 : (s.tasks.map (·.name))[i]'(by simpa using hlt) = t.name := by
        simp [hget]
      rw [← h1]
      exact List.set_getElem_self _ (by simpa using hlt)
    rw [hmap]
    exact h.names
  · show ∀ (k : Nat) (u : Slot),
      (s.tasks.set i { t with status := .running })[k]? = some u → ∀ j ∈ u.after, j < k
    intro k u hk
    by_cases hki : i = k
    · subst k
      rw [List.getElem?_set_self hlt] at hk
      have hu : { t with status := .running } = u := Option.some.inj hk
      subst u
      intro j hj
      exact h.topo i t hv j hj
    · rw [List.getElem?_set_ne hki] at hk
      exact h.topo k u hk

theorem sched_inv_startLoop : Stmt.sched_inv_startLoop := by
  sorry

theorem sched_cancelOrphans_slots : Stmt.sched_cancelOrphans_slots := by
  sorry

theorem sched_inv_retag : Stmt.sched_inv_retag := by
  sorry

theorem sched_firstDup_none : Stmt.sched_firstDup_none := by
  sorry

theorem sched_index_of_tasks : Stmt.sched_index_of_tasks := by
  sorry

theorem sched_placeAll : Stmt.sched_placeAll := by
  sorry

theorem sched_addRounds : Stmt.sched_addRounds := by
  sorry

theorem sched_inv_add : Stmt.sched_inv_add := by
  sorry

theorem sched_inv_finished : Stmt.sched_inv_finished := by
  sorry

theorem sched_inv_stepEvent : Stmt.sched_inv_stepEvent := by
  sorry

theorem sched_step_shape : Stmt.sched_step_shape := by
  sorry

theorem sched_record_cons : Stmt.sched_record_cons := by
  sorry

theorem sched_replay_append : Stmt.sched_replay_append := by
  sorry

theorem sched_stepEvent_flags : Stmt.sched_stepEvent_flags := by
  sorry

theorem sched_step_started : Stmt.sched_step_started := by
  sorry

theorem sched_replay_started : Stmt.sched_replay_started := by
  sorry

theorem sched_replay_startLoop : Stmt.sched_replay_startLoop := by
  sorry

theorem sched_ready_start_mono : Stmt.sched_ready_start_mono := by
  sorry

theorem sched_startLoop_saturates : Stmt.sched_startLoop_saturates := by
  sorry

theorem sched_step_saturated : Stmt.sched_step_saturated := by
  sorry

theorem sched_replay_live_step : Stmt.sched_replay_live_step := by
  sorry

theorem sched_record_replay : Stmt.sched_record_replay := by
  sorry

theorem sched_resume_noop : Stmt.sched_resume_noop := by
  sorry

end Log10.Proof
