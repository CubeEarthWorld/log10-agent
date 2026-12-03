#!/usr/bin/env bash
# Proving loop and inventory for the Why3 port of the log10 formal model
# (spec/v2/design.md §6, spec/v2/workplan.md L1).
#
#   scripts/why3-prove.sh [--strict] [--no-hash] [FILE...]
#
# 1. refuses to run if a frozen file (model definitions + statements) differs from
#    spec/why3/model/statements.sha256;
# 2. runs every goal in Docker (`log10-why3`: Why3 1.8, cvc5, z3) with cvc5 first,
#    z3 for whatever cvc5 leaves open, and then cvc5 with the goal's definitions
#    unfolded (`inline_goal`), and then cvc5 with four times the time; a file Why3
#    cannot load stops the run;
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
    -h | --help) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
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

# prove_file FILE PROVER TIMEOUT [TRANSFORMATION...]
prove_file() {
  local rc=0
  # SYS_RESOURCE lets the cvc5 wrapper (Dockerfile) stop core dumps that would fill the disk.
  MSYS_NO_PATHCONV=1 docker run --rm --cap-add SYS_RESOURCE -v "$mount_src:/work" "$image" \
    prove -L model -P "$2" -t "$3" "${@:4}" -a split_vc "$1" >"$work/out" 2>&1 || rc=$?
  # Why3 exits 0 when every goal is proved and 2 when some are not. Anything else (a
  # syntax error, a missing module, Docker itself) leaves no goal list to trust.
  if ((rc != 0 && rc != 2)); then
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
  [[ -f $f ]] || { echo "why3-prove: no such file: $f" >&2; exit 1; }
  # A goal is proved when one attempt proves all of its VCs; otherwise it keeps the
  # status of the first attempt.
  : >"$work/best.tsv"
  # The last one is for a busy or slow machine: some proofs take 30 s or more on their own.
  for attempt in "cvc5 $timeout_s" "z3 10" "cvc5 $timeout_s -a inline_goal" "cvc5 $((timeout_s * 4))"; do
    read -ra args <<<"$attempt"
    prove_file "$f" "${args[@]}" || exit 1
    parse >"$work/vcs.tsv"
    agg "$work/vcs.tsv" | cat "$work/best.tsv" - | awk -F'\t' '
      !($1 in st) || $2 == "Valid" { st[$1] = $2 }
      END { for (g in st) print g "\t" st[g] }
    ' >"$work/next.tsv"
    mv "$work/next.tsv" "$work/best.tsv"
    awk -F'\t' '$2 != "Valid" { open = 1 } END { exit !open }' "$work/best.tsv" || break
  done
  awk -F'\t' -v file="$f" '{ print file "\t" $1 "\t" ($2 == "Valid" ? "proved" : $2) }' \
    "$work/best.tsv" | sort -u >>"$work/inventory.tsv"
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
