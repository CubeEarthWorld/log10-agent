import Log10.Proofs.SchedLemmas

/-! Proofs of Log10/Statements/Sched.lean. Replace each `sorry`; never edit the statements. -/

namespace Log10.Proof
open Log10

theorem inv_new : Stmt.inv_new := by
  intro b
  constructor <;> simp [State.new, State.withPaused, Stmt.runningSlots]

theorem inv_resuming : Stmt.inv_resuming := by
  intro b
  constructor <;> simp [State.resuming, State.withPaused, Stmt.runningSlots]

theorem inv_step : Stmt.inv_step := by
  intro b s ev hInv hev
  have h1 := sched_inv_stepEvent b s ev hInv hev
  obtain ⟨w, st, hstep⟩ := sched_step_shape s ev
  rw [hstep]
  apply sched_inv_flags
  split
  · exact sched_inv_startLoop b _ _ h1
  · exact h1

theorem budget_never_exceeded : Stmt.budget_never_exceeded := by
  intro b evs hlive
  have h : ∀ (evs : List Event) (s : State), (∀ ev ∈ evs, Stmt.LiveEvent ev) → Stmt.Inv b s →
      Stmt.Inv b (evs.foldl (fun s ev => (step s ev).1) s) := by
    intro evs
    induction evs with
    | nil => intro s _ hs; exact hs
    | cons ev evs ih =>
      intro s hl hs
      simp only [List.foldl_cons]
      apply ih _ (fun e he => hl e (List.mem_cons_of_mem _ he))
      apply inv_step b s ev hs
      intro n hn
      have := hl ev List.mem_cons_self
      rw [hn] at this
      exact this
  have hI := h evs (State.new b) hlive (inv_new b)
  exact ⟨hI.tokens, hI.concurrency, hI.agents⟩

theorem start_after_deps : Stmt.start_after_deps := by
  have start_pres : ∀ (s : State) (a j : Nat) (v u : Slot),
      s.tasks[a]? = some v → v.status = Status.pending →
      s.tasks[j]? = some u → u.status ≠ Status.pending →
      (s.start a).tasks[j]? = some u := by
    intro s a j v u hva hv hj hu
    unfold State.start
    rw [hva]
    dsimp only
    by_cases h : a = j
    · subst h
      exfalso
      have h1 : v = u := by
        rw [hva] at hj
        exact Option.some.inj hj
      exact hu (h1 ▸ hv)
    · rw [List.getElem?_set_ne h]
      exact hj
  have startLoop_pres : ∀ (s : State) (is : List Nat) (j : Nat) (u : Slot),
      s.tasks[j]? = some u → u.status ≠ Status.pending →
      (startLoop s is).1.tasks[j]? = some u := by
    intro s is j u hj hu
    induction is generalizing s with
    | nil => simpa [startLoop] using hj
    | cons a as ih =>
      simp only [startLoop]
      split
      · exact hj
      · split
        · rename_i hr
          apply ih
          have h := hr
          unfold State.ready at h
          split at h
          · simp at h
          · rename_i v hv
            simp only [Bool.and_eq_true] at h
            exact start_pres s a j v u hv (beq_iff_eq.mp h.1.1.1) hj hu
        · exact ih s hj
  have depsDone_pres : ∀ (s : State) (a : Nat) (v : Slot) (is : List Nat),
      s.tasks[a]? = some v → v.status = Status.pending → s.depsDone v = true →
      (startLoop (s.start a) is).1.depsDone { v with status := Status.running } = true := by
    intro s a v is hv hvp hdeps
    simp only [State.depsDone, List.all_eq_true] at hdeps ⊢
    intro j hj
    have hjd : s.status j = some .done := by
      have := hdeps j hj
      simpa using this
    unfold State.status at hjd
    cases hju : s.tasks[j]? with
    | none => simp [hju] at hjd
    | some u =>
      simp only [hju, Option.map_some] at hjd
      have hu : u.status = .done := Option.some.inj hjd
      have hne : a ≠ j := by
        intro h
        subst h
        have huv : v = u := by
          rw [hv] at hju
          exact Option.some.inj hju
        have : v.status = Status.done := by rw [huv]; exact hu
        rw [hvp] at this
        exact Status.noConfusion this
      have hs1 : (s.start a).tasks[j]? = some u := by
        unfold State.start
        rw [hv]
        dsimp only
        rw [List.getElem?_set_ne hne]
        exact hju
      have hfin : (startLoop (s.start a) is).1.tasks[j]? = some u :=
        startLoop_pres (s.start a) is j u hs1 (by simp [hu])
      unfold State.status
      rw [hfin]
      simp [hu]
  have startLoop_start : ∀ (s : State) (is : List Nat) (n : Nat),
      Action.start n ∈ (startLoop s is).2 →
      ∃ (i : Nat) (t : Slot), (startLoop s is).1.tasks[i]? = some t ∧ t.name = n ∧
        t.status = .running ∧ (startLoop s is).1.depsDone t = true := by
    intro s is n h
    induction is generalizing s with
    | nil => simp [startLoop] at h
    | cons a as ih =>
      by_cases hcap : s.running ≥ s.capacity
      · simp [startLoop, hcap] at h
      · by_cases hready : s.ready a = true
        · simp [startLoop, hcap, hready] at h ⊢
          unfold State.ready at hready
          split at hready
          · simp at hready
          · rename_i v hv
            simp only [Bool.and_eq_true] at hready
            have hvp : v.status = .pending := beq_iff_eq.mp hready.1.1.1
            have hdeps : s.depsDone v = true := hready.1.1.2
            have hstarted : (s.start a).tasks[a]? = some { v with status := .running } := by
              obtain ⟨hlt, -⟩ := List.getElem?_eq_some_iff.mp hv
              unfold State.start
              rw [hv]
              exact List.getElem?_set_self hlt
            rw [hstarted] at h
            simp only [List.mem_singleton, Action.start.injEq] at h
            rcases h with hpre | hin
            · subst hpre
              refine ⟨a, { v with status := .running }, ?_, rfl, rfl, ?_⟩
              · exact startLoop_pres (s.start a) as a { v with status := Status.running } hstarted (by simp)
              · exact depsDone_pres s a v as hv hvp hdeps
            · exact ih (s.start a) hin
        · simp [startLoop, hcap, hready] at h ⊢
          exact ih s h
  have stepEvent_no_start : ∀ (s : State) (ev : Event) (n : Nat),
      Action.start n ∉ (stepEvent s ev).2 := by
    intro s ev n
    cases ev with
    | planAdded ts =>
      simp only [stepEvent]
      repeat' split
      all_goals simp
    | started n =>
      simp only [stepEvent]
      repeat' split
      all_goals simp
    | finished n ok tokens =>
      simp only [stepEvent]
      repeat' split
      all_goals simp
    | charged n =>
      simp only [stepEvent]; simp
    | rateLimited =>
      simp only [stepEvent]; simp
    | succeeded =>
      simp only [stepEvent]; split <;> simp
    | paused =>
      simp only [stepEvent]; simp
    | resumed =>
      simp only [stepEvent]; simp
    | stopped =>
      simp only [stepEvent]; simp
    | humanActive on =>
      simp only [stepEvent]; simp
  have step_start_origin : ∀ (s : State) (ev : Event) (n : Nat),
      Action.start n ∈ (step s ev).2 →
      let s1 := (stepEvent s ev).1
      (!s1.paused && !s1.stopped) = true ∧
        Action.start n ∈ (startLoop s1 (List.range s1.tasks.length)).2 := by
    intro s ev n h
    have hno := stepEvent_no_start s ev n
    by_cases hlive : (!(stepEvent s ev).1.paused && !(stepEvent s ev).1.stopped) = true
    · constructor
      · exact hlive
      · simp [step, hlive] at h
        split at h <;> split at h <;>
          (simp only [List.mem_append, List.mem_singleton] at h
           simp [hno] at h
           exact h)
    · simp [step, hlive] at h
      exact (hno h).elim
  intro b s ev n _hInv hstart
  obtain ⟨hlive, hmem⟩ := step_start_origin s ev n hstart
  obtain ⟨i, t, ht_i, ht_name, ht_status, ht_deps⟩ :=
    startLoop_start (stepEvent s ev).1 (List.range (stepEvent s ev).1.tasks.length) n hmem
  have htasks0 : (step s ev).1.tasks =
      (if (!(stepEvent s ev).1.paused && !(stepEvent s ev).1.stopped) then
         (startLoop (stepEvent s ev).1 (List.range (stepEvent s ev).1.tasks.length)).1.tasks
       else (stepEvent s ev).1.tasks) := by
    unfold step
    dsimp only
    repeat' split
    all_goals rfl
  have htasks : (step s ev).1.tasks =
      (startLoop (stepEvent s ev).1 (List.range (stepEvent s ev).1.tasks.length)).1.tasks := by
    simpa [hlive] using htasks0
  refine ⟨i, t, ?_, ht_name, ht_status, ?_⟩
  · rw [htasks]
    exact ht_i
  · simp only [State.depsDone, State.status, htasks]
    exact ht_deps

theorem start_within_capacity : Stmt.start_within_capacity := by
  have cap_start : ∀ (s : State) (i : Nat) (v : Slot), s.tasks[i]? = some v →
      (s.start i).running = s.running + 1 ∧ (s.start i).capacity = s.capacity := by
    intro s i v hv
    have hs : s.start i =
        { s with tasks := s.tasks.set i { v with status := Status.running },
                 started := s.started + 1, running := s.running + 1,
                 reserved := s.reserved + v.tokens } := by
      unfold State.start
      rw [hv]
    constructor
    · rw [hs]
    · rw [hs]; simp [State.capacity]
  have loop_le : ∀ (s : State) (is : List Nat),
      s.running ≤ s.capacity → (startLoop s is).1.running ≤ (startLoop s is).1.capacity := by
    intro s is
    induction is generalizing s with
    | nil =>
      intro hle
      simpa [startLoop] using hle
    | cons a as ih =>
      intro hle
      by_cases hcap : s.running ≥ s.capacity
      · simpa [startLoop, hcap] using hle
      · have hlt : s.running < s.capacity := Nat.lt_of_not_ge hcap
        by_cases hready : s.ready a = true
        · have hv : ∃ v, s.tasks[a]? = some v := by
            cases h : s.tasks[a]? with
            | none => simp [State.ready, h] at hready
            | some v => exact ⟨v, rfl⟩
          obtain ⟨v, hv⟩ := hv
          obtain ⟨hrun, hc⟩ := cap_start s a v hv
          have hle' : (s.start a).running ≤ (s.start a).capacity := by
            rw [hrun, hc]
            exact Nat.succ_le_of_lt hlt
          simpa [startLoop, hcap, hready] using ih (s.start a) hle'
        · simpa [startLoop, hcap, hready] using ih s hle
  have loop_start_le : ∀ (s : State) (is : List Nat),
      (∃ m, Action.start m ∈ (startLoop s is).2) → s.running ≤ s.capacity := by
    intro s is
    induction is generalizing s with
    | nil =>
      intro h
      obtain ⟨m, hm⟩ := h
      simp [startLoop] at hm
    | cons a as ih =>
      intro h
      by_cases hcap : s.running ≥ s.capacity
      · obtain ⟨m, hm⟩ := h
        simp [startLoop, hcap] at hm
      · exact Nat.le_of_lt (Nat.lt_of_not_ge hcap)
  have stepEvent_no_start : ∀ (s : State) (ev : Event) (n : Nat),
      Action.start n ∉ (stepEvent s ev).2 := by
    intro s ev n
    cases ev with
    | planAdded ts =>
      simp only [stepEvent]
      repeat' split
      all_goals simp
    | started n =>
      simp only [stepEvent]
      repeat' split
      all_goals simp
    | finished n ok tokens =>
      simp only [stepEvent]
      repeat' split
      all_goals simp
    | charged n =>
      simp only [stepEvent]; simp
    | rateLimited =>
      simp only [stepEvent]; simp
    | succeeded =>
      simp only [stepEvent]; split <;> simp
    | paused =>
      simp only [stepEvent]; simp
    | resumed =>
      simp only [stepEvent]; simp
    | stopped =>
      simp only [stepEvent]; simp
    | humanActive on =>
      simp only [stepEvent]; simp
  intro b s ev n _hInv hstart
  have hno := stepEvent_no_start s ev n
  by_cases hlive : (!(stepEvent s ev).1.paused && !(stepEvent s ev).1.stopped) = true
  · have hmem : Action.start n ∈
        (startLoop (stepEvent s ev).1 (List.range (stepEvent s ev).1.tasks.length)).2 := by
      simp [step, hlive] at hstart
      split at hstart <;> split at hstart <;>
        (simp only [List.mem_append, List.mem_singleton] at hstart
         simp [hno] at hstart
         exact hstart)
    have hs1le := loop_start_le (stepEvent s ev).1
      (List.range (stepEvent s ev).1.tasks.length) ⟨n, hmem⟩
    have hloop := loop_le (stepEvent s ev).1
      (List.range (stepEvent s ev).1.tasks.length) hs1le
    have hrun : (step s ev).1.running =
        (startLoop (stepEvent s ev).1 (List.range (stepEvent s ev).1.tasks.length)).1.running := by
      simp [step, hlive]
      split <;> rfl
    have hcap : (step s ev).1.capacity =
        (startLoop (stepEvent s ev).1 (List.range (stepEvent s ev).1.tasks.length)).1.capacity := by
      simp [step, hlive, State.capacity]
      split <;> rfl
    rw [hrun, hcap]
    exact hloop
  · simp [step, hlive] at hstart
    exact (hno hstart).elim

theorem terminal_is_final : Stmt.terminal_is_final := by
  intro s0 ev0 i0 t0 hi0 ht0
  have cancel_pres : ∀ (ts : List Slot) (i : Nat) (u : Slot),
      ts[i]? = some u → u.status ≠ Status.pending → (cancelOrphans ts)[i]? = some u := by
    intro ts i u hi hu
    unfold cancelOrphans
    -- fold over range preserves the entry
    have fold_pres : ∀ (l : List Nat) (ts : List Slot) (i : Nat) (u : Slot),
        ts[i]? = some u → u.status ≠ Status.pending →
        (l.foldl (fun ts j =>
          match ts[j]? with
          | none => ts
          | some t =>
            if t.status == Status.pending && t.after.any (fun j => match ts[j]? with
                 | some u => u.status == Status.failed || u.status == Status.cancelled
                 | none => false)
            then ts.set j { t with status := Status.cancelled } else ts) ts)[i]? = some u := by
      intro l ts i u hi hu
      induction l generalizing ts with
      | nil => exact hi
      | cons a as ih =>
        simp only [List.foldl_cons]
        apply ih
        split
        · exact hi
        · rename_i tk hk
          split
          · rename_i hd
            by_cases h : a = i
            · subst h
              exfalso
              have h1 : tk = u := by
                rw [hk] at hi
                exact Option.some.inj hi
              have h2 : tk.status = Status.pending := by
                have := hd
                simp only [Bool.and_eq_true] at this
                exact beq_iff_eq.mp this.1
              exact hu (h1 ▸ h2)
            · rw [List.getElem?_set_ne h]
              exact hi
          · exact hi
    exact fold_pres (List.range ts.length) ts i u hi hu
  have start_pres : ∀ (s : State) (a j : Nat) (v u : Slot),
      s.tasks[a]? = some v → v.status = Status.pending →
      s.tasks[j]? = some u → u.status ≠ Status.pending →
      (s.start a).tasks[j]? = some u := by
    intro s a j v u hva hv hj hu
    unfold State.start
    rw [hva]
    dsimp only
    by_cases h : a = j
    · subst h
      exfalso
      have h1 : v = u := by
        rw [hva] at hj
        exact Option.some.inj hj
      exact hu (h1 ▸ hv)
    · rw [List.getElem?_set_ne h]
      exact hj
  have startLoop_pres : ∀ (s : State) (is : List Nat) (j : Nat) (u : Slot),
      s.tasks[j]? = some u → u.status ≠ Status.pending →
      (startLoop s is).1.tasks[j]? = some u := by
    intro s is j u hj hu
    induction is generalizing s with
    | nil => simpa [startLoop] using hj
    | cons a as ih =>
      simp only [startLoop]
      split
      · exact hj
      · split
        · rename_i hr
          apply ih
          have h := hr
          unfold State.ready at h
          split at h
          · simp at h
          · rename_i v hv
            simp only [Bool.and_eq_true] at h
            exact start_pres s a j v u hv (beq_iff_eq.mp h.1.1.1) hj hu
        · exact ih s hj
  have event_pres : ∀ (s : State) (ev : Event) (i : Nat) (t : Slot),
      s.tasks[i]? = some t → terminal t.status = true →
      (stepEvent s ev).1.tasks[i]? = some t := by
    intro s ev
    cases ev with
    | planAdded ts =>
      intro i t hi ht
      have htne : t.status ≠ Status.pending := by
        intro h; rw [h] at ht; simp [terminal] at ht
      have add_pres : ∀ (s' : State), s.add ts = .ok s' → s'.tasks[i]? = some t := by
        intro s' h
        unfold State.add at h
        dsimp only at h
        split at h
        · simp at h
        · split at h
          · simp at h
          · split at h
            · simp at h
            · split at h
              · simp at h
              · cases h
                apply cancel_pres
                · rw [List.getElem?_append_left (List.getElem?_eq_some_iff.mp hi).1]
                  exact hi
                · exact htne
      simp only [stepEvent]
      split
      · rename_i s' hok
        exact add_pres s' hok
      · exact hi
    | started n =>
      intro i t hi ht
      have htne : t.status ≠ Status.pending := by
        intro h; rw [h] at ht; simp [terminal] at ht
      simp only [stepEvent]
      split
      · exact hi
      · rename_i a hfind
        split
        · exact hi
        · rename_i hstatus
          have hst : ∃ v, s.tasks[a]? = some v ∧ v.status = Status.pending := by
            unfold State.status at hstatus
            cases hh : s.tasks[a]? with
            | none => simp [hh] at hstatus
            | some v =>
              simp only [hh, Option.map_some] at hstatus
              exact ⟨v, rfl, Option.some.inj hstatus⟩
          obtain ⟨v, hva, hv⟩ := hst
          exact start_pres s a i v t hva hv hi htne
        · exact hi
    | finished n ok tokens =>
      intro i t hi ht
      have htrun : t.status ≠ Status.running := by
        intro h; rw [h] at ht; simp [terminal] at ht
      have htne : t.status ≠ Status.pending := by
        intro h; rw [h] at ht; simp [terminal] at ht
      simp only [stepEvent]
      split
      · exact hi
      · rename_i a hfind
        split
        · rename_i u hu
          split
          · rename_i hrun
            have hne : a ≠ i := by
              intro h
              subst h
              have h1 : u = t := by
                rw [hu] at hi
                exact Option.some.inj hi
              exact htrun (h1 ▸ hrun)
            have hgetset : ∀ st : Status, (s.tasks.set a { u with status := st })[i]? = some t := by
              intro st
              rw [List.getElem?_set_ne hne]
              exact hi
            split
            · dsimp only
              exact hgetset _
            · dsimp only
              exact cancel_pres _ _ _ (hgetset _) htne
          · exact hi
        · exact hi
    | charged n =>
      intro i t hi ht
      simp only [stepEvent]
      exact hi
    | rateLimited =>
      intro i t hi ht
      simp only [stepEvent]
      exact hi
    | succeeded =>
      intro i t hi ht
      simp only [stepEvent]
      split <;> exact hi
    | paused =>
      intro i t hi ht
      simp only [stepEvent]
      exact hi
    | resumed =>
      intro i t hi ht
      simp only [stepEvent]
      exact hi
    | stopped =>
      intro i t hi ht
      have htne : t.status ≠ Status.pending := by
        intro h; rw [h] at ht; simp [terminal] at ht
      have map_pres : ∀ (l : List Slot) (i : Nat) (u : Slot),
          l[i]? = some u → u.status ≠ Status.pending →
          (l.map (fun t => if t.status = Status.pending then { t with status := Status.cancelled } else t))[i]? =
            some u := by
        intro l i u hi hu
        rw [List.getElem?_map]
        rw [hi]
        simp only [Option.map_some]
        rw [ite_eq_right hu]
      simp only [stepEvent]
      exact map_pres s.tasks i t hi htne
    | humanActive on =>
      intro i t hi ht
      simp only [stepEvent]
      exact hi
  have htne : t0.status ≠ Status.pending := by
    intro h; rw [h] at ht0; simp [terminal] at ht0
  have h1 := event_pres s0 ev0 i0 t0 hi0 ht0
  have htasks : (step s0 ev0).1.tasks =
      (if (!(stepEvent s0 ev0).1.paused && !(stepEvent s0 ev0).1.stopped) then
         (startLoop (stepEvent s0 ev0).1 (List.range (stepEvent s0 ev0).1.tasks.length)).1.tasks
       else (stepEvent s0 ev0).1.tasks) := by
    unfold step
    dsimp only
    repeat' split
    all_goals rfl
  rw [htasks]
  split
  · exact startLoop_pres _ _ i0 t0 h1 htne
  · exact h1

/-- The live start and the replay start, as `sched_record_replay` needs them. -/
theorem record_replay_from_new (b : Budget) (evs : List Event)
    (hlive : ∀ ev ∈ evs, Stmt.LiveEvent ev) :
    let live := Stmt.record (State.new b) evs
    let rep := Stmt.replay (State.resuming b) live.2
    Stmt.sameCore live.1 rep.1 ∧ rep.1.paused = true ∧ (∀ n, Action.start n ∉ rep.2) ∧
      Stmt.Inv b live.1 ∧ live.1.paused = false ∧
      (live.1.stopped = true ∨ ∀ i, live.1.ready i = false) :=
  sched_record_replay b evs (State.new b) (State.resuming b) (inv_new b) rfl rfl rfl
    (Or.inr fun i => by simp [State.ready, State.new, State.withPaused]) hlive

theorem replay_reproduces_live : Stmt.replay_reproduces_live := by
  intro b evs hlive
  obtain ⟨hc, -, hno, -⟩ := record_replay_from_new b evs hlive
  refine ⟨?_, hno⟩
  rw [hc]
  rfl

theorem resume_idempotent : Stmt.resume_idempotent := by
  intro b evs hlive
  obtain ⟨hc, -, -, -, -, hsat⟩ := record_replay_from_new b evs hlive
  exact sched_resume_noop _ _ hc hsat

end Log10.Proof
