#!/usr/bin/env python3
"""What the JIT costs and what it covers (bench/engines/README.md). Standard library only.

    bench/engines/jitcost.py cost     --helix BIN [-j 3]   # callgrind: front end, compile, JIT build
    bench/engines/jitcost.py coverage --helix BIN          # `helix jit-explain` over the corpus
    bench/engines/jitcost.py cliffs   --helix BIN          # docs/jit-builtin-coverage.md's shapes
    bench/engines/jitcost.py all      --helix BIN

`cost` runs each program once under callgrind (`--collect-atstart=yes`, HELIX_THREADS=1, the
JIT on) and reads, with callgrind_annotate's inclusive costs, what the phases of `run_source`
cost: type check, fold, bytecode compile, `jit::build` (Cranelift), the VM. It also counts the
calls to Cranelift's `machinst::compile::compile` (one per function the JIT generates) from the raw
output, so the JIT's cost per compiled function is the inclusive cost of `jit::build` divided by
that count. The kernels run at kernels.py's small size; the apps replay their recorded session.

`coverage` runs `helix jit-explain` on every kernel, every bench/general program, the app
examples and std, and counts the sites it reports compiled and declined.

`cliffs` times (callgrind) the shapes docs/jit-builtin-coverage.md lists, JIT on and off, at
a size where the loop dominates: the ratio is what falling off the JIT costs.
"""
import argparse
import concurrent.futures
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, HERE)
import kernels as K  # noqa: E402

PHASES = [  # names as the fat-LTO release build keeps them (vm::run and Sandbox::guarded are inlined)
    ("parse", r"^helix::parser::parse_after$"),
    ("check", r"^helix::types::check$"),
    ("fold", r"^helix::fold::fold_program$"),
    ("fold: sandbox attempts (tree-walker)", r"^<helix::fold::Sandbox>::attempt$"),
    ("fold: sandbox copies of functions", r"^<helix::fold::Sandbox>::hoist_fn$"),
    ("fold: walker eval", r"^<helix::interp::Interp>::eval$"),
    ("ufcs", r"^helix::ufcs::resolve_by_type$"),
    ("compile", r"^helix::bytecode::compile_with_types$"),
    ("jit build", r"^helix::jit::codegen::build$"),
    ("vm", r"^helix::vm::exec::\{closure#2\}$"),
    ("run_source", r"^helix::run::run_source$"),
]


def programs():
    out = []
    for k, (N, _, (small, _)) in K.KERNELS.items():
        for f in sorted(os.listdir(K.KDIR)):
            if f.startswith(k) and f.endswith(".helix"):
                n = min(small, 20_000) if "trial" in f else small
                out.append((f[:-6], K.KDIR, ["run", f], f"{n}\n"))
    gen = os.path.join(ROOT, "bench", "general")
    for f in sorted(os.listdir(gen)):
        if f.endswith(".helix"):
            out.append(("general/" + f[:-6], gen, ["run", f], ""))
    out.append(("gallery --replay", ROOT, ["run", "examples/apps/gallery.helix", "--replay"], ""))
    out.append(("stopwatch --replay", ROOT, ["run", "examples/apps/stopwatch.helix", "--replay"], ""))
    return out


def annotate_inclusive(path):
    p = subprocess.run(["callgrind_annotate", "--inclusive=yes", "--threshold=100", path], capture_output=True, text=True)
    rows = {}
    for line in p.stdout.splitlines():
        m = re.match(r"^\s*([\d,]+)\s+(?:\([^)]*\)\s+)?(?:\S*?:)?(.+?)(?: \[.*\])?$", line)
        if not m:
            continue
        try:
            n = int(m.group(1).replace(",", ""))
        except ValueError:
            continue
        name = m.group(2).strip()
        if name.startswith("???:"):
            name = name[4:]
        rows[name] = max(rows.get(name, 0), n)
    return rows


def call_counts(path, pattern):
    """Sum of `calls=` into functions matching `pattern`, from the raw callgrind output."""
    rx = re.compile(pattern)
    total, cur = 0, None
    with open(path, errors="replace") as f:
        for line in f:
            if line.startswith("cfn="):
                name = line[4:].strip()
                name = re.sub(r"^\(\d+\)\s*", "", name)
                cur = name
            elif line.startswith("calls=") and cur is not None:
                if rx.search(cur):
                    total += int(line[6:].split()[0])
                cur = None
    return total


def cost_one(binary, name, cwd, args, stdin, extra, tmp):
    out = os.path.join(tmp, "cg.jitcost." + re.sub(r"\W", "_", name) + "." + ("".join(extra) or "jit") + f".{os.getpid()}")
    env = dict(os.environ, HELIX_THREADS="1")
    for v in ("HELIX_NOJIT", "HELIX_NOVM"):
        env.pop(v, None)
    env.update(extra)
    p = subprocess.run(["valgrind", "--tool=callgrind", "--collect-atstart=yes", "--compress-strings=no", "--compress-pos=no",
                        f"--callgrind-out-file={out}", binary, *args], cwd=cwd, env=env, input=stdin, capture_output=True, text=True)
    m = re.search(r"refs:\s*([\d,]+)", p.stderr)
    total = int(m.group(1).replace(",", "")) if m else None
    incl = annotate_inclusive(out)
    phases = {}
    for ph, rx in PHASES:
        r = re.compile(rx)
        phases[ph] = sum(v for k, v in incl.items() if r.search(k))
    compiles = call_counts(out, r"^cranelift_codegen::machinst::compile::compile::<")
    defines = call_counts(out, r"define_function_with_control_plane$")
    os.remove(out)
    return {"total": total, "phases": phases, "cranelift_compiles": compiles, "define_function_calls": defines, "stdout_bytes": len(p.stdout)}


def cmd_cost(a):
    res = {}
    progs = programs() if not a.names else [p for p in programs() if p[0] in a.names]
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as ex:
        futs = {}
        for name, cwd, args, stdin in progs:
            futs[ex.submit(cost_one, a.helix, name, cwd, args, stdin, {}, a.tmp)] = (name, "jit")
            futs[ex.submit(cost_one, a.helix, name, cwd, args, stdin, {"HELIX_NOJIT": "1"}, a.tmp)] = (name, "vm")
        for f in concurrent.futures.as_completed(futs):
            name, eng = futs[f]
            r = f.result()
            res.setdefault(name, {})[eng] = r
            ph = r["phases"]
            print(f"  {name:32} {eng:3} total {r['total'] or 0:>14,}  compile {ph['compile']:>11,}  jit {ph['jit build']:>12,}  "
                  f"fns {r['cranelift_compiles']:>3}  vm {ph['vm']:>14,}", flush=True)
    save(a, "jitcost", res)
    report_cost(res)


def report_cost(res):
    print("\n| program | total Ir (JIT) | total Ir (VM) | bytecode compile | JIT build | Cranelift functions | JIT Ir per function | JIT build / compile |")
    print("|---|--:|--:|--:|--:|--:|--:|--:|")
    for name, v in sorted(res.items()):
        j, vm = v.get("jit", {}), v.get("vm", {})
        jb = j.get("phases", {}).get("jit build", 0)
        comp = j.get("phases", {}).get("compile", 0)
        n = j.get("cranelift_compiles", 0)
        per = f"{jb / n / 1e6:.2f} M" if n else "-"
        rat = f"{jb / comp:.1f}" if comp and jb else "-"
        print(f"| {name} | {j.get('total', 0) / 1e6:,.1f} M | {vm.get('total', 0) / 1e6:,.1f} M | {comp / 1e6:.2f} M | {jb / 1e6:.2f} M | {n} | {per} | {rat} |")


def cmd_coverage(a):
    files = []
    for f in sorted(os.listdir(K.KDIR)):
        if f.endswith(".helix"):
            files.append(("kernels", os.path.join(K.KDIR, f)))
    gen = os.path.join(ROOT, "bench", "general")
    for f in sorted(os.listdir(gen)):
        if f.endswith(".helix"):
            files.append(("general", os.path.join(gen, f)))
    for d in ("examples/apps",):
        for f in sorted(os.listdir(os.path.join(ROOT, d))):
            if f.endswith(".helix"):
                files.append(("apps", os.path.join(ROOT, d, f)))
    for f in sorted(os.listdir(os.path.join(ROOT, "std"))):
        if f.endswith(".helix"):
            files.append(("std", os.path.join(ROOT, "std", f)))
    res = {}
    for group, path in files:
        p = subprocess.run([a.helix, "jit-explain", path], capture_output=True, text=True, stdin=subprocess.DEVNULL, cwd=os.path.dirname(path))
        text = p.stdout + p.stderr
        m = re.search(r"(\d+) kernel site\(s\) offered to the JIT, (\d+) compiled; (\d+) function\(s\) compiled whole", text)
        offered, compiled, fns = (int(x) for x in m.groups()) if m else (0, 0, 0)
        src = open(path).read()
        comps = len(re.findall(r"\.(map|filter|where|reduce|scan|any|all|sum|frequencies)\(", src))
        nfns = len(re.findall(r"^\s*(export\s+)?fn\s", src, re.M))
        declined = offered - compiled
        res[os.path.relpath(path, ROOT)] = {"group": group, "comprehension_calls": comps, "offered": offered, "compiled": compiled,
                                            "declined": declined, "fns": nfns, "fns_compiled": fns, "parsed": bool(m), "text": text[-3000:]}
        print(f"  {group:8} {os.path.relpath(path, ROOT):50} comprehension calls {comps:>4}  offered {offered:>3}  compiled {compiled:>3}  "
              f"fns {fns:>3}/{nfns:<4}{'' if m else '  (no summary: ' + text.strip().splitlines()[-1][:60] + ')' if text.strip() else ''}")
    save(a, "jitcoverage", res)
    tot = {}
    for v in res.values():
        t = tot.setdefault(v["group"], {"files": 0, "comprehension_calls": 0, "offered": 0, "compiled": 0, "fns": 0, "fns_compiled": 0})
        t["files"] += 1
        for k in ("comprehension_calls", "offered", "compiled", "fns", "fns_compiled"):
            t[k] += v[k]
    for g, t in tot.items():
        print(f"{g}: {t}")
    res["_totals"] = tot
    save(a, "jitcoverage", res)


CLIFFS = [  # (name, set-up lines, the printed expression); N is the size
    ("clamp", "", "(1..N).map(x => clamp(to_float(x), 0.0, 5.0)).reduce(0.0, (s, x) => s + x)"),
    ("log(x, base)", "", "(1..N).map(x => log(to_float(x), 2.0)).reduce(0.0, (s, x) => s + x)"),
    ("hypot", "", "(1..N).map(x => hypot(to_float(x), 3.0)).reduce(0.0, (s, x) => s + x)"),
    ("if as a tail call's argument", "fn f(i, n, acc) = if i == n then acc else f(i + 1, n, if i % 3 == 0 then acc + 1 else acc)", "f(0, N, 0)"),
    ("strings built in a map (k7)", "", "(1..N).map(x => \"w{x % 100}\").count()"),
    ("records built in a map", "", "(1..N).map(x => {a: x, b: x * 2}).map(r => r.a + r.b).reduce(0, (s, x) => s + x)"),
    ("sqrt (control: compiles)", "", "(1..N).map(x => sqrt(to_float(x))).reduce(0.0, (s, x) => s + x)"),
    ("abs (control: compiles)", "", "(1..N).map(x => abs(x - 500)).reduce(0, (s, x) => s + x)"),
]


def cmd_cliffs(a):
    res = {}
    n = 200_000
    for name, setup, expr in CLIFFS:
        src = f"N = {n}\n{setup}\nprint({expr})\n"
        path = os.path.join(a.tmp, "cliff_" + re.sub(r"\W", "_", name) + ".helix")
        open(path, "w").write(src)
        row = {}
        for eng, env in (("jit", {}), ("vm", {"HELIX_NOJIT": "1"})):
            e = dict(os.environ, HELIX_THREADS="1")
            e.pop("HELIX_NOJIT", None)
            e.update(env)
            p = subprocess.run(["valgrind", "--tool=callgrind", "--collect-atstart=yes", "--callgrind-out-file=/dev/null", a.helix, "run", path],
                               env=e, capture_output=True, text=True, stdin=subprocess.DEVNULL)
            m = re.search(r"refs:\s*([\d,]+)", p.stderr)
            row[eng] = {"ir": int(m.group(1).replace(",", "")) if m else None, "out": p.stdout.strip()[:60],
                        "err": p.stderr.strip().splitlines()[-1][:160] if p.returncode else ""}
        ex = subprocess.run([a.helix, "jit-explain", path], capture_output=True, text=True, stdin=subprocess.DEVNULL)
        row["explain"] = (ex.stdout + ex.stderr)[-800:]
        res[name] = row
        j, v = row["jit"]["ir"], row["vm"]["ir"]
        print(f"  {name:32} jit {j or 0:>14,}  vm {v or 0:>14,}  vm/jit {v / j if j and v else 0:6.1f}x  same={row['jit']['out'] == row['vm']['out']}  {row['jit']['err']}", flush=True)
    save(a, "jitcliffs", res)


def save(a, name, data):
    os.makedirs(a.out, exist_ok=True)
    with open(os.path.join(a.out, name + ".json"), "w") as f:
        json.dump(data, f, indent=1)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("cmd", choices=["cost", "coverage", "cliffs", "all", "report"])
    p.add_argument("names", nargs="*")
    p.add_argument("--helix", default=os.path.join(ROOT, "target", "release", "helix"))
    p.add_argument("--out", default=os.path.join(ROOT, "target", "engine-bench"))
    p.add_argument("--tmp", default="/tmp")
    p.add_argument("-j", "--jobs", type=int, default=3)
    a = p.parse_args()
    if a.cmd == "report":
        report_cost(json.load(open(os.path.join(a.out, "jitcost.json"))))
        return
    if a.cmd in ("cost", "all"):
        cmd_cost(a)
    if a.cmd in ("coverage", "all"):
        cmd_coverage(a)
    if a.cmd in ("cliffs", "all"):
        cmd_cliffs(a)


if __name__ == "__main__":
    main()
