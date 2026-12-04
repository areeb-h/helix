#!/usr/bin/env python3
"""Corpus study for ADR 0080 (declared types): messages, record shapes and `match` sites.

Standard library only. It reads Helix source with a small tokenizer (strings with `{…}` holes,
comments, markup attributes) rather than the real parser, so the counts are approximate where
noted; every number in docs/research/2026-12-types-corpus.md comes from one run of this script:

    python3 docs/research/types-corpus.py [--json] HELIX_ROOT RUST_MOBILE_ROOT

The corpus is std/ui.helix, examples/**/*.helix (Helix) and ui/*.helix plus
templates/app/app.helix (rust-mobile).
"""
import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

EVENT_PROPS = {"click", "dblclick", "contextmenu", "input", "change", "submit", "dismiss",
               "scroll", "keydown", "drag", "reorder", "resize", "drop"}


# --- tokens -------------------------------------------------------------------------------

def tokenize(src):
    """(kind, text, line) with kind in ident, num, str, istr, punct. Comments are dropped;
    an interpolated string is one `istr` token whose text is its literal parts (holes as `{}`)."""
    toks, i, n, line = [], 0, len(src), 1

    def read_string(i, q, triple):
        # returns (literal_text, has_holes, new_i, newlines)
        out, holes, nl = [], False, 0
        end = q * 3 if triple else q
        i += len(end)
        while i < n:
            if src.startswith(end, i):
                return "".join(out), holes, i + len(end), nl
            c = src[i]
            if c == "\n":
                nl += 1
            if c == "\\" and i + 1 < n:
                out.append(src[i + 1]); i += 2; continue
            if c == "{":
                if i + 1 < n and src[i + 1] == "{":
                    out.append("{"); i += 2; continue
                holes = True
                depth, i = 1, i + 1
                while i < n and depth:
                    d = src[i]
                    if d in "\"'":
                        _, _, i, k = read_string(i, d, src.startswith(d * 3, i) and d == "'")
                        nl += k
                        continue
                    if d == "\n":
                        nl += 1
                    depth += (d == "{") - (d == "}")
                    i += 1
                out.append("{}")
                continue
            if c == "}" and i + 1 < n and src[i + 1] == "}":
                out.append("}"); i += 2; continue
            out.append(c); i += 1
        return "".join(out), holes, i, nl

    while i < n:
        c = src[i]
        if c == "\n":
            line += 1; i += 1; continue
        if c in " \t\r":
            i += 1; continue
        if c == "#":
            while i < n and src[i] != "\n":
                i += 1
            continue
        if src.startswith('"""', i):
            j = src.index('"""', i + 3) + 3
            text = src[i + 3:j - 3]
            toks.append(("str", text, line)); line += text.count("\n"); i = j; continue
        if c in "\"'":
            triple = c == "'" and src.startswith("'''", i)
            text, holes, j, nl = read_string(i, c, triple)
            toks.append(("istr" if holes else "str", text, line)); line += nl; i = j; continue
        if c.isalpha() or c == "_" or c == "@":
            j = i + 1
            while j < n and (src[j].isalnum() or src[j] == "_"):
                j += 1
            toks.append(("ident", src[i:j], line)); i = j; continue
        if c.isdigit():
            j = i + 1
            while j < n and (src[j].isalnum() or src[j] in "._") and not src.startswith("..", j):
                j += 1
            toks.append(("num", src[i:j], line)); i = j; continue
        for p in ("...", "..=", "=>", "->", "==", "!=", "<=", ">=", "??", "..", "**", "//"):
            if src.startswith(p, i):
                toks.append(("punct", p, line)); i += len(p); break
        else:
            toks.append(("punct", c, line)); i += 1
    return toks


OPEN, CLOSE = {"(": ")", "[": "]", "{": "}"}, {")", "]", "}"}


def match_close(toks, i):
    """Index of the bracket closing toks[i]."""
    depth = 0
    for j in range(i, len(toks)):
        k, t, _ = toks[j]
        if k == "punct" and t in OPEN:
            depth += 1
        elif k == "punct" and t in CLOSE:
            depth -= 1
            if depth == 0:
                return j
    return len(toks) - 1


def split_top(toks, a, b, sep=","):
    """Split toks[a:b] on `sep` at bracket depth 0."""
    parts, depth, start = [], 0, a
    for j in range(a, b):
        k, t, _ = toks[j]
        if k == "punct" and t in OPEN:
            depth += 1
        elif k == "punct" and t in CLOSE:
            depth -= 1
        elif k == "punct" and t == sep and depth == 0:
            parts.append((start, j)); start = j + 1
    if start < b:
        parts.append((start, b))
    return parts


def text_of(toks, a, b):
    return " ".join(t for _, t, _ in toks[a:b])


# --- one file -----------------------------------------------------------------------------

def is_record_brace(toks, i):
    """Whether the `{` at i opens a record literal/update (not a block, match body or pattern)."""
    prev = toks[i - 1] if i else ("punct", "", 0)
    if prev[0] == "ident" and prev[1] in ("do",):
        return False
    nxt = toks[i + 1] if i + 1 < len(toks) else ("punct", "", 0)
    if nxt[1] == "}":
        return True
    if nxt[1] == "...":
        return True
    nn = toks[i + 2] if i + 2 < len(toks) else ("punct", "", 0)
    return nxt[0] in ("ident", "str") and nn[1] == ":"


def scan(path, src):
    toks = tokenize(src)
    r = {
        "file": str(path), "lines": src.count("\n") + 1,
        "match_sites": [], "records": [], "updates": [], "gets": 0,
        "event_prop_literals": [], "event_prop_dynamic": 0, "markup_event_literals": [],
        "msg_key_literals": [], "interp_messages": [], "fns": {}, "calls": [],
        "rust_enums": [], "single_key_variants": [], "field_reads": Counter(),
        "starts_with_guards": 0,
    }
    match_braces = set()
    # match sites
    for i, (k, t, ln) in enumerate(toks):
        if k == "ident" and t == "match":
            # scrutinee: up to the `{` at depth 0
            j, depth = i + 1, 0
            while j < len(toks):
                kk, tt, _ = toks[j]
                if kk == "punct" and tt in "([" :
                    depth += 1
                elif kk == "punct" and tt in ")]":
                    depth -= 1
                elif kk == "punct" and tt == "{" and depth == 0:
                    break
                j += 1
            if j >= len(toks):
                continue
            match_braces.add(j)
            scrut = text_of(toks, i + 1, j)
            end = match_close(toks, j)
            arms = []
            for a, b in split_top(toks, j + 1, end):
                # pattern: up to the first `=>` at depth 0
                depth, arrow = 0, None
                for x in range(a, b):
                    kk, tt, _ = toks[x]
                    if kk == "punct" and tt in OPEN:
                        depth += 1
                    elif kk == "punct" and tt in CLOSE:
                        depth -= 1
                    elif kk == "punct" and tt == "=>" and depth == 0:
                        arrow = x; break
                if arrow is None:
                    continue
                pat_toks = toks[a:arrow]
                guard = any(kk == "ident" and tt == "if" for kk, tt, _ in pat_toks)
                gi = next((x for x, (kk, tt, _) in enumerate(pat_toks) if kk == "ident" and tt == "if"), len(pat_toks))
                pat = pat_toks[:gi]
                body = text_of(toks, arrow + 1, b)
                if guard and "starts_with" in text_of(toks, a, arrow):
                    r["starts_with_guards"] += 1
                arms.append({"pattern": pat, "guard": guard, "body": body})
            r["match_sites"].append({"line": ln, "scrutinee": scrut, "arms": arms})
    # records, updates, gets, event props
    for i, (k, t, ln) in enumerate(toks):
        if k == "punct" and t == "{" and i not in match_braces and is_record_brace(toks, i):
            end = match_close(toks, i)
            keys, spread = [], None
            for a, b in split_top(toks, i + 1, end):
                if toks[a][1] == "...":
                    spread = text_of(toks, a + 1, b)
                    continue
                if b - a >= 2 and toks[a][0] in ("ident", "str") and toks[a + 1][1] == ":":
                    key = toks[a][1]
                    keys.append(key)
                    val = toks[a + 2:b]
                    if key in EVENT_PROPS:
                        if len(val) == 1 and val[0][0] == "str":
                            r["event_prop_literals"].append((key, val[0][1], ln))
                        elif len(val) == 1 and val[0][0] == "istr":
                            r["interp_messages"].append((key, val[0][1], ln))
                        elif not (len(val) == 1 and val[0][1] == "missing"):
                            r["event_prop_dynamic"] += 1
                    if key in ("msg", "environment") and len(val) == 1 and val[0][0] == "str":
                        r["msg_key_literals"].append((val[0][1], ln))
                    if key == "msg" and len(val) == 1 and val[0][0] == "istr":
                        r["interp_messages"].append(("msg", val[0][1], ln))
            # a pattern `{ok: true, value: v}` inside a match arm is counted by the match pass
            if spread is None:
                r["records"].append({"line": ln, "keys": tuple(sorted(keys))})
                if len(keys) == 1 and keys[0][:1].isupper():
                    r["single_key_variants"].append((keys[0], ln))
            else:
                r["updates"].append({"line": ln, "base": spread, "keys": tuple(keys)})
        if k == "ident" and t == "get" and i and toks[i - 1][1] == "." and i + 2 < len(toks) and toks[i + 1][1] == "(" and toks[i + 2][0] == "str":
            r["gets"] += 1
        if k == "ident" and i + 2 < len(toks) and toks[i + 1][1] == "." and toks[i + 2][0] == "ident" and (i + 3 >= len(toks) or toks[i + 3][1] != "("):
            if not (i and toks[i - 1][1] == "."):
                r["field_reads"][t] += 1
    # markup event attributes: click="save"
    for m in re.finditer(r'<[A-Za-z][^<>]*>', src):
        for a in re.finditer(r'\b(' + "|".join(sorted(EVENT_PROPS)) + r')="([^"{}]+)"', m.group(0)):
            r["markup_event_literals"].append((a.group(1), a.group(2)))
    # `## rust: pub enum` lines
    for m in re.finditer(r"^##\s*rust:\s*(?:pub\s+)?enum\s+(\w+)\s*\{([^}]*)\}", src, re.M):
        r["rust_enums"].append((m.group(1), [v.strip() for v in m.group(2).split(",") if v.strip()]))
    # function definitions and calls (for message-parameter inference)
    for i, (k, t, ln) in enumerate(toks):
        if k == "ident" and t == "fn" and i + 2 < len(toks) and toks[i + 1][0] == "ident" and toks[i + 2][1] == "(":
            name = toks[i + 1][1]
            close = match_close(toks, i + 2)
            params = []
            for a, b in split_top(toks, i + 3, close):
                params.append(toks[a][1])
            # body: up to the next top-level `fn`/`export` at line start (approximation)
            j = close + 1
            while j < len(toks) and not (toks[j][0] == "ident" and toks[j][1] in ("fn", "export") and toks[j][2] != toks[j - 1][2]):
                j += 1
            r["fns"][name] = {"params": params, "body": (close + 1, j)}
    r["_toks"] = toks
    return r


# --- message parameters ---------------------------------------------------------------------

def message_params(files):
    """{fn name: set of param indexes that become a message}, to a fixed point over every file:
    a parameter is a message parameter when the body puts it at an event prop, at a `msg:` key,
    or passes it in a message position of another such function."""
    defs = {}
    for f in files:
        for name, d in f["fns"].items():
            defs.setdefault(name, []).append((f["_toks"], d))
    mp = defaultdict(set)
    changed = True
    while changed:
        changed = False
        for name, ds in defs.items():
            for toks, d in ds:
                a, b = d["body"]
                for pi, p in enumerate(d["params"]):
                    if pi in mp[name]:
                        continue
                    hit = False
                    for x in range(a, b - 2):
                        if toks[x][0] in ("ident", "str") and toks[x][1] in EVENT_PROPS | {"msg", "environment"} and toks[x + 1][1] == ":" and toks[x + 2][1] == p and toks[x + 3][1] in (",", "}", ")"):
                            hit = True; break
                        if toks[x][0] == "ident" and toks[x + 1][1] == "(" and toks[x][1] in mp:
                            close = match_close(toks, x + 1)
                            for ai, (c, e) in enumerate(split_top(toks, x + 2, close)):
                                named = e - c >= 3 and toks[c][0] == "ident" and toks[c + 1][1] == ":"
                                arg = toks[c + 2:e] if named else toks[c:e]
                                if len(arg) == 1 and arg[0][1] == p:
                                    callee_params = defs[toks[x][1]][0][1]["params"]
                                    idx = callee_params.index(toks[c][1]) if named and toks[c][1] in callee_params else ai
                                    if idx in mp[toks[x][1]]:
                                        hit = True
                            if hit:
                                break
                    if hit:
                        mp[name].add(pi); changed = True
    return mp, defs


def sent_at_calls(f, mp, defs):
    """String literals passed in a message position of a message-taking function."""
    toks, lits, dyn, interp = f["_toks"], [], 0, []
    for x in range(len(toks) - 1):
        if toks[x][0] == "ident" and toks[x + 1][1] == "(" and toks[x][1] in mp and mp[toks[x][1]]:
            if x and toks[x - 1][1] == "fn":
                continue
            close = match_close(toks, x + 1)
            params = defs[toks[x][1]][0][1]["params"]
            for ai, (c, e) in enumerate(split_top(toks, x + 2, close)):
                named = e - c >= 3 and toks[c][0] == "ident" and toks[c + 1][1] == ":" and toks[c][1] in params
                idx = params.index(toks[c][1]) if named else ai
                if idx not in mp[toks[x][1]]:
                    continue
                arg = toks[c + 2:e] if named else toks[c:e]
                if len(arg) == 1 and arg[0][0] == "str":
                    lits.append((toks[x][1], arg[0][1], toks[x][2]))
                elif len(arg) == 1 and arg[0][0] == "istr":
                    interp.append((toks[x][1], arg[0][1], toks[x][2]))
                elif not (len(arg) == 1 and arg[0][1] == "missing"):
                    dyn += 1
    return lits, dyn, interp


# --- classification -----------------------------------------------------------------------

def classify_pattern(pat):
    kinds = {k for k, _, _ in pat}
    txt = [t for _, t, _ in pat]
    if txt == ["_"]:
        return "wildcard"
    if len(pat) == 1 and pat[0][0] == "ident" and txt[0] not in ("true", "false", "missing"):
        return "binding"
    if txt and txt[0] == "{":
        return "record"
    if txt and txt[0] == "(":
        return "tuple"
    if all(k == "str" or t == "|" for k, t, _ in pat):
        return "string"
    if txt and all(t in ("true", "false", "|") for t in txt):
        return "bool"
    if txt == ["missing"]:
        return "missing"
    if all(k == "num" or t in ("|", "..", "-") for k, t, _ in pat):
        return "number"
    return "other"


def classify_site(site):
    kinds = [classify_pattern(a["pattern"]) for a in site["arms"]]
    real = [k for k in kinds if k not in ("wildcard", "binding")]
    catch = any(k in ("wildcard", "binding") and not a["guard"] for k, a in zip(kinds, site["arms"]))
    if site["scrutinee"].endswith(". msg"):
        cls = "message"
    elif real and all(k == "string" for k in real):
        cls = "strings"
    elif real and all(k == "record" for k in real):
        cls = "records"
    elif real and all(k == "tuple" for k in real):
        cls = "tuples"
    elif real and all(k in ("bool",) for k in real):
        cls = "bool"
    elif real and all(k == "number" for k in real):
        cls = "numbers"
    elif not real:
        cls = "catch-all only"
    else:
        cls = "mixed"
    return cls, catch, kinds


def arm_value_use(site, arm):
    base = site["scrutinee"].split(" .")[0].strip()
    body = arm["body"]
    v = f"{base} . value"
    uses = v in body
    conv = any(s in body for s in (f"to_int ( {v}", f"to_float ( {v}", f"{v} . get (", f"{v} ??"))
    return uses, conv


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    helix = Path(args[0] if args else ".")
    rm = Path(args[1] if len(args) > 1 else "../rust-mobile")
    groups = {
        "std.ui": [helix / "std/ui.helix"],
        "examples/apps": sorted((helix / "examples/apps").glob("*.helix")),
        "examples (other)": sorted(p for p in (helix / "examples").rglob("*.helix") if "apps" not in p.parts),
        "rust-mobile ui": sorted((rm / "ui").glob("*.helix")),
        "rust-mobile starter": [rm / "templates/app/app.helix"],
    }
    files = {g: [scan(p, p.read_text()) for p in ps] for g, ps in groups.items()}
    allf = [f for fs in files.values() for f in fs]
    mp, defs = message_params(allf)
    out = {"message_params": {k: sorted(v) for k, v in mp.items() if v}}
    totals = {}
    for g, fs in files.items():
        t = Counter()
        shapes = Counter()
        arms_by_msg = []
        for f in fs:
            t["files"] += 1
            t["lines"] += f["lines"]
            lits, dyn, interp = sent_at_calls(f, mp, defs)
            t["sent: literal at a component's message parameter"] += len(lits)
            t["sent: literal at an event prop"] += len(f["event_prop_literals"])
            t["sent: literal in markup"] += len(f["markup_event_literals"])
            t["sent: literal at a `msg:` key (timers, events, menus)"] += len(f["msg_key_literals"])
            t["sent: interpolated name (payload in the name)"] += len(interp) + len(f["interp_messages"])
            t["sent: computed (model, parameter, data)"] += dyn + f["event_prop_dynamic"]
            t["record literals"] += len(f["records"])
            t["record updates {...x, k: v}"] += len(f["updates"])
            t["record updates of the model (base `m`)"] += sum(1 for u in f["updates"] if u["base"] == "m")
            t["field reads x.f (not methods)"] += sum(f["field_reads"].values())
            t["field reads on the model `m.f`"] += f["field_reads"]["m"]
            t["field reads on the event `e.f`"] += f["field_reads"]["e"]
            t[".get(\"k\") reads"] += f["gets"]
            t["single-key Capitalised records {Freeze: id}"] += len(f["single_key_variants"])
            t["`## rust: enum` declarations"] += len(f["rust_enums"])
            t["`## rust: enum` variants"] += sum(len(v) for _, v in f["rust_enums"])
            t["prefix guards (starts_with)"] += f["starts_with_guards"]
            for rec in f["records"]:
                if rec["keys"]:
                    shapes[rec["keys"]] += 1
            for site in f["match_sites"]:
                cls, catch, kinds = classify_site(site)
                t["match sites"] += 1
                t[f"match sites: {cls}"] += 1
                t["match arms"] += len(site["arms"])
                t["match arms with a guard"] += sum(1 for a in site["arms"] if a["guard"])
                if catch:
                    t["match sites with a catch-all"] += 1
                if any(k == "record" for k in kinds):
                    t["match sites with a record pattern"] += 1
                if cls in ("message", "strings", "bool", "records") or (cls == "mixed" and "record" in kinds):
                    t["match sites the design types (exhaustive)"] += 1
                if cls == "message":
                    arms = [a for a, k in zip(site["arms"], kinds) if k == "string"]
                    names = []
                    for a in arms:
                        names += [tt for kk, tt, _ in a["pattern"] if kk == "str"]
                        u, c = arm_value_use(site, a)
                        t["message arms reading e.value"] += u
                        t["message arms converting or defaulting e.value"] += c
                    t["messages handled (arms of `match e.msg`)"] += len(names)
                    arms_by_msg.append((f["file"], site["line"], names, catch))
        t["distinct record shapes"] = len(shapes)
        t["record shapes written 2+ times"] = sum(1 for s, n in shapes.items() if n >= 2)
        t["record literals of a repeated shape"] = sum(n for s, n in shapes.items() if n >= 2)
        totals[g] = t
        out[g] = {"totals": dict(t), "message_matches": arms_by_msg,
                  "top_shapes": [(list(s), n) for s, n in shapes.most_common(8)]}
    if "--json" in sys.argv:
        print(json.dumps(out, indent=1, default=str))
        return
    keys = []
    for t in totals.values():
        for k in t:
            if k not in keys:
                keys.append(k)
    gs = list(totals)
    print("| Measure | " + " | ".join(gs) + " | All |")
    print("|---|" + "---:|" * (len(gs) + 1))
    for k in keys:
        vals = [totals[g].get(k, 0) for g in gs]
        print(f"| {k} | " + " | ".join(str(v) for v in vals) + f" | {sum(vals)} |")
    print()
    print("Message-taking functions found:", len(out["message_params"]))
    for g in gs:
        for fn, ln, names, catch in out[g]["message_matches"]:
            print(f"- {Path(fn).name}:{ln}: {len(names)} messages, catch-all={catch}")


if __name__ == "__main__":
    main()
