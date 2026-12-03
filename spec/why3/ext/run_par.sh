#!/usr/bin/env bash
# usage: ./run_par.sh FILE.mlw [seconds=45] [jobs=4] [prover=cvc5] [module-regex]
# Splits FILE.mlw at every "module" line into one file per module, proves them in parallel Docker
# containers (image log10-why3), prints one line per goal:  module goal Valid|Timeout|Unknown|...
# Each module is independent (no lemma of one is assumed by another). The temp folder is deleted at the end.
# Exit codes of why3 are checked: 0 = every goal proved, 2 = some goal not proved (normal); anything else means
# the module did NOT load, and the line "<module> LOADFAIL rc=N" is printed (it is never counted as proved).
cd "$(dirname "$0")" || exit 1
f=$1; t=${2:-45}; j=${3:-4}; p=${4:-cvc5}
mnt=$(pwd -W 2>/dev/null || pwd)
D=_par$$_$RANDOM; rm -rf $D; mkdir $D
awk -v d="$D" 'BEGIN{n=0} /^module /{n++; fn=sprintf("%s/%02d.mlw", d, n)} n>0{print > fn}' "$f"
if [ -n "$5" ]; then for x in $D/*.mlw; do grep -qE "^module ($5)" $x || rm -f $x; done; fi
one() {
  m=$(grep -m1 '^module ' "$1" | awk '{print $2}')
  raw="$1.out"
  MSYS_NO_PATHCONV=1 docker run --rm --cap-add SYS_RESOURCE -v "$mnt:/work" log10-why3 \
    prove -L . -P "$p" -t "$t" ${TRS:--a split_vc} "$1" > "$raw" 2>&1
  rc=$?
  if [ $rc -ne 0 ] && [ $rc -ne 2 ]; then echo "$m LOADFAIL rc=$rc $(grep -m1 -i 'error\|syntax\|unbound\|anomaly' "$raw" | cut -c1-120)"; fi
  awk -v m="$m" '
      /^Goal /{g=$2; sub(/\..*$/,"",g)}
      /^Sub-goal .* of goal /{l=$0; sub(/.* of goal /,"",l); sub(/\..*$/,"",l); g=l}
      /^Prover result/{r=$4; if(!(g in st)){o[++n]=g; st[g]="Valid"} if(r!="Valid" && st[g]=="Valid") st[g]=r}
      END{for(i=1;i<=n;i++) print m " " o[i] " " st[o[i]]}' "$raw"
  rm -f "$raw"
}
export -f one; export mnt t p TRS
ls $D/*.mlw | xargs -P "$j" -I{} bash -c 'one {}'
rm -rf $D
