#!/usr/bin/env python3
"""bench/kernels on every Helix engine and every reference language: instructions first, wall
clock second (bench/engines/README.md). Python standard library only.

    bench/engines/kernels.py verify  --helix BIN [--mobile BIN]       # anchors at the ir sizes
    bench/engines/kernels.py ir      --helix BIN [--mobile BIN] [-j 3] [k1_dot ...]
    bench/engines/kernels.py wall    --helix BIN [--mobile BIN] [--reps 11] [k1_dot ...]
    bench/engines/kernels.py report  # tables from the JSON

Rows ("impls"): Helix on the JIT, on the VM (HELIX_NOJIT=1), on the tree-walker
(HELIX_NOVM=1), each with HELIX_THREADS=1 for instruction counts; Helix's mobile build (VM
only, `--mobile`); C at `-O2` and at `-O3 -march=native` (plus `-ffp-contract=off`/`-fwrapv`
where the kernel's source asks, as run.sh does); Rust (`-O -C target-cpu=native`); Go; CPython;
NumPy. Extra Helix spellings (`k6_sieve_trial.helix`, `k9_matmul_naive_maptemp.helix`) are
rows of their own.

INSTRUCTIONS (`ir`). The C -O3 and Rust rows are built for x86-64-v3 (AVX2) here, because
valgrind cannot execute AVX-512 and `native` on an AVX-512 machine emits it. Callgrind (`--collect-atstart=yes`, every thread) at two sizes per
kernel, the same two for every impl, small enough for the tree-walker and CPython. Each impl
gets a FIXED cost (the intercept: process start, parsing, JIT compilation) and a MARGINAL cost
per unit of work (the slope between the sizes: per element, per pixel, per pair, per
multiply-add). The marginal cost is the codegen comparison; it does not depend on start-up.
Every run's output must equal the other impls' at that size, or the kernel is refused.

WALL CLOCK (`wall`). At the published size (bench/kernels/run.sh's N), interleaved: round r
runs every impl once (A B C ... A B C ...), `--reps` rounds, median and %CPU ((user+sys)/wall,
from wait4). An impl whose first run takes longer than `--max-secs` is run at a smaller N
chosen to fit, and its time is scaled to the published N by the work ratio (marked `scaled`).
`uptime` is recorded before and after: wall clock on a shared machine is noisy, instructions
are not.

Results: --out (default target/engine-bench) as kernels-ir.json / kernels-wall.json.
"""
import argparse
import concurrent.futures
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
KDIR = os.path.join(ROOT, "bench", "kernels")

# kernel: (published N, work exponent, callgrind sizes (small, large))
KERNELS = {
    "k1_dot": (50_000_000, 1, (500_000, 1_000_000)),
    "k2_mandelbrot": (1200, 2, (100, 141)),
    "k3_basel": (100_000_000, 1, (500_000, 1_000_000)),
    "k4_allpairs": (15000, 2, (700, 990)),
    "k5_montecarlo": (100_000_000, 1, (250_000, 500_000)),
    "k6_sieve": (10_000_000, 1, (1_000_000, 2_000_000)),
    "k7_wordcount": (5_000_000, 1, (100_000, 200_000)),
    "k8_matmul": (1024, 3, (128, 161)),
    "k9_matmul_naive": (512, 3, (48, 60)),
}
UNIT = {1: "element", 2: "n^2", 3: "n^3"}
UNIT_NAME = {"k2_mandelbrot": "pixel", "k4_allpairs": "n^2 (pair x2)", "k8_matmul": "multiply-add",
             "k9_matmul_naive": "multiply-add"}

# Rows that are too slow for a size: (kernel, impl) -> max N for callgrind/wall.
TOO_SLOW = {
    ("k6_sieve", "helix_trial"): 50_000,
}

HELIX_ENGINES = {
    "jit": {},
    "vm": {"HELIX_NOJIT": "1"},
    "walker": {"HELIX_NOVM": "1"},
}


def work(k, n):
    return n ** KERNELS[k][1]


def size_for_work(k, w):
    p = KERNELS[k][1]
    return max(1, int(round(w ** (1.0 / p))))


def sh(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


# --- the rows --------------------------------------------------------------------------------


def build_refs(build):
    os.makedirs(build, exist_ok=True)
    for k in KERNELS:
        c = os.path.join(KDIR, k + ".c")
        if os.path.exists(c):
            src = open(c).read()
            extra = [f for f in ("-ffp-contract=off", "-fwrapv") if f in src]
            # `.v3`: the same at x86-64-v3 (AVX2), for callgrind, which cannot run AVX-512
            for tag, flags in (("c-O2", ["-O2"]), ("c-O3n", ["-O3", "-march=native"]), ("c-O3n.v3", ["-O3", "-march=x86-64-v3"])):
                out = os.path.join(build, f"{k}.{tag}")
                if not os.path.exists(out):
                    r = sh(["gcc", *flags, *extra, "-o", out, c, "-lm"])
                    if r.returncode:
                        print(f"  ! gcc {tag} {k}: {r.stderr[-300:]}")
        rs = os.path.join(KDIR, k + ".rs")
        for suffix, cpu in (("", "native"), (".v3", "x86-64-v3")):
            out = os.path.join(build, f"{k}.rust{suffix}")
            if os.path.exists(rs) and not os.path.exists(out):
                r = sh(["rustc", "-O", "-C", f"target-cpu={cpu}", "-o", out, rs])
                if r.returncode:
                    print(f"  ! rustc {k}: {r.stderr[-300:]}")
        go = os.path.join(KDIR, k + ".go")
        out = os.path.join(build, f"{k}.go.bin")
        if os.path.exists(go) and not os.path.exists(out):
            d = os.path.join(build, "go-" + k)
            os.makedirs(d, exist_ok=True)
            shutil.copy(go, os.path.join(d, "main.go"))
            r = sh(["go", "build", "-o", out, "main.go"], cwd=d, env=dict(os.environ, GO111MODULE="off", GOCACHE=os.path.join(build, "gocache")))
            if r.returncode:
                print(f"  ! go {k}: {r.stderr[-300:]}")


def impls(k, a, ir=False):
    """[(name, argv-builder, env, stdin?)]: argv-builder(n) -> argv."""
    out = []
    helix_files = [("helix", os.path.join(KDIR, k + ".helix"))]
    for f in sorted(os.listdir(KDIR)):
        if f.startswith(k + "_") and f.endswith(".helix"):
            helix_files.append(("helix_" + f[len(k) + 1:-6], os.path.join(KDIR, f)))
    for hname, path in helix_files:
        if not os.path.exists(path):
            continue
        for eng, env in HELIX_ENGINES.items():
            out.append((f"{hname}:{eng}", lambda n, p=path: [a.helix, "run", p], env, True))
        if a.mobile:
            out.append((f"{hname}:mobile-vm", lambda n, p=path: [a.mobile, "run", p], {}, True))
    b = a.build
    for tag in ("c-O2", "c-O3n", "rust"):
        # Under callgrind the -march=native/target-cpu=native binaries would die on their first
        # AVX-512 instruction (valgrind 3.22 has none), so `ir` runs the x86-64-v3 builds.
        p = os.path.join(b, f"{k}.{tag}" + (".v3" if ir and tag != "c-O2" else ""))
        if os.path.exists(p):
            out.append((tag, lambda n, p=p: [p, str(n)], {}, False))
    p = os.path.join(b, f"{k}.go.bin")
    if os.path.exists(p):
        out.append(("go", lambda n, p=p: [p, str(n)], {}, False))
    for tag in ("cpython", "numpy"):
        p = os.path.join(KDIR, f"{k}_{tag}.py")
        if os.path.exists(p):
            out.append((tag, lambda n, p=p: [sys.executable, p, str(n)], {}, False))
    return out


def env_for(extra, threads1):
    env = dict(os.environ)
    env["GLIBC_TUNABLES"] = "glibc.malloc.hugetlb=1"  # run.sh's page-size equalization
    for v in ("HELIX_NOJIT", "HELIX_NOVM", "HELIX_THREADS"):
        env.pop(v, None)
    env.update(extra)
    if threads1:
        env["HELIX_THREADS"] = "1"
        env["OMP_NUM_THREADS"] = "1"
        env["OPENBLAS_NUM_THREADS"] = "1"
        env["GOMAXPROCS"] = "1"
    return env


def max_n(k, name, n):
    base = name.split(":")[0]
    lim = TOO_SLOW.get((k, base))
    return min(n, lim) if lim else n


# --- instructions ----------------------------------------------------------------------------


def callgrind(argv, env, stdin_n, outfile):
    cmd = ["valgrind", "--tool=callgrind", "--collect-atstart=yes", f"--callgrind-out-file={outfile}", *argv]
    t = time.time()
    p = subprocess.run(cmd, input=(f"{stdin_n}\n" if stdin_n is not None else ""), capture_output=True, text=True, env=env)
    m = re.search(r"refs:\s*([\d,]+)", p.stderr)
    try:
        os.remove(outfile)
    except OSError:
        pass
    if not m:
        return None, p.stdout.strip(), time.time() - t, p.stderr[-500:]
    return int(m.group(1).replace(",", "")), p.stdout.strip(), time.time() - t, ""


def cmd_ir(a):
    build_refs(a.build)
    res = load(a, "kernels-ir") or {}
    for k in a.kernels:
        sizes = KERNELS[k][2]
        jobs = []
        for name, argv, env, stdin in impls(k, a, ir=True):
            if a.only and not any(name.startswith(o) for o in a.only):
                continue
            for n in sizes:
                nn = max_n(k, name, n)
                if nn != n:
                    nn = max_n(k, name, n) // (2 if n == sizes[0] else 1)
                jobs.append((name, nn, argv(nn), env_for(env, True), nn if stdin else None))
        print(f"=== {k}: {len(jobs)} callgrind runs", flush=True)
        results = {}
        with concurrent.futures.ThreadPoolExecutor(a.jobs) as ex:
            futs = {ex.submit(callgrind, argv, env, si, os.path.join(a.tmp, f"cg.{k}.{name}.{n}.{os.getpid()}")): (name, n) for name, n, argv, env, si in jobs}
            for f in concurrent.futures.as_completed(futs):
                name, n = futs[f]
                ir, out, secs, err = f.result()
                results[(name, n)] = (ir, out)
                print(f"  {name:28} n={n:<10} {'-' if ir is None else format(ir, ','):>18} Ir  {secs:6.0f}s  {out[:40]}{'  ERR ' + err if err else ''}", flush=True)
        # anchors: every impl's output at a size must agree (impls that ran at that size)
        ok = True
        for n in sorted({n for _, n in results}):
            outs = {name: out for (name, nn), (ir, out) in results.items() if nn == n}
            vals = set(outs.values())
            if len(vals) > 1:
                ok = False
                print(f"  ANCHOR MISMATCH at n={n}: {outs}")
        rows = {}
        for name in sorted({name for name, _ in results}):
            pts = sorted((n, ir) for (nm, n), (ir, _) in results.items() if nm == name and ir)
            if len(pts) < 2:
                continue
            (n1, i1), (n2, i2) = pts[0], pts[-1]
            w1, w2 = work(k, n1), work(k, n2)
            slope = (i2 - i1) / (w2 - w1)
            rows[name] = {"sizes": [n1, n2], "ir": [i1, i2], "marginal_per_unit": slope, "fixed": i1 - slope * w1,
                          "at_published_N_estimate": i1 + slope * (work(k, KERNELS[k][0]) - w1)}
        res[k] = {"anchors_agree": ok, "unit": UNIT_NAME.get(k, UNIT[KERNELS[k][1]]), "rows": rows}
        save(a, "kernels-ir", res)


# --- wall clock ------------------------------------------------------------------------------


def timed(argv, env, stdin_n):
    t = time.perf_counter()
    p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env, text=True)
    out, _ = p.communicate(f"{stdin_n}\n" if stdin_n is not None else "")
    wall = time.perf_counter() - t
    # communicate() waited; rusage of the child comes from os.wait4 only before the reap,
    # so take the children's totals by difference instead.
    return wall, out.strip()


def child_cpu():
    r = os.times()
    return r.children_user + r.children_system


def cmd_wall(a):
    build_refs(a.build)
    res = load(a, "kernels-wall") or {}
    up_before = sh(["uptime"]).stdout.strip()
    for k in a.kernels:
        N = KERNELS[k][0]
        rows = []
        for name, argv, env, stdin in impls(k, a):
            if a.only and not any(name.startswith(o) for o in a.only):
                continue
            if name.endswith(":walker") and not a.walker:
                continue
            n = max_n(k, name, N)
            e = env_for(env, False)
            c0 = child_cpu()
            w, out = timed(argv(n), e, n if stdin else None)
            if w > a.max_secs:
                n = max(1, size_for_work(k, work(k, n) * a.max_secs / w / 1.5))
                w, out = timed(argv(n), e, n if stdin else None)
            rows.append({"impl": name, "n": n, "argv": argv(n), "env": env, "stdin": stdin, "first": w, "walls": [], "cpus": [], "out": out})
        print(f"=== {k} (published N={N}): {len(rows)} rows x {a.reps} interleaved rounds", flush=True)
        for r in range(a.reps):
            for row in rows:
                e = env_for(row["env"], False)
                c0 = child_cpu()
                w, out = timed(row["argv"], e, row["n"] if row["stdin"] else None)
                c = child_cpu() - c0
                row["walls"].append(w)
                row["cpus"].append(c / w if w else 0)
                if out != row["out"]:
                    print(f"  ! {row['impl']}: output changed between runs ({out!r} vs {row['out']!r})")
        out_rows = {}
        for row in rows:
            med = statistics.median(row["walls"])
            scale = work(k, N) / work(k, row["n"])
            out_rows[row["impl"]] = {"n": row["n"], "scaled": row["n"] != N, "median_s": med, "median_s_at_N": med * scale,
                                     "min_s": min(row["walls"]), "cpu_pct": 100 * statistics.median(row["cpus"]), "walls": row["walls"], "out": row["out"]}
            print(f"  {row['impl']:28} n={row['n']:<10} median {med:9.4f}s  at N {med * scale:9.3f}s  {100 * statistics.median(row['cpus']):5.0f}%CPU  {'(scaled)' if row['n'] != N else ''}", flush=True)
        res[k] = out_rows
        save(a, "kernels-wall", res)
    up_after = sh(["uptime"]).stdout.strip()
    res.setdefault("_meta", {})
    res["_meta"].setdefault("uptime", []).append({"before": up_before, "after": up_after, "kernels": a.kernels})
    save(a, "kernels-wall", res)
    print("uptime before:", up_before)
    print("uptime after: ", up_after)


# --- report ----------------------------------------------------------------------------------


def best_ref(rows, keys=("c-O2", "c-O3n", "rust", "go")):
    vals = [(rows[k], k) for k in keys if k in rows and rows[k]]
    return min(vals) if vals else (None, None)


def cmd_report(a):
    ir = load(a, "kernels-ir") or {}
    wall = load(a, "kernels-wall") or {}
    print("## Marginal instructions per unit of work (callgrind, HELIX_THREADS=1)\n")
    for k, v in ir.items():
        rows = {n: r["marginal_per_unit"] for n, r in v["rows"].items()}
        b, bk = best_ref(rows)
        print(f"### {k} (per {v['unit']}; anchors agree: {v['anchors_agree']})\n")
        print("| impl | sizes | fixed Ir | Ir per unit | x best of C/Rust/Go |")
        print("|---|---|--:|--:|--:|")
        for n, r in sorted(v["rows"].items(), key=lambda kv: kv[1]["marginal_per_unit"]):
            ratio = f"{r['marginal_per_unit'] / b:.2f}" if b else "-"
            print(f"| {n} | {r['sizes'][0]}, {r['sizes'][1]} | {r['fixed'] / 1e6:,.1f} M | {r['marginal_per_unit']:,.1f} | {ratio} |")
        print(f"\nbest reference: {bk}\n")
    print("## Wall clock at the published N (median, interleaved)\n")
    for k, v in wall.items():
        if k.startswith("_"):
            continue
        rows = {n: r["median_s_at_N"] for n, r in v.items()}
        b, bk = best_ref(rows)
        print(f"### {k}\n")
        print("| impl | median s (at N) | %CPU | x best of C/Rust/Go | note |")
        print("|---|--:|--:|--:|---|")
        for n, r in sorted(v.items(), key=lambda kv: kv[1]["median_s_at_N"]):
            ratio = f"{r['median_s_at_N'] / b:.2f}" if b else "-"
            note = f"scaled from n={r['n']}" if r["scaled"] else ""
            print(f"| {n} | {r['median_s_at_N']:.3f} | {r['cpu_pct']:.0f} | {ratio} | {note} |")
        print()
    if "_meta" in wall:
        for u in wall["_meta"]["uptime"]:
            print(f"uptime before: {u['before']}\nuptime after:  {u['after']}\n")


def cmd_summary(a):
    """One table per measure, a row per kernel: the report's headline tables."""
    ir = load(a, "kernels-ir") or {}
    wall = load(a, "kernels-wall") or {}
    cols = ["helix:jit", "helix:vm", "helix:walker", "cpython", "numpy"]

    def rows_of(k, v, field):
        out = []
        for prefix in sorted({n.split(":")[0] for n in v if n.startswith("helix")}):
            label = k if prefix == "helix" else f"{k} ({prefix[6:]})"
            out.append((label, {c.replace("helix:", prefix + ":"): v[c.replace("helix:", prefix + ":")]
                                for c in cols if c.replace("helix:", prefix + ":") in v}, prefix))
        return out

    print("### Marginal instructions per unit of work, and the ratio to the best of C/Rust/Go\n")
    print("| kernel (unit) | best ref | JIT | VM | walker | CPython | NumPy | Helix fixed Ir (JIT / VM) |")
    print("|---|---|--:|--:|--:|--:|--:|--:|")
    for k, v in ir.items():
        per = {n: r["marginal_per_unit"] for n, r in v["rows"].items()}
        b, bk = best_ref(per)
        for label, _, prefix in rows_of(k, v["rows"], "marginal_per_unit"):
            cells = []
            for c in cols:
                n = c.replace("helix:", prefix + ":")
                r = per.get(n) if (c.startswith("helix:") or prefix == "helix") else None
                cells.append("—" if r is None else (f"{r:,.1f} ({r / b:,.2f}×)" if b else f"{r:,.1f}"))
            fx = v["rows"].get(prefix + ":jit", {}).get("fixed"), v["rows"].get(prefix + ":vm", {}).get("fixed")
            fxs = " / ".join("—" if x is None else f"{x / 1e6:,.1f} M" for x in fx)
            bs = f"{bk} {b:,.1f}" if b else "—"
            print(f"| {label} ({v['unit']}) | {bs} | " + " | ".join(cells) + f" | {fxs} |")
    if wall:
        print("\n### Wall clock at the published N: median seconds (%CPU), ratio to the best of C/Rust/Go\n")
        print("| kernel | best ref | JIT | VM | walker | CPython | NumPy |")
        print("|---|---|--:|--:|--:|--:|--:|")
        for k, v in wall.items():
            if k.startswith("_"):
                continue
            per = {n: r["median_s_at_N"] for n, r in v.items()}
            b, bk = best_ref(per)
            for label, _, prefix in rows_of(k, v, "median_s_at_N"):
                cells = []
                for c in cols:
                    n = c.replace("helix:", prefix + ":")
                    r = v.get(n) if (c.startswith("helix:") or prefix == "helix") else None
                    if r is None:
                        cells.append("—")
                        continue
                    sc = "*" if r["scaled"] else ""
                    ratio = f", {r['median_s_at_N'] / b:,.2f}×" if b else ""
                    cells.append(f"{r['median_s_at_N']:.3f}{sc} ({r['cpu_pct']:.0f}%{ratio})")
                bs = f"{bk} {b:.3f} ({v[bk]['cpu_pct']:.0f}%)" if b else "—"
                print(f"| {label} | {bs} | " + " | ".join(cells) + " |")
        print("\n`*` scaled linearly (by the kernel's work exponent) from a smaller N, because a run at the")
        print("published N would take longer than `--max-secs`.")
        if "_meta" in wall:
            for u in wall["_meta"]["uptime"]:
                print(f"\nuptime before: {u['before']}  \nuptime after: {u['after']}")


def save(a, name, data):
    os.makedirs(a.out, exist_ok=True)
    with open(os.path.join(a.out, name + ".json"), "w") as f:
        json.dump(data, f, indent=1, default=str)


def load(a, name):
    p = os.path.join(a.out, name + ".json")
    if os.path.exists(p):
        with open(p) as f:
            return json.load(f)
    return None


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("cmd", choices=["ir", "wall", "report", "summary", "build"])
    p.add_argument("kernels", nargs="*")
    p.add_argument("--helix", default=os.path.join(ROOT, "target", "release", "helix"))
    p.add_argument("--mobile", help="a helix built with --no-default-features --features mobile")
    p.add_argument("--build", default="/tmp/engine-bench-refs")
    p.add_argument("--out", default=os.path.join(ROOT, "target", "engine-bench"))
    p.add_argument("--tmp", default="/tmp")
    p.add_argument("-j", "--jobs", type=int, default=3)
    p.add_argument("--reps", type=int, default=11)
    p.add_argument("--max-secs", type=float, default=3.0)
    p.add_argument("--walker", action="store_true", help="also time the tree-walker (scaled down)")
    p.add_argument("--only", action="append", help="impl name prefix (repeatable)")
    a = p.parse_args()
    a.kernels = a.kernels or list(KERNELS)
    if a.cmd == "build":
        build_refs(a.build)
    else:
        {"ir": cmd_ir, "wall": cmd_wall, "report": cmd_report, "summary": cmd_summary}[a.cmd](a)


if __name__ == "__main__":
    main()
