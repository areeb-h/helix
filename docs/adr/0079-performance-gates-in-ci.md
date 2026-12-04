# ADR 0079 — Performance gates in CI: every cost stated, measured and reviewed

- **Status:** Proposed
- **Date:** 2026-12-04
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0071](0071-host-requests.md): host requests, reverted at `12132fe` because their std.ui
    code made every start 19.9% dearer. A hand-run `bench/embed` found it; nothing in CI would
    have.
  - [ADR 0069](0069-an-embeddable-runtime.md), [ADR 0070](0070-std-compiled-in-parse.md): the
    embedded path whose start-up and events are measured here (`bench/embed`).
  - [ADR 0016](0016-build-and-packaging.md): `scripts/perf-verify.sh`, a wall-time
    A/B run by hand.
  - `docs/road-to-1.0.md`, milestone 5 ("Predictable start-up"): benchmark gates in CI.

## Context

Helix's performance work has been measured by hand: `bench/embed/run.py` (start-up, events,
idle, DHAT), `bench/general/run.sh` (VM-heavy code), `bench/kernels/run.sh` (numeric kernels,
wall time, anchored outputs). Each is good; none runs unless someone runs it. Host requests cost
every app 19.9% of its start, and the only reason it was caught is that someone measured.

The rule changes from "nothing may cost anything" to "a cost may be paid if it is stated,
measured and justified". That needs a machine that measures every change and makes a cost
impossible to pay silently.

Measured on this machine (x86-64, valgrind 3.22), the instruction counts are stable enough to
gate on:

| measurement | run-to-run spread |
|---|---:|
| start-up, `App::start` → first frame (stopwatch, clock, gallery) | ≤ 0.003% |
| a VM-heavy program (`bench/general/records`, VM and tree-walker) | ≤ 0.001% |
| a kernel with the JIT (`k6_sieve`, N = 10⁶; JIT, VM, walker) | ≤ 0.007% |
| an event, `App::send` → `on_frame` (median of the later cycles) | ≤ 0.1% |
| an event's tail, `on_frame` → the loop's next wait | up to 12% (thread timing) |

One more source of movement is not noise but is not the change either: the measured build has
16 codegen units, and an edit in one module can move a generic's instantiation into another unit
and change its inlining. Measured: std's text deflated (no change to the view code) made a gallery
tab switch 0.14% dearer because `BTreeSet<String>::insert` was compiled differently.

## Decision

### D1. What CI measures, each with a correctness check beside it

| group | what | number gated | correctness check |
|---|---|---|---|
| start-up | stopwatch, clock, gallery embedded (`embed-bench --exit-at-first-frame`) | Ir, `App::start` → first `on_frame` | sha-256 of the first frame's bytes |
| events | stopwatch (start, lap, stop, reset), gallery (three tab switches), 4 cycles | Ir per message, `send` → `on_frame`, median of cycles 2–4 | sha-256 of every frame's bytes |
| stop | `App::stop` after the events | Ir, last wait → end | `Exit::Stopped` |
| idle | stopwatch idle 8 s (no timer); clock 8 s (`ui.every(1000)`) | stopwatch: loop wake-ups, must be 0; clock: Ir per timer round | clock: wake-ups within 7–9 |
| memory | DHAT, system-allocator host: start, and start + 100 events | total bytes, total blocks, peak (t-gmax) bytes; per event bytes and blocks | the frames' hash, as above |
| VM-heavy code | `bench/general`: 9 programs and 5 from `examples/`, on the JIT, the VM and the tree-walker | Ir per program per engine | sha-256 of stdout, equal on the three engines and to the baseline's |
| kernels | `bench/kernels` k1–k9 at a reduced N (≈ 0.5 s of callgrind each), three engines | Ir per kernel per engine | the kernel's anchor output, as `run.sh --verify` checks it |

A correctness failure fails the job whatever the numbers say: a benchmark that computes
something else measures nothing (`bench/kernels/README.md`, rule 1).

Wall-clock (first frame in a fresh process, event latency, each program's time) and RSS are
measured too and printed beside the counts, marked information. They are never gated: shared
runners are too noisy for them.

### D2. Instruction counts from callgrind, on the bench profile

Every gated number is callgrind's `Ir` or DHAT's byte and block counts: deterministic, and
independent of how loaded the runner is. The measured build is `bench/embed/profile.toml`
(`embedbench`: opt-level 3, no LTO, 16 codegen units, symbols kept so callgrind's dump points
name functions), one cargo invocation for the hosts and `helix`, so both link the same library.
It is not the shipped build (fat LTO, one codegen unit), which takes ~20 minutes to link; the
gate is about changes, and a change that costs in one profile costs in the other.

### D3. The same numbers on any runner

GitHub's runners are not one CPU. Three things decide which code paths a process takes on a CPU,
and each is pinned:

- **AVX-512** is hidden by valgrind itself, so code that dispatches on it (glibc's string
  functions, zlib-rs, Cranelift's host ISA flags) takes the AVX2 path on every runner.
- **glibc's size thresholds** (`rep movsb`, non-temporal stores) are derived from the cache
  sizes the CPU reports; `GLIBC_TUNABLES` fixes them for every measured process.
- **The CPU's identity** (vendor, family, model, the flags valgrind exposes) is recorded with
  every run as a fingerprint.

If a gated number still crosses its fail threshold, the job does not fail yet: it builds the
pull request's merge base on the same runner and measures it (an A/B, as every measurement in
`bench/embed/RESULTS.md` was made), and fails only if the A/B crosses too. The A/B also tells the
author the exact cost of their change. It runs only when something crosses, so a green run pays
for one build. A report is marked with whether the runner's fingerprint is the baseline's.

### D4. Two thresholds per number: fail and report

| group | report at | fail at |
|---|---:|---:|
| start-up, VM-heavy code, kernels, stop | 0.3% | 1% |
| events (`send` → `on_frame`) | 0.3% | 1% |
| memory totals (bytes, blocks) | 0.3% | 1% |
| peak (t-gmax) | 0.5% | 2% |
| idle stopwatch wake-ups | — | any (must be 0) |
| clock timer round | 0.5% | 2% |

The report threshold sits above the measured noise and above the codegen-unit movement seen
(0.14%); the fail threshold well below the 5% that must never pass silently. Both are in the
baseline file, per number, so a noisier measurement can have wider ones, written down.

**Improvements past the fail threshold fail too**, with "lower the baseline": a baseline left
above the truth would let a later regression spend the slack unseen. (This makes a faster commit
update the file in the same commit, which is also how its gain gets recorded.)

### D5. The baseline lives in the repository, and every change to it says why

`bench/perf/baseline.tsv`, one line per number, so a diff shows exactly which numbers a commit
moved:

```
# metric                          value        report  fail  check                why
startup/stopwatch                 154889026    0.3     1     sha256:9b76dc…      std's text deflated (ADR 0070 amendment): −1.1%
events/gallery/tab:about          33008159     0.3     1     sha256:4e01ab…      initial
```

CI compares each measured number with the file **in the pull request's own tree**. A number past
its fail threshold fails the job unless that commit changed the line, and a changed line must
carry a new, non-empty `why` (checked against the merge base's file: the same `why` with a new
value fails). So a cost can be paid, but never without a line in the diff that a reviewer reads.

`bench/perf/run.py --update --why "…"` measures locally and rewrites the lines past their report
threshold with the new values and that reason; `--update --only startup/gallery` limits it. The
numbers measured on a developer's machine land within the thresholds on CI's (D3); if not, CI's
own measured value is printed, ready to paste.

### D6. The CI job

One job, `perf`, on `ubuntu-latest` (4 vCPU), in `ci.yml`, beside the other blocking jobs and in
parallel with them:

1. Install valgrind; build `embedbench` (cached by `Swatinem/rust-cache`, as the other jobs).
2. `bench/perf/run.py --check` runs the suite four measurements at a time (callgrind runs one
   thread; the runner has four), writes every number, delta, wall time and fingerprint to the
   job summary, annotates a report as a warning and a failure as an error, and exits non-zero on
   a failure that survives D3's A/B.
3. Uploads the raw JSON as an artifact.

Budget: the build is the job's long pole (≈ 8 min cold, less cached); the measurements ≈ 9 min
of callgrind serially, ≈ 3 min four at a time. The `test` job already takes longer, so CI's wall
time does not grow. An A/B, when one runs, adds a second build and the crossing numbers' runs.

`bench/perf/run.py` is Python's standard library only, and reuses `bench/embed/run.py`'s
callgrind and DHAT code by importing it rather than copying it.

### D7. Shown to work before it gates

Before the job blocks, on a branch that does not land: a planted 5% regression in start-up (a
loop in `App::start` sized to 5% of the stopwatch's start) fails CI and names the number; a
planted 0.5% one passes with a warning naming the number; and a planted change of a frame's bytes
fails the correctness check. The three runs are linked from this ADR.

## Consequences

- A cost cannot land without a `why` in `bench/perf/baseline.tsv`, and the file's history is the
  record of what every change cost.
- An improvement also has to be written down, and is then protected.
- A change that only moves code between codegen units can cross 0.3% and be reported; it is
  information, not a failure.
- The suite measures the bench profile on x86-64 Linux. aarch64 (the phone) is not measured by
  CI; its numbers follow x86-64's in every A/B recorded so far, and `bench/embed size` covers its
  binary size by hand.

## Rejected

- **Gating on wall-clock time:** shared runners vary by tens of percent between runs; a 5%
  threshold would fail at random, a 30% one would catch nothing.
- **Measuring the merge base on every run (always A/B):** doubles the build on every push for a
  check the deterministic counts make unnecessary unless a number crosses (D3 keeps it for those).
- **`iai-callgrind` / `criterion` benches in Rust:** a new dependency and a second harness beside
  `bench/embed` and `bench/general`, which already measure the right things.
- **Only reporting, never failing:** the host-requests regression was reported in prose; a gate
  that cannot fail is how a 19.9% cost lands.
