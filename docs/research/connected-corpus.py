#!/usr/bin/env python3
"""Corpus study for ADRs 0083-0086: how today's Helix programs handle failure, cross boundaries
(files, JSON, HTTP, databases) and repeat record shapes across them.

Standard library only. Reuses the tokenizer of types-corpus.py (same directory), so the same
caveats hold: it counts tokens, it does not resolve names. Every number in
docs/research/invoice-app-plan.md section 2 comes from one run:

    python3 docs/research/connected-corpus.py HELIX_ROOT RUST_MOBILE_ROOT

The corpus is std/*.helix, examples/**/*.helix (Helix) and ui/*.helix plus
templates/app/app.helix (rust-mobile), as in types-corpus.py, plus tests/cli.rs for SQL (no
Helix program in the corpus runs SQL).
"""
import importlib.util
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

_spec = importlib.util.spec_from_file_location("types_corpus", Path(__file__).with_name("types-corpus.py"))
tc = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(tc)

READS = {"read_json", "read_text", "read_csv", "read_parquet", "from_json", "parse_json",
         "http_get", "http_post", "http_request", "http_stream", "sqlite_query", "postgres_query",
         "postgres_execute", "postgres_open", "read_lines", "read_dir", "read_at"}
WRITES = {"write_to", "append_to", "write_csv", "write_parquet", "to_json", "rename", "create_new",
          "remove_file", "write_at"}


def scan(path):
    src = path.read_text()
    toks = tc.tokenize(src)
    c = Counter()
    n = len(toks)
    tried_names = set()
    for i, (k, t, ln) in enumerate(toks):
        nxt = toks[i + 1] if i + 1 < n else ("punct", "", 0)
        prev = toks[i - 1] if i else ("punct", "", 0)
        if k == "ident" and t == "try" and nxt[1] != "{":
            c["try expressions"] += 1
            # what the try wraps: the next identifier that is called
            j = i + 1
            while j < n and toks[j][0] != "ident":
                j += 1
            callee = toks[j][1] if j < n else ""
            if callee in READS:
                c["try around a boundary read"] += 1
            # `(try e).value` / `(try e).ok`: used in place
            if prev[1] == "(":
                close = tc.match_close(toks, i - 1)
                if close + 2 < n and toks[close + 1][1] == "." and toks[close + 2][1] in ("value", "ok", "error"):
                    c[f"try used in place: .{toks[close + 2][1]}"] += 1
            # `r = try e`: remember r
            if prev[1] == "=" and i >= 2 and toks[i - 2][0] == "ident":
                tried_names.add(toks[i - 2][1])
                c["try bound to a name"] += 1
        if k == "ident" and t == "raise" and nxt[1] == "(":
            c["raise calls"] += 1
            close = tc.match_close(toks, i + 1)
            if len(tc.split_top(toks, i + 2, close)) >= 2:
                c["raise calls with a help line"] += 1
        if k == "ident" and t.startswith("assert") and nxt[1] == "(":
            c["assert calls"] += 1
        if k == "punct" and t == "??":
            c["?? defaults"] += 1
        if k == "ident" and t == "is_missing" and prev[1] == ".":
            c[".is_missing()"] += 1
        if k == "ident" and t == "file_exists" and nxt[1] == "(":
            c["file_exists guards"] += 1
        if k == "ident" and t == "within" and nxt[1] == "(":
            c["within calls"] += 1
        if k == "ident" and prev[1] == "." and t in ("ok", "error", "value") and i >= 2 and toks[i - 2][1] in tried_names:
            c[f"read of a tried name: .{t}"] += 1
        if k == "ident" and nxt[1] == "(" and t in READS:
            c["boundary reads"] += 1
            c[f"read: {t}"] += 1
        if k == "ident" and nxt[1] == "(" and t in WRITES:
            c["boundary writes"] += 1
        if k == "ident" and t == "status" and prev[1] == ".":
            c[".status reads"] += 1
        if k == "ident" and t == "type_of" and nxt[1] == "(":
            c["type_of checks"] += 1
    # a field whose value is checked by hand after a boundary read: `x.get("k") ?? d`
    c["get(...) ?? default"] = len(re.findall(r'\.get\("[^"]+"\)\s*\?\?', src))
    return c, src


def shapes_of(path):
    r = tc.scan(path, path.read_text())
    return [rec["keys"] for rec in r["records"] if rec["keys"]], r


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    helix = Path(args[0] if args else ".")
    rm = Path(args[1] if len(args) > 1 else "../rust-mobile")
    groups = {
        "std": sorted((helix / "std").glob("*.helix")),
        "examples/apps": sorted((helix / "examples/apps").glob("*.helix")),
        "examples (other)": sorted(p for p in (helix / "examples").rglob("*.helix") if "apps" not in p.parts),
        "rust-mobile": sorted((rm / "ui").glob("*.helix")) + [rm / "templates/app/app.helix"],
    }
    totals = {}
    for g, ps in groups.items():
        t = Counter()
        for p in ps:
            c, _ = scan(p)
            t["files"] += 1
            t.update(c)
        totals[g] = t
    keys = sorted({k for t in totals.values() for k in t}, key=lambda k: (not k.startswith("files"), k))
    print("| Measure | " + " | ".join(groups) + " | All |")
    print("|---|" + "---:|" * (len(groups) + 1))
    for k in keys:
        vals = [totals[g][k] for g in groups]
        print(f"| {k} | " + " | ".join(str(v) for v in vals) + f" | {sum(vals)} |")

    # Record shapes that cross a file boundary: written in two or more files.
    where = defaultdict(set)
    count = Counter()
    for ps in groups.values():
        for p in ps:
            shapes, _ = shapes_of(p)
            for s in shapes:
                where[s].add(p.name)
                count[s] += 1
    multi = {s: fs for s, fs in where.items() if len(fs) >= 2 and len(s) >= 2}
    print()
    print(f"Record shapes (2+ keys) written in 2+ files: {len(multi)}, "
          f"{sum(count[s] for s in multi)} literals")
    for s, fs in sorted(multi.items(), key=lambda kv: -count[kv[0]])[:12]:
        print(f"- {{{', '.join(s)}}}: {count[s]} literals in {len(fs)} files")

    # The starter's item: every place that spells its fields.
    starter = rm / "templates/app/app.helix"
    if starter.exists():
        src = starter.read_text()
        sites = [i + 1 for i, line in enumerate(src.split("\n"))
                 if re.search(r"\btitle\b", line) and re.search(r"\b(id|done)\b", line)]
        print()
        print(f"Starter lines that spell an item's fields (id/title/done together): {len(sites)} "
              f"(lines {', '.join(map(str, sites))})")

    # SQL: where it is written, and how.
    cli = helix / "tests/cli.rs"
    if cli.exists():
        text = cli.read_text()
        calls = re.findall(r'(sqlite_query|postgres_query|postgres_execute|postgres_open|\.query|\.execute)\(\\?"[^"]*?\\"([^"\\]*)', text)
        sql = re.findall(r'(?:sqlite_query|postgres_query|postgres_execute|\.query|\.execute)\(\\?"[^\\]*\\", \\"([^\\]*)\\"', text)
        print()
        print("SQL in Helix programs of the corpus: 0 calls")
        print(f"SQL in tests/cli.rs (Helix snippets): {len(re.findall(r'(sqlite_query|postgres_query|postgres_execute|postgres_open)', text))} "
              f"mentions; statements with a placeholder: {sum(1 for s in sql if '?' in s or '$1' in s)} of {len(sql)} literal statements")


if __name__ == "__main__":
    main()
