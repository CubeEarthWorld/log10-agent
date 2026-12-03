# usage: awk -f apply_stages.awk witness_stages.txt ext_witnesses.mlw
# witness_stages.txt holds hand-written staging lemmas (one fact per step of a long witness chain, so the
# prover never has to unfold a whole chain at once). A block is
#   @@ MODULE | "ANCHOR"        the lemmas below are inserted before the first line of MODULE that starts with ANCHOR
# Every block must be used exactly once; otherwise this exits 1 (the generator then fails loudly).
FNR==NR {
  if ($0 ~ /^@@ /) { n++; hdr=$0; sub(/^@@ /,"",hdr); m=hdr; sub(/ \| .*/,"",m); a=hdr; sub(/^[^|]*\| "/,"",a); sub(/"$/,"",a)
                     mod[n]=m; anc[n]=a; txt[n]=""; next }
  if (n>0) txt[n]=txt[n] $0 "\n"; next }
/^module / { cur=$2 }
{ for (i=1;i<=n;i++) if (!used[i] && mod[i]==cur && index($0, anc[i])==1) { printf "%s", txt[i]; used[i]=1 } print }
END { for (i=1;i<=n;i++) if (!used[i]) { print "witness_stages.txt: block not used: " mod[i] " | " anc[i] > "/dev/stderr"; bad=1 } exit bad }
