import Log10.Model.Core

/-! Grants and the attention queue. -/

namespace Log10

-- mirrors crates/log10-kernel/src/grant.rs:Grant (linearity comes from Rust's move semantics;
-- the model makes consumption explicit in `spend`)
structure Grant where
  key : Effect
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/grant.rs:authorize
def authorize (e : Effect) (p : Policy) (t : Taint) : Except Decision Grant :=
  match decision e p t with
  | .allow => .ok ⟨e.key⟩
  | d => .error d

-- mirrors crates/log10-proto/src/lib.rs:Choice
inductive Choice
  | allow | deny
  deriving DecidableEq, Repr

-- mirrors crates/log10-proto/src/lib.rs:Scope
inductive Scope
  | once | run | always
  deriving DecidableEq, Repr

-- mirrors crates/log10-proto/src/lib.rs:Answer
structure Answer where
  request : Nat
  choice : Choice
  scope : Scope
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/grant.rs:from_answer
def fromAnswer (e key : Effect) (a : Answer) : Option Grant :=
  if a.choice = .allow ∧ e.key = key then some ⟨e.key⟩ else none

-- mirrors crates/log10-kernel/src/grant.rs:Grant::redeem
def Grant.redeem (g : Grant) (e : Effect) : Bool := e.key == g.key

-- mirrors crates/log10-kernel/src/grant.rs:Grant::redeem (`self` is moved: the grant is gone)
def spend : List Grant → Effect → Option (List Grant)
  | [], _ => none
  | g :: gs, e => if g.redeem e then some gs else (spend gs e).map (g :: ·)

-- mirrors the Host's boundary ports, which take a Grant by value for every effect
def runEffects : List Grant → List Effect → Option (List Grant)
  | gs, [] => some gs
  | gs, e :: es => match spend gs e with
    | none => none
    | some gs' => runEffects gs' es

-- mirrors crates/log10-kernel/src/attention.rs:Item (summary dropped)
structure Item where
  request : Nat
  effect : Effect
  root : Nat
  waiters : List Nat
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/attention.rs:Attention
abbrev Attention := List Item

-- mirrors crates/log10-kernel/src/attention.rs:Attention::ask (the in-place `find` + push)
def askJoin (effect : Effect) (root waiter : Nat) : Attention → Option (Attention × Nat)
  | [] => none
  | it :: rest =>
    if it.root = root ∧ it.effect.key = effect.key then
      some ({ it with waiters := it.waiters ++ [waiter] } :: rest, it.request)
    else (askJoin effect root waiter rest).map fun (r, id) => (it :: r, id)

-- mirrors crates/log10-kernel/src/attention.rs:Attention::ask (`none` = DuplicateRequest: a new
-- card whose id is already on the queue)
def ask (att : Attention) (request : Nat) (effect : Effect) (root waiter : Nat) :
    Option (Attention × Nat) :=
  match askJoin effect root waiter att with
  | some r => some r
  | none =>
    if att.any (·.request == request) then none
    else some (att ++ [⟨request, effect, root, [waiter]⟩], request)

-- mirrors crates/log10-kernel/src/attention.rs:scopes
def scopes (e : Effect) : List Scope :=
  if e.humanOnly then [.once] else [.once, .run, .always]

-- mirrors crates/log10-kernel/src/attention.rs:Resolved
structure Resolved where
  item : Item
  grants : List Grant
  rule : Option Rule

-- mirrors crates/log10-kernel/src/attention.rs:AnswerError
inductive AnswerError
  | unknown | notOffered
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/attention.rs:Attention::answer (returns the remaining queue)
def answer (att : Attention) (a : Answer) : Except AnswerError (Attention × Resolved) :=
  match att.findIdx? (·.request == a.request) with
  | none => .error .unknown
  | some i =>
    match att[i]? with
    | none => .error .unknown
    | some it =>
      if a.scope ∈ scopes it.effect then
        let key := it.effect.key
        let grants := it.waiters.filterMap fun _ => fromAnswer it.effect key a
        let d : Decision := if a.choice = .allow then .allow else .deny
        let rule := if a.scope ≠ .once then some ⟨.human, .key key, d⟩ else none
        .ok (att.eraseIdx i, ⟨it, grants, rule⟩)
      else .error .notOffered

end Log10
