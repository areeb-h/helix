#!/usr/bin/env python3
"""bench/general's 14 workloads on every engine: instructions, and the same output on each.
Python standard library only (bench/engines/README.md).

    bench/engines/general.py ir --helix BIN [--mobile BIN] [-j 3] [NAME ...]
    bench/engines/general.py report
    bench/engines/general.py profile --helix BIN [NAME ...]   # where the VM's instructions go

Engines: the JIT (default), the VM (HELIX_NOJIT=1), the tree-walker (HELIX_NOVM=1), and the
mobile build (`--mobile`, VM only). Instructions are callgrind's `Ir` with
`--collect-atstart=yes` (the whole process, start-up included, as bench/general/run.sh), and
HELIX_THREADS=1. A workload whose stdout differs between engines is reported as a DIVERGENCE.
Results: --out (default target/engine-bench)/general.json.
"""
import argparse
import concurrent.futures
import json
import os
import re
import subprocess
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
GEN = os.path.join(ROOT, "bench", "general")

WORKLOADS = {n: (GEN, ["run", n + ".helix"]) for n in ["records", "nested", "strings", "closures", "match", "dicts", "methods", "calls", "app"]}
WORKLOADS.update({
    "gallery": (ROOT, ["run", "examples/apps/gallery.helix", "--replay"]),
    "orbit": (ROOT, ["run", "examples/apps/orbit.helix", "--replay"]),
    "freezer_model": (os.path.join(ROOT, "examples", "rules"), ["run", "freezer_model_test.helix"]),
    "updates_model": (os.path.join(ROOT, "examples", "rules"), ["run", "updates_model_test.helix"]),
    "lockout_model": (os.path.join(ROOT, "examples", "rules"), ["run", "lockout_model_test.helix"]),
})
ENGINES = {"jit": {}, "vm": {"HELIX_NOJIT": "1"}, "walker": {"HELIX_NOVM": "1"}}


def run_one(binary, cwd, args, extra, out):
    env = dict(os.environ)
    for v in ("HELIX_NOJIT", "HELIX_NOVM"):
        env.pop(v, None)
    env.update(extra)
    env["HELIX_THREADS"] = "1"
    t = time.time()
    p = subprocess.run(["valgrind", "--tool=callgrind", "--collect-atstart=yes", f"--callgrind-out-file={out}", binary, *args],
                       cwd=cwd, env=env, capture_output=True, text=True, stdin=subprocess.DEVNULL)
    m = re.search(r"refs:\s*([\d,]+)", p.stderr)
    try:
        os.remove(out)
    except OSError:
        pass
    return (int(m.group(1).replace(",", "")) if m else None), p.stdout, time.time() - t


def cmd_ir(a):
    res = {}
    jobs = []
    for name in a.names:
        cwd, args = WORKLOADS[name]
        for eng, env in ENGINES.items():
            jobs.append((name, eng, a.helix, cwd, args, env))
        if a.mobile:
            jobs.append((name, "mobile-vm", a.mobile, cwd, args, {}))
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as ex:
        futs = {ex.submit(run_one, b, cwd, args, env, os.path.join(a.tmp, f"cg.gen.{n}.{e}.{os.getpid()}")): (n, e) for n, e, b, cwd, args, env in jobs}
        for f in concurrent.futures.as_completed(futs):
            n, e = futs[f]
            ir, out, secs = f.result()
            res.setdefault(n, {})[e] = {"ir": ir, "out": out}
            print(f"  {n:15} {e:10} {ir if ir is None else format(ir, ','):>16} Ir  {secs:5.0f}s", flush=True)
    for n, v in res.items():
        outs = {e: r["out"] for e, r in v.items()}
        v["_agree"] = len(set(outs.values())) == 1
        if not v["_agree"]:
            print(f"  DIVERGENCE in {n}: " + ", ".join(f"{e}={len(o)}B" for e, o in outs.items()))
        for r in v.values():
            if isinstance(r, dict):
                r["out_bytes"] = len(r.pop("out"))
    os.makedirs(a.out, exist_ok=True)
    old = {}
    p = os.path.join(a.out, "general.json")
    if os.path.exists(p):
        old = json.load(open(p))
    old.update(res)
    json.dump(old, open(p, "w"), indent=1)
    cmd_report(a)


def cmd_report(a):
    res = json.load(open(os.path.join(a.out, "general.json")))
    engs = ["jit", "vm", "walker", "mobile-vm"]
    print("| workload | JIT | VM | tree-walker | mobile (VM) | walker / VM | JIT / VM | outputs equal |")
    print("|---|--:|--:|--:|--:|--:|--:|---|")
    tot = {e: 0 for e in engs}
    for n in WORKLOADS:
        if n not in res:
            continue
        v = res[n]
        cells = []
        for e in engs:
            ir = v.get(e, {}).get("ir")
            cells.append(f"{ir / 1e6:,.1f} M" if ir else "-")
            if ir:
                tot[e] += ir
        vm = v.get("vm", {}).get("ir")
        wr = f"{v['walker']['ir'] / vm:.2f}" if vm and v.get("walker", {}).get("ir") else "-"
        jr = f"{v['jit']['ir'] / vm:.3f}" if vm and v.get("jit", {}).get("ir") else "-"
        print(f"| {n} | " + " | ".join(cells) + f" | {wr} | {jr} | {'yes' if v.get('_agree') else 'NO'} |")
    print("| total | " + " | ".join(f"{tot[e] / 1e6:,.0f} M" for e in engs) + " | | | |")


def self_costs(path):
    p = subprocess.run(["callgrind_annotate", "--threshold=100", path], capture_output=True, text=True)
    rows = []
    for line in p.stdout.splitlines():
        m = re.match(r"^\s*([\d,]+)\s+(?:\([^)]*\)\s+)?(?:\S*?:)?(.+?)(?: \[.*\])?$", line)
        if m and "PROGRAM TOTALS" not in line:
            try:
                rows.append((int(m.group(1).replace(",", "")), m.group(2).replace("???:", "").strip()))
            except ValueError:
                pass
    return rows


# Buckets for the VM's self costs: what quickening, inline caches or a typed register VM could
# remove is the dispatch loop, the generic operator and method paths, field lookup by name,
# and reference counting / cloning of values.
BUCKETS = [
    ("dispatch loop (the VM's exec closure, self)", r"^helix::vm::exec::\{closure#2\}$"),
    ("other VM code (helix::vm)", r"helix::vm::"),
    ("field lookup by name (eval_field)", r"eval_field"),
    ("pattern matching (interp::pattern_match)", r"pattern_match"),
    ("methods and builtins (helix::interp shared helpers)", r"helix::interp::"),
    ("Value clone / drop / Rc", r"helix::value::Value as core::clone|drop_glue::<helix::value|Rc<helix::value|drop_slow|Value>>::drop"),
    ("value module (helix::value: arrays, columns, records)", r"helix::value::"),
    ("Vec / String / core (alloc::, core::)", r"^<?(alloc|core)::"),
    ("allocator (mimalloc)", r"^mi_|^_mi_|malloc|free$"),
    ("libc (memcpy, memmove, strings)", r"^__mem|^mem|^__str|^str"),
    ("views (helix::view, render, style)", r"helix::(view|render|style|markup|framefmt)"),
    ("front end (parse, check, fold, compile)", r"helix::(parser|lexer|types|fold|bytecode|module|stdimage|ufcs)"),
]


def cmd_profile(a):
    res = {}
    for name in a.names:
        cwd, args = WORKLOADS[name]
        out = os.path.join(a.tmp, f"cg.prof.{name}.{os.getpid()}")
        env = dict(os.environ, HELIX_NOJIT="1", HELIX_THREADS="1")
        subprocess.run(["valgrind", "--tool=callgrind", "--collect-atstart=yes", f"--callgrind-out-file={out}", a.helix, *args],
                       cwd=cwd, env=env, capture_output=True, text=True, stdin=subprocess.DEVNULL)
        rows = self_costs(out)
        os.remove(out)
        total = sum(n for n, _ in rows) or 1
        b = {}
        for n, fn in rows:
            k = next((bn for bn, rx in BUCKETS if re.search(rx, fn)), "other")
            b[k] = b.get(k, 0) + n
        res[name] = {"total": total, "buckets": b, "top": rows[:15]}
        print(f"== {name}: {total:,} Ir (VM)")
        for k, n in sorted(b.items(), key=lambda kv: -kv[1]):
            print(f"   {100 * n / total:5.1f}%  {k}")
        for n, fn in rows[:12]:
            print(f"     {100 * n / total:5.1f}%  {fn[:110]}")
    os.makedirs(a.out, exist_ok=True)
    json.dump(res, open(os.path.join(a.out, "general-profile.json"), "w"), indent=1)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("cmd", choices=["ir", "report", "profile"])
    p.add_argument("names", nargs="*")
    p.add_argument("--helix", default=os.path.join(ROOT, "target", "release", "helix"))
    p.add_argument("--mobile")
    p.add_argument("--out", default=os.path.join(ROOT, "target", "engine-bench"))
    p.add_argument("--tmp", default="/tmp")
    p.add_argument("-j", "--jobs", type=int, default=3)
    a = p.parse_args()
    a.names = a.names or list(WORKLOADS)
    {"ir": cmd_ir, "report": cmd_report, "profile": cmd_profile}[a.cmd](a)


if __name__ == "__main__":
    main()
