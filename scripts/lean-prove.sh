#!/usr/bin/env bash
# Semi-automatic proving loop for spec/lean (spec/v2/design.md §6, spec/v2/workplan.md L1).
#
#   scripts/lean-prove.sh [ROUNDS] [--strict]
#
# 1. refuses to run if a frozen file (model, statements, lakefile, toolchain) differs from
#    spec/lean/statements.sha256;
# 2. builds; 3. lists every Log10.Stmt.NAME whose proof Log10.Proof.NAME still uses sorryAx
#    (from `#print axioms`, which sees sorries reached through helper lemmas too);
# 4. for each, gives a prover the statement, the definitions, the goal and the errors, and asks
#    it to replace that one `sorry`; 5. keeps the edit only if the build passes, the theorem is
#    now sorry-free (or its body is and it uses lemmas still open: Statements/SchedLemmas.lean),
#    the frozen hashes hold and nothing outside that proof body changed;
# 6. repeats ROUNDS times (default 3; 0 = inventory only); 7. prints the inventory.
# --strict exits 1 while any sorry, missing proof or non-standard axiom remains.
set -euo pipefail

rounds=3
strict=0
for arg in "$@"; do
  case "$arg" in
    --strict) strict=1 ;;
    '' | *[!0-9]*) echo "usage: $0 [ROUNDS] [--strict]" >&2; exit 2 ;;
    *) rounds=$arg ;;
  esac
done

repo=$(cd "$(dirname "$0")/.." && pwd)
lean_dir=$repo/spec/lean
lake=${LAKE:-$HOME/.elan/bin/lake}
opencode=${OPENCODE:-/c/Users/mosim/bin/opencode}
model=${LEAN_PROVE_MODEL:-opencode-go/deepseek-v4.1-flash}
timeout_s=${LEAN_PROVE_TIMEOUT:-900}
export LEAN_NUM_THREADS=${LEAN_NUM_THREADS:-10}

cd "$lean_dir"
# Prompts live inside the repo so the prover can read them; .prove/ is git-ignored.
work=$lean_dir/.prove
mkdir -p "$work"
# One run at a time: two runs sharing $work/snap once wiped the whole tree.
if ! mkdir "$work/lock" 2>/dev/null; then
  echo "lean-prove: another run holds $work/lock (remove it if no run is alive)" >&2
  exit 1
fi
trap 'rm -rf "$work/snap" "$work"/*.lean "$work/lock"' EXIT

check_hashes() {
  sha256sum --quiet --strict -c statements.sha256 || {
    echo "lean-prove: a frozen file differs from statements.sha256" >&2
    return 1
  }
}

build() { "$lake" build >"$work/build.log" 2>&1; }

# Statement names: every `def NAME : Prop` in the statements files.
statements() { sed -n 's/^def \([A-Za-z0-9_]*\) : Prop.*/\1/p' Log10/Statements/*.lean; }

# Writes $work/inventory.tsv: NAME<TAB>proved|sorry|missing|axioms:<list>
inventory() {
  local f=$work/Inventory.lean names line=1 out
  mapfile -t names < <(statements)
  : >"$f"
  for m in Log10/Proofs/*.lean; do
    m=${m%.lean}
    echo "import ${m//\//.}" >>"$f"
    line=$((line + 1))
  done
  : >"$work/lines.tsv"
  for n in "${names[@]}"; do
    echo "#check (Log10.Proof.$n : Log10.Stmt.$n)" >>"$f"
    printf '%s\t%s\n' "$line" "$n" >>"$work/lines.tsv"
    echo "#print axioms Log10.Proof.$n" >>"$f"
    line=$((line + 2))
  done
  out=$("$lake" env lean "$f" 2>&1 || true)
  local bad
  bad=$(printf '%s\n' "$out" | sed -n 's/^.*Inventory\.lean:\([0-9]*\):.*error.*/\1/p' | sort -u)
  : >"$work/inventory.tsv"
  local flat
  flat=$(printf '%s' "$out" | tr '\n' ' ')
  for n in "${names[@]}"; do
    local l status axioms
    l=$(awk -v n="$n" -F'\t' '$2 == n { print $1 }' "$work/lines.tsv")
    if printf '%s\n' "$bad" | grep -qx -- "$l"; then
      status=missing
    elif printf '%s' "$flat" | grep -q "'Log10\.Proof\.$n' does not depend on any axioms"; then
      status=proved
    else
      axioms=$(printf '%s' "$flat" | grep -o "'Log10\.Proof\.$n' depends on axioms: \[[^]]*\]" |
        sed 's/.*\[\(.*\)\]/\1/; s/ //g' || true)
      if [[ -z $axioms ]]; then
        status=missing
      elif [[ ,$axioms, == *,sorryAx,* ]]; then
        status=sorry
      elif [[ -z $(tr ',' '\n' <<<"$axioms" | grep -vxE 'propext|Classical\.choice|Quot\.sound') ]]; then
        status=proved
      else
        status=axioms:$axioms
      fi
    fi
    printf '%s\t%s\n' "$n" "$status" >>"$work/inventory.tsv"
  done
}

count() { awk -F'\t' -v s="$1" '$2 == s' "$work/inventory.tsv" | wc -l; }

# The proof file declaring `theorem NAME`.
proof_file() { grep -l "^theorem $1 " Log10/Proofs/*.lean | head -n1; }

# A line that starts the next top-level declaration (so a proof may contain unindented lines).
next_decl='^(theorem|lemma|def|abbrev|instance|structure|inductive|namespace|section|end|open|set_option|@[[]|/--|#)'

# First and last line of NAME's block: the theorem line through the line before the next
# top-level declaration (trailing blank lines excluded).
block_range() {
  awk -v n="$1" -v nd="$next_decl" '
    found && $0 ~ nd { print start "\t" last; done = 1; exit }
    found && NF { last = NR }
    $1 == "theorem" && $2 == n { found = 1; start = NR; last = NR }
    END { if (found && !done) print start "\t" last }
  ' "$2"
}

# The file with NAME's block removed: everything a prover must leave untouched.
outside_body() {
  local range
  range=$(block_range "$1" "$2")
  [[ -n $range ]] || { cat "$2"; return; }
  awk -v s="${range%%$'\t'*}" -v e="${range##*$'\t'}" 'NR < s || NR > e' "$2"
}

# Frozen files and other proof files, hashed, to catch edits outside the target body.
others_hash() {
  find . -path ./.lake -prune -o -path ./.prove -prune -o -type f -print | sort |
    grep -vxF "./$1" | xargs sha256sum
}

# Whether NAME's own proof body still says `sorry` (not only through the lemmas it uses).
own_sorry() {
  local file range
  file=$(proof_file "$1")
  [[ -n $file ]] || return 0
  range=$(block_range "$1" "$file")
  sed -n "${range%%$'\t'*},${range##*$'\t'}p" "$file" | grep -qw sorry
}

goal_text() {
  local name=$1 file=$2 range s e
  range=$(block_range "$name" "$file")
  s=${range%%$'\t'*}
  e=${range##*$'\t'}
  # Swap the block's first `sorry` for one that prints the (unfolded) goal first.
  awk -v s="$s" -v e="$e" -v n="$name" '
    NR >= s && NR <= e && !done && match($0, /sorry/) {
      pre = substr($0, 1, RSTART - 1)
      show = "(try unfold Log10.Stmt." n " at *); trace_state; sorry"
      rep = (pre ~ /^[ \t·]*$/ || pre ~ /(by|=>|<;>|;)[ \t]*$/) ? "(" show ")" : "(by " show ")"
      $0 = pre rep substr($0, RSTART + 5); done = 1
    }
    { print }
  ' "$file" >"$work/Goal.lean"
  # trace_state prints without a position, so keep everything but the sorry warnings.
  "$lake" env lean "$work/Goal.lean" 2>&1 | grep -v 'declaration uses .sorry.' || true
}

write_prompt() {
  local name=$1 file=$2 stmt_file prompt=$work/prompt-$1.md
  stmt_file=$(grep -l "^def $name : Prop" Log10/Statements/*.lean | head -n1)
  {
    echo "# Task: prove Log10.Stmt.$name in Lean 4 (v4.35.0, core only, no Mathlib)"
    echo
    echo "Edit only the file \`spec/lean/$file\`. In \`theorem $name\`, replace that theorem's"
    echo "\`sorry\` with a proof. Change nothing else: no other line, no other theorem, no other"
    echo "file, no imports, no options, no new axioms, no \`sorry\`, \`admit\` or \`native_decide\`."
    echo "Helper facts go inside the proof as \`have\`; theorems above this one in the same file"
    echo "(\`Log10.Proof.NAME\`) may be used, even while they are still \`sorry\`. Check with:"
    echo "\`cd spec/lean && ~/.elan/bin/lake build\`. The statement and model files are frozen by hash;"
    echo "an edit to them is reverted automatically."
    echo
    echo "## The statement ($stmt_file)"
    echo '```lean'
    cat "$stmt_file"
    echo '```'
    echo
    echo "## The theorem as it stands ($file)"
    echo '```lean'
    local range s e
    range=$(block_range "$name" "$file")
    s=${range%%$'\t'*}
    e=${range##*$'\t'}
    sed -n "${s},${e}p" "$file"
    echo '```'
    echo
    echo "## Current goal and errors"
    echo '```'
    goal_text "$name" "$file"
    grep -F "$file" "$work/build.log" | grep -v 'declaration uses .sorry.' || true
    echo '```'
    echo
    echo "## Definitions (the model, frozen)"
    # The statement file's model imports, each preceded by the model files it imports.
    sed -n 's/^import \(Log10\.Model\.[A-Za-z]*\)$/\1/p' "$stmt_file" | while read -r imp; do
      sed -n 's/^import \(Log10\.Model\.[A-Za-z]*\)$/\1/p' "${imp//.//}.lean"
      echo "$imp"
    done | awk '!seen[$0]++' | while read -r m; do
      echo
      echo "### ${m//.//}.lean"
      echo '```lean'
      cat "${m//.//}.lean"
      echo '```'
    done
    # Lemma files build on other statement files (e.g. `Stmt.Inv`).
    sed -n 's/^import \(Log10\.Statements\.[A-Za-z]*\)$/\1/p' "$stmt_file" | while read -r m; do
      echo
      echo "### ${m//.//}.lean (frozen statements this file uses)"
      echo '```lean'
      cat "${m//.//}.lean"
      echo '```'
    done
  } >"$prompt"
  echo "$prompt"
}

# The tree without .lake and .prove, as a list of files.
tree_files() { find . -path ./.lake -prune -o -path ./.prove -prune -o -type f -print | sort; }

snapshot() {
  rm -rf "$work/snap"
  mkdir -p "$work/snap"
  tree_files >"$work/snap/files"
  tar --force-local --exclude=./.lake --exclude=./.prove -cf "$work/snap/tree.tar" .
}

# Puts every snapshotted file back and removes files created since. Never deletes anything
# unless the snapshot is present and lists the same files it archived.
restore() {
  if [[ ! -s $work/snap/tree.tar || ! -s $work/snap/files ]] ||
    ! diff -q <(tar --force-local -tf "$work/snap/tree.tar" | grep -v '/$' | sed 's|^\([^.]\)|./\1|' | sort) \
      "$work/snap/files" >/dev/null; then
    echo "lean-prove: snapshot missing or incomplete; NOT restoring (tree left as is)" >&2
    return 1
  fi
  tar --force-local -xf "$work/snap/tree.tar"
  comm -13 "$work/snap/files" <(tree_files) | while read -r f; do rm -f -- "$f"; done
}

# NAME's block from FILE replaces NAME's block in the same file as snapshotted.
splice() {
  local name=$1 file=$2 new r s e
  r=$(block_range "$name" "$file")
  [[ -n $r ]] || return 1
  new=$(sed -n "${r%%$'\t'*},${r##*$'\t'}p" "$file")
  restore || return 1
  r=$(block_range "$name" "$file")
  s=${r%%$'\t'*}
  e=${r##*$'\t'}
  { sed -n "1,$((s - 1))p" "$file"; printf '%s\n' "$new"; sed -n "$((e + 1)),\$p" "$file"; } >"$work/splice.tmp"
  cp "$work/splice.tmp" "$file"
}

attempt() {
  local name=$1 file before_out before_others prompt status
  file=$(proof_file "$name")
  [[ -n $file ]] || { echo "  $name: no proof file" >&2; return 0; }
  file=${file#./}
  snapshot
  before_out=$(outside_body "$name" "$file")
  before_others=$(others_hash "$file")
  prompt=$(write_prompt "$name" "$file")
  echo "  $name: asking $model ($file)"
  (cd "$repo" && timeout "$timeout_s" "$opencode" run --standalone --auto --archived \
    --model "$model" --title "lean-$name" --file "spec/lean/.prove/${prompt##*/}" \
    "Follow the attached task file exactly: replace the one sorry of theorem $name in spec/lean/$file and nothing else.") \
    >"$work/opencode-$name.log" 2>&1 || true
  # Keep only the theorem's own block; whatever else the prover touched goes back.
  if [[ $(others_hash "$file") != "$before_others" || $(outside_body "$name" "$file") != "$before_out" ]]; then
    echo "  $name: edits outside the proof body dropped, keeping only its block"
  fi
  splice "$name" "$file" || { echo "  $name: could not take its block, reverted"; restore; return 0; }
  if ! check_hashes 2>/dev/null || [[ $(others_hash "$file") != "$before_others" || $(outside_body "$name" "$file") != "$before_out" ]]; then
    echo "  $name: tree not as before after splicing, reverted"; restore; return 0
  fi
  if ! build; then
    echo "  $name: build failed, reverted"; restore; return 0
  fi
  inventory
  status=$(awk -F'\t' -v n="$name" '$1 == n { print $2 }' "$work/inventory.tsv")
  if [[ $status == proved ]]; then
    echo "  $name: proved"
  elif [[ $status == sorry ]] && ! own_sorry "$name"; then
    echo "  $name: proved from lemmas that are still open"
  else
    echo "  $name: still $status, reverted"; restore
  fi
}

check_hashes
echo "lean-prove: frozen hashes OK"
build || { tail -n 40 "$work/build.log" >&2; echo "lean-prove: build failed" >&2; exit 1; }
echo "lean-prove: build OK"
inventory

for ((round = 1; round <= rounds; round++)); do
  mapfile -t open < <(awk -F'\t' '$2 == "sorry" { print $1 }' "$work/inventory.tsv" |
    while read -r n; do if own_sorry "$n"; then echo "$n"; fi; done)
  ((${#open[@]})) || break
  echo "lean-prove: round $round/$rounds, ${#open[@]} open"
  for n in "${open[@]}"; do attempt "$n"; done
  build || { echo "lean-prove: build broke after round $round" >&2; exit 1; }
  inventory
done

echo "lean-prove: inventory"
column -t -s $'\t' "$work/inventory.tsv" 2>/dev/null || cat "$work/inventory.tsv"
proved=$(count proved)
sorries=$(count sorry)
missing=$(count missing)
others=$(awk -F'\t' '$2 ~ /^axioms:/' "$work/inventory.tsv" | wc -l)
echo "proved $proved, sorry $sorries, missing $missing, non-standard axioms $others"
if ((strict)) && ((sorries + missing + others > 0)); then
  echo "lean-prove: --strict: sorryAx or other axioms remain" >&2
  exit 1
fi
