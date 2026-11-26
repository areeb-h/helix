#!/usr/bin/env python3
"""jitlive.py — is native code actually generated on THIS machine, and is it right?

    python3 scripts/jitlive.py --bin target/gate/helix             # it must be
    python3 scripts/jitlive.py --bin target/gate/helix --selftest  # prove this check can fail
    python3 scripts/jitlive.py --bin signed/helix --allow-refused  # live, or cleanly refused

WHY THIS EXISTS. Falling off the JIT is silent by design: the VM runs every guard's bytecode
fallback and prints the same answer. That is the right behaviour for a user and the worst
possible one for a test — every parity check, fuzzer and example passes on a platform where
the JIT never produced an instruction, which is exactly how the JIT stayed off on four of
the five released targets without any gate noticing. So before the parity checks mean
anything on a platform, something has to fail when the JIT is off there. This does:

  1. `has_feature("jit")` answers true.
  2. `helix jit-explain --json` on a program of known kernels reports the engine `live`,
     every offered site compiled, and the three whole functions compiled.
  3. The program prints the pinned answer on all three engines (JIT, `HELIX_NOJIT=1`,
     `HELIX_NOVM=1`), exit 0, byte for byte. Its arithmetic is exact — integers, and floats
     through `+ - *` and rounding only — so the answer is the same on every platform.

`--selftest` runs the same check with the JIT switched off and requires it to FAIL, and
feeds it reports that are wrong in one way each. A gate has to be sabotaged once to prove
it can fail (docs/testing.md); this one sabotages itself on every run.

`--allow-refused` is for a binary the operating system may forbid from running generated
code (macOS: signed with the hardened runtime and no entitlement for it). There the JIT
must EITHER work OR decline cleanly — `engine: unavailable`, reason
`os-refused-executable-memory`, nothing compiled — and the program must still print the
same answer on all three engines. A crash is the one outcome that fails.

`--simulate-refusal` (Linux) makes the refusal happen for certain: each run of the binary
first sets `PR_SET_MDWE`, after which the kernel denies turning a writable page executable
— the same answer a hardened-runtime Mac gives. Then the JIT MUST decline cleanly, and
"live" is the failure (the simulation did not take). Exit status 77 means the kernel is
older than 6.3 and has no such switch.

Standard library only.
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile

ENGINES = [("jit", {}), ("vm", {"HELIX_NOJIT": "1"}), ("tw", {"HELIX_NOVM": "1"})]

# One of each kernel family, a function compiled whole, one that takes a captured global,
# and one with mixed Int/Float parameters. Changing it changes EXPECT, SITES and FUNCTIONS.
PROGRAM = """\
K = 3
fn go(n, acc) = if n <= 0 then acc else go(n - 1, acc * K - n + 5)
fn esc(x: Float, n: Int) = if n <= 0 then x else esc(x * 0.5 + 1.0, n - 1)
fn sq(a, b) = a * a - b
xs = (0..2000).map(sq(it, 7) * 3)
ys = xs.filter(it % 5 == 2)
total = (0..2000).reduce(11, (a, x) => a * 3 + x)
half = (0..2000).map(to_float(it) * 0.5)
fsum = half.reduce(0.25, (a, x) => a * 0.5 + x)
pre = (0..50).scan(1, (a, x) => a + x * 2)
hit = (0..2000).any(it * it == 1764)
low = [1.5, 2.5, -3.5, 7.25].map(floor(it))
print(xs.sum(), ys.count(), total, fsum, pre.last(), hit, low, go(25, 1), esc(8.0, 40))
"""
EXPECT = ("7993959000 800 -4428456472420197517 1998.0 2451 true [1, 2, -4, 7] "
          "-7413775332629 2.000000000005457\n")
SITES = ["map", "filter", "reduce", "map", "fused", "scan", "any"]
FUNCTIONS = {"go", "esc", "sq"}


# Set by --simulate-refusal: runs in the child between fork and exec.
PREEXEC = None


def deny_write_then_execute():
    """prctl(PR_SET_MDWE, PR_MDWE_REFUSE_EXEC_GAIN): inherited by the exec'd binary."""
    import ctypes
    if ctypes.CDLL(None, use_errno=True).prctl(65, 1, 0, 0, 0) != 0:
        os._exit(77)


def run(binary, args, extra=None):
    env = dict(os.environ, **(extra or {}))
    p = subprocess.run([binary] + args, capture_output=True, env=env, timeout=120,
                       stdin=subprocess.DEVNULL, preexec_fn=PREEXEC)
    return p.returncode, p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace")


def judge_report(report, allow_refused):
    """`report` is `jit-explain --json`, parsed. Returns (failures, state)."""
    fails = []
    engine = report.get("engine")
    families = [s.get("family") for s in report.get("sites", [])]
    if families != SITES:
        fails.append("the compiler offered %r, expected %r" % (families, SITES))
    if report.get("target_supported") is not True:
        fails.append("target_supported is %r for %s" % (report.get("target_supported"), report.get("target")))
    if engine == "live":
        if report.get("jit_available") is not True:
            fails.append("engine is live but jit_available is %r" % report.get("jit_available"))
        if report.get("compiled") != len(SITES):
            fails.append("%r of %d sites compiled" % (report.get("compiled"), len(SITES)))
        not_built = [s.get("family") for s in report.get("sites", []) if s.get("compiled") is not True]
        if not_built:
            fails.append("sites without native code: %r" % not_built)
        names = {f.get("name") for f in report.get("functions", [])}
        if names != FUNCTIONS:
            fails.append("functions compiled whole: %r, expected %r" % (sorted(names), sorted(FUNCTIONS)))
        return fails, "live"
    refused = (engine == "unavailable"
               and report.get("unavailable_reason") == "os-refused-executable-memory")
    if allow_refused and refused:
        if report.get("compiled") != 0 or report.get("functions"):
            fails.append("refused, yet it reports native code: %r compiled, functions %r"
                         % (report.get("compiled"), report.get("functions")))
        if report.get("jit_available") is not False:
            fails.append("refused, yet jit_available is %r" % report.get("jit_available"))
        return fails, "refused"
    fails.append("NO NATIVE CODE: engine is %r (reason %r) on %s"
                 % (engine, report.get("unavailable_reason"), report.get("target")))
    return fails, str(engine)


def check(binary, path, allow_refused, explain_env=None):
    """Every check, against the real binary. Returns (failures, state)."""
    fails = []
    rc, out, err = run(binary, ["eval", 'print(has_feature("jit"))'])
    if (rc, out.strip()) != (0, "true"):
        fails.append('has_feature("jit") answered %r (exit %s) %s' % (out.strip(), rc, err.strip()))
    rc, out, err = run(binary, ["jit-explain", "--json", path], explain_env)
    state = "no report"
    if rc != 0:
        fails.append("jit-explain exited %s: %s" % (rc, err.strip()[-300:]))
    else:
        try:
            more, state = judge_report(json.loads(out), allow_refused)
            fails.extend(more)
        except ValueError as e:
            fails.append("jit-explain --json did not print JSON: %s" % e)
    for name, extra in ENGINES:
        rc, out, err = run(binary, [path], extra)
        if rc != 0 or err:
            fails.append("%s: exit %s, stderr %r" % (name, rc, err.strip()[-300:]))
        elif out != EXPECT:
            fails.append("%s printed %r, expected %r" % (name, out, EXPECT))
    return fails, state


def selftest(binary, path):
    ok = True

    def expect(label, cond):
        nonlocal ok
        print("  %-58s %s" % (label, "ok" if cond else "BROKEN"))
        ok = ok and cond

    good = {"engine": "live", "jit_available": True, "target_supported": True, "target": "t",
            "compiled": len(SITES), "offered": len(SITES), "unavailable_reason": None,
            "sites": [{"family": f, "compiled": True} for f in SITES],
            "functions": [{"name": n} for n in sorted(FUNCTIONS)]}
    expect("a live report with everything compiled passes", judge_report(good, False)[0] == [])
    expect("an engine that is off fails", judge_report(dict(good, engine="off"), False)[0] != [])
    expect("a backend that is unavailable fails",
           judge_report(dict(good, engine="unavailable", unavailable_reason="unsupported-target"), False)[0] != [])
    expect("an unsupported target fails even when refusal is allowed",
           judge_report(dict(good, engine="unavailable", unavailable_reason="unsupported-target"), True)[0] != [])
    one_declined = dict(good, compiled=len(SITES) - 1,
                        sites=[{"family": f, "compiled": i != 2} for i, f in enumerate(SITES)])
    expect("one declined site fails", judge_report(one_declined, False)[0] != [])
    expect("a missing whole function fails",
           judge_report(dict(good, functions=[{"name": "go"}]), False)[0] != [])
    refused = dict(good, engine="unavailable", unavailable_reason="os-refused-executable-memory",
                   jit_available=False, compiled=0, functions=[],
                   sites=[{"family": f, "compiled": False} for f in SITES])
    expect("a clean refusal fails by default", judge_report(refused, False)[0] != [])
    expect("a clean refusal passes only with --allow-refused", judge_report(refused, True)[0] == [])
    # The real thing, sabotaged: the same binary with the JIT switched off must not pass.
    fails, state = check(binary, path, False, {"HELIX_NOJIT": "1"})
    expect("the real binary with HELIX_NOJIT=1 is rejected (engine %s)" % state, fails != [])
    return 0 if ok else 1


def main():
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--bin", default=os.path.join(here, "target", "gate", "helix"))
    ap.add_argument("--selftest", action="store_true", help="prove this check can fail")
    ap.add_argument("--allow-refused", action="store_true",
                    help="accept a clean refusal of executable memory by the operating system")
    ap.add_argument("--simulate-refusal", action="store_true",
                    help="Linux: have the kernel refuse executable memory, and REQUIRE a clean refusal")
    args = ap.parse_args()
    if args.simulate_refusal:
        if not sys.platform.startswith("linux"):
            print("jitlive: --simulate-refusal needs Linux (PR_SET_MDWE)")
            return 2
        global PREEXEC
        PREEXEC = deny_write_then_execute
        args.allow_refused = True
    binary = os.path.abspath(args.bin)
    if os.name == "nt" and not binary.lower().endswith(".exe"):
        binary += ".exe"
    if not os.access(binary, os.X_OK):
        print("jitlive: no binary at %s (build with `cargo build --profile gate`)" % binary)
        return 2
    with tempfile.TemporaryDirectory(prefix="helix-jitlive-") as tmp:
        path = os.path.join(tmp, "kernels.helix")
        with open(path, "w", newline="\n") as fh:
            fh.write(PROGRAM)
        if args.selftest:
            print("jitlive --selftest: can this check still say no?")
            return selftest(binary, path)
        if args.simulate_refusal and run(binary, ["version"])[0] == 77:
            print("jitlive: this kernel has no PR_SET_MDWE (Linux 6.3); nothing was checked")
            return 77
        fails, state = check(binary, path, args.allow_refused)
        if args.simulate_refusal and state == "live":
            fails.append("the kernel was told to refuse executable memory and the JIT is live: "
                         "the simulation did not take, so nothing about a refusal was checked")
        rc, out, _ = run(binary, ["jit-explain", path])
        print(out.rstrip())
        if fails:
            print("\njitlive: FAILED")
            for f in fails:
                print("  " + f)
            return 1
        if state == "refused":
            print("\njitlive: the operating system refused executable memory and Helix declined "
                  "cleanly; all three engines print the pinned answer")
        else:
            print("\njitlive: native code is generated here (%d kernel sites, %d functions) and "
                  "all three engines print the pinned answer" % (len(SITES), len(FUNCTIONS)))
        return 0


if __name__ == "__main__":
    sys.exit(main())
