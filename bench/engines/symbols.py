#!/usr/bin/env python3
"""Where a helix binary's code goes, by engine (bench/engines/README.md). Standard library only.

    bench/engines/symbols.py BIN [BIN ...]          # table per binary
    bench/engines/symbols.py --json BIN [BIN ...]

BIN must be UNSTRIPPED (build the release profile with CARGO_PROFILE_RELEASE_STRIP=false: the
same code as the shipped binary, with its symbol table). For each binary: the stripped size
(`strip` on a copy), the .text size (`size -A`), and the code symbols (`nm -S --size-sort
--demangle`, types t/T/W) summed by group:

- the tree-walker's own evaluation: methods of `Interp` defined in the walker's evaluation
  blocks (found in the source by the same markers as bench/engines/loc.py: interp.rs from
  `run` to `eval_unary`, and the `impl Interp` blocks of comprehensions.rs and
  dataframe_ops.rs), with their closures;
- the rest of `helix::interp` (helpers the VM shares: operators, builtins, methods, access);
- `helix::bytecode`, `helix::vm`, `helix::jit` (+ jitexplain), `helix::fold`, `helix::types`,
  the parser and lexer;
- Cranelift and the crates only it brings (cranelift_*, regalloc2, target_lexicon, region,
  wasmtime_*, arbitrary, gimli, ...);
- everything else, by crate.

With fat LTO a small function is inlined into its callers and has no symbol of its own, so the
groups are a lower bound on each part (what is inlined into a group's functions counts there).
"""
import gzip
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, HERE)
import loc  # noqa: E402

CRANELIFT_CRATES = {"cranelift_codegen", "cranelift_frontend", "cranelift_jit", "cranelift_module", "cranelift_native",
                    "cranelift_control", "cranelift_entity", "cranelift_bforest", "cranelift_bitset", "cranelift_isle",
                    "regalloc2", "target_lexicon", "region", "wasmtime_jit_icache_coherence", "arbitrary", "gimli",
                    "cranelift_assembler_x64", "cranelift_srcgen", "wasmtime_internal_jit_icache_coherence",
                    "wasmtime_internal_math", "libloading"}


def walker_methods():
    names = set()
    for path, start, end in loc.WALKER_OWN:
        lines = loc.read(path)
        s = next(i for i, l in enumerate(lines) if re.search(start, l))
        if end:
            e = next(i for i, l in enumerate(lines) if i > s and re.search(end, l))
        else:
            depth, e = 0, s
            for e in range(s, len(lines)):
                depth += lines[e].count("{") - lines[e].count("}")
                if depth == 0 and e > s:
                    break
        for l in lines[s:e]:
            m = re.match(r"\s+(?:pub(?:\([a-z]+\))? )?fn (\w+)", l)
            if m:
                names.add(m.group(1))
    return names


def crate_of(name):
    n = name
    m = re.match(r"^<(.*?)( as .*)?>::", n)
    if m:
        n = m.group(1)
    n = n.lstrip("&*").replace("mut ", "").replace("dyn ", "").lstrip("(")
    seg = re.split(r"::|<|\(|\[", n, maxsplit=1)[0]
    if not seg or "::" not in n or not re.match(r"^[A-Za-z_][A-Za-z0-9_]*$", seg):
        return "[C / other]"
    return seg


def group_of(name, walker):
    # The innermost helix path the symbol belongs to (an impl's type, else the path).
    m = re.match(r"^<(.*?)( as .*)?>::(\w+)", name)
    path = m.group(1) if m else name
    if m and m.group(1) == "helix::interp::Interp" and m.group(3) in walker:
        return "tree-walker: own evaluation"
    if path.startswith("helix::"):
        mod = path.split("::")[1]
        if mod == "interp":
            return "interp: shared helpers"
        if mod in ("bytecode",):
            return "bytecode compiler"
        if mod == "vm":
            return "VM"
        if mod in ("jit", "jitexplain"):
            return "JIT (helix side)"
        if mod == "fold":
            return "fold"
        if mod == "types":
            return "type checker"
        if mod in ("parser", "lexer"):
            return "parser + lexer"
        return "helix: other"
    c = crate_of(name)
    if c in CRANELIFT_CRATES or c.startswith("cranelift"):
        return "Cranelift + its crates"
    if c == "helix":
        return "helix: other"
    return "other crates"


def measure(path):
    walker = walker_methods()
    stripped = path + ".stripped-tmp"
    subprocess.run(["strip", "-o", stripped, path], check=True)
    data = open(stripped, "rb").read()
    os.remove(stripped)
    text = 0
    for line in subprocess.run(["size", "-A", path], capture_output=True, text=True).stdout.splitlines():
        f = line.split()
        if f and f[0] == ".text":
            text = int(f[1])
    groups, crates, top = {}, {}, []
    nm = subprocess.run(["nm", "-S", "--size-sort", "--demangle", path], capture_output=True, text=True).stdout
    for line in nm.splitlines():
        f = line.split(None, 3)
        if len(f) != 4 or f[2] not in "tTW":
            continue
        size, name = int(f[1], 16), f[3]
        g = group_of(name, walker)
        groups[g] = groups.get(g, 0) + size
        c = crate_of(name)
        crates[c] = crates.get(c, 0) + size
        if g in ("tree-walker: own evaluation",):
            top.append((size, name[:140]))
    top.sort(reverse=True)
    return {"file": path, "unstripped": os.path.getsize(path), "stripped": len(data), "gzip9": len(gzip.compress(data, 9)),
            "text": text, "groups": dict(sorted(groups.items(), key=lambda kv: -kv[1])),
            "crates": dict(sorted(crates.items(), key=lambda kv: -kv[1])[:25]), "walker_top": top[:15]}


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    res = [measure(p) for p in args]
    if "--json" in sys.argv:
        print(json.dumps(res, indent=1))
        return
    for r in res:
        print(f"== {r['file']}\nstripped {r['stripped']:,} B, gzip -9 {r['gzip9']:,} B, .text {r['text']:,} B")
        code = sum(r["groups"].values())
        for g, n in r["groups"].items():
            print(f"  {n:>12,} B  {100 * n / code:5.1f}%  {g}")
        print("  largest tree-walker symbols:")
        for s, n in r["walker_top"][:8]:
            print(f"    {s:>9,}  {n}")


if __name__ == "__main__":
    main()
