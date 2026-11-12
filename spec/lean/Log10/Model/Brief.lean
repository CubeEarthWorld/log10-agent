import Log10.Model.Sched

/-! The leader's per-episode context: crates/log10-kernel/src/brief.rs.

Text is bytes (one `Nat` per byte). Labels are their ASCII bytes; a number is one element, since
the statements are about which inputs reach the brief and how long it is, not about digits.
shortcut: `cut` (a prefix of at most `n` bytes ending on a char boundary) is `take n`, exact for
ASCII and an upper bound otherwise; model the boundary if a statement needs exact lengths. -/

namespace Log10

-- bytes of rendered text (one element per byte)
abbrev Bytes := List Nat

-- an ASCII label's bytes
def lit (s : String) : Bytes := s.toList.map Char.toNat

-- mirrors crates/log10-kernel/src/brief.rs:BOUND and the per-section caps
def BOUND : Nat := 8192
def NAME_MAX : Nat := 64
def SUMMARY_MAX : Nat := 1024
def TRIGGER_MAX : Nat := 2048
def EXCHANGE_MAX : Nat := 512
def STANDING_MAX : Nat := 4096

def sep : Bytes := [10]

-- mirrors crates/log10-kernel/src/brief.rs:cut
def cut (s : Bytes) (n : Nat) : Bytes := s.take n

-- mirrors crates/log10-kernel/src/brief.rs:RunView (`counts`: pending, running, done, failed,
-- cancelled)
structure RunView where
  id : Bytes
  request : Bytes
  phase : Nat
  counts : List Nat
  budgetLeft : Nat
  taskNames : List Bytes
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/brief.rs:CardView
structure CardView where
  run : Bytes
  kind : Kind
  count : Nat
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/brief.rs:Trigger
inductive Trigger
  | human (text : Bytes)
  | report (status : Status) (passed : Bool) (summary : Bytes)
  | message (text : Bytes)
  deriving DecidableEq, Repr

-- mirrors crates/log10-kernel/src/brief.rs:Present
structure Present where
  standing : List Bytes
  runs : List RunView
  cards : List CardView
  proposals : Nat
  trigger : Trigger
  lastExchange : Option (Bytes × Bytes)
  deriving DecidableEq, Repr

-- everything the Host holds; only `present` may reach the model
structure History where
  present : Present
  log : List Entry
  pastEpisodes : List (List Entry)
  finishedRuns : List RunView
  deriving Repr

-- mirrors crates/log10-kernel/src/brief.rs:STANDING_LABEL
def standingLabel : Bytes := lit "standing: "

-- mirrors crates/log10-kernel/src/brief.rs:standing_cost
def standingCost (s : Bytes) : Nat := standingLabel.length + s.length + 1

-- mirrors crates/log10-kernel/src/brief.rs:status
def statusWord : Status → Bytes
  | .pending => lit "pending"
  | .running => lit "running"
  | .done => lit "done"
  | .failed => lit "failed"
  | .cancelled => lit "cancelled"

-- mirrors crates/log10-kernel/src/policy.rs:Kind::name
def kindName : Kind → Bytes
  | .net => lit "net"
  | .protectedWrite => lit "protected_write"
  | .escalate => lit "escalate"
  | .spawn => lit "spawn"
  | .connector => lit "connector"
  | .config => lit "config"

-- mirrors crates/log10-kernel/src/brief.rs:run
def renderRun (full : Bool) (r : RunView) : Bytes :=
  (if full then lit "run " ++ r.id ++ lit ": " ++ r.request ++ sep
   else lit "run " ++ r.id ++ lit ":" ++ sep)
  ++ lit "  phase " ++ [r.phase] ++ lit "; " ++ r.counts ++ lit "; budget left "
  ++ [r.budgetLeft] ++ sep
  ++ (if full && !r.taskNames.isEmpty then
        lit "  tasks: " ++ (lit ", ").intercalate (r.taskNames.map (cut · NAME_MAX)) ++ sep
      else [])

-- mirrors crates/log10-kernel/src/brief.rs:render (the trigger)
def renderTrigger : Trigger → Bytes
  | .human t => lit "woken by the human: " ++ cut t TRIGGER_MAX ++ sep
  | .report st ok s =>
    lit "woken by a report: " ++ statusWord st ++ lit " verified="
      ++ (if ok then lit "true" else lit "false") ++ sep ++ cut s SUMMARY_MAX ++ sep
  | .message t => lit "woken by the host: " ++ cut t TRIGGER_MAX ++ sep

-- mirrors crates/log10-kernel/src/brief.rs:render (the last exchange)
def renderExchange : Option (Bytes × Bytes) → Bytes
  | none => []
  | some (h, l) =>
    lit "last exchange:" ++ sep ++ lit "human: " ++ cut h EXCHANGE_MAX ++ sep
      ++ lit "leader: " ++ cut l EXCHANGE_MAX ++ sep

-- mirrors crates/log10-kernel/src/brief.rs:render (`room`: standing instructions share
-- STANDING_MAX; a line goes in only while more than its label and newline are left)
def renderStanding : Nat → List Bytes → Bytes
  | _, [] => []
  | room, s :: ss =>
    if room > standingCost [] then
      let c := cut s (room - standingCost [])
      standingLabel ++ c ++ sep ++ renderStanding (room - standingCost c) ss
    else []

-- mirrors crates/log10-kernel/src/brief.rs:render (one open card)
def renderCard (c : CardView) : Bytes :=
  lit "attention: " ++ kindName c.kind ++ lit " x" ++ [c.count] ++ lit " (run "
    ++ cut c.run NAME_MAX ++ lit ")" ++ sep

-- mirrors crates/log10-kernel/src/brief.rs:render (waiting proposals: a count only)
def renderProposals (n : Nat) : Bytes :=
  if n > 0 then
    lit "proposals waiting for the human: " ++ [n]
      ++ lit " (they have no effect until approved)" ++ sep
  else []

-- what the leader cannot do without: why it woke, and the last exchange
def renderHead (p : Present) : Bytes := renderTrigger p.trigger ++ renderExchange p.lastExchange

-- mirrors crates/log10-kernel/src/brief.rs:render
def render (p : Present) (full : Bool) : Bytes :=
  renderHead p ++ renderStanding STANDING_MAX p.standing ++ p.runs.flatMap (renderRun full)
    ++ p.cards.flatMap renderCard ++ renderProposals p.proposals

-- mirrors crates/log10-kernel/src/brief.rs:brief (falls back to per-run numbers, then cuts)
def brief (p : Present) : Bytes :=
  let full := render p true
  if full.length ≤ BOUND then full else cut (render p false) BOUND

-- the Host's episode builder: the brief of the history's present state
def briefOf (h : History) : Bytes := brief h.present

end Log10
