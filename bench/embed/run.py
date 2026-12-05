#!/usr/bin/env python3
"""The helix::embed benchmark (bench/embed/README.md). Python standard library only.

    bench/embed/run.py build              # the hosts and the `helix` executable, one profile
    bench/embed/run.py startup            # callgrind: App::start -> first on_frame, by phase
    bench/embed/run.py events             # callgrind: App::send -> on_frame -> wait, per event
    bench/embed/run.py restart            # callgrind: a first start in a process, and a second
    bench/embed/run.py idle-ir            # callgrind: one idle round, one timer round
    bench/embed/run.py wall               # wall time, embedded and child, with spread
    bench/embed/run.py idle               # wake-ups over 30 s, embedded and child (+ strace)
    bench/embed/run.py memory             # RSS (from `wall`'s runs) and DHAT allocations
    bench/embed/run.py frames             # what a frame's bytes are: css, util, ops, the rest
    bench/embed/run.py phases             # callgrind, by difference: update, view, diff, encode
    bench/embed/run.py size               # stripped sizes: profiles, features, crates (slow)
    bench/embed/run.py report             # the JSON as RESULTS.md's tables (report.md)
    bench/embed/run.py compare --before D1 --after D2   # before/after of the headline numbers
    bench/embed/run.py all                # everything but `size`

Results go to `--out` (default target/embed-perf/results) as JSON, and a summary is printed.
Nothing here needs the network.
"""

import argparse
import gzip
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
HOST = os.path.join(HERE, "host")
PROFILE_TOML = os.path.join(HERE, "profile.toml")
APPS = {
    "stopwatch": os.path.join(ROOT, "examples/apps/stopwatch.helix"),
    "gallery": os.path.join(ROOT, "examples/apps/gallery.helix"),
    "clock": os.path.join(HERE, "apps/clock.helix"),
}
EVENTS = {
    "stopwatch": os.path.join(HERE, "events/stopwatch.jsonl"),
    "gallery": os.path.join(HERE, "events/gallery-tabs.jsonl"),
}

# --- Building. -------------------------------------------------------------------------------


def free_gb(path="/"):
    st = os.statvfs(path)
    return st.f_bavail * st.f_frsize / 1e9


def need_disk(gb):
    free = free_gb()
    if free < gb:
        sys.exit(f"error: only {free:.1f} GB free on /; this build needs at least {gb} GB")


def cargo(args, target_dir, config=PROFILE_TOML, env_extra=None):
    """Run cargo under the shared agents' lock when there is one (several worktrees share one
    target directory there, and the rule is to touch the crate roots inside the lock)."""
    need_disk(2.0)
    lock = os.path.join(ROOT, "target", "agents.lock")
    cmd = ["cargo", "--config", config, *args, "--target-dir", target_dir]
    env = dict(os.environ, CARGO_INCREMENTAL="0", **(env_extra or {}))
    if os.path.exists(lock):
        touch = "touch src/main.rs src/lib.rs tests/cli.rs && "
        shell = touch + " ".join(shlex_quote(c) for c in cmd)
        full = ["flock", lock, "bash", "-c", shell]
    else:
        full = cmd
    print("+", " ".join(cmd), flush=True)
    subprocess.run(full, cwd=ROOT, env=env, check=True)


def shlex_quote(s):
    import shlex

    return shlex.quote(s)


def bin_dir(a):
    return a.bin_dir or os.path.join(a.target_dir, "embedbench")


def binary(a, name):
    p = os.path.join(bin_dir(a), name)
    if not os.path.exists(p):
        sys.exit(f"error: {p} is not built; run `bench/embed/run.py build` first")
    return p


def cmd_build(a):
    # One cargo invocation builds the hosts AND the `helix` executable, so both link the very
    # same library build (one set of features: `mobile`; one profile: profile.toml).
    cargo(
        ["build", "--profile", "embedbench", "--manifest-path", os.path.join(HOST, "Cargo.toml"),
         "-p", "helix-embed-bench", "-p", "helix", "--bins"],
        a.target_dir,
    )
    for b in ["embed-bench", "embed-bench-sysalloc", "child-bench", "minimal-host", "helix"]:
        print(b, os.path.getsize(binary(a, b)))


# --- Callgrind. ------------------------------------------------------------------------------


def run_callgrind(cmd, points, outdir, label):
    """Run `cmd` under callgrind with a dump at each of `points` ((before|after, fn) pairs).
    Returns the dumps in order: [{part, trigger, ir, file}]."""
    os.makedirs(outdir, exist_ok=True)
    for f in os.listdir(outdir):
        if f.startswith(f"cg.{label}"):
            os.remove(os.path.join(outdir, f))
    base = os.path.join(outdir, f"cg.{label}")
    vg = ["valgrind", "--tool=callgrind", f"--callgrind-out-file={base}", "--compress-strings=no"]
    for kind, fn in points:
        vg.append(f"--dump-{kind}={fn}")
    t = time.time()
    p = subprocess.run(vg + cmd, capture_output=True, text=True)
    if p.returncode != 0:
        sys.stderr.write(p.stderr[-4000:])
        sys.exit(f"error: callgrind run failed ({label})")
    dumps = []
    for f in os.listdir(outdir):
        if f.startswith(f"cg.{label}"):
            dumps.append(read_dump(os.path.join(outdir, f)))
    dumps.sort(key=lambda d: d["part"])
    print(f"  callgrind {label}: {len(dumps)} dumps, {sum(d['ir'] for d in dumps):,} Ir, {time.time() - t:.0f} s", flush=True)
    return dumps, p.stdout


def read_dump(path):
    part, trigger, ir = 0, "", 0
    with open(path, errors="replace") as fh:
        for line in fh:
            if line.startswith("part:"):
                part = int(line.split()[1])
            elif line.startswith("desc: Trigger:"):
                trigger = line.split(":", 2)[2].strip()
            elif line.startswith("summary:") or line.startswith("totals:"):
                ir = max(ir, int(line.split()[1]))
    return {"part": part, "trigger": trigger, "ir": ir, "file": path}


def self_costs(path):
    """{function: self Ir} read from the dump itself: every cost line belongs to the current
    `fn=`, except the one after a `calls=` line, which is that call's inclusive cost. (Summed,
    this is the dump's total exactly; callgrind_annotate's self mode is not, for a dump cut while
    functions were on the stack.)"""
    out = {}
    fn = None
    in_call = False
    with open(path, errors="replace") as fh:
        for line in fh:
            c = line[:1]
            if c.isdigit() or c in "+-*":
                t = line.split()
                if len(t) < 2:
                    continue
                if in_call:
                    in_call = False
                else:
                    out[fn] = out.get(fn, 0) + int(t[-1])
            elif line.startswith("fn="):
                fn = line[3:].strip()
            elif line.startswith("calls="):
                in_call = True
    return out


ANNOTATE_LINE = re.compile(r"^\s*([\d,]+)\s+(?:\(\s*[\d.]+%\)\s+)?(.*?)\s*$")


def annotate(path, inclusive):
    """{function: Ir} from callgrind_annotate (self cost, or inclusive)."""
    args = ["callgrind_annotate", "--threshold=100", f"--inclusive={'yes' if inclusive else 'no'}", path]
    out = subprocess.run(args, capture_output=True, text=True).stdout
    fns = {}
    started = False
    for line in out.splitlines():
        if "file:function" in line:
            started = True
            continue
        if not started:
            continue
        m = ANNOTATE_LINE.match(line)
        if not m:
            continue
        name = m.group(2)
        name = re.sub(r"\s+\[[^\]]*\]$", "", name)  # the object file
        if ":" in name:
            fileish, rest = name.split(":", 1)
            if fileish == "???" or "/" in fileish or fileish.endswith((".rs", ".c", ".h", ".S")):
                name = rest
        fns[name] = fns.get(name, 0) + int(m.group(1).replace(",", ""))
    return fns


# Self cost, by what the function is. First match wins; the patterns see `<T as Trait>::f`
# names whole, so `(^|<)` lets an impl's type decide.
BUCKETS = [
    ("allocator", r"(^|<|\b)(_?mi_[a-z_]+|malloc|free|calloc|realloc|_int_malloc|_int_free|__libc_malloc|__libc_free|__libc_calloc|__libc_realloc|cfree|malloc_consolidate|unlink_chunk|tcache_[a-z_]+|__rust_alloc|__rust_dealloc|__rust_realloc|__rdl_[a-z_]+|__rustc::__rust_[a-z_]+|_mi_[a-z_]+)\b"),
    ("memcpy/memset/memcmp", r"(memcpy|memmove|memset|memcmp|bcmp|strlen|__memcpy|__memmove|__memset|__memcmp)"),
    ("drop", r"drop_in_place"),
    ("lexer", r"(^|<)helix::lexer::"),
    ("parser", r"(^|<)helix::(parser|markup)::"),
    ("module loader", r"(^|<)helix::(module|namespace|climain|pkg|run)::"),
    ("type checker", r"(^|<)helix::types"),
    ("fold", r"(^|<)helix::fold"),
    ("ufcs", r"(^|<)helix::ufcs"),
    ("bytecode compiler", r"(^|<)helix::bytecode"),
    ("vm", r"(^|<)helix::vm"),
    ("view: tree, diff, html", r"(^|<)helix::view::"),
    ("utilities css", r"(^|<)helix::(style|style_palette)::"),
    ("json", r"(serde_json|(^|<)helix::(json|writers)::)"),
    ("sha256", r"(sha2::|(^|<)helix::interp::builtins::encoding::)"),
    ("regex", r"(^|<)(regex|regex_automata|regex_syntax|aho_corasick|memchr)::"),
    ("strings/format", r"(core::fmt|alloc::fmt|(^|<)helix::strfmt::|alloc::string::|core::str::)"),
    ("hashing", r"(hashbrown|core::hash|std::hash|siphash|SipHasher|ahash|rustc_hash|fxhash)"),
    ("values", r"(^|<)helix::(value|symbol)::"),
    ("interp/builtins", r"(^|<)helix::interp"),
    ("helix, other", r"(^|<)helix::"),
    ("host", r"(^|<)(helix_embed_bench|embed_bench|child_bench)::"),
    ("std/core/alloc", r"(^|<)(core|alloc|std)::"),
    ("kernel/ld/libc", r"(_dl_|^__|^_start|^0x|libc)"),
]
BUCKET_RE = [(n, re.compile(p)) for n, p in BUCKETS]


def bucket_of(fn):
    for name, rx in BUCKET_RE:
        if rx.search(fn):
            return name
    return "other"


def buckets(self_cost):
    out = {}
    for fn, ir in self_cost.items():
        b = bucket_of(fn)
        out[b] = out.get(b, 0) + ir
    return dict(sorted(out.items(), key=lambda kv: -kv[1]))


# Functions whose inclusive cost is reported wherever they run.
KEY_FNS = [
    "helix::lexer::lex_at",
    "helix::parser::parse_after",
    "<helix::interp::Interp>::eval_tail",
    "helix::fold::specialize_site",
    "helix::types::check",
    "helix::fold::fold_program",
    "helix::ufcs::resolve_by_type",
    "helix::bytecode::compile_with_types",
    "helix::bytecode::compile_for",
    "helix::view::view_diff",
    "helix::view::view_classes",
    "helix::view::utility_css",
    "helix::view::view_html",
    "helix::view::parse",
    "helix::style::css_for",
    "helix::interp::builtins::encoding::a_sha256",
    "helix::writers::to_json",
    "<helix::embed::Event>::from_json",
    "helix::localnet::request_record",
    "helix::localnet::host_link",
]


def key_inclusive(incl):
    out = {}
    for want in KEY_FNS:
        tot = sum(v for k, v in incl.items() if k == want or k.startswith(want + "::{{closure}}"))
        if tot:
            out[want] = tot
    return out


def short_trigger(t):
    m = re.match(r"--dump-(before|after)=(.*)", t)
    if not m:
        return t or "end"
    kind, fn = m.groups()
    fn = RENAMED.get(fn, fn)
    short = {START: "App>::start", SEND: "App>::send", FRAME: "FRAME", WAIT: "Link>::wait"}
    return f"{kind} {short.get(fn) or fn.split('::')[-1]}"


# A phase function a later build reaches by another name, and the name its phase keeps, so
# builds before and after the rename measure the same segment: the bytecode compile of a run
# is `compile_for` since ADR 0074 (limited runs compile without fused kernels).
RENAMED = {"helix::bytecode::compile_for": "helix::bytecode::compile_with_types"}


def check_symbols(exe, points):
    """Every dump point must still name a function in the binary, or callgrind silently never
    cuts there (a renamed function, a closure renumbered, an inlined one). Returns the points
    with each renamed phase function under the name this binary has."""
    names = set(subprocess.run(["nm", "--demangle", exe], capture_output=True, text=True).stdout.split("\n"))
    have = {n.split(" ", 2)[2] for n in names if n.count(" ") >= 2}
    newer = {old: new for new, old in RENAMED.items() if new in have}
    points = [(kind, newer.get(fn, fn)) for kind, fn in points]
    missing = [fn for _, fn in points if not fn.startswith("*") and fn not in have]
    if missing:
        sys.exit("error: these dump points are not functions in " + exe + " (renamed, renumbered or inlined?):\n  " + "\n  ".join(missing))
    return points


# --- startup. -------------------------------------------------------------------------------

# Where callgrind cuts its dumps (each dump is the cost since the one before). They are the
# library's own functions, so the hosts need no markers: `App::start` and `App::send` (the host
# calls them), FRAME (the closure `helix::embed` hands each frame to `on_frame` through), and the
# loop's wait. `check_symbols` makes sure each still exists in the binary.
FRAME = "<helix::embed::Runtime>::run_program::{closure#2}"
START = "<helix::embed::App>::start"
SEND = "<helix::embed::App>::send"
WAIT = "<helix::localnet::Link>::wait"

# Callgrind takes one of `--dump-before`/`--dump-after` per function, so each phase function is
# cut on one side; what a segment holds is read from the inclusive costs inside it.
START_POINTS = [
    ("before", START),
    ("before", "<helix::module::Loader>::load_file"),
    ("after", "helix::parser::parse_after"),
    ("before", "helix::types::check"),
    ("before", "helix::fold::fold_program"),
    ("before", "helix::ufcs::resolve_by_type"),
    ("before", "helix::bytecode::compile_with_types"),
    ("before", "helix::vm::run"),
    ("before", "helix::localnet::host_link"),
    ("before", "helix::interp::builtins::encoding::a_aes_keygen"),
    ("before", "helix::interp::builtins::encoding::a_sha256"),
    ("before", "helix::interp::builtins::a_view"),
    ("before", "helix::writers::to_json"),
    ("before", WAIT),
    ("before", FRAME),
]

# What each segment of a start-up is, by the dump that ends it and its place in the sequence.
# A segment runs from the previous dump to this one. The names follow std/ui.helix's `app`,
# `runtime` and `serve` (embedded: `host_link` -> `restored` -> `runtime` -> `serve`'s first
# round).
def name_start_segments(dumps):
    rows = []
    seen = {}
    prev = "process start"
    for d in dumps:
        t = short_trigger(d["trigger"])
        seen[t] = seen.get(t, 0) + 1
        label = f"{prev} -> {t}#{seen[t]}" if t != "end" else f"{prev} -> end"
        rows.append({"segment": label, "ir": d["ir"], "file": d["file"]})
        prev = f"{t}#{seen[t]}"
    return rows


def first_frame_cut(rows):
    """The rows up to and including the one ending at the first on_frame."""
    out = []
    for r in rows:
        out.append(r)
        if r["segment"].endswith("before FRAME#1"):
            break
    return out


def start_totals(dumps):
    """Each start's instructions, `App::start` to its first frame, when one process starts the
    app more than once (`--repeat`): the first, then each restart."""
    totals, acc, counting = [], 0, False
    for d in dumps:
        t = short_trigger(d["trigger"])
        if counting:
            acc += d["ir"]
        if t == "before App>::start":
            counting, acc = True, 0
        elif t == "before FRAME" and counting:
            totals.append(acc)
            counting = False
    return totals


def cmd_restart(a):
    """`App::start` to the first frame for the first start in a process and for a second one,
    under callgrind (`embed-bench --repeat 2`)."""
    res = load(a, "restart") or {}
    for app in a.apps:
        dumps, _ = run_callgrind([binary(a, "embed-bench"), APPS[app], "--repeat", "2"], [("before", START), ("before", FRAME)], os.path.join(a.out, "cg"), f"restart-{app}")
        totals = start_totals(dumps)
        res[app] = totals
        print(f"  {app}: " + ", ".join(f"start {i + 1}: {t:,} Ir" for i, t in enumerate(totals)))
    save(a, "restart", res)


def cmd_startup(a):
    res = {}
    for app in a.apps:
        print(f"startup: {app}", flush=True)
        points = check_symbols(binary(a, "embed-bench"), START_POINTS)
        dumps, _ = run_callgrind([binary(a, "embed-bench"), APPS[app], "--exit-at-first-frame"], points, os.path.join(a.out, "cg"), f"start-{app}")
        rows = first_frame_cut(name_start_segments(dumps))
        start_at = next(i for i, r in enumerate(rows) if r["segment"].endswith("before App>::start#1"))
        body = rows[start_at + 1:]
        total = sum(r["ir"] for r in body)
        for r in rows:
            selfc = self_costs(r["file"])
            incl = annotate(r["file"], True)
            r["buckets"] = buckets(selfc)
            r["key"] = key_inclusive(incl)
            r["top_self"] = sorted(selfc.items(), key=lambda kv: -kv[1])[:12]
        res[app] = {"total_app_start_to_first_frame": total, "process_before_start": sum(r["ir"] for r in rows[:start_at + 1]), "segments": rows}
        print(f"  {app}: App::start -> first on_frame = {total:,} Ir")
        for r in body:
            print(f"    {r['ir']:>14,}  {100.0 * r['ir'] / total:5.1f}%  {r['segment']}")
    save(a, "startup", res)


# --- events. ---------------------------------------------------------------------------------

EVENT_POINTS = [
    ("before", SEND),
    ("before", FRAME),
    ("before", WAIT),
]

def notimer_stopwatch(a):
    """The stopwatch without its `ui.every(50, "tick")`, so no tick lands between an event and
    its frame (the events are what is measured; ticks are measured apart)."""
    src = open(APPS["stopwatch"]).read()
    old = 'if m.running then [ui.every(50, "tick")] else []'
    if old not in src:
        sys.exit("error: examples/apps/stopwatch.helix no longer has the subscription run.py removes")
    path = os.path.join(a.out, "stopwatch-notimer.helix")
    os.makedirs(a.out, exist_ok=True)
    with open(path, "w") as fh:
        fh.write(src.replace(old, "[]"))
    return path


def event_app(a, app):
    return notimer_stopwatch(a) if app == "stopwatch" else APPS[app]


def events_of(app):
    return [l.strip() for l in open(EVENTS[app]) if l.strip() and not l.startswith("#")]


def classify_event_dumps(dumps, msgs):
    """Each dump is the cost since the previous one. Per event k: `send` (App::send -> on_frame)
    and `tail` (on_frame -> the loop's next wait). Others: the host between events, idle
    rounds."""
    out = {"events": [], "other": {}}
    prev = None
    k = -1
    cur = None
    for d in dumps:
        t = short_trigger(d["trigger"])
        if prev == "before App>::send" and t == "before FRAME":
            cur = {"k": k, "msg": msgs[k % len(msgs)], "cycle": k // len(msgs), "send": d["ir"], "send_file": d["file"], "tail": None}
            out["events"].append(cur)
        elif prev == "before FRAME" and t == "before Link>::wait" and cur is not None and cur["tail"] is None:
            cur["tail"] = d["ir"]
            cur["tail_file"] = d["file"]
        else:
            key = f"{prev} -> {t}"
            o = out["other"].setdefault(key, {"n": 0, "ir": 0})
            o["n"] += 1
            o["ir"] += d["ir"]
        if t == "before App>::send":
            k += 1
        prev = t
    return out


def cmd_events(a):
    res = {}
    for app in ["stopwatch", "gallery"]:
        if app not in a.apps:
            continue
        msgs = [json.loads(e)["msg"] + ("" if json.loads(e).get("value") in (None, "") else ":" + str(json.loads(e)["value"])) for e in events_of(app)]
        print(f"events: {app}", flush=True)
        check_symbols(binary(a, "embed-bench"), EVENT_POINTS)
        dumps, out = run_callgrind(
            [binary(a, "embed-bench"), event_app(a, app), "--events", EVENTS[app], "--cycles", str(a.cycles), "--settle-ms", "300"],
            EVENT_POINTS, os.path.join(a.out, "cg"), f"events-{app}")
        c = classify_event_dumps(dumps, msgs)
        frames = [json.loads(l) for l in out.splitlines() if l.startswith("{")]
        ev_lines = [f for f in frames if f.get("kind") == "event"]
        for i, e in enumerate(c["events"]):
            if i < len(ev_lines):
                e["bytes"] = ev_lines[i]["bytes"]
        # Per msg: the median over cycles after the first, and the breakdown of one such event.
        per = {}
        for e in c["events"]:
            per.setdefault(e["msg"], []).append(e)
        summary = {}
        for m, es in per.items():
            later = [e for e in es if e["cycle"] > 0] or es
            send = statistics.median(e["send"] for e in later)
            tail = statistics.median(e["tail"] or 0 for e in later)
            rep = min(later, key=lambda e: abs(e["send"] - send))
            selfc = self_costs(rep["send_file"])
            incl = annotate(rep["send_file"], True)
            tail_b = buckets(self_costs(rep["tail_file"])) if rep.get("tail_file") else {}
            summary[m] = {
                "first_cycle": {"send": es[0]["send"], "tail": es[0]["tail"], "bytes": es[0].get("bytes")},
                "median_later": {"send": send, "tail": tail, "bytes": rep.get("bytes")},
                "spread_send": [min(e["send"] for e in later), max(e["send"] for e in later)],
                "send_buckets": buckets(selfc),
                "send_key": key_inclusive(incl),
                "send_top_self": sorted(selfc.items(), key=lambda kv: -kv[1])[:15],
                "tail_buckets": tail_b,
            }
            print(f"  {m:>24}: send->on_frame {send:>12,.0f} Ir, on_frame->wait {tail:>11,.0f} Ir, frame {rep.get('bytes')} B (first: {es[0]['send']:,} / {es[0].get('bytes')} B)")
        res[app] = {"summary": summary, "other": c["other"], "events": [{k: v for k, v in e.items() if not k.endswith("_file")} for e in c["events"]]}
    save(a, "events", res)


def cmd_idle_ir(a):
    """One idle round of the loop (no timers: it wakes every second anyway) and one timer
    round (the clock's `ui.every(1000)`), from dumps at each entry to the loop's wait."""
    res = {}
    for app, path in [("stopwatch-idle", APPS["stopwatch"]), ("clock-tick", APPS["clock"])]:
        dumps, _ = run_callgrind([binary(a, "embed-bench"), path, "--idle", "8"], EVENT_POINTS, os.path.join(a.out, "cg"), f"idle-{app}")
        rounds = []
        prev = None
        for d in dumps:
            t = short_trigger(d["trigger"])
            if prev in ("before Link>::wait", "before FRAME") and t in ("before Link>::wait", "before FRAME"):
                rounds.append((prev, t, d["ir"], d["file"]))
            prev = t
        # A round is wait -> wait, possibly cut in two by an on_frame.
        merged = []
        acc = 0
        for p, t, ir, _ in rounds:
            acc += ir
            if t == "before Link>::wait":
                merged.append(acc)
                acc = 0
        # The first round is the first frame's; the rest are the window's own. An app that does
        # not wake while idle has none (an embedded app with no timer, since the loop's wait
        # over the host's link has no one-second cap).
        merged = merged[1:]
        rep = [f for p, t, ir, f in rounds if t == "before Link>::wait"][-1] if len(rounds) > 2 else None
        res[app] = {"rounds": merged, "median": statistics.median(merged) if merged else None,
                    "buckets": buckets(self_costs(rep)) if rep and merged else {}}
        if merged:
            print(f"  {app}: {len(merged)} rounds in 8 s, median {res[app]['median']:,.0f} Ir per round")
        else:
            print(f"  {app}: no round in 8 s: the loop did not wake")
    save(a, "idle_ir", res)


# --- Wall time. ------------------------------------------------------------------------------


def free_port(after):
    """The first port above `after` nothing is bound to. Checked here, because `helix run` binds
    with SO_REUSEPORT on Linux: a port another helix process holds does not look busy to it, the
    two share it, and the session cookie fetched from one is refused by the other."""
    import socket

    port = after + 1
    while True:
        s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            s.bind(("127.0.0.1", port))
            return port
        except OSError:
            port += 1
        finally:
            s.close()


def kill_tree(p):
    """Kill a child-bench and the `helix run` it started (killed by a signal, it cannot)."""
    kids = subprocess.run(["pgrep", "-P", str(p.pid)], capture_output=True, text=True).stdout.split()
    for k in kids:
        subprocess.run(["kill", "-9", k], capture_output=True)
    p.kill()
    p.wait()


def run_json(cmd, timeout=900):
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    if p.returncode != 0:
        sys.stderr.write(p.stderr[-3000:])
        sys.exit(f"error: {' '.join(cmd)} failed")
    return [json.loads(l) for l in p.stdout.splitlines() if l.startswith("{")]


def spread(xs):
    xs = sorted(x for x in xs if x is not None)
    if not xs:
        return None
    q = lambda f: xs[min(len(xs) - 1, int(round(f * (len(xs) - 1))))]
    return {"n": len(xs), "min": xs[0], "p10": q(0.1), "median": statistics.median(xs), "p90": q(0.9), "max": xs[-1], "mean": statistics.mean(xs)}


def fmt_spread(s, unit="ms"):
    if not s:
        return "-"
    return f"median {s['median']:.2f} {unit} (min {s['min']:.2f}, p10 {s['p10']:.2f}, p90 {s['p90']:.2f}, max {s['max']:.2f}; n={s['n']})"


def cmd_wall(a):
    res = {}
    helix = binary(a, "helix")
    port = 18500
    for app in a.apps:
        if app == "clock":
            continue
        r = {}
        # A fresh process each time: the first frame of a process whose files are in the page
        # cache ("warm"), as an app launch after the first.
        emb = [run_json([binary(a, "embed-bench"), APPS[app]]) for _ in range(a.runs)]
        r["embed_fresh"] = {
            "start_ms": spread([x["start_ms"] for o in emb for x in o if x["kind"] == "start"]),
            "first_frame_ms": spread([x["first_frame_ms"] for o in emb for x in o if x["kind"] == "start"]),
            "memory": [x for x in emb[0] if x["kind"] in ("memory", "threads")],
        }
        # Many starts in one process: the library's own caches warm too.
        rep = run_json([binary(a, "embed-bench"), APPS[app], "--repeat", str(a.runs + 1)])
        firsts = [x["first_frame_ms"] for x in rep if x["kind"] == "start"][1:]
        r["embed_inprocess"] = {"first_frame_ms": spread(firsts), "stop_ms": spread([x["stop_ms"] for x in rep if x["kind"] == "stop"])}
        ch = []
        for i in range(0 if a.no_child else a.runs):
            port = free_port(port)
            ch.append(run_json([binary(a, "child-bench"), APPS[app], "--helix", helix, "--port", str(port)]))
        r["child_fresh"] = {} if a.no_child else {
            "link_ms": spread([x["link_ms"] for o in ch for x in o if x["kind"] == "start"]),
            "first_frame_ms": spread([x["first_frame_ms"] for o in ch for x in o if x["kind"] == "start"]),
            "memory": [x for x in ch[0] if x["kind"] in ("memory", "threads")],
        }
        # Events, both ways: the same events, the same settle, cycles after the first.
        if app in EVENTS:
            ev = run_json([binary(a, "embed-bench"), event_app(a, app), "--events", EVENTS[app], "--cycles", str(a.wall_cycles), "--settle-ms", "20"])
            port = free_port(port)
            cv = [] if a.no_child else run_json([binary(a, "child-bench"), event_app(a, app), "--helix", helix, "--port", str(port), "--events", EVENTS[app], "--cycles", str(a.wall_cycles), "--settle-ms", "20"])
            for name, out in [("embed_events", ev), ("child_events", cv)]:
                per = {}
                for x in out:
                    if x["kind"] == "event" and x["cycle"] > 0:
                        per.setdefault(x["msg"], []).append(x)
                r[name] = {m: {"latency_ms": spread([x["latency_ms"] for x in xs]), "bytes": spread([x["bytes"] for x in xs])} for m, xs in per.items()}
                r[name + "_memory"] = [x for x in out if x["kind"] == "memory"]
        if app == "stopwatch" and not a.no_child:
            # The real stopwatch's timer: every 50 ms, a frame.
            tk = run_json([binary(a, "embed-bench"), APPS[app], "--events", os.path.join(HERE, "events/start.jsonl"), "--ticks", "10"])
            port = free_port(port)
            tc = run_json([binary(a, "child-bench"), APPS[app], "--helix", helix, "--port", str(port), "--events", os.path.join(HERE, "events/start.jsonl"), "--ticks", "10"])
            for name, out in [("embed_ticks", tk), ("child_ticks", tc)]:
                t = next(x for x in out if x["kind"] == "ticks")
                r[name] = {"frames": t["frames"], "bytes_per_frame": t["bytes"] / max(1, t["frames"]), "gap_ms": spread(t["gaps_ms"])}
        res[app] = r
        print(f"wall: {app}")
        print(f"  embedded, fresh process: first frame {fmt_spread(r['embed_fresh']['first_frame_ms'])}")
        print(f"  embedded, in-process:    first frame {fmt_spread(r['embed_inprocess']['first_frame_ms'])}")
        if not a.no_child:
            print(f"  child:                   first frame {fmt_spread(r['child_fresh']['first_frame_ms'])}")
        for name in ("embed_events", "child_events"):
            for m, v in r.get(name, {}).items():
                print(f"  {name:>12} {m:>8}: {fmt_spread(v['latency_ms'])}; {v['bytes']['median']:.0f} B")
    save(a, "wall", res)


# --- Idle. -----------------------------------------------------------------------------------


def strace_attach(pid, secs, outfile):
    """`strace -f -c` attached to `pid` for `secs`: the syscalls of every thread in that window."""
    p = subprocess.Popen(["strace", "-f", "-c", "-o", outfile, "-p", str(pid)], stderr=subprocess.DEVNULL)
    time.sleep(secs)
    p.send_signal(2)
    p.wait(timeout=30)
    return parse_strace_c(open(outfile).read())


def parse_strace_c(text):
    calls = {}
    for line in text.splitlines():
        f = line.split()
        if len(f) >= 5 and f[0][0].isdigit() and not line.startswith("100.00"):
            name = f[-1]
            try:
                calls[name] = int(f[3])
            except ValueError:
                pass
    return calls


def cmd_idle(a):
    res = {}
    helix = binary(a, "helix")
    secs = a.idle_secs
    port = 18900
    for app in ["stopwatch", "clock"]:
        r = {}
        # /proc context switches, counted by the host itself over the window.
        out = run_json([binary(a, "embed-bench"), APPS[app], "--idle", str(secs)], timeout=secs + 300)
        r["embed_proc"] = next(x for x in out if x["kind"] == "idle")
        r["embed_memory"] = [x for x in out if x["kind"] == "memory"]
        port = free_port(port)
        out = run_json([binary(a, "child-bench"), APPS[app], "--helix", helix, "--port", str(port), "--idle", str(secs)], timeout=secs + 300)
        r["child_proc"] = next(x for x in out if x["kind"] == "idle")
        r["child_memory"] = [x for x in out if x["kind"] == "memory"]
        # The same windows with strace attached: which syscalls the wake-ups are.
        if shutil.which("strace"):
            p = subprocess.Popen([binary(a, "embed-bench"), APPS[app], "--idle", str(secs + 10)], stdout=subprocess.PIPE, text=True)
            wait_line(p.stdout, '"kind":"start"')
            time.sleep(2)
            r["embed_strace"] = strace_attach(p.pid, secs, os.path.join(a.out, f"strace-embed-{app}.txt"))
            p.kill()
            p.wait()
            port = free_port(port)
            p = subprocess.Popen([binary(a, "child-bench"), APPS[app], "--helix", helix, "--port", str(port), "--idle", str(secs + 10)], stdout=subprocess.PIPE, text=True)
            wait_line(p.stdout, '"kind":"start"')
            time.sleep(2)
            kids = subprocess.run(["pgrep", "-P", str(p.pid)], capture_output=True, text=True).stdout.split()
            r["child_strace"] = strace_attach(int(kids[0]), secs, os.path.join(a.out, f"strace-child-{app}.txt")) if kids else {}
            kill_tree(p)
        res[app] = r
        for side in ("embed", "child"):
            pr = r[f"{side}_proc"]
            tot = sum(t["voluntary"] + t["involuntary"] for t in pr["threads"])
            per = ", ".join(f"{t['name']}:{t['voluntary']}+{t['involuntary']}" for t in pr["threads"] if t["voluntary"] + t["involuntary"])
            print(f"idle {app} {side}: {tot / pr['seconds']:.2f} switches/s ({per}); strace {r.get(side + '_strace')}")
    save(a, "idle", res)


def wait_line(fh, needle, timeout=600):
    t = time.time()
    while time.time() - t < timeout:
        line = fh.readline()
        if not line:
            break
        if needle in line:
            return line
    sys.exit(f"error: never saw {needle}")


# --- Memory: DHAT. ---------------------------------------------------------------------------


def dhat(a, cmd, label):
    out = os.path.join(a.out, f"dhat.{label}.json")
    p = subprocess.run(["valgrind", "--tool=dhat", f"--dhat-out-file={out}"] + cmd, capture_output=True, text=True)
    text = p.stderr
    g = lambda rx: int(re.search(rx, text).group(1).replace(",", "")) if re.search(rx, text) else None
    return {
        "total_bytes": g(r"Total:\s+([\d,]+) bytes"),
        "total_blocks": g(r"Total:\s+[\d,]+ bytes in ([\d,]+) blocks"),
        "peak_bytes": g(r"At t-gmax:\s+([\d,]+) bytes"),
        "peak_blocks": g(r"At t-gmax:\s+[\d,]+ bytes in ([\d,]+) blocks"),
        "at_exit_bytes": g(r"At t-end:\s+([\d,]+) bytes"),
        "reads_bytes": g(r"Reads:\s+([\d,]+) bytes"),
        "writes_bytes": g(r"Writes:\s+([\d,]+) bytes"),
    }


def cmd_memory(a):
    res = {}
    sysb = binary(a, "embed-bench-sysalloc")
    for app in ["stopwatch", "gallery"]:
        if app not in a.apps:
            continue
        r = {}
        r["startup"] = dhat(a, [sysb, event_app(a, app), "--exit-at-first-frame"], f"{app}-start")
        n = len(events_of(app))
        cycles = max(1, 100 // n)
        r["events_n"] = cycles * n
        r["start_plus_events"] = dhat(a, [sysb, event_app(a, app), "--events", EVENTS[app], "--cycles", str(cycles)], f"{app}-events")
        s, e = r["startup"], r["start_plus_events"]
        if s["total_blocks"] and e["total_blocks"]:
            r["per_event"] = {"blocks": (e["total_blocks"] - s["total_blocks"]) / r["events_n"], "bytes": (e["total_bytes"] - s["total_bytes"]) / r["events_n"]}
        # RSS with the system allocator too (DHAT's process is not representative of RSS).
        out = run_json([sysb, event_app(a, app), "--events", EVENTS[app], "--cycles", str(cycles)])
        r["sysalloc_rss"] = [x for x in out if x["kind"] == "memory"]
        out = run_json([binary(a, "embed-bench"), event_app(a, app), "--events", EVENTS[app], "--cycles", str(cycles)])
        r["mimalloc_rss"] = [x for x in out if x["kind"] == "memory"]
        # What the allocator costs in time, against what it costs in RSS: fresh processes, then events.
        r["alloc_wall"] = {}
        for name, exe in [("mimalloc", binary(a, "embed-bench")), ("mimalloc, purge as the CLI sets it", binary(a, "embed-bench")), ("system", sysb)]:
            env = dict(os.environ, MIMALLOC_PURGE_DELAY="1", MIMALLOC_PURGE_DECOMMITS="0") if "purge" in name else None
            firsts, rss = [], []
            for _ in range(a.runs):
                o = [json.loads(l) for l in subprocess.run([exe, APPS[app]], capture_output=True, text=True, env=env).stdout.splitlines() if l.startswith("{")]
                firsts += [x["first_frame_ms"] for x in o if x["kind"] == "start"]
                rss += [x["hwm_kb"] for x in o if x["kind"] == "memory" and x["label"] == "after-first-frame"]
            o = [json.loads(l) for l in subprocess.run([exe, event_app(a, app), "--events", EVENTS[app], "--cycles", "20", "--settle-ms", "20"], capture_output=True, text=True, env=env).stdout.splitlines() if l.startswith("{")]
            lat = [x["latency_ms"] for x in o if x["kind"] == "event" and x["cycle"] > 0]
            r["alloc_wall"][name] = {"first_frame_ms": spread(firsts), "hwm_kb": spread(rss), "event_ms": spread(lat)}
            print(f"  {app} {name}: first frame {fmt_spread(spread(firsts))}; peak RSS {statistics.median(rss):.0f} kB; event {fmt_spread(spread(lat))}")
        res[app] = r
        print(f"memory {app}: startup {s}\n  +{r['events_n']} events {e}\n  per event {r.get('per_event')}")
    save(a, "memory", res)


# --- Frames: what the bytes are. -------------------------------------------------------------


def cmd_frames(a):
    res = {}
    for app in ["stopwatch", "gallery"]:
        if app not in a.apps:
            continue
        path = os.path.join(a.out, f"frames-{app}.jsonl")
        run_json([binary(a, "embed-bench"), event_app(a, app), "--events", EVENTS[app], "--cycles", "2", "--frames-out", path])
        rows = []
        for line in open(path):
            f = json.loads(line)
            total = len(line.rstrip("\n").encode())
            part = {k: len(json.dumps(f[k], ensure_ascii=False, separators=(",", ":")).encode()) for k in f}
            rows.append({"total": total, "fields": part, "ops": len(f.get("ops", [])), "kinds": sorted({o["op"] for o in f.get("ops", [])})})
        res[app] = rows
        f0 = rows[0]
        print(f"frames {app}: first {f0['total']:,} B = " + ", ".join(f"{k} {v:,}" for k, v in sorted(f0["fields"].items(), key=lambda kv: -kv[1])))
        for r in rows[1:]:
            print(f"   patch {r['total']:,} B, {r['ops']} ops {r['kinds']}: " + ", ".join(f"{k} {v:,}" for k, v in sorted(r["fields"].items(), key=lambda kv: -kv[1])))
    save(a, "frames", res)


# --- Phases of one event, by difference. ----------------------------------------------------
#
# The live loop runs update, view, the diff and the encoding in one VM run, so callgrind cannot
# cut between Helix functions. This measures each by difference instead: the app's file with its
# `fn main` renamed and a `main` that runs ONE piece N times on varying inputs, under callgrind
# with the `helix` executable (the same library build), minus the same loop with nothing in it.

PHASE_MAIN = """
fn main(what: String = "none", n: Int = 0) = do {
  evs = EVENTS
  m0 = spec.init
  models = evs.map((e) => (spec.update)(m0, e))
  trees = models.map((m) => (spec.view)(m))
  ops = range(0, evs.count()).map((i) => view_diff(trees[(i + evs.count() - 1) % evs.count()], trees[i]))
  frames = ops.map((o) => {v: 1, ops: o, theme: "light"})
  classes = trees.map((t) => view_classes(t))
  r = range(0, n).reduce(0, (acc, i) => do {
    k = i % evs.count()
    x = match what {
      "update" => type_of((spec.update)(m0, evs[k])).count(),
      "view" => type_of((spec.view)(models[k])).count(),
      "diff" => view_diff(trees[(k + evs.count() - 1) % evs.count()], trees[k]).count(),
      "classes" => view_classes(trees[k]).count(),
      "utility_css" => utility_css(classes[k]).count(),
      "encode" => frames[k].to_json().count(),
      "html" => view_html(trees[k]).count(),
      "first_diff" => view_diff(missing, trees[k]).count(),
      _ => k,
    }
    acc + x
  })
  print(r)
}
"""


def phase_source(a, app):
    src = open(event_app(a, app)).read()
    src = re.sub(r"(?m)^fn main\(", "fn app_main(", src)
    evs = []
    for e in events_of(app):
        d = json.loads(e)
        v = d.get("value")
        evs.append("{msg: %s, value: %s, mods: \"\"}" % (json.dumps(d["msg"]), "missing" if v is None else json.dumps(v)))
    path = os.path.join(a.out, f"phases-{app}.helix")
    with open(path, "w") as fh:
        fh.write(src + "\nEVENTS = [" + ", ".join(evs) + "]\n" + PHASE_MAIN)
    return path


def cmd_phases(a):
    res = {}
    helix = binary(a, "helix")
    n = a.phase_n
    for app in ["stopwatch", "gallery"]:
        if app not in a.apps:
            continue
        path = phase_source(a, app)
        base = None
        r = {}
        for what in ["none", "update", "view", "diff", "classes", "utility_css", "encode", "html", "first_diff"]:
            dumps, _ = run_callgrind([helix, "run", path, "--what", what, "--n", str(n)], [], os.path.join(a.out, "cg"), f"phase-{app}-{what}")
            ir = sum(d["ir"] for d in dumps)
            if what == "none":
                base = ir
            else:
                r[what] = (ir - base) / n
                print(f"  {app} {what:>12}: {r[what]:>12,.0f} Ir per call")
        res[app] = r
    save(a, "phases", res)


# --- Size. -----------------------------------------------------------------------------------

SIZE_PROFILES = {
    # name: (opt-level, lto, codegen-units, panic)
    "release-default": ("3", "false", 16, "unwind"),
    "o3-fat-cgu1": ("3", '"fat"', 1, "unwind"),
    "o3-fat-cgu1-abort": ("3", '"fat"', 1, "abort"),
    "os-fat-cgu1": ('"s"', '"fat"', 1, "unwind"),
    "oz-fat-cgu1": ('"z"', '"fat"', 1, "unwind"),
    # rust-mobile's own `[profile.release]` (opt-level "z", lto, one codegen unit, abort).
    "oz-fat-cgu1-abort": ('"z"', '"fat"', 1, "abort"),
}
FEATURE_SETS = {
    "mobile": "mobile",
    "mobile - native-df": "http,helix-mimalloc,regex",
    "mobile - regex": "http,helix-mimalloc,native-df",
    "mobile - http": "helix-mimalloc,native-df,regex",
    "mobile - mimalloc": "http,native-df,regex",
    "none (the language alone)": "",
}


def size_config(a, name, prof):
    opt, lto, cgu, panic = prof
    path = os.path.join(a.out, f"size-{name}.toml")
    os.makedirs(a.out, exist_ok=True)
    with open(path, "w") as fh:
        fh.write(f'[profile.sizeexp]\ninherits = "release"\nopt-level = {opt}\nlto = {lto}\ncodegen-units = {cgu}\npanic = "{panic}"\nstrip = false\ndebug = false\nincremental = false\n')
    return path


def measure_binary(path, keep_symbols_report=None):
    stripped = path + ".stripped"
    subprocess.run(["strip", "-o", stripped, path], check=True)
    data = open(stripped, "rb").read()
    out = {"unstripped": os.path.getsize(path), "stripped": len(data), "gzip9": len(gzip.compress(data, 9))}
    # The standard library's sources, compiled in as text (`include_str!` in src/module.rs).
    std_bytes = 0
    for f in ["std/ui.helix", "std/model.helix"]:
        src = open(os.path.join(ROOT, f), "rb").read()
        std_bytes += len(src) if src[:4096] in data else 0
    out["embedded_std_bytes"] = std_bytes
    os.remove(stripped)
    return out


def symbols_by_crate(path, top=40):
    """`nm -S --size-sort` on the unstripped binary: the largest symbols, and their sizes summed
    by crate (the first path segment of the demangled name, or the impl's type's)."""
    out = subprocess.run(["nm", "-S", "--size-sort", "--demangle", path], capture_output=True, text=True).stdout
    syms = []
    for line in out.splitlines():
        f = line.split(None, 3)
        if len(f) == 4 and f[2].lower() in "ttrdbw":
            syms.append((int(f[1], 16), f[2], f[3]))
    crates = {}
    for size, kind, name in syms:
        crates[crate_of(name)] = crates.get(crate_of(name), 0) + size
    syms.sort(key=lambda s: -s[0])
    return {"top_symbols": [(s, k, n[:160]) for s, k, n in syms[:top]],
            "crates": sorted(crates.items(), key=lambda kv: -kv[1])[:top],
            "symbol_total": sum(s for s, _, _ in syms)}


def crate_of(name):
    n = name
    m = re.match(r"^<(.*?)( as .*)?>::", n)
    if m:
        n = m.group(1)
    n = n.lstrip("&*").replace("mut ", "").replace("dyn ", "")
    if n.startswith("_ZN") or n.startswith("_R"):
        return "?mangled"
    seg = re.split(r"::|<|\(|\[", n, maxsplit=1)[0]
    if not seg or not re.match(r"^[A-Za-z_][A-Za-z0-9_]*$", seg):
        return "[C / other]"
    if "::" not in n:
        return "[C / other]"
    return seg


def cmd_size(a):
    res = load(a, "size") or {}
    td = os.path.join(a.target_dir + "-size")
    manifest = os.path.join(HOST, "Cargo.toml")
    want = a.only.split(",") if a.only else None

    def build(variant, cfg, features, target=None):
        args = ["build", "--profile", "sizeexp", "--manifest-path", manifest, "--bin", "minimal-host", "--no-default-features"]
        if features:
            args += ["--features", features]
        if target:
            args += ["--target", target]
        cargo(args, td, config=cfg, env_extra=a.cross_env if target else None)
        sub = os.path.join(td, target, "sizeexp") if target else os.path.join(td, "sizeexp")
        return os.path.join(sub, "minimal-host")

    try:
        # Profiles, with the phone's features.
        for name, prof in SIZE_PROFILES.items():
            key = f"profile {name}"
            if (want and name not in want) or (key in res and f"speed {name}" in res):
                continue
            exe = build(name, size_config(a, name, prof), "mobile")
            res[key] = measure_binary(exe)
            if name == "o3-fat-cgu1":
                res["symbols o3-fat-cgu1"] = symbols_by_crate(exe)
            # What the profile costs in speed: the minimal host's whole run (start, first frame,
            # one event, stop; system allocator) under callgrind, and its wall time.
            dumps, _ = run_callgrind([exe, APPS["stopwatch"]], [], os.path.join(a.out, "cg"), f"size-{name}")
            walls = []
            for _ in range(10):
                t = time.time()
                subprocess.run([exe, APPS["stopwatch"]], capture_output=True, check=True)
                walls.append((time.time() - t) * 1000)
            res[f"speed {name}"] = {"minimal_host_stopwatch_ir": sum(d["ir"] for d in dumps), "wall_ms": spread(walls)}
            print(key, res[key], res[f"speed {name}"]["minimal_host_stopwatch_ir"], flush=True)
            save(a, "size", res)
            # The profile changed, so every crate rebuilds: nothing in this directory is reused.
            shutil.rmtree(td, ignore_errors=True)
        # Features, one taken out at a time, on the speed-tuned profile.
        cfg = size_config(a, "o3-fat-cgu1", SIZE_PROFILES["o3-fat-cgu1"])
        for name, feats in FEATURE_SETS.items():
            key = f"features {name}"
            if (want and "features" not in want) or key in res:
                continue
            exe = build(name, cfg, feats)
            res[key] = measure_binary(exe)
            print(key, res[key], flush=True)
            save(a, "size", res)
        shutil.rmtree(td, ignore_errors=True)
        # The phone's architecture, where a cross toolchain is installed.
        if (not want or "aarch64" in want) and "aarch64 o3-fat-cgu1" not in res and shutil.which("aarch64-linux-gnu-gcc"):
            exe = build("aarch64", cfg, "mobile", target="aarch64-unknown-linux-gnu")
            out = os.path.join(a.out, "minimal-host.aarch64")
            subprocess.run(["aarch64-linux-gnu-strip", "-o", out, exe], check=True)
            data = open(out, "rb").read()
            res["aarch64 o3-fat-cgu1"] = {"stripped": len(data), "gzip9": len(gzip.compress(data, 9))}
            os.remove(out)
            print("aarch64", res["aarch64 o3-fat-cgu1"], flush=True)
            save(a, "size", res)
    finally:
        shutil.rmtree(td, ignore_errors=True)
    save(a, "size", res)


# --- Report: the JSON as RESULTS.md's tables. ------------------------------------------------

PHASE_NAMES = [
    ("before App>::start#1 -> before load_file#1", "App::start: authority, channel, the runtime's thread"),
    ("before load_file#1 -> after parse_after#1", "the app: read, lex, parse"),
    ("after parse_after#1 -> after parse_after#2", "std.ui: resolve the import, copy the text, lex, parse"),
    ("after parse_after#2 -> before check#1", "module load: namespacing, assemble, bind `main`"),
    ("before check#1 -> before fold_program#1", "type check"),
    ("before fold_program#1 -> before resolve_by_type#1", "fold + specialise (ADR 0050/0051)"),
    ("before resolve_by_type#1 -> before compile_with_types#1", "receiver rewrite (ufcs)"),
    ("before compile_with_types#1 -> before run#1", "bytecode compile"),
    ("before run#1 -> before host_link#1", "top level (std.ui's and the app's constants), `main`, `ui.app`"),
    ("before host_link#1 -> before a_aes_keygen#1", "`ui.app`: restore, `design_of` (the design's tokens)"),
    ("before a_aes_keygen#1 -> before a_aes_keygen#2", "session key (unused embedded)"),
    ("before a_aes_keygen#2 -> before a_sha256#1", "session token, `css_with` (the stylesheet)"),
    ("before a_sha256#1 -> before a_view#1", "sha256(CLIENT), theme, `view(init)` #1"),
    ("before a_view#1 -> before a_view#2", "`view_classes` (parses the tree)"),
    ("before a_view#2 -> before Link>::wait#1", "`utility_css`, `view(init)` #2, timers, subscriptions"),
    ("before Link>::wait#1 -> before a_view#3", "loop round 1: the host's subscription"),
    ("before a_view#3 -> before a_sha256#2", "`view_diff(missing, tree)`: the tree as wire (parses it)"),
    ("before a_sha256#2 -> before a_sha256#3", "sha256 of the stylesheet"),
    ("before a_sha256#3 -> before to_json#1", "sha256 of the utilities, the frame record"),
    ("before to_json#1 -> before FRAME#1", "`to_json` of the first frame"),
]
GROUPS = [
    ("front end (load, check, fold, compile)", ["App::start", "the app:", "std.ui:", "module load", "type check", "fold", "receiver", "bytecode"]),
    ("running to `ui.app`", ["top level"]),
    ("std.ui set-up: design, stylesheet, session, client hash", ["`ui.app`", "session", "sha256(CLIENT)"]),
    ("views, classes, utilities", ["`view_classes`", "`utility_css`"]),
    ("first frame: subscription, diff, hashes, JSON", ["loop round 1", "`view_diff", "sha256 of", "`to_json`"]),
]


def cmd_report(a):
    out = []
    p = out.append
    st = load(a, "startup") or {}
    if st:
        apps = list(st)
        p("### Start-up: `App::start` to the first `on_frame` (callgrind Ir)\n")
        p("| phase | " + " | ".join(f"{x} Ir | %" for x in apps) + " |")
        p("|---|" + "---:|---:|" * len(apps))
        tables = {}
        for app in apps:
            tot = st[app]["total_app_start_to_first_frame"]
            tables[app] = ({r["segment"]: r["ir"] for r in st[app]["segments"]}, tot)
        named = set()
        for key, name in PHASE_NAMES:
            named.add(key)
            cells = []
            for app in apps:
                seg, tot = tables[app]
                v = seg.get(key)
                cells.append(f"{v:,} | {100 * v / tot:.1f}" if v is not None else "– | –")
            p(f"| {name} | " + " | ".join(cells) + " |")
        rest = []
        for app in apps:
            seg, tot = tables[app]
            start = False
            r = 0
            for k, v in seg.items():
                if k.endswith("App>::start#1"):
                    start = True
                    continue
                if start and k not in named:
                    r += v
                if k.endswith("FRAME#1"):
                    break
            rest.append(f"{r:,} | {100 * r / tot:.1f}")
        p("| other cuts (none expected) | " + " | ".join(rest) + " |")
        p("| **total** | " + " | ".join(f"**{tables[x][1]:,}** | 100" for x in apps) + " |")
        p("")
        p("| group | " + " | ".join(f"{x} Ir | %" for x in apps) + " |")
        p("|---|" + "---:|---:|" * len(apps))
        for g, prefixes in GROUPS:
            cells = []
            for app in apps:
                seg, tot = tables[app]
                v = sum(seg.get(k, 0) for k, name in PHASE_NAMES if any(name.startswith(q) for q in prefixes))
                cells.append(f"{v:,} | {100 * v / tot:.1f}")
            p(f"| {g} | " + " | ".join(cells) + " |")
        p("")
        # Lexing vs parsing, inside the two lex+parse segments.
        p("| lex vs parse | " + " | ".join(apps) + " |")
        p("|---|" + "---:|" * len(apps))
        for key, label in [("before load_file#1 -> after parse_after#1", "app"), ("after parse_after#1 -> after parse_after#2", "std.ui")]:
            cells = []
            for app in apps:
                r = next((r for r in st[app]["segments"] if r["segment"] == key), None)
                if not r:
                    cells.append("–")
                    continue
                parse = r["key"].get("helix::parser::parse_after", 0)
                cells.append(f"lex {r['ir'] - parse:,} / parse {parse:,}")
            p(f"| {label} | " + " | ".join(cells) + " |")
        p("")
        p("Self cost of the whole start-up, by what the code is:\n")
        p("| bucket | " + " | ".join(f"{x} %" for x in apps) + " |")
        p("|---|" + "---:|" * len(apps))
        agg = {}
        for app in apps:
            b = {}
            started = False
            for r in st[app]["segments"]:
                if r["segment"].endswith("App>::start#1"):
                    started = True
                    continue
                if started:
                    for k, v in r["buckets"].items():
                        b[k] = b.get(k, 0) + v
            agg[app] = b
        keys = sorted({k for b in agg.values() for k in b}, key=lambda k: -agg[apps[0]].get(k, 0))
        for k in keys:
            p(f"| {k} | " + " | ".join(f"{100 * agg[x].get(k, 0) / tables[x][1]:.1f}" for x in apps) + " |")
        p("")
    ev = load(a, "events") or {}
    ph = load(a, "phases") or {}
    if ev:
        p("### Per event (callgrind Ir)\n")
        p("| app | event | App::send → on_frame | on_frame → wait | frame bytes | first cycle |")
        p("|---|---|---:|---:|---:|---:|")
        for app, r in ev.items():
            for m, v in r["summary"].items():
                ml = v["median_later"]
                p(f"| {app} | {m} | {ml['send']:,.0f} | {ml['tail']:,.0f} | {ml['bytes']} | {v['first_cycle']['send']:,} |")
        p("")
        p("Inside `App::send` → `on_frame` (inclusive Ir of the Rust builtins; the rest is the VM running update, view and the loop):\n")
        p("| app | event | view_diff | view_classes | of which tree parsing (view::parse) | to_json | Event::from_json (host) |")
        p("|---|---|---:|---:|---:|---:|---:|")
        for app, r in ev.items():
            for m, v in r["summary"].items():
                k = v["send_key"]
                g = lambda n: f"{k.get(n, 0):,}"
                p(f"| {app} | {m} | {g('helix::view::view_diff')} | {g('helix::view::view_classes')} | {g('helix::view::parse')} | {g('helix::writers::to_json')} | {g('<helix::embed::Event>::from_json')} |")
        p("")
    if ph:
        p("One piece of an event, measured by difference with the `helix` executable (Ir per call):\n")
        keys = ["update", "view", "diff", "classes", "utility_css", "encode", "html", "first_diff"]
        p("| app | " + " | ".join(keys) + " |")
        p("|---|" + "---:|" * len(keys))
        for app, r in ph.items():
            p(f"| {app} | " + " | ".join(f"{r.get(k, 0):,.0f}" for k in keys) + " |")
        p("")
    wl = load(a, "wall") or {}
    if wl:
        p("### Wall time (ms; median [p10–p90], min–max)\n")
        f = lambda s: f"{s['median']:.2f} [{s['p10']:.2f}–{s['p90']:.2f}], {s['min']:.2f}–{s['max']:.2f} (n={s['n']})" if s else "–"
        p("| app | embedded, fresh process | embedded, in-process restart | child: spawn → link printed | child: spawn → first SSE frame |")
        p("|---|---|---|---|---|")
        for app, r in wl.items():
            p(f"| {app} | {f(r['embed_fresh']['first_frame_ms'])} | {f(r['embed_inprocess']['first_frame_ms'])} | {f(r['child_fresh']['link_ms'])} | {f(r['child_fresh']['first_frame_ms'])} |")
        p("")
        p("| app | event | embedded: send → on_frame | child: POST → SSE frame at the client | bytes |")
        p("|---|---|---|---|---:|")
        for app, r in wl.items():
            for m in r.get("embed_events", {}):
                e, c = r["embed_events"][m], r.get("child_events", {}).get(m)
                p(f"| {app} | {m} | {f(e['latency_ms'])} | {f(c['latency_ms']) if c else '–'} | {e['bytes']['median']:.0f} |")
        for app, r in wl.items():
            if "embed_ticks" in r:
                for side in ("embed", "child"):
                    t = r[f"{side}_ticks"]
                    p(f"\nStopwatch timer, {side}: {t['frames']} frames in 10 s, {t['bytes_per_frame']:.0f} B each, gap {f(t['gap_ms'])}")
        p("")
    idl = load(a, "idle") or {}
    if idl:
        p("### Idle: wake-ups over the window\n")
        p("| app | path | thread | voluntary | involuntary | per second | syscalls in the window (strace -f -c) |")
        p("|---|---|---|---:|---:|---:|---|")
        for app, r in idl.items():
            for side in ("embed", "child"):
                pr = r[f"{side}_proc"]
                sc = r.get(f"{side}_strace", {})
                for t in pr["threads"]:
                    p(f"| {app} | {side} | {t['name']} | {t['voluntary']} | {t['involuntary']} | {(t['voluntary'] + t['involuntary']) / pr['seconds']:.2f} | {', '.join(f'{k} {v}' for k, v in sorted(sc.items(), key=lambda kv: -kv[1]))} |")
        p("")
    ii = load(a, "idle_ir") or {}
    if ii:
        p("Instructions per loop round: " + "; ".join(f"{k} {v['median']:,.0f} Ir" for k, v in ii.items()) + "\n")
    mem = load(a, "memory") or {}
    if mem:
        p("### Allocations (DHAT, system allocator)\n")
        p("| app | start-up: blocks | bytes | peak live (t-gmax) | per event: blocks | bytes |")
        p("|---|---:|---:|---:|---:|---:|")
        for app, r in mem.items():
            s = r["startup"]
            pe = r.get("per_event", {})
            p(f"| {app} | {s['total_blocks']:,} | {s['total_bytes']:,} | {s['peak_bytes']:,} | {pe.get('blocks', 0):,.0f} | {pe.get('bytes', 0):,.0f} |")
        p("")
    fr = load(a, "frames") or {}
    if fr:
        p("### Frame bytes\n")
        p("| app | frame | total | css | util | ops | other |")
        p("|---|---|---:|---:|---:|---:|---:|")
        for app, rows in fr.items():
            for i, r in enumerate(rows[:2] + rows[-1:]):
                fl = r["fields"]
                other = r["total"] - fl.get("css", 0) - fl.get("util", 0) - fl.get("ops", 0)
                p(f"| {app} | {'first' if i == 0 else 'patch'} | {r['total']:,} | {fl.get('css', 0):,} | {fl.get('util', 0):,} | {fl.get('ops', 0):,} | {other:,} |")
        p("")
    sz = load(a, "size") or {}
    if sz:
        p("### Size (minimal-host, x86-64 unless named)\n")
        p("| build | stripped | gzip -9 | embedded std text |")
        p("|---|---:|---:|---:|")
        for k, v in sz.items():
            if isinstance(v, dict) and "stripped" in v:
                p(f"| {k} | {v['stripped']:,} | {v.get('gzip9', 0):,} | {v.get('embedded_std_bytes', '–') if not isinstance(v.get('embedded_std_bytes'), int) else format(v['embedded_std_bytes'], ',')} |")
        sym = sz.get("symbols o3-fat-cgu1")
        if sym:
            p("\n| crate | bytes of symbols |\n|---|---:|")
            for c, b in sym["crates"]:
                p(f"| {c} | {b:,} |")
            p("\n| symbol | bytes |\n|---|---:|")
            for s_, k_, n_ in sym["top_symbols"]:
                p(f"| `{n_[:110]}` | {s_:,} |")
        p("")
    text = "\n".join(out)
    print(text)
    with open(os.path.join(a.out, "report.md"), "w") as fh:
        fh.write(text)


# --- Before and after. ----------------------------------------------------------------------


def cmd_compare(a):
    """A before/after table of the headline numbers of two result directories (`--before`,
    `--after`), as markdown: start-up and per-event instructions, idle rounds, wall medians."""
    def ld(d, name):
        p = os.path.join(d, f"{name}.json")
        return json.load(open(p)) if os.path.exists(p) else {}

    rows = []
    b, f = a.before, a.after
    for app in ["stopwatch", "gallery", "clock"]:
        x, y = ld(b, "startup").get(app), ld(f, "startup").get(app)
        if x and y:
            rows.append((f"{app}: start-up to first frame (Ir)", x["total_app_start_to_first_frame"], y["total_app_start_to_first_frame"]))
    eb, ea = ld(b, "events"), ld(f, "events")
    for app in eb:
        for m, v in eb[app]["summary"].items():
            w = ea.get(app, {}).get("summary", {}).get(m)
            if w:
                rows.append((f"{app} `{m}`: send → on_frame → wait (Ir)", v["median_later"]["send"] + v["median_later"]["tail"], w["median_later"]["send"] + w["median_later"]["tail"]))
    rb, ra = ld(b, "restart"), ld(f, "restart")
    for app in rb:
        if app in ra:
            for i, (x, y) in enumerate(zip(rb[app], ra[app])):
                rows.append((f"{app}: {'first start' if i == 0 else 'second start'} in a process, to the first frame (Ir)", x, y))
    ib, ia = ld(b, "idle_ir"), ld(f, "idle_ir")
    for k in ib:
        if k in ia and ib[k].get("median") and ia[k].get("median"):
            rows.append((f"{k}: one loop round (Ir)", ib[k]["median"], ia[k]["median"]))
    wb, wa = ld(b, "wall"), ld(f, "wall")
    for app in wb:
        if app not in wa:
            continue
        for key, label in [("embed_fresh", "first frame, fresh process (ms)"), ("embed_inprocess", "first frame, in-process (ms)")]:
            rows.append((f"{app}: {label}", wb[app][key]["first_frame_ms"]["median"], wa[app][key]["first_frame_ms"]["median"]))
        for m, v in wb[app].get("embed_events", {}).items():
            w = wa[app].get("embed_events", {}).get(m)
            if w:
                rows.append((f"{app} `{m}`: send → on_frame (ms)", v["latency_ms"]["median"], w["latency_ms"]["median"]))
    print("| | before | after | change |")
    print("|---|---:|---:|---:|")
    for label, x, y in rows:
        fmt = (lambda v: f"{v:,.0f}") if "(Ir)" in label else (lambda v: f"{v:.2f}")
        print(f"| {label} | {fmt(x)} | {fmt(y)} | {100.0 * (y - x) / x:+.1f}% |")


# --- Plumbing. -------------------------------------------------------------------------------


def save(a, name, data):
    os.makedirs(a.out, exist_ok=True)
    with open(os.path.join(a.out, f"{name}.json"), "w") as fh:
        json.dump(data, fh, indent=1, default=str)


def load(a, name):
    p = os.path.join(a.out, f"{name}.json")
    return json.load(open(p)) if os.path.exists(p) else None


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("command", choices=["build", "startup", "events", "idle-ir", "wall", "idle", "memory", "frames", "phases", "restart", "size", "report", "compare", "all"])
    ap.add_argument("--target-dir", default=os.path.join(ROOT, "target", "embed-perf"))
    ap.add_argument("--out", default=None)
    ap.add_argument("--bin-dir", default=None, help="measure these binaries instead of the build's")
    ap.add_argument("--apps", default="stopwatch,gallery")
    ap.add_argument("--runs", type=int, default=20, help="fresh processes per wall-time measurement")
    ap.add_argument("--cycles", type=int, default=4, help="event cycles under callgrind")
    ap.add_argument("--wall-cycles", type=int, default=30, help="event cycles for wall time")
    ap.add_argument("--idle-secs", type=int, default=30)
    ap.add_argument("--phase-n", type=int, default=30, help="calls per phase in `phases`")
    ap.add_argument("--before", default=None, help="compare: the earlier results directory")
    ap.add_argument("--after", default=None, help="compare: the later results directory")
    ap.add_argument("--no-child", action="store_true", help="wall: measure the embedded path only")
    ap.add_argument("--keep-dumps", action="store_true", help="keep callgrind's dumps (deleted by default)")
    ap.add_argument("--only", default="", help="size: a comma list of profiles, `features`, `aarch64`")
    a = ap.parse_args()
    a.out = a.out or os.path.join(a.target_dir, "results")
    a.apps = a.apps.split(",")
    a.cross_env = {
        "CC_aarch64_unknown_linux_gnu": "aarch64-linux-gnu-gcc",
        "AR_aarch64_unknown_linux_gnu": "aarch64-linux-gnu-ar",
        "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER": "aarch64-linux-gnu-gcc",
    }
    cmds = {"build": cmd_build, "startup": cmd_startup, "events": cmd_events, "idle-ir": cmd_idle_ir, "wall": cmd_wall,
            "idle": cmd_idle, "memory": cmd_memory, "frames": cmd_frames, "phases": cmd_phases, "size": cmd_size, "report": cmd_report, "compare": cmd_compare, "restart": cmd_restart}
    if a.command == "all":
        for c in ["startup", "restart", "events", "phases", "idle-ir", "frames", "wall", "idle", "memory"]:
            cmds[c](a)
    else:
        cmds[a.command](a)
    if not a.keep_dumps:
        shutil.rmtree(os.path.join(a.out, "cg"), ignore_errors=True)


if __name__ == "__main__":
    main()
