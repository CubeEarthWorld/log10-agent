import Log10.Model.Core

/-! The context of one leader episode ("回", spec/v2/design.md §3.10): the rendering lives
outside the kernel (crates/log10-ext/src/lead/brief.rs); this model keeps only what invariant 12
is about: which inputs an episode is built from, its size, and its labels. Every input is a byte
length; the summaries, runs and schedules carry labels. -/

namespace Log10

-- crates/log10-ext/src/lead/brief.rs:BOUND
def briefBound : Nat := 8 * 1024

-- A summary placed in the brief (a coordinator's report, a recall result, an approved note).
structure Piece where
  len : Nat
  labels : Labels
  deriving DecidableEq, Repr

-- The only inputs an episode has (invariant 12): the piece that woke it, the last exchange, the
-- person's standing instructions, the runs, the open cards, the proposed instructions and the
-- schedules.
structure Present where
  trigger : Piece
  exchange : Piece
  standing : Nat
  runs : List Piece
  cards : Nat
  proposals : Nat
  schedules : List Piece
  deriving DecidableEq, Repr

structure Episode where
  -- bytes (at most `briefBound`)
  len : Nat
  labels : Labels
  deriving DecidableEq, Repr

-- brief.rs:brief (cut from the end at `briefBound`) with the labels of every piece
def episode (p : Present) : Episode :=
  let pieces := [p.trigger, p.exchange] ++ p.runs ++ p.schedules
  let total := p.trigger.len + p.exchange.len + p.standing + (p.runs.map (·.len)).sum + p.cards
    + p.proposals + (p.schedules.map (·.len)).sum
  ⟨min total briefBound, pieces.flatMap (·.labels)⟩

end Log10
