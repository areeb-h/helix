#!/bin/bash
# The cache sizes faer's GEMM (gemm-common) reads from /sys to choose its blocking, made the same
# on every runner, as GLIBC_TUNABLES does for glibc's thresholds (ADR 0079, D4). Without it
# `kernel/k8_matmul` cost 1.2-2.5% more on one runner's CPU than on another's, on every engine.
# CI only (needs root): each CPU's /sys/.../cache is covered by a bind mount of a fixed copy.
set -eu
fixed=/run/perfgate-cache
rm -rf "$fixed"
# level type size ways line: an L1d, an L1i (ignored by gemm), an L2 and an L3 for one core.
caches=("1 Data 48K 12 64" "1 Instruction 32K 8 64" "2 Unified 2048K 16 64" "3 Unified 32768K 16 64")
for i in "${!caches[@]}"; do
  read -r level type size ways line <<< "${caches[$i]}"
  d="$fixed/index$i"
  mkdir -p "$d"
  echo "$level" > "$d/level"; echo "$type" > "$d/type"; echo "$size" > "$d/size"
  echo "$ways" > "$d/ways_of_associativity"; echo "$line" > "$d/coherency_line_size"
  echo 0 > "$d/shared_cpu_list"
done
n=0
for c in /sys/devices/system/cpu/cpu[0-9]*/cache; do
  mount --bind "$fixed" "$c"
  n=$((n + 1))
done
echo "pinned the caches of $n CPUs: ${caches[*]}"
