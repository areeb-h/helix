#!/usr/bin/env python3
"""engineparity.py — the three engines agree on every program, on any platform.

    python3 scripts/engineparity.py --bin target/gate/helix examples/numerics tests/corpus
    python3 scripts/engineparity.py --bin target/gate/helix --selftest

Runs every `.helix` file under the given directories on the JIT (default), the VM
(`HELIX_NOJIT=1`) and the tree-walker (`HELIX_NOVM=1`) and requires the three to agree
byte for byte on exit status, stdout and stderr.

WHY THIS EXISTS BESIDE scripts/vmparity.sh. That script is the gate on Linux, and it also
requires every example to SUCCEED — right there, where every example can. On Windows some
examples cannot (one writes under `/tmp`), and the script is bash. This one asks only the
question that is about the engines: given the same program on the same machine, do they
say the same thing? An example that fails the same way three times is not an engine bug,
so it is counted and reported, not failed. It is what the `jit-platforms` CI job runs on
every platform; `vmparity.sh` still runs wherever bash and the examples allow.

Three ways to fail, all hard:

  1. DISAGREE. (exit, stdout, stderr) differs between two engines.
  2. ABORT. An exit status outside {0, 1}, or `panicked at` / `fatal runtime error` /
     `stack overflow` / `Aborted` in stderr (ADR 0024: a limit is an error, never a signal).
  3. NOTHING RAN, or too little succeeded. Three copies of "no such file" agree perfectly,
     which is how `dfcheck.sh` once passed while testing nothing — so at least `--min-ok`
     of the programs (default half) must exit 0 on every engine, and at least one must run.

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


def judge(name, results):
    """`results` maps engine -> (exit, stdout, stderr). Returns a list of failure lines."""
    fails = []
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
    return 0 if ok else 1


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--bin", default=os.path.join(REPO, "target", "gate", "helix"))
    ap.add_argument("--jobs", type=int, default=min(4, os.cpu_count() or 2))
    ap.add_argument("--timeout", type=float, default=300.0)
    ap.add_argument("--min-ok", type=float, default=0.5,
                    help="fraction of programs that must exit 0 on every engine (default 0.5)")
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

    def work(path):
        res = {e: run_one(binary, path, args.timeout, extra) for e, extra in ENGINES}
        return path, res

    fails, succeeded, failed_same = [], 0, []
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        for path, res in pool.map(work, progs):
            f = judge(path, res)
            fails.extend(f)
            if not f:
                if all(r[0] == 0 for r in res.values()):
                    succeeded += 1
                else:
                    failed_same.append(path)

    print("engineparity: %d programs x %d engines; %d succeeded everywhere, %d failed the same "
          "way on all three" % (len(progs), len(ENGINES), succeeded, len(failed_same)))
    for path in failed_same:
        print("  same error on all three (not an engine difference): %s" % path)
    for line in fails:
        print("  " + line)
    if succeeded < args.min_ok * len(progs):
        print("  TOO FEW: %d of %d succeeded, under --min-ok %.2f — agreement between failures "
              "proves nothing" % (succeeded, len(progs), args.min_ok))
        return 1
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
