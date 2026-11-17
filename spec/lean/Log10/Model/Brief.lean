import Log10.Model.Core

/-! The context of one leader episode ("回", spec/v2/design.md §3.10). The rendering now lives
outside the kernel (crates/log10-kernel/src/staged/brief.rs until `log10-ext` takes it); this
model keeps only what invariant 12 is about: which inputs an episode is built from, its size,
and its labels. Every input is a byte length; summaries and recall results carry labels. -/

namespace Log10

-- crates/log10-kernel/src/staged/brief.rs:BOUND
def briefBound : Nat := 8 * 1024

-- A summary placed in the brief (a coordinator's report, a recall result, an approved note).
structure Piece where
  len : Nat
  labels : Labels
  deriving DecidableEq, Repr

-- The only inputs an episode has (invariant 12): the fixed part, the human-written
-- instructions, the Host-computed values, the reason it woke, the last exchange, approved
-- notes, and this episode's recall results.
structure Present where
  fixed : Nat
  instructions : Nat
  computed : Nat
  trigger : Nat
  exchange : Nat
  notes : List Piece
  recalled : List Piece
  deriving DecidableEq, Repr

structure Episode where
  -- bytes beyond the fixed part
  len : Nat
  labels : Labels
  deriving DecidableEq, Repr

-- staged/brief.rs:brief (cut from the end at `briefBound`) with the labels of every piece
def episode (p : Present) : Episode :=
  let pieces := p.notes ++ p.recalled
  let total := p.instructions + p.computed + p.trigger + p.exchange + (pieces.map (·.len)).sum
  ⟨min total briefBound, pieces.flatMap (·.labels)⟩

end Log10
