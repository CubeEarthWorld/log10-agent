import Log10.Model.Core

/-! Parallel batches, the compaction threshold and the append-only log. -/

namespace Log10

-- mirrors crates/log10-kernel/src/batch.rs:access (unknown tools are the safe barrier)
def access : String → Access
  | "read" | "grep" | "glob" => .read
  | "edit" | "write" => .write
  | _ => .exclusive

-- mirrors crates/log10-kernel/src/batch.rs:plan (`matches!(a, Write | Exclusive)`)
def Access.barrier : Access → Bool
  | .write => true
  | .exclusive => true
  | _ => false

-- mirrors crates/log10-kernel/src/batch.rs:plan (the loop; ranges are `[start, stop)`)
def planGo : Nat → Nat → List Access → List (Nat × Nat)
  | start, i, [] => if start < i then [(start, i)] else []
  | start, i, a :: rest =>
    if a.barrier then
      (if start < i then [(start, i)] else []) ++ [(i, i + 1)] ++ planGo (i + 1) (i + 1) rest
    else planGo start (i + 1) rest

-- mirrors crates/log10-kernel/src/batch.rs:plan
def plan (calls : List Access) : List (Nat × Nat) := planGo 0 0 calls

-- mirrors crates/log10-kernel/src/compact.rs:compact_at
def compactAt (window : Nat) (boundary : Option Nat) : Nat :=
  let w := window * 3 / 4
  match boundary with
  | none => w
  | some b => min w b

-- mirrors crates/log10-kernel/src/log.rs:Link (blake3 is abstracted as `H`; link -1 = 0)
abbrev Link := Nat

-- mirrors crates/log10-kernel/src/log.rs:Log
structure Log where
  entries : List Entry
  links : List Link

-- mirrors crates/log10-kernel/src/log.rs:Log::append (encoding never fails in the model)
def Log.append (H : Link → Entry → Link) (l : Log) (e : Entry) : Log :=
  ⟨l.entries ++ [e], l.links ++ [H (l.links.getLast?.getD 0) e]⟩

-- mirrors crates/log10-kernel/src/log.rs:Log::verify (the zip loop; `some i` = Corrupt(i))
def verifyGo (H : Link → Entry → Link) : Link → Nat → List Entry → List Link → Option Nat
  | prev, i, e :: es, s :: ss =>
    let next := H prev e
    if next = s then verifyGo H next (i + 1) es ss else some i
  | _, _, _, _ => none

-- mirrors crates/log10-kernel/src/log.rs:Log::verify (`none` = Ok)
def Log.verify (H : Link → Entry → Link) (l : Log) : Option Nat :=
  match verifyGo H 0 0 l.entries l.links with
  | some i => some i
  | none =>
    if l.entries.length = l.links.length then none
    else some (min l.entries.length l.links.length)

end Log10
