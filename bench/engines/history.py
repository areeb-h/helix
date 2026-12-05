#!/usr/bin/env python3
"""What the engines cost and what the differential oracle has caught, from git history.
Standard library only.

    bench/engines/history.py bugs [--list FILE]   # engine disagreements that found a bug, by pair
    bench/engines/history.py features [-n 20]     # engine files touched by language changes

`bugs` is a HEURISTIC over commit messages (and CHANGELOG.md): a paragraph that names two or
more engines, uses the vocabulary of a disagreement (diverged, disagreed, "where the walker",
"while the VM", ...) and of a defect (fix, bug, caught, wrong). It is classified by the
engines it names: one that names the JIT (or a kernel, native code) involves the JIT; one that
names only the walker and the VM is walker-vs-VM. `--list` writes every matched paragraph, so
the count can be read and corrected by hand; read it before quoting the number.

`features` takes the last N language features (commits to src/parser.rs or src/ast.rs whose
subject says `lang:`/`feat`, plus the newest that name their syntax) and counts the files
each changed in each engine.
Needs the full history (`git fetch --unshallow` on a shallow clone).
"""
import argparse
import collections
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

W = re.compile(r"tree-walk|\bwalker|HELIX_NOVM|\bNOVM\b", re.I)
V = re.compile(r"\bVM\b|bytecode|HELIX_NOJIT|\bNOJIT\b")
J = re.compile(r"\bJIT\b|\bjitted\b|native (code|kernel)|\bkernels?\b|Cranelift", re.I)
DIS = re.compile(r"diverg|disagree|differ(ed|s)? |mismatch|byte-different|where the (vm|walker|tree-walker|jit|interpreter)|while the (vm|walker|tree-walker|jit)|(vm|walker|jit) (said|answered|printed|returned|raised|reported)", re.I)
BUG = re.compile(r"\bfix|\bbug|caught|found|wrong|silent", re.I)
NOT = re.compile(r"0 (undeclared )?divergence|zero divergence|no divergence|0 divergences|without divergence|dfdiff", re.I)
TOOLS = [
    ("opfuzz", re.compile(r"opfuzz", re.I)),
    ("deepvalues", re.compile(r"deepvalues", re.I)),
    ("engineparity / --engines", re.compile(r"engineparity|--engines", re.I)),
    ("differential fuzzer (tests)", re.compile(r"differential|fuzz", re.I)),
    ("corpus / vmparity / doc examples", re.compile(r"corpus|vmparity|doc.?example|doctest", re.I)),
]


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True, check=True).stdout


def paragraphs(text):
    """Blank-line paragraphs, with each bullet item its own paragraph."""
    out = []
    for block in re.split(r"\n\s*\n", text):
        items = re.split(r"\n(?=\s*[-*] )", block)
        out.extend(" ".join(i.split()) for i in items if i.strip())
    return out


def classify(p):
    w, v, j = bool(W.search(p)), bool(V.search(p)), bool(J.search(p))
    if (w + v + j) < 2 or not DIS.search(p) or not BUG.search(p) or NOT.search(p) and not re.search(r"\bfix", p, re.I):
        return None
    if j:
        pair = "walker vs JIT" if w and not v else ("VM vs JIT" if v and not w else "three engines, JIT named")
    else:
        pair = "walker vs VM"
    tool = next((name for name, rx in TOOLS if rx.search(p)), "not named")
    return pair, tool


def cmd_bugs(a):
    log = git("log", "--format=%x1e%h %ad %s%x1f%B", "--date=short")
    found = []
    for rec in log.split("\x1e"):
        if not rec.strip():
            continue
        head, _, body = rec.partition("\x1f")
        for p in paragraphs(body):
            c = classify(p)
            if c:
                found.append((head.strip(), c[0], c[1], p))
    with open(os.path.join(ROOT, "CHANGELOG.md"), encoding="utf-8") as f:
        for p in paragraphs(f.read()):
            c = classify(p)
            if c:
                found.append(("CHANGELOG.md", c[0], c[1], p))
    by_pair = collections.Counter(f[1] for f in found)
    by_tool = collections.Counter(f[2] for f in found)
    commits = len({f[0] for f in found if f[0] != "CHANGELOG.md"})
    print(f"{len(found)} paragraphs ({commits} commits + CHANGELOG.md) describe an engine disagreement and a defect")
    print("by the engines named:")
    for k, n in by_pair.most_common():
        print(f"  {n:>4}  {k}")
    print("by the tool named in the same paragraph:")
    for k, n in by_tool.most_common():
        print(f"  {n:>4}  {k}")
    if a.list:
        with open(a.list, "w", encoding="utf-8") as f:
            for head, pair, tool, p in found:
                f.write(f"## {head}\n[{pair}] [{tool}]\n{p}\n\n")
        print(f"paragraphs: {a.list}")


GROUPS = [
    ("walker", re.compile(r"^src/interp\.rs$|^src/interp/")),
    ("compiler", re.compile(r"^src/bytecode")),
    ("VM", re.compile(r"^src/vm")),
    ("JIT", re.compile(r"^src/jit")),
    ("fold", re.compile(r"^src/fold")),
    ("checker", re.compile(r"^src/types")),
]


def cmd_features(a):
    # A language feature: a commit to the parser or the syntax tree whose subject says it is
    # one (`lang:`/`feat`), or one of the recent ones whose subject names the syntax.
    feat = re.compile(r"^(lang|feat)\b|for loops|^Markup:|`t\.0`", re.I)
    cand = git("log", "--format=%h%x1f%s", "--", "src/parser.rs", "src/ast.rs").split("\n")
    hashes = [c.split("\x1f")[0] for c in cand if "\x1f" in c and feat.search(c.split("\x1f")[1])][: a.n]
    rows = []
    for h in hashes:
        subj = git("log", "-1", "--format=%ad %s", "--date=short", h).strip()
        files = [l for l in git("show", "--name-only", "--format=", h).split("\n") if l.endswith(".rs") and not l.endswith("tests.rs")]
        per = {g: sum(1 for f in files if rx.search(f)) for g, rx in GROUPS}
        rows.append((h, subj, per))
    print("commit   " + " ".join(f"{g:>8}" for g, _ in GROUPS) + "  subject")
    for h, subj, per in rows:
        print(f"{h:8} " + " ".join(f"{per[g]:>8}" for g, _ in GROUPS) + f"  {subj[:90]}")
    n = len(rows)
    touched = {g: sum(1 for _, _, per in rows if per[g]) for g, _ in GROUPS}
    print(f"of the last {n} language features, touched: " + ", ".join(f"{g} {touched[g]}" for g, _ in GROUPS))
    both = sum(1 for _, _, per in rows if per["walker"] and (per["compiler"] or per["VM"]))
    print(f"walker AND compiler/VM in the same commit: {both}/{n}")


def main():
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="cmd", required=True)
    b = sub.add_parser("bugs")
    b.add_argument("--list")
    f = sub.add_parser("features")
    f.add_argument("-n", type=int, default=20)
    a = p.parse_args()
    {"bugs": cmd_bugs, "features": cmd_features}[a.cmd](a)


if __name__ == "__main__":
    main()
