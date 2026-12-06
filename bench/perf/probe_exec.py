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
callees = collections.Counter()
fn = None
cfn = None
in_call = False
for line in open(out):
    line = line.rstrip("\n")
    if line.startswith("fn="):
        fn = line[3:]
        continue
    if line.startswith("cfn="):
        cfn = line[4:]
        continue
    if line.startswith(("cfi=", "cob=")):
        continue
    if line.startswith("calls="):
        in_call = True
        if fn and re.search(pattern, fn):
            callees[cfn] += int(line[6:].split()[0])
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
# What the loop calls, executed: how many calls to each function.
for name, n in callees.most_common(25):
    print(f"PROBE callee {n:>10} {name[:150]}")
# Its static call sites, from the whole function's code.
sym = subprocess.run(["nm", "-S", "-C", "--defined-only", exe], capture_output=True, text=True).stdout
for l in sym.splitlines():
    parts = l.split(" ", 3)
    if len(parts) == 4 and re.search(pattern, parts[3]):
        start, size = int(parts[0], 16), int(parts[1], 16)
        body = subprocess.run(["objdump", "-d", "--no-show-raw-insn", "-C", f"--start-address={start:#x}", f"--stop-address={start + size:#x}", exe],
                              capture_output=True, text=True).stdout
        sites = collections.Counter(m.group(1)[:120] for m in re.finditer(r"\scall\s+[0-9a-f]+ <([^>]*)>", body))
        print(f"PROBE function {parts[3][:80]} at {start:#x}, {size} bytes, {sum(sites.values())} call sites")
        for name, n in sorted(sites.items()):
            print(f"PROBE site {n:>4} {name}")
# Every function in the executable, by name without its hash, with its size: a function that
# is a symbol in one build and not in another was inlined differently.
if os.environ.get("PROBE_SYMS") and kernel == "k1_dot":
    for l in sym.splitlines():
        parts = l.split(" ", 3)
        if len(parts) == 4 and parts[2] in "tTwW":
            print(f"SYM {int(parts[1], 16)} {re.sub(r'::h[0-9a-f]{16}$', '', parts[3])[:200]}")
# Which functions were inlined into the loop: each instruction's inline chain (line tables),
# counted statically (instructions) and by executed cost.
if os.environ.get("PROBE_SYMS") and kernel == "k1_dot":
    for l in sym.splitlines():
        parts = l.split(" ", 3)
        if len(parts) == 4 and re.search(pattern, parts[3]):
            start, size = int(parts[0], 16), int(parts[1], 16)
            body = subprocess.run(["objdump", "-d", "--no-show-raw-insn", f"--start-address={start:#x}", f"--stop-address={start + size:#x}", exe],
                                  capture_output=True, text=True).stdout
            addrs = [int(m.group(1), 16) for m in re.finditer(r"^\s*([0-9a-f]+):", body, re.M)]
            r = subprocess.run(["addr2line", "-f", "-i", "-C", "-a", "-e", exe], input="\n".join(f"{a:#x}" for a in addrs) + "\n",
                               capture_output=True, text=True).stdout
            static, cost = collections.Counter(), collections.Counter()
            cur, k = None, 0
            chain = {}
            for line in r.splitlines():
                chain.setdefault(cur, []).append(line)
                if line.startswith("0x") and k % 2 == 0:
                    cur, k, seen = int(line, 16), 0, set()
                    continue
                k += 1
                if k % 2 == 1:  # a function's name; the next line is its file and line
                    name = re.sub(r"::h[0-9a-f]{16}$", "", line)[:160]
                    if name not in seen:
                        seen.add(name)
                        static[name] += 1
                        cost[name] += costs.get(cur, 0)
            print(f"INL addresses {len(addrs)}")
            for name, n in sorted(static.items()):
                print(f"INL {n:>6} {cost[name]:>11} {name}")
            # Where in the loop's own source each allocator call site sits: the outermost frame's
            # place, for every instruction whose inline chain reaches the allocator.
            sites = collections.Counter()
            for a, lines in chain.items():
                lines = [l for l in lines if not l.startswith("0x")]
                if a is None or len(lines) < 2:
                    continue
                if any(re.search(r"__rust_(alloc|realloc|alloc_zeroed|dealloc)$|^mi_", l) for l in lines[0::2]):
                    sites[lines[-1].split(" (")[0].replace("/home/runner/work/helix/helix/", "")] += 1
            for place, n in sorted(sites.items()):
                print(f"ALLOCSITE {n:>4} {place}")
