import Log10.Model.Core

/-! Projection of a log into one request, and the restart rule. -/

namespace Log10

-- mirrors crates/log10-kernel/src/project.rs:Cfg (tool schemas are opaque ids; the `<env>` text
-- is the log's first User entry, not part of Cfg)
structure Cfg where
  system : String
  tools : List Nat
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/project.rs:Role
inductive Role
  | user | assistant | tool
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/project.rs:Part (`labelled` is the "[label] text" Observation)
inductive Part
  | text (t : String)
  | labelled (s : Source) (t : String)
  | reasoning (b : Nat)
  | call (id : Nat)
  | result (call : Nat) (status : Outcome) (body : Nat)
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/project.rs:Message
structure Message where
  role : Role
  parts : List Part
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/project.rs:Request
structure Request where
  system : String
  tools : List Nat
  messages : List Message
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/project.rs:project (`enumerate`)
def indexed {α : Type} : List α → Nat → List (Nat × α)
  | [], _ => []
  | a :: as, n => (n, a) :: indexed as (n + 1)

-- mirrors crates/log10-kernel/src/project.rs:project (`rposition` of the last Summary, else 0)
def lastSummary (es : List Entry) : Nat :=
  ((indexed es 0).filter fun (_, e) => match e with
    | .summary _ => true
    | _ => false).foldl (fun _ (i, _) => i) 0

-- mirrors crates/log10-kernel/src/project.rs:project (the `results` lookup: first unused j > i)
def findResult (tail : List (Nat × Entry)) (i : Nat) (used : List Nat) (c : Nat) :
    Option (Nat × Outcome × Nat) :=
  tail.findSome? fun (j, e) => match e with
    | .result c' st b _ => if c' = c ∧ i < j ∧ j ∉ used then some (j, st, b) else none
    | _ => none

-- mirrors crates/log10-kernel/src/project.rs:project (one call group; `none` = incomplete)
def matchCalls (tail : List (Nat × Entry)) (i : Nat) : List Nat → List Nat → Option (List Part × List Nat)
  | used, [] => some ([], used)
  | used, c :: cs => match findResult tail i used c with
    | none => none
    | some (j, st, b) =>
      (matchCalls tail i (j :: used) cs).map fun (ps, u) => (.result c st b :: ps, u)

-- mirrors crates/log10-kernel/src/project.rs:project (the message loop)
def projectGo (tail : List (Nat × Entry)) : List (Nat × Entry) → List Nat → List Message
  | [], _ => []
  | (i, e) :: rest, used =>
    match e with
    | .user t => ⟨.user, [.text t]⟩ :: projectGo tail rest used
    | .summary t => ⟨.user, [.text t]⟩ :: projectGo tail rest used
    | .observation s t => ⟨.user, [.labelled s t]⟩ :: projectGo tail rest used
    | .assistant t rs cs =>
      match matchCalls tail i used cs with
      | none => []
      | some (tool, used') =>
        let parts := rs.map Part.reasoning ++ (if t.isEmpty then [] else [Part.text t])
          ++ cs.map Part.call
        (⟨.assistant, parts⟩ :: (if tool.isEmpty then [] else [⟨.tool, tool⟩]))
          ++ projectGo tail rest used'
    | .result .. => projectGo tail rest used
    | .admin _ => projectGo tail rest used

-- mirrors crates/log10-kernel/src/project.rs:project (the entries projected: per spec/design.md
-- §3.3/§3.4 the first entry (the `<env>` User entry) stays pinned, then the log from the latest
-- Summary on; the Rust pin was being added in W1c when this model was written)
def projected (es : List Entry) : List Entry :=
  let k := lastSummary es
  if k = 0 then es else es.take 1 ++ es.drop k

-- mirrors crates/log10-kernel/src/project.rs:project
def project (es : List Entry) (cfg : Cfg) : Request :=
  let tail := indexed (projected es) 0
  { system := cfg.system, tools := cfg.tools, messages := projectGo tail tail [] }

-- mirrors crates/log10-kernel/src/recover.rs:Recovery
inductive Recovery
  | retry | unknown
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/recover.rs:recover (`done`)
def resultIds (es : List Entry) : List Nat :=
  es.filterMap fun e => match e with
    | .result c _ _ _ => some c
    | _ => none

-- mirrors crates/log10-kernel/src/recover.rs:recover (calls in log order)
def callIds (es : List Entry) : List Nat :=
  es.flatMap fun e => match e with
    | .assistant _ _ cs => cs
    | _ => []

-- mirrors crates/log10-kernel/src/recover.rs:recover
def recover (es : List Entry) (access : Nat → Access) : List (Nat × Recovery) :=
  ((callIds es).filter fun c => !(resultIds es).contains c).map fun c =>
    (c, if access c = .read then .retry else .unknown)

end Log10
