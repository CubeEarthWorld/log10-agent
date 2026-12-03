#!/usr/bin/env bash
# usage: spec/why3/ext/run.sh [file.mlw ...]   (default: the three statement files)
# Docker image log10-why3 (Why3 1.8): cvc5 first (T s per goal, default 30), z3 (Z s, default 10)
# only for the goals cvc5 leaves open. Raw logs: $OUT (default /tmp/ext-why3).
# Prints "goal: Valid|Unknown|Timeout|..." per goal.
cd "$(dirname "$0")" || exit 1
mnt=$(pwd -W 2>/dev/null || pwd)
OUT=${OUT:-/tmp/ext-why3}; mkdir -p "$OUT"
files=("$@"); [ ${#files[@]} -eq 0 ] && files=(ext_statements.mlw ext_secrets.mlw ext_memory.mlw)
agg='/^Goal /{cur=$2; sub(/\..*$/,"",cur)}
/^Sub-goal .* of goal /{l=$0; sub(/.* of goal /,"",l); sub(/\..*$/,"",l); cur=l}
/^Prover result/{r=$4; if(!(cur in st)){order[++n]=cur; st[cur]="Valid"} if(r!="Valid" && st[cur]=="Valid") st[cur]=r}
/rror|Syntax|not found|unbound/{print "ERR: " $0}
END{for(i=1;i<=n;i++) print "  " order[i] ": " st[order[i]]}'
for f in "${files[@]}"; do
  MSYS_NO_PATHCONV=1 docker run --rm --cap-add SYS_RESOURCE -v "$mnt:/work" log10-why3 \
    prove -L . -P cvc5 -t "${T:-30}" -a split_vc "$f" >"$OUT/$f.cvc5.log" 2>&1
  rc=$?   # why3: 0 = all proved, 2 = some not proved, anything else = the file did not load
  awk "$agg" "$OUT/$f.cvc5.log" >"$OUT/$f.cvc5.res"
  if [ $rc -ne 0 ] && [ $rc -ne 2 ]; then echo "LOADFAIL rc=$rc" >>"$OUT/$f.cvc5.res"; fi
  [ -s "$OUT/$f.cvc5.res" ] || echo "NO GOALS FOUND (file did not load?)" >>"$OUT/$f.cvc5.res"
  echo "== $f [cvc5 ${T:-30}s]"; cat "$OUT/$f.cvc5.res"
done
