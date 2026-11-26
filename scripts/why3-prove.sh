#!/usr/bin/env bash
# Proving loop and inventory for the Why3 port of the log10 formal model
# (spec/v2/design.md §6, spec/v2/workplan.md L1).
#
#   scripts/why3-prove.sh [--strict] [--no-hash] [FILE...]
#
# 1. refuses to run if a frozen file (model definitions + statements) differs from
#    spec/why3/model/statements.sha256;
# 2. runs every goal in Docker (`log10-why3`: Why3 1.8, cvc5, z3) with cvc5 first
#    and z3 for whatever cvc5 leaves open;
# 3. prints the inventory (proved / unproved per goal) and, with --strict, exits 1
#    while any goal is unproved.
set -uo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
why3_dir=$repo/spec/why3
image=${WHY3_IMAGE:-log10-why3}
timeout_s=${WHY3_TIMEOUT:-30}
strict=0
check=1
files=()
for arg in "$@"; do
  case "$arg" in
    --strict) strict=1 ;;
    --no-hash) check=0 ;;
    -h | --help) sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) files+=("$arg") ;;
  esac
done

# Docker on Windows (Git Bash) needs a C:/ path; Linux keeps the POSIX one.
mount_src=$(cd "$why3_dir" && pwd -W 2>/dev/null || pwd)

cd "$why3_dir"

if ((check)); then
  [[ -f model/statements.sha256 ]] || { echo "why3-prove: model/statements.sha256 missing" >&2; exit 1; }
  if ! sha256sum --quiet -c model/statements.sha256; then
    echo "why3-prove: a frozen file differs from model/statements.sha256" >&2
    exit 1
  fi
  echo "why3-prove: frozen hashes OK"
fi

# Files to prove: the arguments, or every model file (definitions, lemmas, statements).
if ((${#files[@]})); then
  targets=("${files[@]}")
else
  mapfile -t targets < <(ls model/*.mlw | sort)
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/why3-prove.XXXXXX")
trap 'rm -rf "$work"' EXIT

prove_file() {
  MSYS_NO_PATHCONV=1 docker run --rm --ulimit core=0 -v "$mount_src:/work" "$image" \
    prove -L model -P "$2" -t "${3:-$timeout_s}" -a split_vc "$1" >"$work/out" 2>&1
  if grep -qiE 'docker: |unable to find image|error response from daemon|cannot connect|This expression has type|unbound (function|type|symbol)' "$work/out"; then
    echo "why3-prove: $1 ($2) did not run:" >&2
    grep -vE '^Warning' "$work/out" | head -5 >&2
    return 2
  fi
  return 0
}

# "goal<TAB>status" for every checked VC (goal headers and split sub-goals).
parse() {
  awk '
    /^Goal / { name = $2; sub(/[.].*$/, "", name); cur = name; next }
    /^Sub-goal .* of goal / {
      line = $0; sub(/.* of goal /, "", line); sub(/[.].*$/, "", line); sub(/[^A-Za-z0-9_].*$/, "", line)
      cur = line; next
    }
    /^Prover result is: / {
      r = $0; sub(/^Prover result is: /, "", r); sub(/[ ].*$/, "", r)
      if (cur != "") print cur "\t" r
    }
  ' "$work/out"
}

agg() {
  awk -F'\t' '
    { seen[$1] = 1
      if ($2 != "Valid") bad[$1] = ($1 in bad && bad[$1] != "Unknown") ? bad[$1] : $2 }
    END { for (g in seen) print g "\t" (g in bad ? bad[g] : "Valid") }
  ' "$1"
}

: >"$work/inventory.tsv"
for f in "${targets[@]}"; do
  [[ -f $f ]] || { echo "why3-prove: no such file: $f" >&2; continue; }
  prove_file "$f" cvc5 || exit 1
  parse >"$work/cvc5.tsv"
  open=$(awk -F'\t' '$2 != "Valid"' "$work/cvc5.tsv" | wc -l)
  if ((open > 0)); then
    prove_file "$f" z3 10 || exit 1
    parse >"$work/z3.tsv"
  else
    : >"$work/z3.tsv"
  fi
  agg "$work/cvc5.tsv" >"$work/cvc5a.tsv"
  agg "$work/z3.tsv" >"$work/z3a.tsv"
  awk -F'\t' -v file="$f" '
    FNR == NR { c[$1] = $2; all[$1] = 1; next }
    { z[$1] = $2; all[$1] = 1 }
    END {
      for (g in all) {
        if (c[g] == "Valid" || z[g] == "Valid") print file "\t" g "\tproved"
        else print file "\t" g "\t" (c[g] != "" ? c[g] : z[g])
      }
    }
  ' "$work/cvc5a.tsv" "$work/z3a.tsv" | sort -u >>"$work/inventory.tsv"
  echo "why3-prove: $f done ($(awk -F'\t' -v f="$f" '$1 == f' "$work/inventory.tsv" | wc -l) goals)"
done

echo
echo "why3-prove: inventory"
column -t -s $'\t' "$work/inventory.tsv" 2>/dev/null || cat "$work/inventory.tsv"
proved=$(awk -F'\t' '$3 == "proved"' "$work/inventory.tsv" | wc -l)
unproved=$(awk -F'\t' '$3 != "proved"' "$work/inventory.tsv" | wc -l)
echo "proved $proved, unproved $unproved"
if ((unproved > 0)); then
  echo "why3-prove: unproved goals:"
  awk -F'\t' '$3 != "proved" { print "  " $2 " (" $3 ")" }' "$work/inventory.tsv"
fi
if ((strict)) && ((unproved > 0)); then
  echo "why3-prove: --strict: unproved goals remain" >&2
  exit 1
fi
