import Log10.Model.Core

/-! Grants, the boundary ports, and the attention queue: crates/log10-kernel/src/grant.rs,
seal.rs and attention.rs. Cards are flattened into their instances (a card is the instances
with one `req`); the verdict join on coalescing is not modelled (the first verdict is kept). -/

namespace Log10

-- mirrors crates/log10-kernel/src/grant.rs:Grant (tool, Touch, argument hash). Equal to the
-- subject's instance key, which is a hash of the same parts.
structure Grant where
  tool : Name
  target : Name
  cls : Class
  hash : Nat
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/grant.rs:Grant::mint (crate-private)
def mint (s : Subject) : Grant := ⟨s.tool, s.target, s.cls, s.hash⟩

-- mirrors crates/log10-kernel/src/grant.rs:Grant::redeem
def Grant.redeem (g : Grant) (s : Subject) : Bool := g == mint s

-- mirrors crates/log10-kernel/src/grant.rs:authorize
def authorize (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate) : Option Grant :=
  if (decideTouch s rs ls m).decision == .allow then some (mint s) else none

-- mirrors crates/log10-host/src/host.rs:nested_call and authorize_with (may_ask = false)
def authorizeNested (waits : Bool) (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate) :
    Option Grant :=
  if waits || inside s.target then none else authorize s rs ls m

-- mirrors crates/log10-host/src/host.rs:serving and nested_call (in-flight label fold)
def stepNested (waits : Bool) (s : Subject) (out : Labels) (rs : Rules) (ls : Labels)
    (m : Mandate) : Option (Grant × Labels) :=
  (authorizeNested waits s rs ls m).map fun g => (g, ls ++ (externalLabel :: out))

-- A port spends one grant that redeems for its call (the Grant is taken by value).
def takeGrant : List Grant → Subject → Option (List Grant)
  | [], _ => none
  | g :: gs, s => if g.redeem s then some gs else (takeGrant gs s).map (g :: ·)

-- The Host's outside-the-cell calls, in order, each through a port.
def runPorts : List Grant → List Subject → Option (List Grant)
  | gs, [] => some gs
  | gs, s :: ss => match takeGrant gs s with
    | none => none
    | some gs' => runPorts gs' ss

-- mirrors crates/log10-proto/src/lib.rs:Scope
inductive Scope
  | once | session | run | always
  deriving DecidableEq, Repr

-- mirrors crates/log10-proto/src/lib.rs:Choice
inductive Choice
  | allow | deny
  deriving DecidableEq, Repr

-- mirrors crates/log10-proto/src/entry.rs:By (an Operator with a role, or the reviewer)
inductive By
  | operator (role : Nat)
  | reviewer
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/seal.rs:Answer (`inst` is the instance key)
structure Answer where
  who : By
  req : Nat
  inst : Grant
  choice : Choice
  scope : Scope
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/seal.rs:Reviewer::answer (always once)
def reviewerAnswer (req : Nat) (inst : Grant) (c : Choice) : Answer := ⟨.reviewer, req, inst, c, .once⟩

-- mirrors crates/log10-proto/src/lib.rs:ScopeKey
structure ScopeKey where
  tool : Name
  target : Name
  cls : Class
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/key.rs:Subject::scope
def Subject.scope (s : Subject) : ScopeKey := ⟨s.tool, s.target, s.cls⟩

-- mirrors crates/log10-kernel/src/seal.rs:AnswerRule::new
def answerRule (k : ScopeKey) (ls : Labels) (c : Choice) : Rule :=
  ⟨.exact k.tool, .exact k.target, k.cls, [], ls, [], match c with
    | .allow => .allow
    | .deny => .deny⟩

-- mirrors crates/log10-kernel/src/attention.rs:Instance (with its card's req, root and labels)
structure Inst where
  req : Nat
  root : Nat
  labels : Labels
  subj : Subject
  verdict : Verdict
  waiters : List Nat
  deriving DecidableEq, Repr

abbrev Queue := List Inst

-- mirrors crates/log10-kernel/src/attention.rs:scopes
def offered (v : Verdict) : List Scope :=
  if v.floor || v.roles.isSome then [.once] else [.once, .session, .run, .always]

-- mirrors crates/log10-kernel/src/attention.rs:Attention::answer (who may answer)
def allowedBy (v : Verdict) : By → Bool
  | .reviewer => v.decision == .ask
  | .operator r => match v.roles with
    | none => true
    | some rs => rs.contains r

def sameCard (root : Nat) (k : ScopeKey) (ls : Labels) (i : Inst) : Bool :=
  i.root == root && i.subj.scope == k && i.labels == ls

-- mirrors crates/log10-kernel/src/attention.rs:Attention::ask
def ask (q : Queue) (req root waiter : Nat) (s : Subject) (ls : Labels) (v : Verdict) : Queue :=
  if !(v.decision == .ask || v.decision == .askHuman) then q
  else
    let same := fun i : Inst => sameCard root s.scope ls i && mint i.subj == mint s
    if q.any same then q.map fun i => if same i then { i with waiters := i.waiters ++ [waiter] } else i
    else
      let r := match q.find? (sameCard root s.scope ls) with
        | some i => i.req
        | none => req
      q ++ [⟨r, root, ls, s, v, [waiter]⟩]

-- mirrors crates/log10-kernel/src/attention.rs:Resolved (`rest`: the queue afterwards)
structure Resolved where
  waiters : List Nat
  grants : List Grant
  rule : Option Rule
  rest : Queue
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/attention.rs:Attention::answer
def answer (q : Queue) (a : Answer) : Option Resolved :=
  let hit := fun i : Inst => i.req == a.req && mint i.subj == a.inst
  match q.find? hit with
  | none => none
  | some i =>
    if (offered i.verdict).contains a.scope && allowedBy i.verdict a.who then
      some { waiters := i.waiters,
             grants := if a.choice == .allow then i.waiters.map fun _ => mint i.subj else [],
             rule := if a.scope == .once then none
               else some (answerRule i.subj.scope i.labels a.choice),
             rest := q.filter fun j => !hit j }
    else none

end Log10
