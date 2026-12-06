#!/usr/bin/env python3
"""What checked integer arithmetic would cost, measured on proxies (bench/engines/README.md).
Standard library only.

    bench/engines/overflow.py --out DIR [--reps 11] [k1_dot k5_montecarlo ...]

Helix's `Int` wraps today (docs/integer-semantics.md). Making overflow an error is a change to
every engine; before deciding, this measures what the same check costs in compilers that have a
switch for it, on the same kernels (bench/kernels), without touching Helix:

- Rust (`-O -C target-cpu=native`, as run.sh) with `-C overflow-checks=off` (today's semantics)
  and `=on` (a panic on overflow: an add, then a branch to a cold path; LLVM removes the checks
  it can prove unnecessary);
- C (`-O3 -march=native`, as run.sh) plain, with `-ftrapv`, and with
  `-fsanitize=signed-integer-overflow -fsanitize-undefined-trap-on-error` (an inline check and a
  trap). Only SIGNED arithmetic is checked in C, so k5's unsigned xorshift stays wrapping, which
  is the proposal (explicit wrapping operations for hashes and PRNGs);
- two microkernels written for this (`micro_*.rs`, generated below): an i64 array add of the
  shape Helix's packed `Ints + Ints` broadcast runs (`interp/ops.rs` pz_i64), and a scalar i64
  sum of products (the shape of k1's reduce and of a JIT'd integer reduce).

Each binary is built twice: `native` (timed, as run.sh) and x86-64-v3 (counted: valgrind cannot
run AVX-512). Each binary: callgrind instructions at the kernel's large `ir` size (kernels.py), and wall clock
at the published N, interleaved (off, on, off, on ...), median of --reps, outputs compared.
"""
import argparse
import json
import os
import re
import statistics
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import kernels as K  # noqa: E402

MICRO = {
    "micro_vecadd": ("""
use std::env;
fn main() {
    let n: usize = env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(10_000_000);
    let a: Vec<i64> = (0..n as i64).map(|i| i % 1000).collect();
    let b: Vec<i64> = (0..n as i64).map(|i| (i * 7) % 1000).collect();
    let mut total: i64 = 0;
    for _ in 0..10 {
        // Helix `a + b` on two Ints arrays: one output element per pair (pz_i64)
        let c: Vec<i64> = a.iter().zip(&b).map(|(x, y)| x + y).collect();
        total = total.wrapping_add(c[n / 2]).wrapping_add(c[n - 1]);
    }
    println!("{}", total);
}
""", 10_000_000, (200_000, 400_000)),
    "micro_dotsum": ("""
use std::env;
fn main() {
    let n: i64 = env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(100_000_000);
    let mut s: i64 = 0;
    let mut i: i64 = 0;
    while i < n {
        // the shape of k1's reduce: (j % 97) * (j % 89), summed
        s += (i % 97) * (i % 89);
        i += 1;
    }
    println!("{}", s);
}
""", 100_000_000, (1_000_000, 2_000_000)),
}

KERNELS = ["k1_dot", "k3_basel", "k4_allpairs", "k5_montecarlo", "k6_sieve", "k7_wordcount", "k9_matmul_naive"]


def build(a):
    os.makedirs(a.build, exist_ok=True)
    rows = {}
    for k in a.kernels:
        rs = os.path.join(K.KDIR, k + ".rs")
        if os.path.exists(rs):
            for tag, flag in (("rust", "off"), ("rust+checks", "on")):
                out = os.path.join(a.build, f"{k}.{tag}")
                subprocess.run(["rustc", "-O", "-C", "target-cpu=native", "-C", f"overflow-checks={flag}", "-o", out, rs], check=True)
                subprocess.run(["rustc", "-O", "-C", "target-cpu=x86-64-v3", "-C", f"overflow-checks={flag}", "-o", out + ".v3", rs], check=True)
                rows.setdefault(k, {})[tag] = out
        c = os.path.join(K.KDIR, k + ".c")
        if os.path.exists(c):
            src = open(c).read()
            extra = [f for f in ("-ffp-contract=off", "-fwrapv") if f in src]
            if "-fwrapv" in extra:
                # -fwrapv defines signed overflow as wrapping; the checked variants drop it
                extra.remove("-fwrapv")
                base_extra = extra + ["-fwrapv"]
            else:
                base_extra = extra
            for tag, flags in (("c", base_extra), ("c-ftrapv", extra + ["-ftrapv"]),
                               ("c-ubsan-trap", extra + ["-fsanitize=signed-integer-overflow", "-fsanitize-undefined-trap-on-error"])):
                out = os.path.join(a.build, f"{k}.{tag}")
                subprocess.run(["gcc", "-O3", "-march=native", *flags, "-o", out, c, "-lm"], check=True)
                subprocess.run(["gcc", "-O3", "-march=x86-64-v3", *flags, "-o", out + ".v3", c, "-lm"], check=True)
                rows.setdefault(k, {})[tag] = out
    for name, (src, _, _) in MICRO.items():
        if a.kernels and name not in a.kernels and a.explicit:
            continue
        path = os.path.join(a.build, name + ".rs")
        open(path, "w").write(src)
        for tag, flag in (("rust", "off"), ("rust+checks", "on")):
            out = os.path.join(a.build, f"{name}.{tag}")
            subprocess.run(["rustc", "-O", "-C", "target-cpu=native", "-C", f"overflow-checks={flag}", "-o", out, path], check=True)
            subprocess.run(["rustc", "-O", "-C", "target-cpu=x86-64-v3", "-C", f"overflow-checks={flag}", "-o", out + ".v3", path], check=True)
            rows.setdefault(name, {})[tag] = out
    return rows


def sizes(k):
    if k in MICRO:
        return MICRO[k][1], MICRO[k][2][1]
    return K.KERNELS[k][0], K.KERNELS[k][2][1]


def ir(binary, n):
    p = subprocess.run(["valgrind", "--tool=callgrind", "--callgrind-out-file=/dev/null", binary, str(n)], capture_output=True, text=True,
                       env=dict(os.environ, GLIBC_TUNABLES="glibc.malloc.hugetlb=1"))
    m = re.search(r"refs:\s*([\d,]+)", p.stderr)
    return (int(m.group(1).replace(",", "")) if m else None), p.stdout.strip()


def wall(binary, n):
    t = time.perf_counter()
    p = subprocess.run([binary, str(n)], capture_output=True, text=True, env=dict(os.environ, GLIBC_TUNABLES="glibc.malloc.hugetlb=1"))
    return time.perf_counter() - t, p.stdout.strip(), p.returncode


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("kernels", nargs="*")
    p.add_argument("--build", default="/tmp/engine-bench-overflow")
    p.add_argument("--out", required=True)
    p.add_argument("--reps", type=int, default=11)
    a = p.parse_args()
    a.explicit = bool(a.kernels)
    a.kernels = a.kernels or KERNELS
    rows = build(a)
    up0 = subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip()
    res = {}
    for k, bins in rows.items():
        N, n_ir = sizes(k)
        r = {}
        for tag, b in bins.items():
            i, out = ir(b + ".v3", n_ir)
            r[tag] = {"ir": i, "ir_n": n_ir, "ir_out": out, "walls": []}
        for _ in range(a.reps):
            for tag, b in bins.items():
                w, out, rc = wall(b, N)
                r[tag]["walls"].append(w)
                r[tag]["out"] = out
                r[tag]["rc"] = rc
        outs = {t: v["out"] for t, v in r.items()}
        print(f"=== {k} (ir at n={n_ir}, wall at N={N}){'' if len(set(outs.values())) == 1 else '  OUTPUTS DIFFER: ' + str(outs)}")
        for base in ("rust", "c"):
            if base not in r:
                continue
            for tag, v in r.items():
                if not tag.startswith(base):
                    continue
                v["median"] = statistics.median(v["walls"])
                di = v["ir"] / r[base]["ir"] - 1 if v["ir"] and r[base]["ir"] else 0
                dw = v["median"] / statistics.median(r[base]["walls"]) - 1
                print(f"  {tag:14} {v['ir']:>15,} Ir ({100 * di:+6.1f}%)   median {v['median']:8.4f}s ({100 * dw:+6.1f}%)  rc={v['rc']}")
        res[k] = r
    up1 = subprocess.run(["uptime"], capture_output=True, text=True).stdout.strip()
    res["_meta"] = {"uptime_before": up0, "uptime_after": up1}
    print("uptime before:", up0)
    print("uptime after: ", up1)
    os.makedirs(a.out, exist_ok=True)
    json.dump(res, open(os.path.join(a.out, "overflow.json"), "w"), indent=1)


if __name__ == "__main__":
    main()
