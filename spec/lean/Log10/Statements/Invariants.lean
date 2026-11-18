import Log10.Model.Grant
import Log10.Model.Mandate
import Log10.Model.Project
import Log10.Model.Batch
import Log10.Model.Sched
import Log10.Model.Brief

/-! FROZEN. The twelve invariants of spec/v2/design.md §6, over the v2 kernel model.
Every `def NAME : Prop` here needs `theorem Log10.Proof.NAME : Log10.Stmt.NAME` in
Log10/Proofs. -/

namespace Log10.Stmt
open Log10

/-- Inv 1: every call through a port spends one unused grant bound to its tool, Touch and
arguments, so no subject crosses the boundary more often than grants for it were made. -/
def effects_bounded_by_grants : Prop :=
  ∀ (gs rest : List Grant) (ss : List Subject), runPorts gs ss = some rest →
    ∀ g : Grant, ss.countP (fun s => mint s == g) + rest.countP (· == g) = gs.countP (· == g)

/-- Inv 1: a grant redeems exactly the subject it was made for. -/
def redeem_iff_same_subject : Prop :=
  ∀ (s t : Subject), (mint s).redeem t = true ↔ mint s = mint t

/-- Inv 2: `authorize` makes a grant only when `decide` allows, and only for its subject. -/
def authorize_only_on_allow : Prop :=
  ∀ (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate) (g : Grant),
    authorize s rs ls m = some g → (decideTouch s rs ls m).decision = .allow ∧ g = mint s

/-- Inv 2: an answer makes grants only when it allows, only for the instance it answers. -/
def answer_grants_only_on_allow : Prop :=
  ∀ (q : Queue) (a : Answer) (r : Resolved), answer q a = some r → ∀ g ∈ r.grants,
    a.choice = .allow ∧ g = a.inst ∧ ∃ i ∈ q, i.req = a.req ∧ mint i.subj = a.inst

/-- Inv 2 (with §3.4): a nested `tool` call from a command grants only when the tool does not
wait, touches outside the cell, and `decide` allows (it never asks). -/
def nested_only_outside_allow : Prop :=
  ∀ (waits : Bool) (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate) (g : Grant),
    authorizeNested waits s rs ls m = some g →
      waits = false ∧ inside s.target = false ∧
        (decideTouch s rs ls m).decision = .allow ∧ g = mint s

/-- Inv 3 & 7 (with §3.4): after a nested `tool` call succeeds in a command, the command's
active labels grow (with `external` and the call's output labels) and never loosen the next
decision in the same command. -/
def nested_labels_tighten_next : Prop :=
  ∀ (waits : Bool) (s next : Subject) (out : Labels) (rs : Rules) (ls ls' : Labels)
    (m : Mandate) (g : Grant),
    stepNested waits s out rs ls m = some (g, ls') →
      subset ls ls' = true ∧ externalLabel ∈ ls' ∧ subset out ls' = true ∧
        (decideTouch next rs ls m).decision ≤ (decideTouch next rs ls' m).decision

/-- Inv 2: a reviewer's answer never goes beyond the one call (it adds no rule). -/
def reviewer_answer_is_once : Prop :=
  ∀ (q : Queue) (req : Nat) (inst : Grant) (c : Choice) (r : Resolved),
    answer q (reviewerAnswer req inst c) = some r → r.rule = none

/-- Inv 3: project rules, extension votes and label rules, however many are added, never
loosen any decision. -/
def tightening_never_loosens : Prop :=
  ∀ (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate) (p v l : List Rule),
    (decideTouch s rs ls m).decision ≤
      (decideTouch s { rs with project := rs.project ++ p, votes := rs.votes ++ v,
                               labelRules := rs.labelRules ++ l } ls m).decision

/-- Inv 3: a developer deny is never replaced. -/
def developer_deny_final : Prop :=
  ∀ (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate) (w : List Rule),
    layer rs.developer s ls = some (.deny, w) → (decideTouch s rs ls m).decision = .deny

/-- Inv 3 (with §3.3): a label entering the context never loosens a decision; the allows
given before it stop. -/
def more_labels_never_loosen : Prop :=
  ∀ (s : Subject) (rs : Rules) (a b : Labels) (m : Mandate),
    (decideTouch s rs a m).decision ≤ (decideTouch s rs (a ++ b) m).decision

/-- Inv 4: except at a Fold, appending an entry only extends the projection. -/
def project_prefix : Prop :=
  ∀ (es : List Entry) (e : Entry), (∀ t, e ≠ .fold t) → project es <+: project (es ++ [e])

/-- Inv 5: every mandate of a lineage is within its root's. -/
def lineage_le_root : Prop :=
  ∀ (root m : Mandate) (reqs : List Mandate), lineage root reqs = some m → m.le root = true

/-- Inv 6: in every reachable state (live or replayed) the true spend is within the token and
cost budgets or the run is stopped; writers and the concurrency limit stay within the budget. -/
def budget_never_exceeded : Prop :=
  ∀ (b : Budget) (replay : Bool) (evs : List Event),
    let s := run (if replay then State.resuming b else State.new b) evs
    ((s.spent ≤ b.tokens ∧ s.spentCost ≤ b.cost) ∨ s.stopped = true) ∧
      s.writersRunning ≤ b.writers ∧ s.limit ≤ b.concurrency

/-- Inv 6: nothing starts (and so nothing is reserved) beyond the budget: after a step that
starts a task, spent plus reserved is within the token and cost budgets. -/
def starts_within_budget : Prop :=
  ∀ (b : Budget) (replay : Bool) (evs : List Event) (e : Event) (n : Nat),
    let s := (step (run (if replay then State.resuming b else State.new b) evs) e)
    Action.start n ∈ s.2 →
      s.1.spent + s.1.reserved ≤ b.tokens ∧ s.1.spentCost + s.1.reservedCost ≤ b.cost

/-- Inv 7: labels only grow along a log (a Fold included). -/
def labels_monotone : Prop :=
  ∀ l l' : List Entry, subset (labelsOf l) (labelsOf (l ++ l')) = true

/-- Inv 7: a child's report brings all the child's labels into the parent's context. -/
def child_labels_inherited : Prop :=
  ∀ (parent child : List Entry) (text : Nat),
    subset (labelsOf child) (labelsOf (parent ++ [report child text])) = true

/-- Inv 8: an outside touch is allowed only by a full-access base (the Operator's choice) or an
allow rule (developer, Operator rule or Operator answer) valid under the current labels. -/
def outside_allow_needs_rule : Prop :=
  ∀ (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate),
    inside s.target = false → (decideTouch s rs ls m).decision = .allow →
      m.mode = .full ∨ ∃ r ∈ rs.developer ++ rs.operator ++ rs.answers,
        r.value = .allow ∧ r.matches s = true ∧ subset ls r.labels = true

/-- Inv 9: with a restricted label whose allow table does not list the target, every mode asks
a human at least. -/
def restricted_needs_human : Prop :=
  ∀ (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate),
    restrictedHit rs ls s.target = true → Decision.askHuman ≤ (decideTouch s rs ls m).decision

/-- Inv 10: the groups are an order-keeping partition of the calls (results are committed in
this order whatever order they finish in). -/
def plan_partitions_in_order : Prop :=
  ∀ cs : List (List Touch), (plan cs).flatten = cs ∧ ∀ g ∈ plan cs, g ≠ []

/-- Inv 10: no group holds two clashing calls, so never two changes of one target. -/
def plan_no_clash_in_group : Prop :=
  ∀ cs : List (List Touch), ∀ g ∈ plan cs, g.Pairwise fun a b => conflicts [a] b = false

/-- Inv 11: an answer gives grants only for its own instance key and leaves every other
request waiting. -/
def answer_reaches_only_its_instance : Prop :=
  ∀ (q : Queue) (a : Answer) (r : Resolved), answer q a = some r →
    (∀ g ∈ r.grants, g = a.inst) ∧
      r.rest = q.filter fun j => !(j.req == a.req && mint j.subj == a.inst)

/-- Inv 11: a scoped answer adds a rule for exactly its scope key, under the card's labels. -/
def answer_rule_is_its_scope_key : Prop :=
  ∀ (q : Queue) (a : Answer) (r : Resolved) (rule : Rule), answer q a = some r →
    r.rule = some rule →
      ∃ i ∈ q, mint i.subj = a.inst ∧ rule = answerRule i.subj.scope i.labels a.choice

/-- Inv 12: an episode built from its only inputs stays within the bound. -/
def episode_bounded : Prop := ∀ p : Present, (episode p).len ≤ briefBound

/-- Inv 12: an episode starts with every label of the trigger, exchange, runs and schedules put into it. -/
def episode_keeps_labels : Prop :=
  ∀ (p : Present), ∀ x ∈ [p.trigger, p.exchange] ++ p.runs ++ p.schedules,
    subset x.labels (episode p).labels = true

end Log10.Stmt
