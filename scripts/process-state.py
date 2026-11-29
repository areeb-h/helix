#!/usr/bin/env python3
"""Every piece of process-wide state in Helix is in ADR 0069's audit table, and the table names
nothing that is gone.

ADR 0069 D5 (step 3) lists the state a process holds for Helix -- `static` and `thread_local!`
items, `OnceLock`/`LazyLock` cells, reads of the environment, the executable's path, the working
directory and the arguments, process-wide calls (hooks, signals, `exit`, the allocator, rayon's
global pool, `libc`) -- and decides, for each, whether it is an immutable table, policy, per-run
state or configuration from the environment. An embedded runtime (step 4) is safe only while
that table is the truth, so a new site that is not in it fails here, in the change that makes
it, and so does a row whose site no longer exists.

The scan is a Rust tokenizer, not a grep: comments, strings and character literals cannot
produce a site and cannot hide one, a declaration split over lines is one site, and test-only
code (`#[cfg(test)]` items and the files their `mod x;` declares) is left out, because it is not
in the library a host links. A site is keyed by its FILE and its NAME -- the item's name, the
environment variable's, or `call@enclosing_fn` for a call -- never by a count or a line, so an
unrelated edit cannot fail the check and a new site in a file the table already covers still
does. The line numbers in the table are where each site was when its row was written.

Two rules are checked beyond membership, because they are what keeps an embedded runtime away
from the host's process (ADR 0069 D4):

  * outside `src/main.rs`, nothing reads the environment, the executable's path or the
    arguments except through `src/launch.rs` (`launch::var`, `launch::var_os`,
    `launch::current_exe`, `launch::args`), which answers only for the `helix` command line;
  * `src/launch.rs` itself calls none of `std::env`'s readers: the executable hands it them.

    python3 scripts/process-state.py           # exit 1, one line per difference
    python3 scripts/process-state.py --list    # every site found: file, line, kind, name
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
ADR = ROOT / "docs" / "adr" / "0069-an-embeddable-runtime.md"
BEGIN = "<!-- process-state:begin -->"
END = "<!-- process-state:end -->"
CATEGORIES = ("immutable", "policy", "per-run", "environment")

# --- The tokenizer. ----------------------------------------------------------------------------

IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
NUMBER = re.compile(r"[0-9][0-9A-Za-z_]*(\.[0-9][0-9A-Za-z_]*)?")


def tokens(text):
    """(kind, value, line) for every token: `id`, `str` (the literal's contents), `char`,
    `life` (a lifetime or label), `num`, `punct` (`::` is one token)."""
    i, n, line = 0, len(text), 1
    out = []
    while i < n:
        c = text[i]
        if c == "\n":
            line += 1
            i += 1
        elif c.isspace():
            i += 1
        elif text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
        elif text.startswith("/*", i):
            depth, i = 1, i + 2
            while i < n and depth:
                if text.startswith("/*", i):
                    depth, i = depth + 1, i + 2
                elif text.startswith("*/", i):
                    depth, i = depth - 1, i + 2
                else:
                    line += text[i] == "\n"
                    i += 1
        elif (m := re.compile(r"(?:br|cr|r)(#*)\"").match(text, i)) :
            hashes = m.group(1)
            close = '"' + hashes
            j = text.find(close, m.end())
            j = n if j < 0 else j
            out.append(("str", text[m.end():j], line))
            line += text.count("\n", i, j)
            i = j + len(close)
        elif c == '"' or (c in "bc" and text.startswith('"', i + 1)):
            start = i
            i += 1 if c == '"' else 2
            buf = []
            while i < n and text[i] != '"':
                if text[i] == "\\":
                    buf.append(text[i:i + 2])
                    i += 2
                else:
                    buf.append(text[i])
                    i += 1
            out.append(("str", "".join(buf), line))
            line += text.count("\n", start, i)
            i += 1
        elif c == "'" or (c == "b" and text.startswith("'", i + 1)):
            k = i + (1 if c == "'" else 2)
            if k < n and text[k] == "\\":
                j = text.find("'", k + 2)
                out.append(("char", text[k:j], line))
                i = j + 1
            elif k + 1 < n and text[k + 1] == "'":
                out.append(("char", text[k], line))
                i = k + 2
            else:
                m = IDENT.match(text, k)
                out.append(("life", m.group(0) if m else "", line))
                i = m.end() if m else k
        elif text.startswith("r#", i) and IDENT.match(text, i + 2):
            m = IDENT.match(text, i + 2)
            out.append(("id", m.group(0), line))
            i = m.end()
        elif (m := IDENT.match(text, i)):
            out.append(("id", m.group(0), line))
            i = m.end()
        elif (m := NUMBER.match(text, i)):
            out.append(("num", m.group(0), line))
            i = m.end()
        elif text.startswith("::", i):
            out.append(("punct", "::", line))
            i += 2
        else:
            out.append(("punct", c, line))
            i += 1
    return out


OPEN, CLOSE = "([{", ")]}"


def skip_item(toks, i):
    """The index after the item that starts at `i`: its `;` at nesting zero, or the `}` that
    closes its first brace."""
    depth = 0
    while i < len(toks):
        k, v, _ = toks[i]
        if k == "punct" and v in OPEN:
            depth += 1
        elif k == "punct" and v in CLOSE:
            depth -= 1
            if depth == 0 and v == "}":
                return i + 1
        elif k == "punct" and v == ";" and depth == 0:
            return i + 1
        i += 1
    return i


def attribute(toks, i):
    """`#[...]` or `#![...]` at `i`: (index after it, its tokens' values, inner?)."""
    j = i + 1
    inner = j < len(toks) and toks[j][1] == "!"
    if inner:
        j += 1
    if j >= len(toks) or toks[j][1] != "[":
        return None
    depth, k = 0, j
    while k < len(toks):
        if toks[k][0] == "punct" and toks[k][1] in OPEN:
            depth += 1
        elif toks[k][0] == "punct" and toks[k][1] in CLOSE:
            depth -= 1
            if depth == 0:
                break
        k += 1
    return k + 1, [t[1] for t in toks[j + 1:k]], inner


def test_only(attr):
    """`#[test]`, `#[cfg(test)]`, `#[cfg(all(test, …))]`."""
    s = " ".join(attr)
    return s == "test" or s == "cfg ( test )" or s.startswith("cfg ( all ( test ,")


def path_before(toks, i):
    """The `a::b::c` path that ends at identifier `i`, as a list."""
    parts = [toks[i][1]]
    j = i - 1
    while j >= 1 and toks[j][1] == "::" and toks[j - 1][0] == "id":
        parts.insert(0, toks[j - 1][1])
        j -= 2
    return parts


ENV_READ = {"var", "var_os", "vars", "vars_os"}
# What reads the process: by `std::env` (forbidden outside main.rs) or by the seam.
STD_ENV = {
    "var": "env", "var_os": "env", "vars": "env", "vars_os": "env",
    "args": "args", "args_os": "args", "current_exe": "exe",
    "current_dir": "cwd", "temp_dir": "tmpdir", "home_dir": "home",
    "set_current_dir": "process", "set_var": "process", "remove_var": "process",
}
# What only the seam may read, outside src/main.rs: the environment, the executable, the arguments.
SEAMED = {"env", "args", "exe"}
SEAM = {"var": "env", "var_os": "env", "current_exe": "exe", "args": "args"}
# Process-wide calls, by the last segments of their path.
PROCESS_CALLS = {
    ("panic", "set_hook"), ("panic", "take_hook"), ("panic", "catch_unwind"),
    ("process", "exit"), ("process", "abort"), ("ThreadPoolBuilder", None),
    ("build_global", None), ("mi_option_set", None),
}
# A `rayon` parallel iterator or call runs on the global pool.
PAR = re.compile(r"^(into_)?par_[a-z_]+$")


def scan_file(path, rel, test_files):
    toks = tokens(path.read_text(encoding="utf-8"))
    sites = []
    fn_stack = []  # (name, depth of its body's brace)
    pending_fn = None
    depth = 0
    tl_depth = None  # inside `thread_local! { … }`: the depth of its brace
    i = 0
    if rel in test_files:
        return sites
    while i < len(toks):
        kind, val, line = toks[i]
        # Attributes: a test-only item is skipped whole; `mod x;` under one marks its file.
        if kind == "punct" and val == "#":
            a = attribute(toks, i)
            if a:
                end, attr, inner = a
                if inner and test_only(attr):
                    return []
                if not inner and test_only(attr):
                    j = end
                    while j < len(toks) and toks[j][1] == "#":
                        b = attribute(toks, j)
                        if not b:
                            break
                        j = b[0]
                    # `mod name;` declares a test-only file beside this one.
                    k = j
                    while k < len(toks) and toks[k][1] in ("pub", "(", "crate", "super", ")"):
                        k += 1
                    if k + 2 < len(toks) and toks[k][1] == "mod" and toks[k + 2][1] == ";":
                        test_files.add((rel, toks[k + 1][1]))
                    i = skip_item(toks, j)
                    continue
                if not inner and attr == ["global_allocator"]:
                    sites.append((line, "process", "global_allocator"))
                i = end
                continue
        if kind == "punct" and val == "{":
            depth += 1
            if pending_fn is not None:
                fn_stack.append((pending_fn, depth))
                pending_fn = None
        elif kind == "punct" and val == "}":
            if fn_stack and fn_stack[-1][1] == depth:
                fn_stack.pop()
            if tl_depth == depth:
                tl_depth = None
            depth -= 1
        elif kind == "punct" and val == ";" and pending_fn is not None:
            pending_fn = None
        elif kind == "id" and val == "fn" and i + 1 < len(toks) and toks[i + 1][0] == "id":
            pending_fn = toks[i + 1][1]
        elif kind == "id" and val in ("thread_local", "lazy_static") and toks[i + 1][1] == "!":
            tl_depth = depth + 1
            if val == "lazy_static":
                sites.append((line, "lazy_static", "lazy_static"))
        elif kind == "id" and val == "use" and (i == 0 or toks[i - 1][1] != "::"):
            # An import can rename a reader out of the scan's sight (`use std::env::var;` and
            # then `var("X")`), so importing one is a site of its own.
            j = i
            while j < len(toks) and toks[j][1] != ";":
                j += 1
            vals = [t[1] for t in toks[i + 1:j]]
            for mod, names in (("env", set(STD_ENV)), ("process", {"exit", "abort"}),
                               ("panic", {"set_hook", "take_hook"}), ("libc", None), ("launch", set(SEAM))):
                if mod in vals:
                    after = vals[vals.index(mod) + 1:]
                    hit = sorted(set(after) & names) if names is not None else [v for v in after if v not in ("::", "{", "}", ",", "self")]
                    for h in hit:
                        sites.append((line, "import", f"use {mod}::{h}"))
            # `use rustix::thread::…` brings process-level calls in unqualified, as `rustix::` would.
            if len(vals) >= 3 and vals[0] == "rustix" and vals[1] == "::" and vals[2] not in ("net", "event"):
                sites.append((line, "rustix", f"use rustix::{vals[2]}"))
            i = j
            continue
        elif kind == "id" and val == "static":
            j = i + 1
            if toks[j][1] == "mut":
                j += 1
            if toks[j][0] == "id" and toks[j + 1][1] == ":":
                sites.append((line, "thread_local" if tl_depth is not None else "static", toks[j][1]))
        elif kind == "id":
            where = fn_stack[-1][0] if fn_stack else "<item>"
            p = path_before(toks, i)
            called = i + 1 < len(toks) and toks[i + 1][1] == "("
            prev = toks[i - 1][1] if i else ""
            # `std::env::…` / `env::…`.
            if len(p) >= 2 and p[-2] == "env" and val in STD_ENV:
                k = STD_ENV[val]
                name = env_name(toks, i, f"{val}@{where}") if k == "env" else f"{val}@{where}"
                sites.append((line, k + (":std" if k in SEAMED and rel != "src/main.rs" else ""), name))
            # The seam: `launch::var("X")`, `crate::launch::current_exe()`.
            elif len(p) >= 2 and p[-2] == "launch" and val in SEAM:
                k = SEAM[val]
                name = env_name(toks, i, f"{val}@{where}") if k == "env" else f"{val}@{where}"
                sites.append((line, k, name))
            elif any(
                (len(p) >= 2 and p[-2] == a and val == b) or (b is None and val == a)
                for a, b in PROCESS_CALLS
            ):
                sites.append((line, "process", f"{val}@{where}"))
            elif len(p) >= 2 and p[0] == "libc" and called:
                sites.append((line, "libc", f"libc::{val}"))
            elif len(p) >= 3 and p[0] == "rustix" and p[1] not in ("net", "event") and prev != "use":
                sites.append((line, "rustix", "::".join(p)))
            elif (PAR.match(val) and prev == ".") or (len(p) >= 2 and p[0] == "rayon" and called):
                sites.append((line, "pool", "rayon"))
            elif val == "stdin" and called and len(p) >= 2 and p[-2] == "io":
                sites.append((line, "stdin", f"stdin@{where}"))
        i += 1
    return sites


def env_name(toks, i, otherwise):
    """The variable an environment read names: the literal, or a constant's name; `otherwise`
    (`var@enclosing_fn`) for a name computed at run time or a reader passed as a value."""
    if i + 3 < len(toks) and toks[i + 1][1] == "(":
        k, v, _ = toks[i + 2]
        if k == "str":
            return v
        if k == "id" and v.isupper() and toks[i + 3][1] == ")":
            return v
    return otherwise


def scan():
    test_files = set()
    found = []
    files = sorted((ROOT / "src").rglob("*.rs"))
    # Parents first, so a `#[cfg(test)] mod x;` is seen before the file it declares.
    files.sort(key=lambda p: (len(p.relative_to(ROOT).parts), str(p)))
    test_paths = set()
    for f in files:
        rel = f.relative_to(ROOT).as_posix()
        if rel in test_paths:
            continue
        before = set(test_files)
        for line, kind, name in scan_file(f, rel, test_files):
            found.append((rel, line, kind, name))
        for parent, mod in test_files - before:
            base = pathlib.PurePosixPath(parent)
            d = base.parent if base.name in ("mod.rs", "lib.rs", "main.rs") else base.parent / base.stem
            test_paths.add((d / f"{mod}.rs").as_posix())
            test_paths.add((d / mod / "mod.rs").as_posix())
    return found, test_paths


# --- The table. --------------------------------------------------------------------------------

ROW_FILE = re.compile(r"`(src/[^`:]+\.rs)(?::[0-9][0-9,–\- ]*)?`")
TICKED = re.compile(r"`([^`]+)`")


def table():
    """{(file, name): row number}, plus the problems with the rows themselves."""
    text = ADR.read_text(encoding="utf-8")
    if BEGIN not in text or END not in text:
        return {}, [f"{ADR.relative_to(ROOT)}: the audit table's markers are missing ({BEGIN} … {END})"]
    body = text.split(BEGIN, 1)[1].split(END, 1)[0]
    keys, problems = {}, []
    for n, raw in enumerate(body.splitlines(), 1):
        if not raw.startswith("|") or set(raw) <= set("|-: "):
            continue
        cells = [c.strip() for c in raw.strip().strip("|").split("|")]
        if cells[0] in ("Where", ""):
            continue
        m = ROW_FILE.fullmatch(cells[0])
        if not m or len(cells) < 4:
            problems.append(f"audit table row {n}: the first cell must be one `src/file.rs:line`, then what, category, decision: {raw[:80]}")
            continue
        cat = cells[2].strip("*").split()[0] if cells[2] else ""
        if cat not in CATEGORIES:
            problems.append(f"audit table row {n}: category `{cells[2]}` is not one of {', '.join(CATEGORIES)}")
        names = TICKED.findall(cells[1])
        if not names:
            problems.append(f"audit table row {n}: names no site (each in backticks)")
        for name in names:
            keys.setdefault((m.group(1), name), n)
    return keys, problems


def main():
    found, _ = scan()
    if "--list" in sys.argv:
        for rel, line, kind, name in found:
            print(f"{rel}:{line}\t{kind}\t{name}")
        return 0
    keys, problems = table()
    seen = set()
    for rel, line, kind, name in found:
        key = (rel, name)
        seen.add(key)
        if kind.endswith(":std") and rel != "src/main.rs":
            problems.append(
                f"{rel}:{line}: `{name}` is read through `std::env`; outside src/main.rs the process "
                "is read only through `crate::launch` (ADR 0069 D4)"
            )
        if key not in keys:
            problems.append(f"{rel}:{line}: `{name}` ({kind.split(':')[0]}) is process-wide state that ADR 0069's audit table does not list")
    for key, n in sorted(keys.items(), key=lambda kv: kv[1]):
        if key not in seen:
            problems.append(f"audit table row {n}: `{key[1]}` in {key[0]} is no longer there; remove it from the table")
    for p in dict.fromkeys(problems):
        print(p)
    if problems:
        print(f"process-state: {len(set(problems))} difference(s) between src/ and ADR 0069's audit table")
        return 1
    print(f"process-state: {len(found)} sites in src/, every one in ADR 0069's audit table ({len(keys)} names)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
