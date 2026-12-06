#!/usr/bin/env python3
"""Probe: where the VM's dispatch loop spends its instructions on one kernel, by instruction.

Runs callgrind with --dump-instr=yes on `helix run <kernel>` (the VM engine), takes the
function whose name matches PATTERN, and prints its hottest instructions with their
disassembly, and how many executed instructions touch the stack (spills and reloads)."""
import os, re, subprocess, sys, collections

exe = os.path.abspath(sys.argv[1])
kernel, n = sys.argv[2], sys.argv[3]
pattern = sys.argv[4] if len(sys.argv) > 4 else r"vm::exec::\{closure#2\}$"
root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
out = "/tmp/probe.cg"
env = dict(os.environ, HELIX_NOJIT="1", MIMALLOC_PURGE_DELAY="-1")
subprocess.run(["valgrind", "--tool=callgrind", "--dump-instr=yes", "--compress-strings=no", "--compress-pos=no", "--dump-line=no",
                f"--callgrind-out-file={out}", exe, "run", f"{kernel}.helix"],
               cwd=os.path.join(root, "bench", "kernels"), input=f"{n}\n".encode(), env=env, check=True,
               capture_output=True)

costs = collections.Counter()
fn = None
in_call = False
for line in open(out):
    line = line.rstrip("\n")
    if line.startswith("fn="):
        fn = line[3:]
        continue
    if line.startswith(("cfn=", "cfi=", "cob=")):
        continue
    if line.startswith("calls="):
        in_call = True
        continue
    m = re.match(r"^(0x[0-9a-f]+) (\d+)", line)
    if m:
        if in_call:
            in_call = False  # the inclusive cost of a call, not this instruction's own
            continue
        if fn and re.search(pattern, fn):
            costs[int(m.group(1), 16)] += int(m.group(2))
total = sum(costs.values())
print(f"PROBE total {total} instructions in {len(costs)} addresses of /{pattern}/")
if not costs:
    sys.exit(0)
lo, hi = min(costs), max(costs) + 16
dis = subprocess.run(["objdump", "-d", "--no-show-raw-insn", f"--start-address={lo:#x}", f"--stop-address={hi:#x}", exe],
                     capture_output=True, text=True).stdout
ins = {}
for l in dis.splitlines():
    m = re.match(r"^\s*([0-9a-f]+):\s+(.*)$", l)
    if m:
        ins[int(m.group(1), 16)] = m.group(2).strip()
stack = sum(c for a, c in costs.items() if re.search(r"\((%rsp|%rbp)\)|\[sp|\bsp\b", ins.get(a, "")))
print(f"PROBE stack-touching {stack} ({100.0 * stack / total:.2f}%)")
# Executed instructions by mnemonic.
kinds = collections.Counter()
for a, c in costs.items():
    kinds[(ins.get(a, "?").split() or ["?"])[0]] += c
print("PROBE mnemonics " + ", ".join(f"{k} {v}" for k, v in kinds.most_common(25)))
# The hottest 120 instructions, in address order.
hot = sorted(a for a, _ in costs.most_common(120))
for a in hot:
    print(f"PROBE {a:#x} {costs[a]:>10} {ins.get(a, '?')}")
