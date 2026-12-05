#!/usr/bin/env python3
"""Corpus study for ADR 0087 (breaking now): what each breaking change rewrites, counted.

Standard library only. Reuses the tokenizer of types-corpus.py (same directory): it counts
tokens, it does not resolve names, so every number is approximate where a construct is ambiguous
to a tokenizer. Every number in ADR 0087 comes from one run:

    python3 docs/research/breaking-corpus.py HELIX_ROOT RUST_MOBILE_ROOT

Unlike types-corpus.py and connected-corpus.py, the corpus here is every Helix file a breaking
change must rewrite in the same commit: all `*.helix` in both repositories (std, examples, tests,
bench, docs' runnable examples, rust-mobile's ui, templates, tests and spike), plus the recorded
sessions (`*.jsonl`) whose events name messages.
"""
import importlib.util
import json
import re
import sys
from collections import Counter
from pathlib import Path

_spec = importlib.util.spec_from_file_location("types_corpus", Path(__file__).with_name("types-corpus.py"))
tc = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(tc)

# src/capability.rs effect_of / method_effect_of, and src/registry.rs's time and random rows.
FN_EFFECT = {}
for n in ("sqlite_query read_csv read_parquet read_text read_json read_dir file_exists read_fasta read_fastq "
          "read_vcf read_bcf read_sam read_bam read_gff read_bed file_size file_info read_at read_bytes "
          "read_bytes_at").split():
    FN_EFFECT[n] = "fs-read"
for n in ("remove_file mkdir rename fsync sync_dir create_new write_at truncate remove_dir lock_file "
          "try_lock_file").split():
    FN_EFFECT[n] = "fs-write"
for n in "listen http_get http_post http_request http_stream postgres_query postgres_open".split():
    FN_EFFECT[n] = "net"
FN_EFFECT["run"] = "process"
FN_EFFECT["postgres_execute"] = "db-write"
for n in "now clock_monotonic sleep".split():
    FN_EFFECT[n] = "clock"
for n in "random randn random_int".split():
    FN_EFFECT[n] = "random (seeded)"
METHOD_EFFECT = {}
for n in "write_to append_to write_csv write_tsv write_json write_parquet write_fasta write_fastq".split():
    METHOD_EFFECT[n] = "fs-write"
for n in "accept poll respond sse stream send".split():
    METHOD_EFFECT[n] = "net (method)"
METHOD_EFFECT["execute"] = "db-write"

CMP = {"==", "!=", "<", ">", "<=", ">="}
MONEY = re.compile(r"^(price|prices|amount|amounts|total|totals|subtotal|cost|costs|balance|fee|fees|tax|"
                   r"vat|discount|paid|due|salary|revenue|budget|spent|income|expense|expenses)$")
SKIP = ("/target/", "/node_modules/", "/.git/", "/out/", "/dist/")


def files(root, pattern):
    return sorted(p for p in root.rglob(pattern) if not any(s in str(p) for s in SKIP))


def group_of(p, helix, rm):
    s = str(p)
    if s.startswith(str(rm)):
        r = p.relative_to(rm).parts
        if r[0] in ("ui", "templates"):
            return "rm: ui + starter"
        return "rm: tests, spike"
    r = p.relative_to(helix).parts
    if r[0] == "std":
        return "std"
    if r[0] == "examples":
        return "examples"
    return "tests, bench, docs"


def operand_field(toks, i, step):
    """The field name of a `x.f` operand next to the operator at i (step -1: left, +1: right)."""
    if step < 0:
        if i >= 2 and toks[i - 1][0] == "ident" and toks[i - 2][1] == ".":
            return toks[i - 1][1]
        return None
    j = i + 1
    last = None
    while j + 2 < len(toks) and toks[j][0] == "ident" and toks[j + 1][1] == ".":
        last = toks[j + 2][1] if toks[j + 2][0] == "ident" else None
        j += 2
    return last


def scan(p):
    src = p.read_text(errors="replace")
    toks = tc.tokenize(src)
    n = len(toks)
    c = Counter()
    c["files"] += 1
    c["lines"] += src.count("\n") + 1
    # fields this file treats as possibly missing: `x.f ??`, `x.f.is_missing()`
    maybe = set()
    for i, (k, t, _) in enumerate(toks):
        if k == "punct" and t == "??" and i >= 2 and toks[i - 2][1] == "." and toks[i - 1][0] == "ident":
            maybe.add(toks[i - 1][1])
        if k == "ident" and t == "is_missing" and i >= 3 and toks[i - 1][1] == "." and toks[i - 2][0] == "ident" and toks[i - 3][1] == ".":
            maybe.add(toks[i - 2][1])
    maybe.discard("value")
    for i, (k, t, ln) in enumerate(toks):
        prev = toks[i - 1] if i else ("punct", "", 0)
        nxt = toks[i + 1] if i + 1 < n else ("punct", "", 0)
        # C: missing
        if k == "ident" and t == "is_missing" and prev[1] == ".":
            c["C .is_missing()"] += 1
        if k == "punct" and t == "??":
            c["C ??"] += 1
        if k == "ident" and t == "missing" and prev[1] != ".":
            c["C the literal `missing`"] += 1
        if k == "punct" and t in CMP:
            c["C comparisons"] += 1
            lf, rf = operand_field(toks, i, -1), operand_field(toks, i, +1)
            left_get = prev[1] == ")" and _call_name(toks, i - 1) == "get"
            right_get = _starts_get(toks, i + 1)
            ev = (i >= 3 and toks[i - 3][1] == "e" and toks[i - 2][1] == "." and toks[i - 1][1] == "value") or \
                 (i + 3 < n and toks[i + 1][1] == "e" and toks[i + 2][1] == "." and toks[i + 3][1] == "value")
            if left_get or right_get:
                c["C comparisons on a .get(...)"] += 1
            elif ev:
                c["C comparisons on e.value"] += 1
            elif (lf and lf in maybe) or (rf and rf in maybe):
                c["C comparisons on a field the file defaults or tests"] += 1
            # already defaulted in place: `(x ?? d) == …`
            if prev[1] == ")" and _paren_has(toks, i - 1, "??"):
                c["C comparisons already behind ??"] += 1
        # E: ambient authority
        if k == "ident" and nxt[1] == "(" and prev[1] != "." and t in FN_EFFECT:
            c[f"E {FN_EFFECT[t]}"] += 1
            if FN_EFFECT[t] != "random (seeded)":
                c["E all authority calls"] += 1
        if k == "ident" and nxt[1] == "(" and prev[1] == "." and t in METHOD_EFFECT:
            c[f"E {METHOD_EFFECT[t]}"] += 1
            c["E all authority calls"] += 1
        if k == "ident" and t == "print" and nxt[1] == "(" and prev[1] != ".":
            c["E print (stays ambient)"] += 1
        # F: try
        if k == "ident" and t == "try" and nxt[1] != "{":
            c["F try"] += 1
        if k == "ident" and prev[1] == "." and t in ("ok", "error") and nxt[1] not in ("(", ":"):
            c[f"F .{t} reads"] += 1
        # B: messages
        if k == "ident" and t == "msg" and nxt[1] == ":":
            c["B msg: keys"] += 1
        if k == "ident" and t == "msg" and prev[1] == "." and i >= 2 and toks[i - 2][1] == "e":
            c["B e.msg"] += 1
        # G: money-looking numbers
        if k == "ident" and MONEY.match(t) and (nxt[1] == ":" or prev[1] == "."):
            c["G money-named fields"] += 1
        if k == "num" and re.fullmatch(r"\d+\.\d\d", t):
            c["G literals with two decimals"] += 1
        if k == "ident" and t == "rational" and nxt[1] == "(":
            c["G rational(...)"] += 1
    c["G :.2f formats"] = len(re.findall(r":\.2f\}", src))
    c["G round(x, 2)"] = len(re.findall(r"round\([^()]*(?:\([^()]*\))?[^()]*,\s*2\)", src))
    # B: SESSION lists
    m = re.search(r"^SESSION\s*=\s*\[", src, re.M)
    if m:
        open_at = m.end() - 1
        depth, j = 0, open_at
        while j < len(src):
            depth += {"[": 1, "]": -1}.get(src[j], 0)
            if depth == 0:
                break
            j += 1
        c["B SESSION lists"] += 1
        c["B SESSION events"] += len(re.findall(r"\bmsg:", src[open_at:j]))
    return c


def _call_name(toks, close):
    depth = 0
    j = close
    while j >= 0:
        if toks[j][1] == ")":
            depth += 1
        elif toks[j][1] == "(":
            depth -= 1
            if depth == 0:
                return toks[j - 1][1] if j and toks[j - 1][0] == "ident" else None
        j -= 1
    return None


def _starts_get(toks, i):
    j = i
    while j + 2 < len(toks) and toks[j][0] == "ident" and toks[j + 1][1] == ".":
        if toks[j + 2][1] == "get" and j + 3 < len(toks) and toks[j + 3][1] == "(":
            return True
        j += 2
    return False


def _paren_has(toks, close, what):
    depth = 0
    j = close
    while j >= 0:
        if toks[j][1] == ")":
            depth += 1
        elif toks[j][1] == "(":
            depth -= 1
            if depth == 0:
                return False
        elif toks[j][1] == what and depth == 1:
            return True
        j -= 1
    return False


def tapes(helix, rm):
    c = Counter()
    for root in (helix, rm):
        for p in files(root, "*.jsonl"):
            n = 0
            for line in p.read_text(errors="replace").splitlines():
                line = line.strip()
                if not line or line.startswith("#"):
                    continue
                try:
                    v = json.loads(line)
                except ValueError:
                    continue
                ev = v.get("event") if isinstance(v, dict) and v.get("kind") == "event" else v
                if isinstance(ev, dict) and ("msg" in ev or _rec_has_msg(ev)):
                    n += 1
            if n:
                c["recorded files with events"] += 1
                c["recorded events"] += n
    return c


def _rec_has_msg(ev):
    r = ev.get("record") if isinstance(ev, dict) else None
    return isinstance(r, list) and any(isinstance(kv, list) and kv and kv[0] == "msg" for kv in r)


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    helix = Path(args[0] if args else ".").resolve()
    rm = Path(args[1] if len(args) > 1 else "../rust-mobile").resolve()
    groups = ["std", "examples", "tests, bench, docs", "rm: ui + starter", "rm: tests, spike"]
    totals = {g: Counter() for g in groups}
    for root in (helix, rm):
        for p in files(root, "*.helix"):
            totals[group_of(p, helix, rm)].update(scan(p))
    keys = sorted({k for t in totals.values() for k in t}, key=lambda k: (k not in ("files", "lines"), k))
    print("| Measure | " + " | ".join(groups) + " | All |")
    print("|---|" + "---:|" * (len(groups) + 1))
    for k in keys:
        vals = [totals[g][k] for g in groups]
        print(f"| {k} | " + " | ".join(f"{v:,}" for v in vals) + f" | {sum(vals):,} |")
    print()
    for k, v in sorted(tapes(helix, rm).items()):
        print(f"- {k}: {v:,}")


if __name__ == "__main__":
    main()
