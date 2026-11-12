import Log10.Model.Core

/-! The leader's per-episode context. There is no Rust `brief` yet: this models the contract of
spec/design.md §3.9 "常時稼働と文脈の汚染" so the Host implementation has a target. -/

namespace Log10

-- bytes of rendered text (one element per byte)
abbrev Bytes := List Nat

-- mirrors spec/design.md §3.9 (進行中の作戦: the request verbatim, phase, counts by state,
-- budget left, task names of at most 64 bytes)
structure RunView where
  request : Bytes
  phase : Nat
  counts : List Nat
  budgetLeft : Nat
  taskNames : List Bytes
  deriving DecidableEq, Repr

-- mirrors spec/design.md §3.9 (起きた理由: a human utterance or a typed report of ≤ 1KB)
inductive Trigger
  | human (utterance : Bytes)
  | report (status : Nat) (passed : Bool) (summary : Bytes)
  | schedule (id : Nat)
  | message (id : Nat)
  deriving DecidableEq, Repr

-- mirrors spec/design.md §3.9 (the brief's inputs: the present state only)
structure Present where
  standing : List Bytes
  runs : List RunView
  attention : List Bytes
  upcoming : List Bytes
  trigger : Trigger
  lastExchange : Option (Bytes × Bytes)
  recalled : List Bytes
  deriving DecidableEq, Repr

-- everything the Host holds; only `present` may reach the model
structure History where
  present : Present
  log : List Entry
  pastEpisodes : List (List Entry)
  finishedRuns : List RunView
  deriving Repr

-- mirrors spec/design.md §3.9 (ブリーフは 8KB 以下)
def BOUND : Nat := 8192

def sep : Bytes := [10]

-- mirrors spec/design.md §3.9 (進行中の作戦, full form)
def renderRun (r : RunView) : Bytes :=
  r.request ++ [r.phase] ++ r.counts ++ [r.budgetLeft] ++ r.taskNames.flatMap (·.take 64 ++ sep)

-- mirrors spec/design.md §3.9 (作戦ごとの数値だけにまとめる)
def renderRunNumbers (r : RunView) : Bytes := [r.phase] ++ r.counts ++ [r.budgetLeft]

-- mirrors spec/design.md §3.9 (起きた理由)
def renderTrigger : Trigger → Bytes
  | .human u => u
  | .report st ok s => [st, if ok then 1 else 0] ++ s.take 1024
  | .schedule id => [id]
  | .message id => [id]

-- mirrors spec/design.md §3.9 (the brief's sections, in table order)
def renderWith (run : RunView → Bytes) (p : Present) : Bytes :=
  p.standing.flatMap (· ++ sep) ++ p.runs.flatMap run ++ p.attention.flatMap (· ++ sep)
    ++ p.upcoming.flatMap (· ++ sep) ++ renderTrigger p.trigger
    ++ (match p.lastExchange with
      | some (u, a) => u ++ sep ++ a
      | none => [])
    ++ p.recalled.flatMap (· ++ sep)

-- mirrors spec/design.md §3.9 `brief(state)` (falls back to per-run numbers, then truncates)
def brief (p : Present) : Bytes :=
  let full := renderWith renderRun p
  if full.length ≤ BOUND then full else (renderWith renderRunNumbers p).take BOUND

-- the Host's episode builder: the brief of the history's present state
def briefOf (h : History) : Bytes := brief h.present

end Log10
