#!/bin/bash
# k9 (naive matmul) at four sizes on the JIT and the VM, to separate the cost per multiply-add
# from the cost per entry into the compiled inner reduce (n^3 against n^2). Fit the totals to
# fixed + a*n^3 + b*n^2 (docs/research/2026-12-engines.md, section 1).
#     bench/engines/k9sizes.sh path/to/helix
set -e
HELIX=${1:?usage: k9sizes.sh HELIX}
cd "$(dirname "$0")/../.."
export HELIX_THREADS=1
for n in 48 60 120 240; do
  for e in jit vm; do
    [ $e = vm ] && [ $n -gt 120 ] && continue
    if [ $e = vm ]; then export HELIX_NOJIT=1; else unset HELIX_NOJIT; fi
    out=$(mktemp)
    ir=$(echo $n | valgrind --tool=callgrind --collect-atstart=yes --callgrind-out-file="$out" "$HELIX" run bench/kernels/k9_matmul_naive.helix 2>&1 >/dev/null | grep -o "refs: *[0-9,]*" | tr -dc 0-9)
    rm -f "$out"
    echo "k9 $e n=$n Ir=$ir"
  done
done
