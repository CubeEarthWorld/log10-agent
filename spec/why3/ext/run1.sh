#!/usr/bin/env bash
# run one file with a given prover and per-goal limit: ./run1.sh file prover seconds
# Its exit code is why3's: 0 = all proved, 2 = some not proved, anything else = the file did not load.
# (A caller that pipes the output through grep/awk must check ${PIPESTATUS[0]}; do not count "0 goals" as a pass.)
cd "$(dirname "$0")"; mnt=$(pwd -W 2>/dev/null || pwd)
MSYS_NO_PATHCONV=1 docker run --rm --cap-add SYS_RESOURCE -v "$mnt:/work" log10-why3 prove -L . -P ${2:-cvc5} -t ${3:-10} -a split_vc "$1" 2>&1
