import Log10.Model.Core

/-! Concurrent groups of one response's calls: crates/log10-kernel/src/batch.rs. A call is its
list of normalised touches; `plan` returns the groups themselves (the Rust ranges, unfolded). -/

namespace Log10

-- mirrors crates/log10-proto/src/lib.rs:Touch
structure Touch where
  target : Name
  cls : Class
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/batch.rs:clash (overlap = one is a segment prefix of the other)
def clash (a b : Touch) : Bool :=
  (a.target.isPrefixOf b.target || b.target.isPrefixOf a.target)
    && (a.cls != .read || b.cls != .read)

-- a call clashes with the open group
def conflicts (group : List (List Touch)) (c : List Touch) : Bool :=
  group.any fun o => o.any fun x => c.any fun y => clash x y

-- mirrors crates/log10-kernel/src/batch.rs:plan (`cur` is the open group)
def planGo : List (List Touch) → List (List Touch) → List (List (List Touch))
  | cur, [] => if cur.isEmpty then [] else [cur]
  | cur, c :: cs => if conflicts cur c then cur :: planGo [c] cs else planGo (cur ++ [c]) cs

def plan (calls : List (List Touch)) : List (List (List Touch)) := planGo [] calls

end Log10
