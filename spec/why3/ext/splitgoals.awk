# splits "  goal NAME: A /\ B /\ C" (top-level conjunction) into goals NAME_1, NAME_2, ...
/^  goal w[0-9a-z_]*: / {
  line=$0; sub(/^  goal /,"",line); name=line; sub(/:.*/,"",name); body=line; sub(/^[^:]*: /,"",body)
  n=0; depth=0; cur=""
  for(i=1;i<=length(body);i++){c=substr(body,i,1)
    if(c=="(")depth++; if(c==")")depth--
    if(depth==0 && substr(body,i,3)==" /\\"){ parts[++n]=cur; cur=""; i+=2; continue }
    cur=cur c }
  parts[++n]=cur
  if(n==1){print; next}
  for(k=1;k<=n;k++) printf "  goal %s_%d: %s\n", name, k, parts[k]
  next }
{print}
