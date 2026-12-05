#!/usr/bin/env python3
"""The performance gate (ADR 0079). Python standard library only.

    bench/perf/run.py build   [--root TREE] [--target-dir D] [--lto fat|thin]  # what ships
    bench/perf/run.py measure --bin-dir D --out R.json [--group G,...] [--jobs 4] [--arch x86_64]
    bench/perf/run.py check   --results R.json [--baseline F] [--base-baseline F0] [--summary S.md]
    bench/perf/run.py update  --results R.json --why "fix: ..." [--only metric,...] [--noise N.json]
    bench/perf/run.py noise   --bin-dir D --runs 5 --out N.json  # run-to-run spread per metric
    bench/perf/run.py ab      --bin-dirs A,B [--names a,b] --runs 3 [--group G,...]  # interleaved
    bench/perf/run.py verdict --results R.json --ab AB.json --crossed m1,m2  # re-measured crossings

Every gated number is an instruction count (callgrind `Ir`) or a DHAT allocation total, which
are the same from run to run (ADR 0079 has the measured spread), and beside each
is a correctness check: the hash of the frames an app sent, or of what a program printed. A
number past its `fail` threshold in `bench/perf/baseline.tsv` fails `check`; so does a wrong
check. The baseline file says why each number is what it is.
"""

import argparse
import concurrent.futures
import hashlib
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "bench", "embed"))
import run as E  # noqa: E402  (bench/embed/run.py: callgrind and DHAT helpers, the apps, the events)

BASELINE = os.path.join(HERE, "baseline.tsv")
PROFILE = os.path.join(HERE, "profile.toml")
GENERAL = os.path.join(ROOT, "bench", "general")
KERNELS = os.path.join(ROOT, "bench", "kernels")

# The engines a program runs on, by the variables that choose them.
ENGINES = {"jit": {}, "vm": {"HELIX_NOJIT": "1"}, "walker": {"HELIX_NOVM": "1"}}

# bench/general: the programs and the five real ones from examples/ (bench/general/run.sh).
GENERAL_PROGRAMS = [(n, GENERAL, ["run", f"{n}.helix"]) for n in
                    ["records", "nested", "strings", "closures", "match", "dicts", "methods", "calls", "app"]] + [
    ("gallery", ROOT, ["run", "examples/apps/gallery.helix", "--replay"]),
    ("orbit", ROOT, ["run", "examples/apps/orbit.helix", "--replay"]),
    ("freezer_model", os.path.join(ROOT, "examples/rules"), ["run", "freezer_model_test.helix"]),
    ("updates_model", os.path.join(ROOT, "examples/rules"), ["run", "updates_model_test.helix"]),
    ("lockout_model", os.path.join(ROOT, "examples/rules"), ["run", "lockout_model_test.helix"]),
]

# bench/kernels at an N that takes about a second under callgrind on the slowest engine. The
# kernel reads N from stdin, as bench/kernels/run.sh gives it.
KERNEL_N = {
    "k1_dot": 200000, "k2_mandelbrot": 60, "k3_basel": 200000, "k4_allpairs": 300,
    "k5_montecarlo": 200000, "k6_sieve": 1000000, "k7_wordcount": 20000, "k8_matmul": 48,
    "k9_matmul_naive": 24,
}
# The kernels whose JIT code takes the parallel path (measured: the only ones whose count moves
# when threads are on), with more work (k1 10x, k4 100x), so the instructions spent splitting it
# (which change with which thread steals what) are a smaller part of the total. The JIT only:
# the VM and the walker have no parallel path, and at this size would take minutes.
PARALLEL_KERNELS = {"k1_dot": 2000000, "k4_allpairs": 3000}

# Valgrind hides AVX-512, so every runner takes the AVX2 paths; these pin what glibc derives
# from the cache sizes a CPU reports (where `memcpy` switches to `rep movsb` or to non-temporal
# stores), which would otherwise differ between runners.
GLIBC_TUNABLES = ("glibc.cpu.x86_rep_movsb_threshold=8192:glibc.cpu.x86_rep_stosb_threshold=2048:"
                  "glibc.cpu.x86_non_temporal_threshold=0x300000")


# Where callgrind cuts: the measuring host's own markers (bench/embed/host/src/bench.rs). A build
# laid out as the release profile lays it out inlines the library's `App::start`, its frame
# closure and the loop's `Link::wait`, so the cuts are the host's calls around them.
P_START = "*bench::mark_start"
P_FRAME = "*bench::mark_frame"
P_SEND = "*bench::mark_send"
START_POINTS = [("before", P_START), ("before", P_FRAME)]
EVENT_POINTS = [("before", P_SEND), ("before", P_FRAME)]


def trig(d):
    t = d["trigger"]
    for name, key in [("mark_start", "start"), ("mark_frame", "frame"), ("mark_send", "send")]:
        if name in t:
            return key
    return "end"


def start_dumps(dumps):
    """`App::start` to the first frame: the dumps after the one cut at the start marker, up to
    the one cut at the first frame."""
    out, counting = [], False
    for d in dumps:
        t = trig(d)
        if counting:
            out.append(d)
            if t == "frame":
                return out
        if t == "start":
            counting = True
    raise RuntimeError("no start and frame in the dumps: are the markers in the binary?")


def start_total(dumps):
    return sum(d["ir"] for d in start_dumps(dumps))


def top_self(files, n=400):
    """The functions with the most cost of their own over these dumps (for `ab` to diff)."""
    tot = {}
    for f in files:
        for fn, ir in E.self_costs(f).items():
            tot[fn] = tot.get(fn, 0) + ir
    return sorted(tot.items(), key=lambda kv: -kv[1])[:n]


def env_with(extra=None):
    env = dict(os.environ)
    env["GLIBC_TUNABLES"] = GLIBC_TUNABLES
    # mimalloc returns freed memory to the OS after a delay measured in wall time, so how much
    # purging a run did depended on how fast valgrind ran it (the `stop` numbers moved up to
    # 0.5%). Never purging makes the work the same in every run.
    env["MIMALLOC_PURGE_DELAY"] = "-1"
    for k in ["HELIX_NOJIT", "HELIX_NOVM", "HELIX_CAP", "HELIX_RECORD", "HELIX_REPLAY"]:
        env.pop(k, None)
    env.update(extra or {})
    return env


def sha(data):
    return hashlib.sha256(data if isinstance(data, bytes) else data.encode()).hexdigest()[:16]


# --- Building. -------------------------------------------------------------------------------


def cmd_build(a):
    """What ships, with the release profile's code layout (one codegen unit, LTO; symbols kept:
    bench/perf/profile.toml): the embedding hosts, linking the library as a phone does
    (`default-features = false` + `mobile`), and the `helix` executable with its default
    features, the JIT among them, as `cargo build --release` makes it. Two cargo invocations,
    because one would unify the library's features: the executable would lose its JIT, or
    the hosts would gain it."""
    cfg = PROFILE
    if a.lto != "fat":
        cfg = os.path.join(tempfile.mkdtemp(), "profile.toml")
        with open(PROFILE) as src, open(cfg, "w") as dst:
            dst.write(re.sub(r'^lto = .*$', f'lto = "{a.lto}"', src.read(), flags=re.M))
    root = os.path.abspath(a.root) if a.root else ROOT
    host = os.path.join(root, "bench", "embed", "host")
    out = os.path.join(a.target_dir, "perfgate")
    env = dict(os.environ, CARGO_INCREMENTAL="0")
    # At the same time: each ends in one long single-threaded LTO link, so together they take
    # little longer than the slower one.
    procs, t = [], time.time()
    for what, manifest, target, extra in [
            ("hosts", os.path.join(host, "Cargo.toml"), a.target_dir,
             ["-p", "helix-embed-bench", "--bin", "embed-bench", "--bin", "embed-bench-sysalloc"]),
            ("helix", os.path.join(root, "Cargo.toml"), a.target_dir + "-cli", ["--bin", "helix"])]:
        procs.append((what, subprocess.Popen(["cargo", "--config", cfg, "build", "--profile", "perfgate", "--manifest-path",
                                              manifest, "--target-dir", target] + extra, env=env)))
    for what, p in procs:
        if p.wait() != 0:
            sys.exit(f"error: the build of {what} failed")
        print(f"build: {what} done at {time.time() - t:.0f} s ({a.lto} LTO, one codegen unit)", flush=True)
    shutil.copy2(os.path.join(a.target_dir + "-cli", "perfgate", "helix"), os.path.join(out, "helix"))
    for b in ["embed-bench", "embed-bench-sysalloc", "helix"]:
        print(b, os.path.getsize(os.path.join(out, b)))


# --- Measuring. ------------------------------------------------------------------------------


class Ctx:
    def __init__(self, bin_dir, work):
        self.bin_dir = os.path.abspath(bin_dir)
        self.out = work  # bench/embed's helpers write here (the notimer stopwatch)

    def bin(self, name):
        p = os.path.join(self.bin_dir, name)
        if not os.path.exists(p):
            sys.exit(f"error: {p} is not built (bench/perf/run.py build)")
        return p


def callgrind(cmd, points, workdir, label, env=None, cwd=None, stdin=None):
    """Like bench/embed's run_callgrind, with an environment, a directory and stdin."""
    os.makedirs(workdir, exist_ok=True)
    base = os.path.join(workdir, f"cg.{label}")
    vg = ["valgrind", "--tool=callgrind", f"--callgrind-out-file={base}", "--compress-strings=no"]
    vg += [f"--dump-{k}={fn}" for k, fn in points]
    p = subprocess.run(vg + cmd, capture_output=True, env=env or env_with(), cwd=cwd, input=stdin)
    if p.returncode != 0:
        sys.stderr.write(p.stderr.decode(errors="replace")[-3000:])
        raise RuntimeError(f"callgrind run failed: {label}")
    dumps = [E.read_dump(os.path.join(workdir, f)) for f in os.listdir(workdir) if f.startswith(f"cg.{label}")]
    dumps.sort(key=lambda d: d["part"])
    return dumps, p.stdout


def frames_digest(path, normalise_digits):
    """The hash of the frames an app sent. A clock's and a stopwatch's frames carry the time,
    so their digits are compared as `#`: the structure and every other byte still count."""
    data = open(path, "rb").read()
    if normalise_digits:
        data = re.sub(rb"[0-9]", b"#", data)
    return sha(data)


TIME_APPS = {"stopwatch", "clock"}


def m_startup(c, app):
    work = os.path.join(c.out, f"startup-{app}")
    exe = c.bin("embed-bench")
    dumps, _ = callgrind([exe, E.APPS[app], "--exit-at-first-frame"], START_POINTS, work, "s")
    ir = start_total(dumps)
    # The first frame, from a run outside valgrind (an exit at the first frame writes none).
    f = os.path.join(work, "frames.jsonl")
    t = time.time()
    subprocess.run([exe, E.APPS[app], "--frames-out", f], capture_output=True, env=env_with(), check=True)
    first = open(f, "rb").read().split(b"\n", 1)[0]
    if app in TIME_APPS:
        first = re.sub(rb"[0-9]", b"#", first)
    return {f"startup/{app}": {"value": ir, "check": sha(first), "wall_ms": round((time.time() - t) * 1000, 1),
                               "self": top_self([d["file"] for d in start_dumps(dumps)])}}


def m_events(c, app):
    work = os.path.join(c.out, f"events-{app}")
    os.makedirs(work, exist_ok=True)
    exe = c.bin("embed-bench")
    evs = E.events_of(app)
    msgs = [json.loads(e)["msg"] + ("" if json.loads(e).get("value") in (None, "") else ":" + str(json.loads(e)["value"])) for e in evs]
    f = os.path.join(work, "frames.jsonl")
    class A: pass
    a = A(); a.out = work
    dumps, stdout = callgrind([exe, E.event_app(a, app), "--events", E.EVENTS[app], "--cycles", "4", "--settle-ms", "300",
                               "--frame-timeout-ms", "60000", "--frames-out", f], EVENT_POINTS, work, "e")
    check = frames_digest(f, app in TIME_APPS)
    # Each event: the dump cut at its frame, after the one cut at its send (send -> frame).
    events, prev, k = [], None, -1
    for d in dumps:
        t = trig(d)
        if t == "send":
            k += 1
        if prev == "send" and t == "frame":
            events.append({"k": k, "msg": msgs[k % len(msgs)], "cycle": k // len(msgs), "send": d["ir"], "file": d["file"]})
        prev = t
    if len(events) != 4 * len(msgs):
        kinds = [trig(d) for d in dumps]
        tail = stdout.decode(errors="replace").splitlines()[-8:]
        raise RuntimeError(f"events-{app}: {len(events)} events measured, not {4 * len(msgs)}; cuts {kinds}; host said {tail}")
    out = {}
    for m in msgs:
        later = [e for e in events if e["msg"] == m and e["cycle"] > 0]
        med = statistics.median(e["send"] for e in later)
        rep = min(later, key=lambda e: abs(e["send"] - med))["file"]
        out[f"events/{app}/{m}"] = {"value": int(med), "check": check, "self": top_self([rep])}
    if trig(dumps[-1]) == "end":
        out[f"stop/{app}"] = {"value": dumps[-1]["ir"], "check": "exit:stopped", "self": top_self([dumps[-1]["file"]])}
    return out


def m_idle(c, app):
    """An idle app's wake-ups, counted by the kernel (the runtime thread's context switches over
    8 s, outside valgrind), and what a timer's round costs (callgrind, frame to frame). The
    stopwatch has no timer while stopped and must not wake; the clock wakes once a second."""
    exe = c.bin("embed-bench")
    out = subprocess.run([exe, E.APPS[app], "--idle", "8"], capture_output=True, text=True, env=env_with(), check=True).stdout
    idle = next(json.loads(l) for l in out.splitlines() if '"kind":"idle"' in l)
    wakes = sum(t["voluntary"] + t["involuntary"] for t in idle["threads"] if t["name"] == "helix-app")
    if app == "stopwatch":
        return {"idle/stopwatch/wakeups": {"value": wakes, "check": "exact"}}
    work = os.path.join(c.out, f"idle-{app}")
    dumps, _ = callgrind([exe, E.APPS[app], "--idle", "8"], [("before", P_FRAME)], work, "i")
    rounds = [d["ir"] for d in dumps if trig(d) == "frame"][1:]  # the first is the start's
    ok = 6 <= wakes <= 12 and len(rounds) >= 5
    # The cheapest round: a round the timer reached late (valgrind runs ~50x slower, and the
    # runner is shared) also carries a wake-up that found nothing due, which is thread timing,
    # not the app. The median moved 8% between runs for that reason; the minimum does not.
    return {"idle/clock/round": {"value": min(rounds) if rounds else 0, "rounds": rounds,
                                 "check": "rounds:ok" if ok else f"rounds:{len(rounds)},wakes:{wakes}"}}


def m_memory(c, app):
    work = os.path.join(c.out, f"memory-{app}")
    os.makedirs(work, exist_ok=True)
    class A: pass
    a = A(); a.out = work
    exe = c.bin("embed-bench-sysalloc")
    s = E.dhat(a, [exe, E.event_app(a, app), "--exit-at-first-frame"], f"{app}-start")
    n = len(E.events_of(app))
    cycles = max(1, 100 // n)
    f = os.path.join(work, "frames.jsonl")
    e = E.dhat(a, [exe, E.event_app(a, app), "--events", E.EVENTS[app], "--cycles", str(cycles), "--frames-out", f], f"{app}-events")
    lines = open(f, "rb").read().split(b"\n")[: 1 + n]
    check = sha(re.sub(rb"[0-9]", b"#", b"\n".join(lines)) if app in TIME_APPS else b"\n".join(lines))
    k = cycles * n
    return {
        f"memory/{app}/start-bytes": {"value": s["total_bytes"], "check": check},
        f"memory/{app}/start-blocks": {"value": s["total_blocks"], "check": check},
        f"memory/{app}/start-peak": {"value": s["peak_bytes"], "check": check},
        f"memory/{app}/event-bytes": {"value": round((e["total_bytes"] - s["total_bytes"]) / k), "check": check},
        f"memory/{app}/event-blocks": {"value": round((e["total_blocks"] - s["total_blocks"]) / k, 1), "check": check},
        f"memory/{app}/events-peak": {"value": e["peak_bytes"], "check": check},
    }


def m_program(c, group, name, cwd, args, engine, stdin=None, threads="1"):
    work = os.path.join(c.out, f"{group}-{name}-{engine}")
    # One worker thread: rayon splits a parallel loop where idle threads steal from busy ones,
    # so with four the split points, and the instructions spent splitting, changed from run to
    # run (k1_dot 0.24%, k4_allpairs 0.50% on the JIT). The work itself is the same.
    # `parallel` runs the kernels that take the parallel path with four threads (callgrind
    # counts every thread's instructions), so that path is measured too, at a wider threshold.
    env = env_with(dict(ENGINES[engine], HELIX_THREADS=threads))
    dumps, stdout = callgrind([c.bin("helix")] + args, [], work, "p", env=env, cwd=cwd, stdin=stdin)
    top = top_self([d["file"] for d in dumps])
    for f in os.listdir(work):
        os.remove(os.path.join(work, f))
    return {f"{group}/{name}/{engine}": {"value": sum(d["ir"] for d in dumps), "check": sha(stdout), "self": top}}


# The front end, by stage (ADR 0087's `check` group): the apps a person starts, each loaded,
# checked, folded and compiled exactly as a run does it (`helix jit-explain` runs that pipeline
# and stops before anything runs). The starter is rust-mobile's `templates/app`, with the `rm`
# library it imports beside it. There is no invoice app yet (docs/research/invoice-app-plan.md
# is its plan), so it is not here.
CHECK_APPS = {
    "stopwatch": (ROOT, "examples/apps/stopwatch.helix"),
    "gallery": (ROOT, "examples/apps/gallery.helix"),
    "files": (ROOT, "examples/apps/files.helix"),
    "starter": (os.path.join(ROOT, "bench", "embed", "apps", "starter"), "app.helix"),
}
# Where callgrind cuts: entering the checker, and leaving the checker, the fold and the
# compile. The parts between are the stages: the check; the fold (and the few instructions
# between the two calls); the receiver-directed rewrite and the bytecode compile. Each is a
# function of its own in the shipped layout (`run.py` refuses a binary where one is not). The
# checker's entry is `check_prefixed` since ADR 0089 (std's half read from its image), and
# `check` in a binary from before it, so `ab` can still measure one.
CHECK_ENTRIES = ["helix::types::check_prefixed", "helix::types::check"]
CHECK_FNS = ["helix::fold::fold_program", "helix::bytecode::compile_with_types"]


def check_cuts(entry):
    return [("before", "*" + entry)] + [("after", "*" + f) for f in [entry] + CHECK_FNS]


def m_check(c, app):
    """The front end of one app, by stage, in instructions, beside a hash of what it decided:
    the diagnostics `helix check --json` reports and the kernel sites the compile offered the
    JIT (what `jit-explain` prints), so a front end that skipped work or decided otherwise
    fails the check whatever its numbers say."""
    cwd, path = CHECK_APPS[app]
    work = os.path.join(c.out, f"check-{app}")
    points = check_cuts(c.check_entry)
    dumps, stdout = callgrind([c.bin("helix"), "jit-explain", path], points, work, "c",
                              env=env_with({"HELIX_NOJIT": "1"}), cwd=cwd)
    # The dumps in order: up to the check (the load), the check, the fold, the compile, the rest.
    cuts = [d["trigger"] for d in dumps]
    want = [f"--dump-{k}={f.lstrip('*')}" for k, f in points] + ["Program termination"]
    if cuts != want:
        raise RuntimeError(f"check-{app}: cut at {cuts}, not {want}")
    diag = subprocess.run([c.bin("helix"), "check", "--json", path], capture_output=True, env=env_with(), cwd=cwd)
    doc = json.loads(diag.stdout)
    decided = json.dumps([[f["file"], f["ok"], f["diagnostics"]] for f in doc["files"]], sort_keys=True).encode()
    check = sha(decided + b"\n" + stdout)
    return {f"check/{app}/{stage}": {"value": d["ir"], "check": check, "self": top_self([d["file"]])}
            for stage, d in zip(["check", "fold", "compile"], dumps[1:4])}


def tasks(groups, arch):
    t = []
    if "check" in groups:
        t += [(m_check, (app,)) for app in CHECK_APPS]
    if "startup" in groups:
        t += [(m_startup, (app,)) for app in ["stopwatch", "clock", "gallery"]]
    if "events" in groups:
        t += [(m_events, (app,)) for app in ["stopwatch", "gallery"]]
    if "idle" in groups:
        t += [(m_idle, (app,)) for app in ["stopwatch", "clock"]]
    if "memory" in groups:
        t += [(m_memory, (app,)) for app in ["stopwatch", "gallery"]]
    if "vm" in groups:
        t += [(m_program, ("vm", n, cwd, args, eng)) for n, cwd, args in GENERAL_PROGRAMS for eng in ENGINES]
    if "parallel" in groups:
        t += [(m_program, ("parallel", k, KERNELS, ["run", f"{k}.helix"], "jit", f"{n}\n".encode(), "4"))
              for k, n in PARALLEL_KERNELS.items()]
    if "kernels" in groups:
        t += [(m_program, ("kernel", k, KERNELS, ["run", f"{k}.helix"], eng, f"{n}\n".encode()))
              for k, n in KERNEL_N.items() for eng in ENGINES]
    return t


def fingerprint():
    info = {"machine": platform.machine()}
    try:
        cpu = open("/proc/cpuinfo").read()
        for key in ["vendor_id", "model name", "cpu family", "model", "CPU implementer", "CPU part"]:
            m = re.search(rf"^{key}\s*:\s*(.*)$", cpu, re.M)
            if m:
                info[key] = m.group(1).strip()
    except OSError:
        pass
    try:
        info["caches"] = ",".join(open(f"/sys/devices/system/cpu/cpu0/cache/index{i}/size").read().strip() for i in range(4))
    except OSError:
        pass
    v = subprocess.run(["valgrind", "--version"], capture_output=True, text=True).stdout.strip()
    info["valgrind"] = v
    return info


def check_points(exe):
    """Every dump point must be a function in the binary, or callgrind never cuts there."""
    names = subprocess.run(["nm", "--demangle", exe], capture_output=True, text=True).stdout
    marks = ["bench::mark_start", "bench::mark_frame", "bench::mark_send"]
    missing = [p for p in marks + ["bench::at_start", "bench::at_frame", "bench::at_send"] if p not in names]
    if missing:
        sys.exit(f"error: {exe} has no {', '.join(missing)} (inlined or renamed?): callgrind would not cut there")
    addrs = {line.split()[0] for line in names.splitlines() if any(line.endswith(m) for m in marks)}
    if len(addrs) != len(marks):
        sys.exit(f"error: {exe}'s markers share an address ({sorted(addrs)}): callgrind cannot tell them apart")


def check_jit(exe):
    """The `jit` engine must be the JIT: a `helix` without the feature runs the VM under that
    name, silently (the numbers were the VM's to 0.01% until the build was split in two)."""
    d = tempfile.mkdtemp(prefix="perfgate-jit-")
    f = os.path.join(d, "jit.helix")
    open(f, "w").write('print(has_feature("jit"))\n')
    out = subprocess.run([exe, "run", f], capture_output=True, text=True, env=env_with()).stdout.strip()
    shutil.rmtree(d, ignore_errors=True)
    if out != "true":
        sys.exit(f"error: {exe} has no JIT (has_feature(\"jit\") said {out!r}): the `jit` numbers would be the VM's")


def check_stages(exe):
    """The `check` group cuts at the front end's three functions: each must be a function of
    its own in the binary, or callgrind would cut nowhere (or, inlined, somewhere else).
    Returns the checker's entry (`CHECK_ENTRIES`' first that the binary has)."""
    names = subprocess.run(["nm", "--demangle", exe], capture_output=True, text=True).stdout
    found = {line.split(" ", 2)[-1] for line in names.splitlines()}
    entry = next((f for f in CHECK_ENTRIES if f in found), None)
    missing = [f for f in CHECK_FNS if f not in found] + ([] if entry else [" or ".join(CHECK_ENTRIES)])
    if missing:
        sys.exit(f"error: {exe} has no {', '.join(missing)} (inlined or renamed?): the `check` group cuts there")
    return entry


def measure(bin_dir, groups, jobs, arch, work=None):
    if set(groups) & {"startup", "events", "idle"}:
        check_points(os.path.join(bin_dir, "embed-bench"))
    entry = check_stages(os.path.join(bin_dir, "helix")) if "check" in groups else None
    if set(groups) & {"vm", "kernels", "parallel"}:
        check_jit(os.path.join(bin_dir, "helix"))
    if work:
        os.makedirs(work, exist_ok=True)
    c = Ctx(bin_dir, work or tempfile.mkdtemp(prefix="perfgate-"))
    c.check_entry = entry
    results, t0 = {}, time.time()
    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        futs = {pool.submit(fn, c, *args): (fn.__name__, args) for fn, args in tasks(groups, arch)}
        for fut in concurrent.futures.as_completed(futs):
            name, args = futs[fut]
            t = time.time()
            r = fut.result()
            results.update(r)
            print(f"  {name}{args[:2]}: {', '.join(f'{k}={v['value']:,}' for k, v in r.items())}", flush=True)
    prefix = "" if arch == "x86_64" else f"{arch}/"
    fp = fingerprint()
    print("runner: " + ", ".join(f"{k} {v}" for k, v in fp.items()), flush=True)
    return {"fingerprint": fp, "seconds": round(time.time() - t0),
            "metrics": {prefix + k: v for k, v in sorted(results.items())}}


def cmd_measure(a):
    groups = a.group.split(",")
    res = measure(a.bin_dir, groups, a.jobs, a.arch)
    json.dump(res, open(a.out, "w"), indent=1)
    print(f"measure: {len(res['metrics'])} numbers in {res['seconds']} s -> {a.out}")


def cmd_ab(a):
    """Two builds on one machine, measured in turn (A, B, A, B, ...): the medians, the change,
    and each number's spread across the rounds. `--work` keeps the callgrind dumps."""
    dirs = a.bin_dirs.split(",")
    names = a.names.split(",") if a.names else [os.path.basename(d.rstrip("/")) for d in dirs]
    runs = {d: [] for d in dirs}
    for r in range(a.runs):
        for d, n in zip(dirs, names):
            work = os.path.join(a.work, f"{n}-{r}") if a.work else None
            runs[d].append(measure(d, a.group.split(","), a.jobs, a.arch, work))
    out = {"names": names, "metrics": {}}
    txt = []
    say = lambda line: (print(line), txt.append(line))
    say(f"{'metric':48} " + " ".join(f"{n:>22}" for n in names) + "   change")
    for k in runs[dirs[0]][0]["metrics"]:
        meds, row = [], []
        for d in dirs:
            xs = [r["metrics"][k]["value"] for r in runs[d] if k in r["metrics"]]
            med = statistics.median(xs)
            meds.append(med)
            row.append({"values": xs, "checks": sorted({r["metrics"][k]["check"] for r in runs[d] if k in r["metrics"]})})
        ch = 100.0 * (meds[-1] - meds[0]) / meds[0] if meds[0] else 0.0
        out["metrics"][k] = {"medians": meds, "change_pct": ch, "runs": row}
        same = "" if row[0]["checks"] == row[-1]["checks"] else "  CHECK DIFFERS"
        say(f"{k:48} " + " ".join(f"{m:>22,.1f}" for m in meds) + f"   {ch:+.4f}%{same}")
        say(f"{'':48} " + " ".join(f"{str([int(x) if float(x).is_integer() else x for x in r['values']]):>22}" for r in row))
        if ch > 0 and "self" in runs[dirs[0]][0]["metrics"][k]:
            sa = dict(map(tuple, runs[dirs[0]][0]["metrics"][k]["self"]))
            sb = dict(map(tuple, runs[dirs[-1]][0]["metrics"][k]["self"]))
            for fn in sorted(set(sa) | set(sb), key=lambda f: -abs(sb.get(f, 0) - sa.get(f, 0)))[:8]:
                say(f"{'':52}{sa.get(fn, 0):>12,} {sb.get(fn, 0):>12,} {sb.get(fn, 0) - sa.get(fn, 0):+9,}  {fn[:90]}")
    json.dump(out, open(a.out, "w"), indent=1)
    if a.summary:
        with open(a.summary, "a") as fh:
            fh.write(f"### Same-runner A/B: {' vs '.join(names)}, {a.runs} rounds, interleaved\n\n"
                     "Medians, each round's values, and for an event that went up, the functions whose own\n"
                     "cost moved most (first round).\n\n```\n" + "\n".join(txt) + "\n```\n")


def cmd_noise(a):
    """The run-to-run spread of every number: `--runs` full measurements, one after another."""
    runs = [measure(a.bin_dir, a.group.split(","), a.jobs, a.arch) for _ in range(a.runs)]
    out = {}
    for k in runs[0]["metrics"]:
        xs = [r["metrics"][k]["value"] for r in runs if k in r["metrics"]]
        checks = {r["metrics"][k]["check"] for r in runs if k in r["metrics"]}
        med = statistics.median(xs)
        out[k] = {"values": xs, "median": med, "spread_pct": 100.0 * (max(xs) - min(xs)) / med if med else 0.0,
                  "checks_agree": len(checks) == 1, "check": sorted(checks)[0]}
    json.dump({"runs": a.runs, "metrics": out, "fingerprint": runs[0]["fingerprint"]}, open(a.out, "w"), indent=1)
    for k, v in out.items():
        print(f"{k:48} {v['median']:>16,.1f}  spread {v['spread_pct']:.4f}%  checks {'agree' if v['checks_agree'] else 'DIFFER'}")
    # The same, one line per number in full, for reading back from a log (artifacts may not be).
    for k, v in out.items():
        print("NOISE\t" + "\t".join([k, json.dumps(v["values"]), v["check"]]))
    # Where each number's cost is, per run (top 25 functions): what moved, when one did.
    for k in out:
        for i, r in enumerate(runs):
            if "self" in r["metrics"].get(k, {}):
                print("SELF\t" + "\t".join([k, str(i), json.dumps(r["metrics"][k]["self"][:25])]))


# --- The baseline. ---------------------------------------------------------------------------

# A line: metric, value, noise (the measured run-to-run spread, %), fail (%), check, why. A
# `why` names its kind: `new:` (a number first measured), `faster:` (it went down) or `fix:` (a
# correctness or security fix that costs). Nothing else lets a number go up: the gate measures the
# layout that ships, so an instruction more anywhere is one more for every user.
FIELDS = ["metric", "value", "noise", "fail", "check", "why"]
KINDS_UP = ("fix:",)


def read_baseline(path):
    out = {}
    if not path or not os.path.exists(path):
        return out
    for line in open(path):
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.rstrip("\n").split("\t")
        if len(parts) != len(FIELDS):
            sys.exit(f"error: {path}: a line has {len(parts)} fields, not {len(FIELDS)}: {line!r}")
        r = dict(zip(FIELDS, parts))
        r["value"], r["noise"], r["fail"] = float(r["value"]), float(r["noise"]), float(r["fail"])
        out[r["metric"]] = r
    return out


HEADER = """# The performance gate's baseline (ADR 0079; bench/perf/README.md). Tab-separated:
# metric, value, noise (run-to-run spread, %), fail (%: 3x the group's noise, at least 0.05),
# check (hash of the frames or the output), why. A number may go up only with a `why` of kind
# `fix:` (a correctness or security fix); down with `faster:`; a new one is `new:`.
"""


def write_baseline(path, rows):
    with open(path, "w") as fh:
        fh.write(HEADER)
        for k in sorted(rows):
            r = rows[k]
            v = r["value"]
            vs = str(int(v)) if float(v).is_integer() else f"{v:.1f}"
            fh.write("\t".join([k, vs, f"{r['noise']:.4f}", f"{r['fail']:.3f}", r["check"], r["why"]]) + "\n")


def cmd_check(a):
    res = json.load(open(a.results))
    base = read_baseline(a.baseline)
    old = read_baseline(a.base_baseline) if a.base_baseline else {}
    lines, fails, reports, accepted, ab, crossed = [], [], [], [], set(), []
    measured = res["metrics"]
    # A number is reported above its group's noise (the largest spread in the group), as its
    # threshold is set from it: its own six runs alone are too few to call a smaller move news.
    gnoise = {}
    for k, r in base.items():
        gnoise[group_of(k)] = max(gnoise.get(group_of(k), 0.0), r["noise"])
    for k, m in sorted(measured.items()):
        b = base.get(k)
        if not b:
            fails.append(f"{k}: measured {m['value']:,} but not in the baseline (add it with `update --why \"new: ...\"`)")
            continue
        d = 100.0 * (m["value"] - b["value"]) / b["value"] if b["value"] else (0.0 if m["value"] == 0 else 100.0)
        status = "ok"
        if b["check"] != "exact" and m["check"] != b["check"]:
            status = "WRONG"
            fails.append(f"{k}: the correctness check differs ({m['check']} != {b['check']}): it computes something else")
        elif b["check"] == "exact" and m["value"] != b["value"]:
            status = "FAIL"
            fails.append(f"{k}: {m['value']:,} where it must be exactly {b['value']:,}")
        elif abs(d) > b["fail"]:
            status = "FAIL"
            ab.add(group_to_measure(k))
            crossed.append(k)
            fails.append(f"{k}: {b['value']:,.0f} -> {m['value']:,} ({d:+.3f}%, fail at ±{b['fail']}%)"
                         + (": faster, so lower the baseline (`update --why \"faster: ...\"`)" if d < 0 else ""))
        elif abs(d) > gnoise[group_of(k)] and gnoise[group_of(k)] > 0:
            status = "report"
            reports.append(f"{k}: {d:+.3f}% (the group's noise {gnoise[group_of(k)]}%, fail at ±{b['fail']}%)")
        lines.append(f"| `{k}` | {b['value']:,.0f} | {m['value']:,} | {d:+.3f}% | ±{b['fail']}% | {status} |")
    arch_of = lambda k: k.split("/")[0] if k.startswith("aarch64/") else ""
    top_of = lambda k: k.split("/")[1] if k.startswith("aarch64/") else k.split("/")[0]
    here = {(arch_of(k), top_of(k)) for k in measured}
    for k in base:
        if k not in measured and (arch_of(k), top_of(k)) in here:
            fails.append(f"{k}: in the baseline but not measured")
    # Every line the commit changed: its kind, and that the change has a reason of its own.
    for k, b in base.items():
        if (arch_of(k), top_of(k)) not in here:
            continue
        o = old.get(k)
        if o and o["value"] == b["value"] and o["check"] == b["check"]:
            continue
        why = b["why"]
        if not o:
            ok = why.startswith(("new:",) + KINDS_UP)
        elif why == o["why"]:
            ok = False
        elif b["value"] > o["value"]:
            ok = why.startswith(KINDS_UP)
        elif b["value"] < o["value"]:
            ok = why.startswith(("faster:",) + KINDS_UP)
        else:
            ok = why.startswith(KINDS_UP)
        if not ok:
            fails.append(f"{k}: the baseline changed ({o['value'] if o else 'new'} -> {b['value']:,.0f}) without an accepted `why`: {why!r}")
        else:
            accepted.append(f"`{k}`: {o['value'] if o else 'new'} → {b['value']:,.0f}: {why}")
    out = [f"## Performance gate ({len(measured)} numbers, {res.get('seconds', '?')} s)", ""]
    fp = res.get("fingerprint", {})
    out.append("Runner: " + ", ".join(f"{k} {v}" for k, v in fp.items()))
    out.append("")
    if fails:
        out += ["### Failed", ""] + [f"- {f}" for f in fails] + [""]
    if accepted:
        out += ["### Baseline changes accepted in this commit", ""] + [f"- {x}" for x in accepted] + [""]
    if reports:
        out += ["### Above the noise, within the threshold", ""] + [f"- {r}" for r in reports] + [""]
    out += ["| metric | baseline | measured | change | fail at | |", "|---|--:|--:|--:|--:|---|"] + lines
    text = "\n".join(out) + "\n"
    if a.summary:
        with open(a.summary, "a") as fh:
            fh.write(text)
    print(text)
    for f in fails:
        print(f"::error title=performance gate::{f}")
    for r in reports:
        print(f"::warning title=performance gate::{r}")
    for x in accepted:
        print(f"::notice title=performance baseline changed::{x}")
    if a.github_output:
        # CI: the verdict waits for the same-runner A/B, which runs when a number crossed, so the
        # summary shows where the movement comes from.
        with open(a.github_output, "a") as fh:
            # `hard`: a failure no re-measurement can change (a check, a missing number, a why).
            fh.write(f"failed={'true' if fails else 'false'}\nhard={'true' if len(fails) > len(crossed) else 'false'}\n"
                     f"ab={','.join(sorted(ab))}\ncrossed={','.join(crossed)}\n")
        sys.exit(0)
    sys.exit(1 if fails else 0)


def cmd_verdict(a):
    """After the A/B: a number that crossed fails if the median of its four measurements on this
    runner (the gate's, and the head's three A/B rounds) crosses too. A cost in the code is in
    every round; one outlying round is not (seen once: an arm64 event 0.12% off in one
    measurement, exactly on its baseline in the three after it)."""
    base = read_baseline(a.baseline)
    res = json.load(open(a.results))["metrics"]
    ab = json.load(open(a.ab))["metrics"] if a.ab and os.path.exists(a.ab) else {}
    failed, lines = False, []
    for k in [x for x in (a.crossed or "").split(",") if x]:
        b = base[k]
        xs = [res[k]["value"]] + (ab[k]["runs"][-1]["values"] if k in ab else [])
        med = statistics.median(xs)
        d = 100.0 * (med - b["value"]) / b["value"]
        still = abs(d) > b["fail"] or len(xs) < 4
        failed |= still
        lines.append(f"- `{k}`: {', '.join(f'{x:,}' for x in xs)}: median {d:+.3f}% against the baseline, "
                     f"fail at ±{b['fail']}%: {'**fails**' if still else 'one measurement was off; passes'}")
    text = "### Crossings re-measured (the gate's measurement and the A/B's three head rounds)\n\n" + "\n".join(lines) + "\n"
    print(text)
    if a.summary:
        with open(a.summary, "a") as fh:
            fh.write(text)
    for line in lines:
        print(("::error" if "**fails**" in line else "::warning") + " title=performance gate::" + line[2:].replace("`", ""))
    sys.exit(1 if failed or a.hard == "true" else 0)


def group_to_measure(k):
    """The `--group` that measures metric k."""
    g = k.split("/")[1] if k.startswith("aarch64/") else k.split("/")[0]
    return {"stop": "events", "kernel": "kernels"}.get(g, g)


def cmd_update(a):
    res = json.load(open(a.results))
    rows = read_baseline(a.baseline)
    noise = json.load(open(a.noise))["metrics"] if a.noise else {}
    only = set(a.only.split(",")) if a.only else None
    changed = 0
    for k, m in res["metrics"].items():
        if only and k not in only and not any(k.startswith(o.rstrip("*")) for o in only if o.endswith("*")):
            continue
        r = rows.get(k)
        n = noise.get(k, {}).get("spread_pct")
        if r and r["value"] == m["value"] and r["check"] == m["check"] and n is None:
            continue
        nz = n if n is not None else (r["noise"] if r else 0.0)
        rows[k] = {"metric": k, "value": m["value"], "noise": nz,
                   "fail": max(3 * group_noise(k, noise, rows, nz), 0.05) if m["check"] != "exact" else 0.0,
                   "check": "exact" if k.endswith("/wakeups") else m["check"], "why": a.why}
        changed += 1
    write_baseline(a.baseline, rows)
    print(f"update: {changed} line(s) written to {a.baseline}")


def group_of(k):
    """The group a number's threshold comes from: start-up, an app's events, an app's front
    end, stop, idle, memory, and the programs and kernels by engine (the JIT's numbers move
    more than the VM's and the walker's, and would otherwise widen theirs; the starter's front
    end moves more than the other apps')."""
    arch, rest = ("aarch64/", k[len("aarch64/"):]) if k.startswith("aarch64/") else ("", k)
    parts = rest.split("/")
    if parts[0] in ("events", "check"):
        return arch + "/".join(parts[:2])
    if parts[0] in ("vm", "kernel", "parallel"):
        return arch + parts[0] + "/*/" + parts[-1]
    return arch + parts[0]


def group_noise(k, noise, rows, own):
    """A number fails at 3x its group's spread, so one quiet run of a noisy group cannot set
    a threshold below what that group does."""
    g = group_of(k)
    xs = [v["spread_pct"] for kk, v in noise.items() if group_of(kk) == g] or \
         [r["noise"] for kk, r in rows.items() if group_of(kk) == g]
    return max(xs + [own])


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("command", choices=["build", "measure", "check", "update", "noise", "ab", "verdict"])
    ap.add_argument("--root", default=None, help="build: the tree to build (default: this one)")
    ap.add_argument("--bin-dirs", default="", help="ab: the builds, comma-separated (A first)")
    ap.add_argument("--work", default=None, help="keep the measurements' files here")
    ap.add_argument("--target-dir", default=os.path.join(ROOT, "target", "perfgate"))
    ap.add_argument("--lto", default="fat", choices=["fat", "thin"])
    ap.add_argument("--bin-dir", default=os.path.join(ROOT, "target", "perfgate", "perfgate"))
    ap.add_argument("--out", default="perf.json")
    ap.add_argument("--group", default="startup,events,idle,memory,check,vm,kernels")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--arch", default=platform.machine())
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--results")
    ap.add_argument("--baseline", default=BASELINE)
    ap.add_argument("--base-baseline", default=None)
    ap.add_argument("--summary", default=os.environ.get("GITHUB_STEP_SUMMARY"))
    ap.add_argument("--github-output", default=None, help="check: write the verdict here and exit 0")
    ap.add_argument("--ab", default=None, help="verdict: the A/B's JSON")
    ap.add_argument("--crossed", default=None, help="verdict: the numbers that crossed (check's output)")
    ap.add_argument("--hard", default="false", help="verdict: whether check failed for another reason")
    ap.add_argument("--names", default=None, help="ab: what to call the builds (default: their directories)")
    ap.add_argument("--why")
    ap.add_argument("--only")
    ap.add_argument("--noise")
    a = ap.parse_args()
    if a.command == "update" and not (a.why and re.match(r"^(new|faster|fix):\s*\S", a.why)):
        sys.exit("error: --why needs a kind and a reason: `new: …`, `faster: …` or `fix: …`")
    {"build": cmd_build, "measure": cmd_measure, "check": cmd_check, "update": cmd_update, "noise": cmd_noise, "ab": cmd_ab,
     "verdict": cmd_verdict}[a.command](a)


if __name__ == "__main__":
    main()
