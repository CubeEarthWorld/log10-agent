import Log10.Model.Grant
import Log10.Model.Project

/-! FROZEN. Invariants 1 (no effect without an unused Grant) and 8 (a batched answer reaches only
its own (key, root)) of spec/design.md §5, plus the restart rule of §3.3. -/

namespace Log10.Stmt
open Log10

/-- Inv 1: `authorize` mints a grant only on Allow, bound to the effect's key. -/
def authorize_only_on_allow : Prop :=
  ∀ (e : Effect) (p : Policy) (t : Taint) (g : Grant),
    authorize e p t = .ok g → decision e p t = .allow ∧ g.key = e.key

/-- Inv 1: an answer mints a grant only for Allow and only for the pending request's key. -/
def answer_grant_only_on_allow : Prop :=
  ∀ (e k : Effect) (a : Answer) (g : Grant),
    fromAnswer e k a = some g → a.choice = .allow ∧ e.key = k ∧ g.key = k

/-- Inv 1: a grant redeems exactly the effects with its key. -/
def redeem_iff_key : Prop :=
  ∀ (g : Grant) (e : Effect), g.redeem e = true ↔ g.key = e.key

/-- Inv 1: running effects through the boundary consumes one matching grant each, so no key
crosses the boundary more often than grants for it were issued. -/
def effects_bounded_by_grants : Prop :=
  ∀ (gs rest : List Grant) (es : List Effect), runEffects gs es = some rest →
    ∀ k : Effect, es.countP (·.key == k) + rest.countP (·.key == k) = gs.countP (·.key == k)

/-- Inv 1 (restart rule): only declared reads are retried. -/
def recover_retries_only_reads : Prop :=
  ∀ (es : List Entry) (acc : Nat → Access) (c : Nat),
    (c, Recovery.retry) ∈ recover es acc → acc c = .read

/-- Inv 1 (restart rule): every call without a Result is reported, and nothing else. -/
def recover_exactly_unanswered : Prop :=
  ∀ (es : List Entry) (acc : Nat → Access) (c : Nat),
    (∃ r, (c, r) ∈ recover es acc) ↔ (c ∈ callIds es ∧ c ∉ resultIds es)

/-- One `Attention::ask` call: (request id, effect, run root, waiting session). -/
structure AskCall where
  request : Nat
  effect : Effect
  root : Nat
  waiter : Nat

/-- One ask on (queue, accepted asks): a refused ask (duplicate id) changes neither. -/
def askStep (acc : Attention × List AskCall) (q : AskCall) : Attention × List AskCall :=
  match ask acc.1 q.request q.effect q.root q.waiter with
  | some (att, _) => (att, acc.2 ++ [q])
  | none => acc

/-- The queue after a sequence of asks from empty, and the asks it accepted. -/
def askAll (qs : List AskCall) : Attention × List AskCall :=
  qs.foldl askStep ([], [])

/-- Inv 8: the answered card's waiters are exactly the accepted askers with the same
(key, root), in order. -/
def answer_reaches_same_key_and_root : Prop :=
  ∀ (qs : List AskCall) (a : Answer) (rest : Attention) (r : Resolved),
    answer (askAll qs).1 a = .ok (rest, r) →
      r.item.waiters = ((askAll qs).2.filter fun q =>
        q.effect.key == r.item.effect.key && q.root == r.item.root).map (·.waiter)

/-- Inv 8: answering removes only the answered card; every other card stays. -/
def answer_leaves_other_cards : Prop :=
  ∀ (att rest : Attention) (a : Answer) (r : Resolved), answer att a = .ok (rest, r) →
    rest.length + 1 = att.length ∧ ∀ it ∈ att, it ≠ r.item → it ∈ rest

/-- Inv 8 (and 1): the grants of an answer carry the card's key, one per waiter on Allow, none
on Deny. -/
def answer_grants_match_card : Prop :=
  ∀ (att rest : Attention) (a : Answer) (r : Resolved), answer att a = .ok (rest, r) →
    r.item.request = a.request ∧ (∀ g ∈ r.grants, g.key = r.item.effect.key) ∧
    r.grants.length = (if a.choice = .allow then r.item.waiters.length else 0)

/-- Inv 2/8: a wider-scope answer records only a human rule keyed to the card's effect, and
Escalate/Config never get one (they offer only Once). -/
def answer_rule_is_human_and_keyed : Prop :=
  ∀ (att rest : Attention) (a : Answer) (r : Resolved), answer att a = .ok (rest, r) →
    (∀ ru, r.rule = some ru → ru.origin = .human ∧ ru.target = .key r.item.effect.key) ∧
    (r.item.effect.humanOnly = true → r.rule = none)

end Log10.Stmt
