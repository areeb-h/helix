#!/usr/bin/env python3
"""Measure only: the embedded host's start-up and a gallery/stopwatch event run on three
allocators (helix::Allocator, glibc, scudo by LD_PRELOAD), counted by the CPU (perf stat,
user-mode instructions and task-clock), outside valgrind, which scudo cannot run under."""
import os, statistics, subprocess, sys, tempfile
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "embed"))
import run as E  # bench/embed/run.py
bins, scudo, n = sys.argv[1], sys.argv[2], int(sys.argv[3])
configs = [("mimalloc", "embed-bench", {}), ("glibc", "embed-bench-sysalloc", {})]
if scudo:
    configs.append(("scudo", "embed-bench-sysalloc", {"LD_PRELOAD": scudo}))
class A: pass
a = A(); a.out = tempfile.mkdtemp()
cases = []
for app in ["stopwatch", "clock", "gallery"]:
    cases.append((f"startup/{app}", [E.APPS[app], "--exit-at-first-frame"]))
for app in ["stopwatch", "gallery"]:
    cases.append((f"run/{app}", [E.event_app(a, app), "--events", E.EVENTS[app], "--cycles", "4", "--settle-ms", "300",
                                 "--frame-timeout-ms", "60000", "--frames-out", os.path.join(a.out, "f.jsonl")]))
for name, exe, extra in configs:
    env = dict(os.environ, MIMALLOC_PURGE_DELAY="-1", **extra)
    for case, args in cases:
        ins, ms = [], []
        for _ in range(n):
            out = os.path.join(a.out, "stat.csv")
            p = subprocess.run(["perf", "stat", "-x", ",", "-o", out, "-e", "instructions:u,task-clock", os.path.join(bins, exe)] + args,
                               capture_output=True, env=env)
            if p.returncode != 0:
                print(f"PSTAT\t{name}\t{case}\tfailed {p.returncode} {p.stderr.decode(errors='replace')[-300:]!r}", flush=True)
                break
            for l in open(out):
                f = l.split(",")
                if len(f) > 2 and f[2].startswith("instructions"):
                    ins.append(int(float(f[0])) if f[0][0].isdigit() else -1)
                if len(f) > 2 and f[2].startswith("task-clock"):
                    ms.append(float(f[0]))
        if ins:
            print(f"PSTAT\t{name}\t{case}\t{int(statistics.median(ins))}\t{statistics.median(ms):.1f} ms\t{ins}", flush=True)
