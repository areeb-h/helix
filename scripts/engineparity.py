#!/usr/bin/env python3
"""engineparity.py — the three engines agree on every program, on any platform.

    python3 scripts/engineparity.py --bin target/gate/helix examples/numerics tests/corpus
    python3 scripts/engineparity.py --bin target/gate/helix --selftest

Runs every `.helix` file under the given directories on the JIT (default), the VM
(`HELIX_NOJIT=1`) and the tree-walker (`HELIX_NOVM=1`) and requires the three to agree
byte for byte on exit status, stdout and stderr.

WHY THIS EXISTS BESIDE scripts/vmparity.sh. That script is bash and is the gate on Linux.
This one runs on every leg of the `jit-platforms` CI job, Windows included, and asks the
same questions there, plus the corpus's own:

Four ways to fail, all hard:

  1. DISAGREE. (exit, stdout, stderr) differs between two engines.
  2. ABORT. An exit status outside {0, 1}, or `panicked at` / `fatal runtime error` /
     `stack overflow` / `Aborted` in stderr (ADR 0024: a limit is an error, never a signal).
  3. DRIFT. A program with a `.expected` golden beside it (every `tests/corpus` program)
     must print exactly that golden — exit status, stdout and stderr, with the program's
     path written `<src>`, the format `corpus_is_engine_identical_and_pinned` in
     tests/cli.rs pins. So a negative fixture is EXPECTED to fail, and fails the way its
     golden says, on every platform.
  4. FAIL. A program without a golden (an example) must exit 0 on all three engines.
     Three copies of the same error agree perfectly, which is how `dfcheck.sh` once passed
     while testing nothing, so agreement alone is never a pass. The only exceptions are
     named in ALLOWED_TO_FAIL below, per platform, each with the reason; such a program
     must still agree on all three engines, and the run lists it either way.

And a run that found no program fails.

Standard library only.
"""

import argparse
import concurrent.futures
import os
import subprocess
import sys

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINES = [("jit", {}), ("vm", {"HELIX_NOJIT": "1"}), ("tw", {"HELIX_NOVM": "1"})]
ABORT_MARKS = [b"panicked at", b"fatal runtime error", b"stack overflow", b"Aborted"]

# Programs that may fail on a platform, the same way on all three engines, and why. Keyed by
# `sys.platform`, then by the path relative to the repository (with `/`). Everything else
# must succeed. An entry is a statement that the PROGRAM cannot run there, never that an
# engine may differ: agreement is still required. Keep it short, and remove an entry the
# run reports as having succeeded.
# Empty: `examples/dataframes/io.helix` was listed for Windows (its scratch directory is
# `/tmp/helix_io_demo`), and the first Windows run showed it succeeding there, since `/tmp`
# is `\tmp` on the current drive.
ALLOWED_TO_FAIL = {}


def find_programs(dirs):
    out = []
    for d in dirs:
        for root, _, files in os.walk(os.path.join(REPO, d)):
            for f in files:
                if f.endswith(".helix"):
                    out.append(os.path.relpath(os.path.join(root, f), REPO))
    return sorted(out)


def run_one(binary, path, timeout, extra):
    env = dict(os.environ, **extra)
    try:
        p = subprocess.run([binary, path], capture_output=True, timeout=timeout, env=env,
                           cwd=REPO, stdin=subprocess.DEVNULL)
        return (p.returncode, p.stdout, p.stderr)
    except subprocess.TimeoutExpired:
        return ("timeout", b"", b"")


def golden_text(arg, result):
    """One engine's result in the `.expected` format tests/cli.rs pins (see
    `corpus_is_engine_identical_and_pinned`): `arg` is the path the program was run as."""
    rc, out, err = result
    out = out.decode("utf-8", "replace")
    err = err.decode("utf-8", "replace").replace(arg, "<src>")
    code = "signal" if rc == "timeout" or rc < 0 else str(rc)
    return ("exit: %s\n--- stdout ---\n%s\n--- stderr ---\n%s"
            % (code, out.rstrip("\n"), err.rstrip("\n"))).rstrip()


def judge_outcome(name, results, golden, allowed):
    """After `judge` found the engines in agreement: is what they agreed on right?
    `golden` is the `.expected` text (or None), `allowed` the reason this program may fail
    here (or None). Returns (failure lines, "ok" | "allowed-failure")."""
    arg, jit = results["__arg__"], results["jit"]
    if golden is not None:
        got = golden_text(arg, jit)
        want = golden.rstrip("\n")
        if got != want:
            return (["DRIFT   %s: printed %r, its golden says %r" % (name, got[-300:], want[-300:])],
                    "ok")
        return [], "ok"
    if jit[0] == 0:
        return [], "ok"
    if allowed is not None:
        return [], "allowed-failure"
    return (["FAIL    %s: exit %s on all three engines (an example must succeed): %s"
             % (name, jit[0], (jit[1] + jit[2]).decode("utf-8", "replace").strip()[-200:])], "ok")


def judge(name, results):
    """`results` maps engine -> (exit, stdout, stderr). Returns a list of failure lines."""
    fails = []
    results = {e: r for e, r in results.items() if e != "__arg__"}
    for eng, (rc, _, err) in results.items():
        if rc == "timeout":
            fails.append("TIMEOUT %s on %s" % (name, eng))
        elif rc not in (0, 1) or any(m in err for m in ABORT_MARKS):
            fails.append("ABORT   %s on %s (exit %s): %s"
                         % (name, eng, rc, err.decode("utf-8", "replace").strip()[-200:]))
    if len(set(results.values())) > 1:
        detail = "; ".join("%s=%s %r" % (e, r[0], (r[1] + r[2])[-100:]) for e, r in results.items())
        fails.append("DIFF    %s: %s" % (name, detail))
    return fails


def selftest():
    """An oracle that never fires is indistinguishable from one that is broken."""
    ok = True

    def check(label, cond):
        nonlocal ok
        print("  %-52s %s" % (label, "ok" if cond else "BROKEN"))
        ok = ok and cond

    clean = {e: (0, b"1\n", b"") for e, _ in ENGINES}
    check("a clean result passes", judge("x", clean) == [])
    check("a different stdout on one engine fails",
          any(f.startswith("DIFF") for f in judge("x", dict(clean, jit=(0, b"2\n", b"")))))
    check("a different exit status on one engine fails",
          any(f.startswith("DIFF") for f in judge("x", dict(clean, vm=(1, b"1\n", b"")))))
    check("a different stderr on one engine fails",
          any(f.startswith("DIFF") for f in judge("x", dict(clean, tw=(0, b"1\n", b"warning\n")))))
    same_abort = {e: (-11, b"", b"") for e, _ in ENGINES}
    check("an abort fails even when all three agree",
          any(f.startswith("ABORT") for f in judge("x", same_abort)))
    panic = {e: (1, b"", b"thread 'main' panicked at src/x.rs:1\n") for e, _ in ENGINES}
    check("a panic message fails even on exit 1",
          any(f.startswith("ABORT") for f in judge("x", panic)))
    check("a timeout fails",
          any(f.startswith("TIMEOUT") for f in judge("x", dict(clean, jit=("timeout", b"", b"")))))
    failing = {e: (1, b"", b"error: no such file\n") for e, _ in ENGINES}
    failing["__arg__"] = "x.helix"
    check("three identical failures of an example fail",
          any(f.startswith("FAIL") for f in judge_outcome("x", failing, None, None)[0]))
    check("...unless the platform lists it, with a reason",
          judge_outcome("x", failing, None, "a reason") == ([], "allowed-failure"))
    clean["__arg__"] = "/r/x.helix"
    check("a program that prints its golden passes",
          judge_outcome("x", clean, "exit: 0\n--- stdout ---\n1\n--- stderr ---\n", None) == ([], "ok"))
    check("a program that drifts from its golden fails",
          any(f.startswith("DRIFT") for f in
              judge_outcome("x", clean, "exit: 0\n--- stdout ---\n2\n--- stderr ---\n", None)[0]))
    neg = {e: (1, b"", b"error at /r/x.helix:1:1\n") for e, _ in ENGINES}
    neg["__arg__"] = "/r/x.helix"
    check("a negative fixture failing as its golden says passes",
          judge_outcome("x", neg, "exit: 1\n--- stdout ---\n\n--- stderr ---\nerror at <src>:1:1\n",
                        None) == ([], "ok"))
    check("a negative fixture that succeeds fails",
          any(f.startswith("DRIFT") for f in judge_outcome(
              "x", clean, "exit: 1\n--- stdout ---\n\n--- stderr ---\nerror at <src>:1:1", None)[0]))
    return 0 if ok else 1


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--bin", default=os.path.join(REPO, "target", "gate", "helix"))
    ap.add_argument("--jobs", type=int, default=min(4, os.cpu_count() or 2))
    ap.add_argument("--timeout", type=float, default=300.0)
    ap.add_argument("--selftest", action="store_true", help="prove each oracle can still fail")
    ap.add_argument("dirs", nargs="*", help="directories under the repository to search")
    args = ap.parse_args()

    if args.selftest:
        print("engineparity --selftest: can each oracle still say no?")
        return selftest()

    binary = os.path.abspath(args.bin)
    if os.name == "nt" and not binary.lower().endswith(".exe"):
        binary += ".exe"
    if not os.access(binary, os.X_OK):
        print("engineparity: no binary at %s (build with `cargo build --profile gate`)" % binary)
        return 2
    progs = find_programs(args.dirs)
    if not progs:
        print("engineparity: no .helix files under %r; that is a failure, not a pass" % (args.dirs,))
        return 1

    allowed_here = ALLOWED_TO_FAIL.get(sys.platform, {})

    def work(path):
        golden_path = os.path.join(REPO, os.path.splitext(path)[0] + ".expected")
        golden = None
        if os.path.exists(golden_path):
            with open(golden_path, encoding="utf-8", newline="") as fh:
                golden = fh.read()
        # A program with a golden runs by its absolute path, as tests/cli.rs runs it, so the
        # path it prints is the one `<src>` stands for.
        arg = os.path.join(REPO, path) if golden is not None else path
        res = {e: run_one(binary, arg, args.timeout, extra) for e, extra in ENGINES}
        res["__arg__"] = arg
        return path, res, golden

    fails, succeeded, allowed_failed, allowed_ok, pinned = [], 0, [], [], 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        for path, res, golden in pool.map(work, progs):
            key = path.replace(os.sep, "/")
            f = judge(path, res)
            if not f:
                f, state = judge_outcome(path, res, golden, allowed_here.get(key))
                if not f:
                    if state == "allowed-failure":
                        allowed_failed.append(key)
                    else:
                        pinned += golden is not None
                        succeeded += golden is None
                        if key in allowed_here:
                            allowed_ok.append(key)
            fails.extend(f)

    print("engineparity: %d programs x %d engines on %s; %d examples succeeded everywhere, %d "
          "printed their golden, %d failed as allowed here"
          % (len(progs), len(ENGINES), sys.platform, succeeded, pinned, len(allowed_failed)))
    for key in allowed_failed:
        print("  allowed to fail on %s, and failed the same way on all three: %s (%s)"
              % (sys.platform, key, allowed_here[key]))
    for key in allowed_ok:
        print("  listed as allowed to fail on %s, but it SUCCEEDED: remove it from "
              "ALLOWED_TO_FAIL: %s" % (sys.platform, key))
    for line in fails:
        print("  " + line)
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
