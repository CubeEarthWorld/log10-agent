/-! Decisions, effects, policy, taint and entries of crates/log10-kernel.

Model choices (shared by every file):
* strings (hosts, paths, commands, digests, names, call ids, session ids) are `Nat` ids that are
  already normalised; `Effect.key` is the effect without its Host-derived flags, i.e. blake3 is
  assumed collision-free (policy.rs test `keys_collide_only_for_the_same_identity`);
* integers are `Nat`: Rust's saturating u32/u64 adds are assumed never to saturate. -/

namespace Log10

-- mirrors crates/log10-proto/src/lib.rs:Mode
inductive Mode
  | readOnly | auto | fullAccess
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/policy.rs:strictness
def strictness : Mode → Nat
  | .fullAccess => 0
  | .auto => 1
  | .readOnly => 2

-- mirrors crates/log10-kernel/src/policy.rs:Decision (derived Ord: Allow < Ask < Deny)
inductive Decision
  | allow | ask | deny
  deriving DecidableEq, Repr

namespace Decision

-- mirrors crates/log10-kernel/src/policy.rs:Decision (discriminant order)
def rank : Decision → Nat
  | allow => 0
  | ask => 1
  | deny => 2

instance : LE Decision := ⟨fun a b => a.rank ≤ b.rank⟩

instance (a b : Decision) : Decidable (a ≤ b) := inferInstanceAs (Decidable (a.rank ≤ b.rank))

-- mirrors crates/log10-kernel/src/policy.rs:decide (`Ord::max`, the join)
def join (a b : Decision) : Decision := if a.rank ≤ b.rank then b else a

end Decision

-- mirrors crates/log10-kernel/src/policy.rs:Class
inductive Class
  | read | reversible | irreversible | communicates
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/policy.rs:Kind
inductive Kind
  | net | protectedWrite | escalate | spawn | connector | config
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/policy.rs:Effect
inductive Effect
  | net (host : Nat) (send listed : Bool)
  | protectedWrite (path : Nat)
  | escalate (command : Nat)
  | spawn (mandate : Nat) (within : Bool)
  | connector (name : Nat) (cls : Class)
  | config (key : Nat)
  deriving DecidableEq, Repr

namespace Effect

-- mirrors crates/log10-kernel/src/policy.rs:Effect::kind
def kind : Effect → Kind
  | .net .. => .net
  | .protectedWrite _ => .protectedWrite
  | .escalate _ => .escalate
  | .spawn .. => .spawn
  | .connector .. => .connector
  | .config _ => .config

-- mirrors crates/log10-kernel/src/policy.rs:Effect::key (identity without `listed`/`within`)
def key : Effect → Effect
  | .net h s _ => .net h s false
  | .spawn m _ => .spawn m false
  | e => e

-- mirrors crates/log10-kernel/src/policy.rs:Effect::human_only
def humanOnly : Effect → Bool
  | .escalate _ => true
  | .config _ => true
  | _ => false

end Effect

-- mirrors crates/log10-kernel/src/policy.rs:Origin
inductive Origin
  | human | other
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/policy.rs:Target
inductive Target
  | key (k : Effect)
  | kind (k : Kind)
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/policy.rs:Rule
structure Rule where
  origin : Origin
  target : Target
  decision : Decision
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/policy.rs:Policy
structure Policy where
  mode : Mode
  rules : List Rule
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/taint.rs:Taint (`private` is a Lean keyword)
structure Taint where
  priv : Bool
  external : Bool
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/taint.rs:Taint::default
def Taint.clean : Taint := ⟨false, false⟩

-- mirrors crates/log10-kernel/src/taint.rs:Taint::join
def Taint.join (a b : Taint) : Taint := ⟨a.priv || b.priv, a.external || b.external⟩

-- the order `join` is monotone in (no Rust counterpart; used by statements)
def Taint.le (a b : Taint) : Prop :=
  (a.priv = true → b.priv = true) ∧ (a.external = true → b.external = true)

-- mirrors crates/log10-kernel/src/policy.rs:mode_default
def modeDefault (m : Mode) (e : Effect) : Decision :=
  let writes : Decision := match m with
    | .fullAccess => .allow
    | .auto => .ask
    | .readOnly => .deny
  match e with
  | .net _ send listed =>
    if m = .fullAccess then .allow else if !send && listed then .allow else .ask
  | .protectedWrite _ => writes
  | .escalate _ => writes.join .ask
  | .spawn _ within => if within then .allow else .ask
  | .connector _ .read => .allow
  | .connector _ _ => writes
  | .config _ => .ask

-- mirrors crates/log10-kernel/src/policy.rs:decide (the `matching` filter)
def Rule.matches (e : Effect) (r : Rule) : Bool :=
  match r.target with
  | .key k => k == e.key
  | .kind k => k == e.kind

-- mirrors crates/log10-kernel/src/policy.rs:decide (`Iterator::max`)
def maxDecision : List Decision → Option Decision
  | [] => none
  | d :: ds => some (match maxDecision ds with
    | none => d
    | some m => d.join m)

-- mirrors crates/log10-kernel/src/policy.rs:decide (`tainted`)
def tainted (e : Effect) (t : Taint) : Bool :=
  match e with
  | .net _ _ listed => t.priv && !listed
  | .connector _ .irreversible => t.external
  | .connector _ .communicates => t.external
  | _ => false

-- mirrors crates/log10-kernel/src/policy.rs:decide (renamed: `decide` is Lean's Decidable.decide)
def decision (e : Effect) (p : Policy) (t : Taint) : Decision :=
  let m := p.rules.filter (Rule.matches e)
  let human := maxDecision ((m.filter (·.origin == .human)).map (·.decision))
  let other := maxDecision ((m.filter (·.origin != .human)).map (·.decision))
  let d := (human.getD (modeDefault p.mode e)).join (other.getD .allow)
  if tainted e t || e.humanOnly then d.join .ask else d

-- mirrors crates/log10-kernel/src/entry.rs:Source
inductive Source
  | external | child | peer | host
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/entry.rs:Outcome
inductive Outcome
  | ok | error | denied | cancelled
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/entry.rs:Admin (Answer, Mode, Mandate, Rule, Spawn, End,
-- Control, Charge, Session and Loaded are folded into `other`: no modelled pure function reads
-- them; only catalog.rs reads Loaded, and the catalog is not modelled)
inductive Admin
  | taint (t : Taint)
  | other
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/entry.rs:Entry (a Call is its id; usage and model id dropped;
-- `display` is what a screen shows, never projected)
inductive Entry
  | user (text : String)
  | observation (source : Source) (text : String)
  | assistant (text : String) (reasoning : List Nat) (calls : List Nat)
  | result (call : Nat) (status : Outcome) (body : Nat) (display : Option Nat)
  | summary (text : String)
  | admin (a : Admin)
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/taint.rs:taint
def taintOf (es : List Entry) : Taint :=
  es.foldl (fun t e => match e with
    | .observation .external _ => t.join ⟨false, true⟩
    | .admin (.taint x) => t.join x
    | _ => t) Taint.clean

-- mirrors crates/log10-kernel/src/batch.rs:Access
inductive Access
  | read | write | exclusive | spawn
  deriving DecidableEq, Repr

end Log10
