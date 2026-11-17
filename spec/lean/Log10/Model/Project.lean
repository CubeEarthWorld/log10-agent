import Log10.Model.Core

/-! Entries, the label fold, and the projection of a log into one request:
crates/log10-proto/src/entry.rs, crates/log10-kernel/src/labels.rs and project.rs. Texts,
blobs and call ids are `Nat` ids; parts are one text; Admin entries are opaque. -/

namespace Log10

-- mirrors crates/log10-proto/src/entry.rs:Speaker (ids dropped)
inductive Speaker
  | operator | party | agent | system
  deriving DecidableEq, Repr

-- mirrors crates/log10-proto/src/entry.rs:Outcome
inductive Outcome
  | ok | error | denied | cancelled | unknown
  deriving DecidableEq, Repr

-- mirrors crates/log10-proto/src/entry.rs:Entry
inductive Entry
  | said (sp : Speaker) (text : Nat) (labels : Labels)
  | turn (text : Nat) (calls : List Nat)
  | result (call : Nat) (status : Outcome) (body : Nat) (labels : Labels)
  | fold (summary : Nat)
  | admin (a : Nat)
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/labels.rs:labels (a list union)
def labelsOf (es : List Entry) : Labels :=
  es.flatMap fun e => match e with
    | .said _ _ l => l
    | .result _ _ _ l => l
    | _ => []

-- A child's report to its parent: a Said of speaker Agent carrying the child's labels.
def report (child : List Entry) (text : Nat) : Entry := .said .agent text (labelsOf child)

-- mirrors crates/log10-kernel/src/project.rs:Role
inductive Role
  | user | assistant | tool
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/project.rs:Part
inductive Part
  | text (t : Nat)
  | said (sp : Speaker) (t : Nat)
  | call (id : Nat)
  | result (call : Nat) (status : Outcome) (body : Nat)
  deriving DecidableEq, Repr

structure Message where
  role : Role
  parts : List Part
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/project.rs:project (`enumerate`)
def indexed {α : Type} : List α → Nat → List (Nat × α)
  | [], _ => []
  | a :: as, n => (n, a) :: indexed as (n + 1)

-- mirrors crates/log10-kernel/src/project.rs:project (`rposition` of the last Fold, else 0)
def lastFold (es : List Entry) : Nat :=
  ((indexed es 0).filter fun ie => match ie.2 with
    | .fold _ => true
    | _ => false).foldl (fun _ ie => ie.1) 0

-- mirrors crates/log10-kernel/src/project.rs:project (the first unused Result j > i)
def findResult (tail : List (Nat × Entry)) (i : Nat) (used : List Nat) (c : Nat) :
    Option (Nat × Outcome × Nat) :=
  tail.findSome? fun je => match je.2 with
    | .result c' st b _ => if c' = c ∧ i < je.1 ∧ je.1 ∉ used then some (je.1, st, b) else none
    | _ => none

-- mirrors crates/log10-kernel/src/project.rs:project (one call group; `none` = incomplete)
def matchCalls (tail : List (Nat × Entry)) (i : Nat) :
    List Nat → List Nat → Option (List Part × List Nat)
  | used, [] => some ([], used)
  | used, c :: cs => match findResult tail i used c with
    | none => none
    | some (j, st, b) =>
      (matchCalls tail i (j :: used) cs).map fun pu => (.result c st b :: pu.1, pu.2)

-- mirrors crates/log10-kernel/src/project.rs:project (the message loop)
def projectGo (tail : List (Nat × Entry)) : List (Nat × Entry) → List Nat → List Message
  | [], _ => []
  | (i, e) :: rest, used =>
    match e with
    | .said sp t _ => ⟨.user, [.said sp t]⟩ :: projectGo tail rest used
    | .fold t => ⟨.user, [.text t]⟩ :: projectGo tail rest used
    | .turn t cs =>
      match matchCalls tail i used cs with
      | none => []
      | some (tool, used') =>
        (⟨.assistant, .text t :: cs.map Part.call⟩ :: (if tool.isEmpty then [] else [⟨.tool, tool⟩]))
          ++ projectGo tail rest used'
    | .result .. => projectGo tail rest used
    | .admin _ => projectGo tail rest used

-- mirrors crates/log10-kernel/src/project.rs:project (the first Said stays pinned after a Fold)
def projected (es : List Entry) : List Entry :=
  let k := lastFold es
  if k = 0 then es
  else
    let pin := match es.head? with
      | some (.said ..) => es.take 1
      | _ => []
    pin ++ es.drop k

-- mirrors crates/log10-kernel/src/project.rs:project (system and tools are fixed per role)
def project (es : List Entry) : List Message :=
  let tail := indexed (projected es) 0
  projectGo tail tail []

end Log10
