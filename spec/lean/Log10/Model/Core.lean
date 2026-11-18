/-! The v2 kernel's decision (spec/v2/design.md §3.3, §3.5): crates/log10-proto and
crates/log10-kernel/src/decide.rs.

Model choices (shared by every file):
* a name (tool, target) is a list of `Nat` segments, already normalised (`key::normal_name`). A
  target's first segment is its namespace: `0` = `cell:` (inside), `1` = `config:` (the floor).
  A prefix pattern covers a name when it is a segment prefix (`List.isPrefixOf`): this is the
  boundary rule of `key::under`. The explicit `*.` host labels of `key::covers` are not modelled.
* labels, roles and argument facts are `Nat` ids; label `0` is `private`. An argument condition
  is a fact the subject's arguments satisfy: a rule's `args` hold when all are among `facts`.
* hashes (instance keys, argument hashes) are injective: blake3 is assumed collision-free.
* integers are `Nat`: Rust's saturating adds are assumed never to saturate. -/

namespace Log10

abbrev Name := List Nat
abbrev Labels := List Nat

-- `a ⊆ b` on id lists (`Labels::is_subset`, `BTreeSet::is_subset`)
def subset (a b : List Nat) : Bool := a.all (b.contains ·)

-- mirrors crates/log10-proto/src/lib.rs:Class (derived Ord)
inductive Class
  | read | change | commit
  deriving DecidableEq, Repr

def Class.rank : Class → Nat
  | .read => 0
  | .change => 1
  | .commit => 2

-- mirrors crates/log10-proto/src/lib.rs:Mode
inductive Mode
  | readOnly | normal | full
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/decide.rs:strictness
def strictness : Mode → Nat
  | .full => 0
  | .normal => 1
  | .readOnly => 2

-- mirrors crates/log10-proto/src/lib.rs:Permit (derived Ord; the join is `max`)
inductive Permit
  | allow | ask | deny
  deriving DecidableEq, Repr

def Permit.rank : Permit → Nat
  | .allow => 0
  | .ask => 1
  | .deny => 2

def Permit.join (a b : Permit) : Permit := if a.rank ≤ b.rank then b else a

-- mirrors crates/log10-kernel/src/decide.rs:Decision (derived Ord; the join is `max`)
inductive Decision
  | allow | ask | askHuman | deny
  deriving DecidableEq, Repr

def Decision.rank : Decision → Nat
  | .allow => 0
  | .ask => 1
  | .askHuman => 2
  | .deny => 3

instance : LE Decision := ⟨fun a b => a.rank ≤ b.rank⟩

instance (a b : Decision) : Decidable (a ≤ b) := inferInstanceAs (Decidable (a.rank ≤ b.rank))

def Decision.join (a b : Decision) : Decision := if a.rank ≤ b.rank then b else a

-- mirrors crates/log10-kernel/src/decide.rs:From<Permit> for Decision
def Permit.toDecision : Permit → Decision
  | .allow => .allow
  | .ask => .ask
  | .deny => .deny

-- mirrors crates/log10-proto/src/lib.rs:Target::domain (`cell:` is the only inside)
def inside (t : Name) : Bool := t.head? == some 0

-- mirrors crates/log10-kernel/src/decide.rs:floor (`config:`)
def floor (t : Name) : Bool := t.head? == some 1

-- the label id of `private` (crates/log10-proto/src/lib.rs:PRIVATE)
def privateLabel : Nat := 0

-- the label id of `external` (crates/log10-proto/src/lib.rs:EXTERNAL)
def externalLabel : Nat := 1

-- mirrors crates/log10-proto/src/lib.rs:Pattern
inductive Pattern
  | any
  | pre (p : Name)
  | exact (n : Name)
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/decide.rs:name_matches (with key::under)
def Pattern.covers : Pattern → Name → Bool
  | .any, _ => true
  | .pre p, s => p.isPrefixOf s
  | .exact n, s => n == s

-- mirrors crates/log10-kernel/src/decide.rs:spec (one pattern)
def Pattern.spec : Pattern → List Nat
  | .any => [0, 0]
  | .pre p => [1, p.length]
  | .exact n => [2, n.length]

-- mirrors crates/log10-proto/src/lib.rs:Rule (`cls` is the class ceiling)
structure Rule where
  tool : Pattern
  target : Pattern
  cls : Class
  args : List Nat
  labels : Labels
  roles : List Nat
  value : Permit
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/key.rs:Subject (`facts`: the argument conditions the
-- arguments satisfy; `hash`: the normalised argument hash)
structure Subject where
  tool : Name
  target : Name
  cls : Class
  facts : List Nat
  hash : Nat
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/decide.rs:matches and covers_touch: an allow's class is a
-- ceiling, an ask's or deny's a lower bound. (Ports, the `net:` form of a web origin and
-- unjudged conditions are not modelled: names carry no port, facts are always judged.)
def Rule.matches (r : Rule) (s : Subject) : Bool :=
  r.tool.covers s.tool && r.target.covers s.target
    && (if r.value == .allow then decide (s.cls.rank ≤ r.cls.rank)
        else decide (r.cls.rank ≤ s.cls.rank))
    && subset r.args s.facts

-- mirrors crates/log10-kernel/src/decide.rs:spec (compared lexicographically)
def Rule.spec (r : Rule) : List Nat := r.target.spec ++ r.tool.spec ++ [r.args.length]

-- the derived lexicographic `Ord` of the Rust tuple
def lexLe : List Nat → List Nat → Bool
  | [], _ => true
  | _ :: _, [] => false
  | a :: as, b :: bs => decide (a < b) || (a == b && lexLe as bs)

-- mirrors crates/log10-kernel/src/decide.rs:Rules (the source is the slot)
structure Rules where
  developer : List Rule
  operator : List Rule
  answers : List Rule
  project : List Rule
  votes : List Rule
  labelRules : List Rule
  restricted : List (Nat × List Pattern)
  deriving DecidableEq, Repr

-- mirrors crates/log10-proto/src/lib.rs:View
structure View where
  workspace : Nat
  hidden : List Nat
  readonly : List Nat
  labelled : List (Nat × Labels)
  deriving DecidableEq, Repr

-- mirrors crates/log10-proto/src/lib.rs:Budget (`cost` = cost_micros, `deadline` = deadline_ms)
structure Budget where
  tokens : Nat
  cost : Nat
  deadline : Option Nat
  agents : Nat
  concurrency : Nat
  writers : Nat
  questions : Nat
  deriving DecidableEq, Repr

-- mirrors crates/log10-proto/src/lib.rs:Mandate (`rules` only tighten)
structure Mandate where
  view : View
  mode : Mode
  rules : List Rule
  budget : Budget
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/decide.rs:layer
def layer (rules : List Rule) (s : Subject) (ls : Labels) : Option (Permit × List Rule) :=
  let hits := rules.filter fun r => r.matches s && (r.value != .allow || subset ls r.labels)
  match hits with
  | [] => none
  | h :: t =>
    let top := t.foldl (fun m r => if lexLe m r.spec then r.spec else m) h.spec
    let win := hits.filter (·.spec == top)
    let v := win.foldl (fun v r => v.join r.value) .allow
    some (v, win.filter (·.value == v))

-- mirrors crates/log10-kernel/src/decide.rs:base (the mode table)
def base (m : Mode) (s : Subject) : Permit :=
  if inside s.target then .allow
  else match m, s.cls with
    | .full, _ => .allow
    | _, .read => .ask
    | .normal, _ => .ask
    | .readOnly, _ => .deny

-- mirrors crates/log10-kernel/src/decide.rs:meet
def meet : Option (List Nat) → Option (List Nat) → Option (List Nat)
  | some a, some b => some (a.filter (b.contains ·))
  | a, none => a
  | none, b => b

-- mirrors crates/log10-kernel/src/decide.rs:roles_of
def rolesOf (r : Rule) : Option (List Nat) :=
  if r.value == .ask && !r.roles.isEmpty then some r.roles else none

-- mirrors crates/log10-kernel/src/decide.rs:Verdict (without `used`)
structure Verdict where
  decision : Decision
  roles : Option (List Nat)
  floor : Bool
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/decide.rs:finish
def finish (d : Decision) (roles : Option (List Nat)) (fl : Bool) : Verdict :=
  let asks := d == .ask || d == .askHuman
  match (if asks then roles else none) with
  | none => ⟨d, none, fl⟩
  | some [] => ⟨.deny, none, fl⟩
  | some rs => ⟨d.join .askHuman, some rs, fl⟩

-- mirrors crates/log10-kernel/src/decide.rs:restricted_hit
def restrictedHit (rs : Rules) (ls : Labels) (t : Name) : Bool :=
  ls.any fun l =>
    let decl := rs.restricted.filter (·.1 == l)
    (l == privateLabel || !decl.isEmpty) && !(decl.any fun d => d.2.any (·.covers t))

-- mirrors crates/log10-kernel/src/decide.rs:decide (step 3: a later layer replaces an earlier)
def replaceBy (acc : Option (Permit × List Rule)) : Option (Permit × List Rule) →
    Option (Permit × List Rule)
  | some x => some x
  | none => acc

-- mirrors crates/log10-kernel/src/decide.rs:decide (steps 1 to 5)
def decideLoose (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate) :
    Decision × Option (List Nat) :=
  let dev := layer rs.developer s ls
  let devDeny := match dev with
    | some (.deny, _) => true
    | _ => false
  if floor s.target then (if devDeny then .deny else .askHuman, none)
  else
    let top := if devDeny then dev
      else replaceBy (replaceBy dev (layer rs.operator s ls)) (layer rs.answers s ls)
    let p := match top with
      | some (v, _) => v
      | none => base m.mode s
    let roles := match top with
      | some (_, w) => w.foldl (fun a r => meet a (rolesOf r)) none
      | none => none
    let p := if m.mode == .readOnly && s.cls != .read then .deny else p
    let d := p.toDecision
    (if restrictedHit rs ls s.target then d.join .askHuman else d, roles)

-- mirrors crates/log10-kernel/src/decide.rs:decide (step 6: the tightening rules)
def tight (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate) : List Rule :=
  (rs.project ++ rs.votes ++ rs.labelRules ++ m.rules).filter fun r =>
    subset r.labels ls && r.matches s

-- mirrors crates/log10-kernel/src/decide.rs:decide
def decideTouch (s : Subject) (rs : Rules) (ls : Labels) (m : Mandate) : Verdict :=
  let (d, roles) := decideLoose s rs ls m
  let ts := tight s rs ls m
  finish (ts.foldl (fun d r => d.join r.value.toDecision) d)
    (ts.foldl (fun a r => meet a (rolesOf r)) roles) (floor s.target)

end Log10
