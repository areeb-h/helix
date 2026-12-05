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
| `parallel` | the JIT's parallel path: k1 and k4 at 10× N, four threads | instructions over all threads | sha-256 of stdout |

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
0.5%), is turned off with `MIMALLOC_PURGE_DELAY=-1`. The runner's CPU is printed with every run.

### D5. Thresholds from the measured noise

Each number's noise is the spread (max − min, over the median) of six runs on two runners
(three each, `noise` mode, the same commit). A number **fails at 3× its group's largest
spread, and never under 0.05%**; it is **reported** above its own noise. Groups: start-up,
each app's events, stop, idle, memory, and the programs and kernels by engine.

⟨noise table⟩

### D6. The baseline, and the only reasons a number may go up

`bench/perf/baseline.tsv`, one line per number: metric, value, noise, fail, check, why. The job
compares each measured number with the file **in the commit's own tree**:

- past its fail threshold, **up or down**, the job fails. Faster fails too: the baseline is
  lowered in the same commit (`why` `faster: …`), so a later regression cannot spend the slack
  unseen, and the gain is recorded;
- a line the commit changed must say why, and the kind is checked against the change's
  direction (against the base's file: a pull request's merge base, a push's previous tip):
  up only with `fix:` (a correctness or security fix) or `untouched:` (movement the same-runner
  A/B shows comes from code the commit did not change); down with `faster:`; a new number
  `new:`. The same `why` with a new value fails. Nothing else lets a number go up;
- every accepted `why` is listed in the job summary, with the A/B beside an `untouched:` one.

Creep is caught: the baseline moves only in a commit that says why, so ten 0.01% steps fail at
the one that brings the total past the threshold.

### D7. The same-runner A/B

When a number crosses, or a line claims `untouched:`, the job builds the base (with this
commit's harness, so only the code differs) on the same runner, and measures base and head
interleaved, three rounds (`run.py ab`). The summary shows the medians, every round, and, for a
number that went up, the functions whose own cost moved most. That is the evidence an
`untouched:` claim must name; a crossing fails either way.

### D8. arm64

valgrind 3.22 on `ubuntu-24.04-arm` (Neoverse ⟨⟩) works: start-up, events, stop and idle are
measured as on x86-64, with D3's wrapped markers. ⟨arm64 numbers and noise⟩

### D9. The job

`perf.yml`, one job per architecture, beside the other workflows: build (D2), measure (four
callgrinds at a time), check, the A/B when needed, verdict. ⟨timings⟩

### D10. Shown to work

On branches that do not land, each a planted change on top of the gate's first green run:

⟨demo table⟩

## Consequences

- No number moves past its noise without a line in the diff that says why, and only two kinds of
  why let one go up. The file's history is the record of what every change did.
- An improvement has to be written down, and is then protected.
- A change that only moves code around can still cross; the A/B shows it, and the `untouched:`
  line names the functions.
- The JIT's numbers have wider thresholds than the VM's (⟨⟩): Cranelift's compile uses
  `RandomState` hash maps, whose order changes from run to run. Making that order fixed would
  narrow them.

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
