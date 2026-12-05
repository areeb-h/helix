# ADR 0079 — Performance gates in CI: no program gets slower unseen

- **Status:** Accepted — implemented (`bench/perf/`, `.github/workflows/perf.yml`)
- **Date:** 2026-12-05
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0071](0071-host-requests.md): host requests, reverted at `12132fe` because their std.ui
    code made every start 19.9% dearer. A hand-run `bench/embed` found it; nothing in CI would
    have.
  - [ADR 0069](0069-an-embeddable-runtime.md), [ADR 0070](0070-std-compiled-in-parse.md): the
    embedded path whose start-up and events are measured here (`bench/embed`).
  - [ADR 0016](0016-build-and-packaging.md): the release profile, whose code layout is measured.
  - `docs/road-to-1.0.md`, milestone 5 ("Predictable start-up"): benchmark gates in CI.

## Context

Helix's performance has been measured by hand: `bench/embed/run.py` (start-up, events, idle,
DHAT), `bench/general/run.sh` (VM-heavy code), `bench/kernels/run.sh` (numeric kernels). Each is
good; none runs unless someone runs it. Host requests cost every app 19.9% of its start, and
the only reason it was caught is that someone measured.

The rule is: **no program may get slower**, and a stated cost is not a reason. Two kinds of
change may still move a number up: a correctness or security fix, and movement that a
same-machine A/B shows comes from code the commit did not touch. That needs a machine that
measures every change, on the code as it ships, finely enough to see a 0.1% start-up cost.

## Decision

### D1. What CI measures, each with a correctness check beside it

| group | what | number gated | correctness check |
|---|---|---|---|
| `startup` | stopwatch, clock, gallery, embedded (`embed-bench --exit-at-first-frame`) | instructions from the host's call of `App::start` to the first frame | sha-256 of the first frame (the time apps' digits masked) |
| `events` | stopwatch (start, lap, stop, reset), gallery (three tab switches), 4 cycles | instructions per message, `send` → frame, median of cycles 2–4 | sha-256 of every frame |
| `stop` | `App::stop` after those events | instructions from the last frame to the end | the app stopped |
| `idle` | stopwatch (no timer) and clock (`ui.every(1000)`), 8 s each | stopwatch: the runtime thread's wake-ups, from the kernel's context-switch counts, exactly 0; clock: the cheapest timer round, frame to frame | clock: 6–12 wake-ups and ≥ 5 rounds |
| `memory` | DHAT, system-allocator host: the start, and the start + ~100 events | total bytes, total blocks, peak bytes; per event bytes and blocks | the first frames' hash |
| `vm` | `bench/general`'s 9 programs and 5 from `examples/`, on the JIT, the VM and the tree-walker | instructions per program per engine | sha-256 of stdout |
| `kernels` | `bench/kernels` k1–k9 at a reduced N (stdin), three engines | instructions per kernel per engine | sha-256 of stdout |
| `parallel` | the JIT's parallel path: k1 (10× the work) and k4 (100×), four threads | instructions over all threads | sha-256 of stdout |

A wrong check fails the job whatever the numbers say: a benchmark that computes something else
measures nothing. Wall time is never gated: shared runners vary by tens of percent.

x86-64 (`ubuntu-latest`) measures every group. **arm64** (`ubuntu-24.04-arm`, what phones are)
measures `startup`, `events` (with `stop`) and `idle`, under valgrind as x86-64 does, with
baseline lines of its own (`aarch64/...`) and the same rules (D8).

### D2. The shipped layout: fat LTO, one codegen unit

The measured build is `bench/perf/profile.toml`'s `perfgate`: the release profile (opt-level 3,
fat LTO, `codegen-units = 1`, `panic = "abort"`) with symbols kept, so callgrind can name the
cut points and the functions. The release profile itself is unchanged. Two cargo invocations,
run at once: the embedding hosts, which link the library as a phone does
(`default-features = false` + `mobile`), and the `helix` executable with its default features,
as `cargo build --release` makes it. One invocation would unify the library's features: the
first version of this gate did, and its `jit` numbers were the VM's to 0.01% (the executable had
no JIT). `measure` now refuses a `helix` whose `has_feature("jit")` is not true.

Measured build times on the runners (four runs each; the dependencies cached by
`rust-cache`, Helix and the hosts always built):

| runner | hosts, then helix (one after the other) | hosts and helix at once |
|---|---:|---:|
| x86-64 (`ubuntu-latest`) | 275 s + 368 s = 643 s | 187–238 s |
| arm64 (`ubuntu-24.04-arm`) | 240 s + 312 s = 552 s | 128–206 s |

That is within CI's budget, so thin LTO was not needed: the gate measures exactly the layout
that ships. Measuring the layout matters: with 16 codegen units an edit that did not touch the
view code made a gallery tab switch 0.14% dearer (`BTreeSet<String>::insert` compiled into
another unit); measured at one codegen unit the same change was 0.012–0.017% cheaper.

### D3. Where callgrind cuts: the host's own markers, each behind a frame

Fat LTO inlines the library's `App::start`, its frame closure and the loop's `Link::wait` into
their callers, so a dump point on them never fires. The cuts are the measuring host's own
functions (`bench/embed/host/src/bench.rs`): `mark_start` before `App::start`, `mark_frame`
first in the frame callback, `mark_send` before `App::send`, never inlined, each counting into a
static of its own so no two fold into one address (`run.py` checks with `nm`).

Each marker is called through a function with a stack frame (`at_start`, `at_frame`,
`at_send`). callgrind's `--dump-before` fires only when a function is entered with no call of
it open; on arm64 it left the leaf `mark_send` open in the host's event loop, which never
returns, and cut 1 of 16 sends. A 40-line program reproduced it on the arm64 runner (one of
three markers, depending on how the loop was laid out; never on x86-64). When the wrapper
returns, the stack pointer rises above the marker's and callgrind closes it, whatever it made of
the marker's own return; every send is cut since.

The stopwatch's idle wake-ups come from the kernel (`/proc/<pid>/task/*/status`, outside
valgrind), because the loop's wait is inlined and has no symbol to count.

### D4. The same numbers on any runner

GitHub's runners are not one CPU. **AVX-512** is hidden by valgrind, so code that dispatches on
it takes the AVX2 paths everywhere. **glibc's copy thresholds**, derived from the cache sizes a
CPU reports, are pinned with `GLIBC_TUNABLES`. **mimalloc's purging**, which happens after a
delay in wall time (so how much of it a run did depended on valgrind's speed: `stop` moved
0.5%), is turned off with `MIMALLOC_PURGE_DELAY=-1`. **The cache sizes** faer's GEMM reads
from `/sys` are bound to one fixed set in CI. **Worker threads**: the programs and kernels run
on one (`HELIX_THREADS=1`), since rayon's split points depend on stealing; the parallel path
has its own group. The runner's CPU and the cache sizes it reports are printed with every run.

### D5. Thresholds from the measured noise

Each number's noise is the spread (max − min, over the median) of six runs on two runners
(three each, `noise` mode, the same commit). A number **fails at 3× its group's largest
spread, and never under 0.05%**, and is **reported** (a warning and a line in the summary) when
it moves more than that spread. Groups: start-up, each app's events, stop, idle, memory, and
the programs and kernels by engine. (Reporting above each number's own spread was tried first:
six runs are too few to know one number's spread, and the first green run warned about seven
numbers that had moved by less than their group's.)

Measured at `7ba2b15` (main `a1b2e7c` plus the gate), x86-64 on AMD EPYC 7763 and 9V74
runners, arm64 on two Arm runners (CPU parts `0xd49`, `0xd84`). Earlier runs on an Intel
Xeon 8573C runner are what found the GEMM's cache dependence (D4).

| group | numbers | largest spread (which) | fails at |
|---|---:|---:|---:|
| `startup` | 3 | 0.0129% (clock) | 0.050% |
| `events/gallery` | 3 | 0.0198% (tab:about) | 0.059% |
| `events/stopwatch` | 4 | 0.0620% (lap) | 0.186% |
| `stop` | 2 | 0.0074% (gallery) | 0.050% |
| `idle` | 2 | 0.0451% (clock round); wake-ups exactly 0 | 0.135%; exact |
| `memory` | 12 | 0.0314% (gallery events peak) | 0.094% |
| `vm/*/jit` | 14 | 0.0575% (match) | 0.173% |
| `vm/*/vm` | 14 | 0.0454% (match) | 0.136% |
| `vm/*/walker` | 14 | 0.2068% (lockout_model) | 0.620% |
| `kernel/*/jit` | 9 | 0.1693% (k3_basel) | 0.508% |
| `kernel/*/vm` | 9 | 0.0882% (k8_matmul) | 0.265% |
| `kernel/*/walker` | 9 | 0.0409% (k8_matmul) | 0.123% |
| `parallel/*/jit` | 2 | 0.1159% (k1_dot, 8 runs) | 0.348% |
| `aarch64/startup` | 3 | 0.0163% (clock) | 0.050% |
| `aarch64/events/gallery` | 3 | 0.0004% | 0.050% |
| `aarch64/events/stopwatch` | 4 | 0.0104% (stop) | 0.050% |
| `aarch64/stop` | 2 | 0.0223% (stopwatch) | 0.067% |
| `aarch64/idle` | 2 | 0.0029% (clock round); wake-ups exactly 0 | 0.050%; exact |

Start-up fails at 0.05% on both architectures: 71 k instructions of the stopwatch's 141.9 M on
x86-64. What was found and fixed on the way to these numbers, each a source of movement that
was not the code:

| movement | cause | fixed by |
|---|---|---|
| `kernel/k8_matmul` 1.2–2.5% between an Intel and an AMD runner, every engine | faer's GEMM sizes its blocking from `/sys/devices/system/cpu/*/cache` | CI binds a fixed copy over each CPU's (`bench/perf/pin-caches.sh`) |
| `stop/*` 0.19–0.49% | mimalloc purges freed memory after a wall-time delay | `MIMALLOC_PURGE_DELAY=-1` |
| JIT kernels 0.24–0.50% (k1, k4) | rayon's split points depend on which thread steals what | the programs run on one worker thread (`HELIX_THREADS=1`); the parallel path is measured on its own (`parallel`) |
| the clock's timer round 8.2% | a round the timer reached late carries an extra wake-up | the cheapest round, not the median |
| `jit` equal to `vm` to 0.01% | the executable had no JIT (D2) | the executable built on its own, and checked |

What is left is the order of `RandomState` hash maps, which differs in every process: the
walker's `memcmp` work in `lockout_model` and `gallery`, and Cranelift's compile in the JIT
kernels, move by up to 0.21% and 0.17%. Those groups' thresholds are the widest. A fixed hash
order in those two places would narrow them; that is a change to Helix, not to the gate, and is
proposed separately.

### D6. The baseline, and the only reasons a number may go up

`bench/perf/baseline.tsv`, one line per number: metric, value, noise, fail, check, why. The job
compares each measured number with the file **in the commit's own tree**:

- past its fail threshold, **up or down**, the job fails. Faster fails too: the baseline is
  lowered in the same commit (`why` `faster: …`), so a later regression cannot spend the slack
  unseen, and the gain is recorded;
- a line the commit changed must say why, and the kind is checked against the change's
  direction (against the base's file: a pull request's merge base, a push's previous tip):
  up only with `fix:` (a correctness or security fix); down with `faster:`; a new number
  `new:`. The same `why` with a new value fails. Nothing else lets a number go up. In
  particular there is no reason of the kind "the movement is in code this commit did not
  change": the gated build is the layout that ships (fat LTO, one codegen unit), and
  instruction counts do not move with alignment, so a number that rose in it is instructions
  every user's device now runs, whichever function they landed in. A change that shifts
  inlining elsewhere is fixed in the code (an inlining hint, a cold path split out) until the
  number is back;
- every accepted `why` is listed in the job summary.

Creep is caught: the baseline moves only in a commit that says why, so ten 0.01% steps fail at
the one that brings the total past the threshold.

### D7. The same-runner A/B

When a number crosses, the job builds the base (with this
commit's harness, so only the code differs) on the same runner, and measures base and head
interleaved, three rounds (`run.py ab`). The summary shows the medians, every round, and, for a
number that went up, the functions whose own cost moved most (the 0.1% demonstration's A/B
named the planted loop: +142,223 instructions in `embed_bench::bench::run`, where `App::start`
is inlined), which is where the fix starts.

The A/B's three head rounds also settle a crossing: the number fails if the median of its four
measurements on that runner (the gate's and the three) is past its threshold (`run.py
verdict`). A cost in the code is in every round. A single outlying measurement is not, and was
seen twice in about 30 jobs: the arm64 stopwatch's lap 0.117% (510 instructions) under its
baseline in the gate's measurement, after six noise runs that were all exactly on it, and exactly
on it again in the three A/B rounds that followed; and once the x86-64 gallery's start, +0.063%
in the gate and +0.030% in all three rounds. `verdict` passes both, with a warning. Any other
failure (a check, a missing number, a baseline line) fails at once.

### D8. arm64

valgrind 3.22 on `ubuntu-24.04-arm` works: start-up, events, stop and idle are measured as on
x86-64, with D3's wrapped markers, and are as stable or more (start-up ≤ 0.016%, events
≤ 0.010%, the clock's round 0.003%). The stopwatch starts in 130.9 M instructions there (141.9 M
on x86-64), the gallery in 398.3 M (412.4 M). A measurement takes 3–4 minutes (x86-64, with
every group: 2.5–3.5). The VM-heavy programs and kernels are not measured on arm64: the same
code, and the JIT's arm64 back end is exercised by the `JIT on macOS arm64` CI job; they could
be added at about 8 more minutes per run.

### D9. The job

`perf.yml`, one job per architecture, on pushes to main, pull requests and by hand (`mode:
noise` measures every number N times, as D5's table was made): build (D2), measure (four
callgrinds at a time), check, and when something crossed, the A/B and the verdict.

| | x86-64 | arm64 |
|---|---:|---:|
| build, hosts and helix at once (dependencies cached) | 187–238 s | 128–206 s |
| measure | 158–164 s (97 numbers) | 231–232 s (14 numbers) |
| whole job, nothing crossing | 407–476 s | 391–467 s |
| whole job, with an A/B (a second, uncached build and 3×2 rounds) | 1051–1395 s | 982–2454 s |

A green run costs about 7–8 minutes per architecture, in parallel, under CI's longest jobs
(15 minutes); a crossing 17–23 minutes, and up to 41 on arm64 on a branch with no cache yet
(GitHub's caches are per branch, read from the default branch too; the job's limit is 60).
Green runs: [47529713154][g1] (the baseline's commit,
`008ad24`), [47532491701][g2] (`5191054`, under the demonstrations) and [47536199049][g3]
(`307c2d4`, with `verdict`: x86-64 383 s, arm64 349 s).

[g1]: https://github.com/areeb-h/helix/actions/runs/47529713154
[g2]: https://github.com/areeb-h/helix/actions/runs/47532491701
[g3]: https://github.com/areeb-h/helix/actions/runs/47536199049

### D10. Shown to work

On branches that do not land (`claude/perf-demo-*`), each one change on top of `5191054`,
dispatched with that commit as the base. The start-up plant is a loop at the top of
`App::start`, sized for the x86-64 stopwatch (4 instructions a round there, about 6 on arm64).

| plant | x86-64 | arm64 | run |
|---|---|---|---|
| 5% of the stopwatch's start | **fails**: stopwatch +4.999%, clock +5.182%, gallery +1.721% | **fails**: +8.133%, +8.441%, +2.671% | [47532517157](https://github.com/areeb-h/helix/actions/runs/47532517157) |
| 0.5% | **fails**: +0.495%, +0.515%, +0.170% | **fails**: +0.805%, +0.854%, +0.270% | [47532519434](https://github.com/areeb-h/helix/actions/runs/47532519434) |
| 0.1% | **fails**: stopwatch +0.110%, clock +0.115%; gallery +0.036% reported | **fails**: +0.151%, +0.163%; gallery +0.049% reported | [47532521651](https://github.com/areeb-h/helix/actions/runs/47532521651) |
| 0.03% | passes, **reported**: stopwatch +0.028%, clock +0.037% | **fails**: +0.051%, +0.050% (the loop costs more there), and the outlier of D7 | [47532523792](https://github.com/areeb-h/helix/actions/runs/47532523792) |
| every frame one byte longer | **fails** the check: every start-up, event and memory number; the clock's round +0.203% | **fails** the check: every start-up and event number; the round +0.183% | [47532525867](https://github.com/areeb-h/helix/actions/runs/47532525867) |

These ran before `verdict` existed (each crossing then failed at once). Run again on the final
commit (`307c2d4`), with `verdict`: the 0.1% plant [47536208075][d1] **fails** on both (median of
four: x86-64 stopwatch +0.102%, clock +0.104%; arm64 +0.155%, +0.166%), passing as outliers the
x86-64 gallery's +0.063% and the arm64 lap's −0.117% of D7; the 0.03% plant
[47536210130][d2] passes on x86-64 with warnings (+0.031%, +0.047%) and **fails** on arm64 (the
clock's median of four +0.057%).

[d1]: https://github.com/areeb-h/helix/actions/runs/47536208075
[d2]: https://github.com/areeb-h/helix/actions/runs/47536210130

## Consequences

- No number moves past its threshold without a line in the diff that says why, and only a
  correctness or security fix lets one go up; a move above the noise but within the threshold is
  shown as a warning, and since the baseline does not move with it, creep still fails. The
  file's history is the record of what every change did.
- An improvement has to be written down, and is then protected.
- A change that only moves code around can still cross, and must then be made free before it
  lands; the A/B names the functions whose cost moved.
- The widest thresholds are the walker's programs (0.62%) and the JIT's kernels (0.51%),
  because of hash-map order (D5); everything an app does on a phone (start-up, events, stop,
  idle, memory) fails at 0.05–0.19%.

### What is and is not covered

Covered: the embedded app's start, events, stop, idle and allocations on x86-64 and arm64; 14
programs and 9 kernels on three engines, single-threaded; the JIT's parallel path (k1, k4) with
four threads; a correctness hash beside every number.

Not covered: wall time and RSS (shared runners); arm64 for programs and kernels; the parallel
path on the VM and the walker (it has none) or for kernels other than k1 and k4 (no other
kernel's count moves with threads); `helix check`, the language server, the web renderer and
the Android renderer; programs other than these. A cost there is not seen until a number is
added, which is a baseline line with `new:`.

## Rejected

- **Gating on wall-clock time:** shared runners vary by tens of percent between runs.
- **The 16-codegen-unit bench profile:** builds faster, but measures a layout that does not
  ship, and moves by 0.14% when unrelated code moves between units.
- **Thin LTO:** not needed; fat LTO fits CI's time.
- **Round thresholds (0.3% report, 1% fail):** would let a 0.5% start-up cost through; the
  measured noise allows 0.05%.
- **Accepting any stated cost:** a cost with a reason is still a slower program.
- **`iai-callgrind` / `criterion`:** a new dependency and a second harness beside `bench/embed`
  and `bench/general`, which already measure the right things.
