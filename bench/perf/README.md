# The performance gate

CI's `perf` job ([ADR 0079](../../docs/adr/0079-performance-gates-in-ci.md)) measures what ships
and holds every number to `baseline.tsv`. Nothing in it is wall time: every gated number is a
callgrind instruction count, a DHAT allocation total or a kernel's count of wake-ups, which do
not depend on how busy the runner is.

| group | what | gated | beside it |
|---|---|---|---|
| `startup` | stopwatch, clock, gallery, embedded | instructions from the host's `App::start` to the first frame | the first frame's hash |
| `events` | stopwatch (start, lap, stop, reset), gallery (three tabs), 4 cycles | instructions from `send` to the frame, median of cycles 2–4 | every frame's hash |
| `stop` (in `events`) | `App::stop` after them | instructions to the end | stopped |
| `idle` | stopwatch and clock, 8 s each | the stopwatch's wake-ups (exactly 0); the clock's cheapest timer round | the clock woke 6–12 times |
| `memory` | DHAT on the system allocator | bytes, blocks, peak: the start, and per event | the frames' hash |
| `check` | the front end of the stopwatch, the gallery, `files` and rust-mobile's starter (`bench/embed/apps/starter`): the load, check, fold and compile a run does (`helix jit-explain`) | instructions in the check, the fold, and the rewrite and compile, each cut at its function; each app's three are a noise group of their own, as each app's events are | the diagnostics (`helix check --json`) and the kernel sites offered the JIT |
| `vm` | `bench/general` and 5 of `examples/`, on the JIT, the VM and the tree-walker | instructions per program per engine | stdout's hash |
| `kernels` | `bench/kernels` k1–k9 at a reduced N, three engines | the same | stdout's hash |
| `parallel` | the JIT's parallel path: k1 and k4, larger, four threads | instructions over all threads | stdout's hash |

x86-64 measures every group; arm64 (what phones are) `startup`, `events` and `idle`, with lines
of its own (`aarch64/...`).

What would otherwise change from run to run or runner to runner is fixed: glibc's copy
thresholds (`GLIBC_TUNABLES`), mimalloc's purging (off), the programs' worker threads (one,
except in `parallel`), and, in CI, the cache sizes faer's GEMM reads from `/sys`
(`pin-caches.sh`).

## Running it

```bash
python3 bench/perf/run.py build                  # the shipped layout: fat LTO, one codegen unit
python3 bench/perf/run.py measure --out perf.json   # every group, four callgrinds at a time
python3 bench/perf/run.py check --results perf.json # against baseline.tsv, as CI does
python3 bench/perf/run.py ab --bin-dirs A,B --names base,head --group startup,events --runs 3
python3 bench/perf/run.py noise --runs 3         # each number's run-to-run spread
```

Builds take the shared lock on a shared machine. Numbers measured on another CPU can differ
from CI's; CI prints its own, and the A/B on one machine is what tells a change from a CPU.

## When a number moves

A number past its `fail` threshold fails the job, in either direction. The fix is to the code,
not to the file, unless the change is one of these, named first in the line's `why`:

- `faster:` a number went down. Lower the baseline in the same commit, so the gain is kept.
- `fix:` a correctness or security fix that costs. Say what it fixes.
- `new:` a number measured for the first time.

```bash
python3 bench/perf/run.py update --results perf.json --why "faster: …" --only startup/gallery
```

`update` rewrites the named lines (value and check; `fail` stays 3x the group's measured
spread, never under 0.05%). Every accepted `why` is listed in the job summary. A number that
moved more than its group's noise but less than its threshold is reported there too, as a
warning.
