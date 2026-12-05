#!/usr/bin/env python3
"""Lines of Rust per execution engine (bench/engines/README.md). Standard library only.

    bench/engines/loc.py            # table: tree-walker's own loop, shared helpers, compiler+VM, JIT, fold
    bench/engines/loc.py --json

Counts non-blank lines, without `#[cfg(test)]` modules and without files named tests.rs.
The split of src/interp* is by what the other engines call: the `impl Interp` blocks that
evaluate syntax (eval, exec, bind, call_function*, eval_tail, the comprehension and frame-verb
evaluators) are the tree-walker's own loop; everything else there (eval_binary, call_builtin,
call_method, the builtins and methods, access, growth) is shared with the VM, which runs it
through an `Interp` held as its builtin host.
"""
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# (file, first line, last line) of the walker's own evaluation, 1-based, inclusive. Found by
# the markers below, not by fixed numbers, so the script survives edits.
WALKER_OWN = [
    ("src/interp.rs", r"^    pub fn run\(&mut self, program", r"^pub\(crate\) fn eval_unary\("),
    ("src/interp/comprehensions.rs", r"^impl super::Interp \{", None),
    ("src/interp/dataframe_ops.rs", r"^impl super::Interp \{", None),
]


def strip_tests(lines):
    """Drop `#[cfg(test)] mod x { ... }` blocks (brace-matched) and their attribute line."""
    out, i = [], 0
    while i < len(lines):
        if lines[i].strip() == "#[cfg(test)]" and i + 1 < len(lines) and re.match(r"\s*(pub(\(crate\))? )?mod \w+\s*\{", lines[i + 1]):
            depth, j = 0, i + 1
            while j < len(lines):
                depth += lines[j].count("{") - lines[j].count("}")
                j += 1
                if depth <= 0:
                    break
            i = j
            continue
        out.append(lines[i])
        i += 1
    return out


def count(lines):
    return sum(1 for l in lines if l.strip() and not l.strip().startswith("//"))


def read(path):
    with open(os.path.join(ROOT, path), encoding="utf-8") as f:
        return f.read().split("\n")


def rs_files(*paths):
    out = []
    for p in paths:
        full = os.path.join(ROOT, p)
        if os.path.isfile(full):
            out.append(p)
        elif os.path.isdir(full):
            for d, _, fs in os.walk(full):
                for f in fs:
                    if f.endswith(".rs") and f != "tests.rs":
                        out.append(os.path.relpath(os.path.join(d, f), ROOT))
    return sorted(out)


def walker_split():
    own = 0
    own_ranges = {}
    for path, start, end in WALKER_OWN:
        lines = read(path)
        s = next(i for i, l in enumerate(lines) if re.search(start, l))
        if end:
            e = next(i for i, l in enumerate(lines) if i > s and re.search(end, l))
        else:  # to the closing brace of the impl block
            depth, e = 0, s
            for e in range(s, len(lines)):
                depth += lines[e].count("{") - lines[e].count("}")
                if depth == 0 and e > s:
                    break
            e += 1
        own_ranges[path] = (s, e)
        own += count(lines[s:e])
    shared = 0
    for path in rs_files("src/interp.rs", "src/interp"):
        lines = strip_tests(read(path))
        if path in own_ranges:
            s, e = own_ranges[path]
            raw = read(path)
            lines = strip_tests(raw[:s] + raw[e:])
        shared += count(lines)
    return own, shared


def total(*paths):
    return sum(count(strip_tests(read(p))) for p in rs_files(*paths))


def main():
    own, shared = walker_split()
    rows = [
        ("tree-walker's own evaluation (eval, exec, calls, comprehension/frame-verb evaluators)", own),
        ("shared helpers in src/interp* (operators, builtins, methods, access, growth)", shared),
        ("bytecode compiler (src/bytecode.rs, src/bytecode/)", total("src/bytecode.rs", "src/bytecode")),
        ("VM (src/vm.rs)", total("src/vm.rs")),
        ("JIT (src/jit.rs, src/jit/)", total("src/jit.rs", "src/jit")),
        ("jit-explain (src/jitexplain.rs)", total("src/jitexplain.rs")),
        ("fold, whose constants the walker evaluates (src/fold/)", total("src/fold")),
        ("type checker (src/types.rs, src/types/)", total("src/types.rs", "src/types")),
        ("parser (src/parser.rs, src/lexer.rs)", total("src/parser.rs", "src/lexer.rs")),
    ]
    if "--json" in sys.argv:
        print(json.dumps(dict(rows), indent=1))
        return
    for name, n in rows:
        print(f"{n:>7,}  {name}")


if __name__ == "__main__":
    main()
