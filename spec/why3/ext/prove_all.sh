#!/usr/bin/env bash
# Fresh run of everything in spec/why3/ext (needs Docker + image log10-why3, prover cvc5 inside).
# Usage: ./prove_all.sh [jobs=4]
# Every file is proved once with `split_vc`; the goals that did not prove are tried again with
# `inline_all, split_vc` (a goal counts as proved if either run proves it). Output: results/<file>.log
# with one line "module goal Valid|Timeout|Unknown" per goal, then proved/total per file.
# Checks (a failure of either is printed as FAIL and the script exits 1):
#   * a module that did not load (why3 exit code other than 0/2) shows up as a LOADFAIL line;
#   * every `goal`/`lemma` declared in the file must appear in the results (no silently missing goals).
# A Timeout / Unknown counts as UNPROVED. Goals named hole_* and neg_* are expected NOT to prove.
cd "$(dirname "$0")" || exit 1
j=${1:-2}; fail=0   # at most 2 containers (the Docker VM has 7.4 GB); ONLY="a.mlw b.mlw" restricts the run
want() { [ -z "$ONLY" ] || case " $ONLY " in *" $1 "*) return 0;; *) return 1;; esac; }
./gen_lemmas.sh ext_lemmas.mlw; ./gen_witnesses.sh ext_witnesses.mlw
mkdir -p results
prove() { # file seconds
  f=$1; t=$2; l="results/$f.log"
  rm -rf _par*; ./run_par.sh "$f" "$t" "$j" cvc5 > "$l.1" 2>&1
  bad=$(grep -a " \(Timeout\|Unknown\|Invalid\|Failure\)$\| LOADFAIL " "$l.1" | awk '{print $1}' | sort -u | tr '\n' '|' | sed 's/|$//')
  if [ -n "$bad" ]; then
    rm -rf _par*; TRS="-a inline_all -a split_vc" ./run_par.sh "$f" "$t" "$j" cvc5 "($bad)\$" > "$l.2" 2>&1
  else : > "$l.2"; fi
  # merge: a goal is Valid if any run says Valid; LOADFAIL lines are kept unless a run loaded the module
  cat "$l.1" "$l.2" | grep -a " \(Valid\|Timeout\|Unknown\|Invalid\|Failure\)$" | awk '{k=$1" "$2; if(!(k in r)){o[++n]=k}; if($3=="Valid"||!(k in r)) r[k]=$3} END{for(i=1;i<=n;i++) print o[i], r[o[i]]}' > "$l"
  grep -a " LOADFAIL " "$l.2" "$l.1" | sed 's/^[^:]*://' | sort -u >> "$l"
  rm -f "$l.1" "$l.2"
  declared=$(grep -cE '^[[:space:]]*(goal|lemma) ' "$f")
  seen=$(grep -a -v LOADFAIL "$l" | awk '{print $1" "$2}' | sort -u | wc -l)
  nload=$(grep -a -c LOADFAIL "$l")
  echo "$f: proved $(grep -a -c ' Valid$' "$l") / $(grep -a -c ' \(Valid\|Timeout\|Unknown\|Invalid\|Failure\)$' "$l")  (declared goals+lemmas: $declared, distinct results: $seen, load failures: $nload)"
  if [ "$nload" -ne 0 ]; then echo "FAIL: $f has modules that did not load"; fail=1; fi
  if [ "$seen" -lt "$declared" ]; then echo "FAIL: $f has declared goals missing from the results ($seen < $declared)"; fail=1; fi; }
want ext_inv.mlw && prove ext_inv.mlw 60
want ext_facts_a.mlw && prove ext_facts_a.mlw 150
want ext_facts_d.mlw && prove ext_facts_d.mlw 150
want ext_facts_b.mlw && prove ext_facts_b.mlw 150
want ext_facts_c.mlw && prove ext_facts_c.mlw 150
want ext_statements.mlw && prove ext_statements.mlw 120
want ext_lemmas.mlw && prove ext_lemmas.mlw 200
want ext_witnesses.mlw && prove ext_witnesses.mlw 200
want ext_memory.mlw && prove ext_memory.mlw 100
want ext_secrets.mlw && prove ext_secrets.mlw 100
want ext_mcpnames.mlw && prove ext_mcpnames.mlw 100
echo "not proved (expected: hole_* and neg_*; anything else is unproved):"
grep -a -h -v " Valid$" results/*.log
exit $fail
