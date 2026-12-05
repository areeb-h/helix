# ADR 0074 — Interruption and budgets

- **Status:** Accepted — implemented (2026-12-04: `App::stop` ends a running `update`; `helix run
  --timeout`, `--steps` and `--count-steps`; `within(limits, f)`; the same limits and the same
  step counts on the tree-walker, the VM and the JIT). See "As implemented".
- **Date:** 2026-12-04
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0024](0024-total-runtime-no-host-panics.md): a limit is an error, never a crash.
  - [ADR 0069](0069-an-embeddable-runtime.md): the embedded runtime, its one thread, `stop`, and
    the process-state audit (`HERE` is a row of it).
  - [ADR 0066](0066-for-loops.md): a `for` loop is a `reduce`, so it is a comprehension stage.
  - [road-to-1.0.md](../road-to-1.0.md), v0.17 "Interruption and budgets"; web plan W5
    (per-request limits, later).

## Context

Nothing could stop a Helix evaluation from outside. `App::stop` waited for the `update` in hand,
so an `update` that looped forever hung the host's thread that called it; `helix run` had no
deadline; a sandboxed snippet could not be given a budget. The road map asked for a stop, a
deadline and a budget on all three engines, each ending the evaluation with an ordinary error.

Two constraints shaped the design:

- **Free when unused.** An app runs with the stop always available (any host may call it), so
  the stop's cost is paid by every event of every app. It had to be zero within measurement:
  ±0.1% per event and at start-up, and no command-line benchmark slower.
- **Not evadable.** A limit that `try` catches, that a builtin waits through, or that the JIT's
  native code runs past is a hole, not a limitation to document.

A first design counted *steps* for everything (a decrement and a branch at each call and each
comprehension element, with the clock and a cancel flag read every so many steps). It worked on
all three engines with exact parity, but cost +0.3–0.6% per embedded event and up to +2% on the
language benchmarks with no limit set: the count is on the hottest paths there are.

## Decision

**D1. Stops and deadlines are a trip wire, not a count.** Helix has no `while`: a program runs
forever only through calls and tail calls, and a comprehension over a huge range is finite but
long. Every engine already compares the call depth with a ceiling (`MAX_CALL_DEPTH`, 20 000)
where a function is entered. That ceiling becomes a per-runtime `Wire`: an `AtomicUsize` read
`Relaxed` — a plain load on x86-64 and arm64, compared where the constant was. To stop, the
stopper records why (stop or deadline) and stores 0. The next entry fails the comparison it
always made and takes the slow path it always had, which asks the wire why and raises that
error, or the recursion error when the wire stands. No new branch on the hot path; nothing
counted; no clock read in the evaluator.

The places that loop without entering a function compare with the same ceiling where they
already decide something:

- **a tail call's hop** (the VM's frame-reusing jump, the walker's trampoline): the depth is
  never above the ceiling unless the ceiling fell, so `depth > ceiling` is the whole check;
- **a comprehension stage**: every 4096 elements (the VM's stage carries the end of its current
  chunk, so the per-element test is the `idx < end` it already made; the chunk's end is out of
  line), and as each stage ends, so that many short stages nested inside each other are seen too;
- **native code** compiled while a wire is armed loads the ceiling (an atomic load, which
  Cranelift cannot hoist out of the loop) at each loop head and returns when it is 0; code
  compiled for a run with no wire is unchanged;
- **builtins that wait** (`sleep`, `read_int`, `lock_file`, `http_*` and stream reads, `run`,
  a server's `wait` and `accept`) wait on the evaluation's own thread, in slices of at most
  10 ms (or until the deadline), and look at the wire between them: a wait starts no thread.
  **Loops of our own** that run long (`primes`, `lll`) look at the wire about once a
  millisecond of their work. **A library call** that cannot look (a matrix product,
  determinant, inverse or solve, in faer) runs on a worker the evaluation's thread waits for,
  watching the wire, only above 2²⁸ multiply-adds. The worker is started once per runtime
  thread and reused, not started per call; handing a call over and taking its answer back
  costs 2 to 4 µs, and up to 60 µs on a loaded machine (starting and joining a thread instead
  cost 45 µs to 1.2 ms in the same runs). At the threshold that is 0.1% (up to 2% loaded) of the
  quickest such call (a matrix product, 3 ms at n = 645 on several cores), and 0.05% (up to
  0.7%) of a determinant (8 ms); wall time with and without the worker is the same within its
  noise there (±3% for the minimum of 31 calls). Below the threshold a stop waits for the call: 16 ms at most on this machine
  (an inverse or a solve at n = 645), a few times that on a phone's core. The threshold is
  that trade: a lower one would hear a stop sooner and cost more of each call, a higher one
  (2³⁰, under 0.1% everywhere) would keep a stop waiting over 100 ms.

**D2. Who trips it.** `App::stop` trips the runtime's wire from the host's thread, then joins
the runtime's thread. `helix run --timeout <dur>` starts a watchdog thread (`helix-deadline`) that
trips the wire at the deadline and ends with the run; the command line may start threads. An
embedded runtime starts no watchdog (ADR 0069): a host gives an `update` a deadline by calling `stop`
from its own timer. Per-event limits inside `ui.app` are deferred (no change to std.ui).

**D3. Step budgets stay counted, and opt-in.** `--steps <n>`, `--count-steps` and
`within({steps, ms}, f)` need a count, so they keep one: a step is one entry into a function's
body (a call, by any route, or a tail call's hop) or one element entering one stage of a
comprehension. Never an instruction: the three engines count the same number for the same
program, so a budget trips at the same point everywhere, and a replay trips where the recording
did. A run that asks for a count runs the VM's counted instance; one that does not runs the
uncounted one, which compares with the wire and nothing else. (One VM loop for both, the count
taken on the wire's slow path, saved 85 KB but cost the uncounted loop 0.4 to 1.5% on the
command-line benchmarks: its register allocation. The walker has one loop: a stage looks at a
mask of the element's index, 4095 uncounted and 0 counted, which costs it nothing.) A
`within` with `ms` reads the clock from its counted instance, about once a millisecond.

**D4. A limit is an ordinary error that no `try` catches.** A tripped wire's error (`the host
stopped this app`, or `the program ran past its deadline (--timeout 2s)`) and a step limit's
error end the run like any error: a message, a hint, exit status 1, `Exit::Stopped` for an
embedded app the host stopped. `try` and every `within` pass a limit that is not their own
through: the wire's always, an enclosing `within`'s to that `within`. `within` answers its own
limit, and any other error of its work, as `try` does: `{ok: false, error}`.

**D5. The state is the runtime's.** The wire is an `Arc` the runtime owns (`App` holds it; the
command line makes one per run). One `thread_local!`, `HERE` in `src/limits.rs`, carries what
code that is not handed the wire or the budget needs: the next run's request, the running
budget, the armed wire. It is a row of ADR 0069's audit.

## Consequences

- An `update` that never ends no longer hangs `stop`: the stop lands at the next call, hop or
  chunk, or within 10 ms of a wait.
- With no limit set, nothing is counted and no clock is read; an event and a start-up cost what
  they did before (see "As implemented" for the measurements).
- Under `--timeout`, native loops load the ceiling once per iteration: the cost of a limit is
  paid only when one is set.
- A step count is part of what a recording can rely on: the same on every engine.
- An embedded app that has run a matrix computation above 2²⁸ multiply-adds keeps one worker
  (`helix-blocking`) for the next, until its runtime's thread ends. A stop during one leaves
  the worker to finish it; it holds only its own inputs and its answer is dropped (ADR 0069,
  "Detached threads"). Nothing else starts a thread for a stop to be heard: a
  request, a stream's read, a child process's output and a long loop of our own are all waited
  on, or run, by the evaluation's own thread.

## Alternatives considered

- **Count steps for stops and deadlines too** (the first implementation): exact, simple, and
  +0.3% per event with nothing set. Rejected for the cost, which every app would pay.
- **Poll a flag at backward jumps and calls** (the road map's sketch): a new load and branch at
  each, the same cost class as counting; and Helix has no backward jumps outside comprehensions.
- **Signals or patching native code** to interrupt: per-platform, not portable to Android's
  threads, and impossible without `unsafe`.
- **A watchdog thread in the embedded runtime:** ADR 0069 keeps the runtime to its one thread;
  the host already has timers.

## As implemented

- **D1.** `limits::Wire { ceiling: AtomicUsize, why: AtomicU8, deadline, armed }`. `trip` sets
  `why` (first reason stands) with `Release` before storing the 0; the slow paths
  (`past_ceiling`, `past_ceiling_of`, both `#[cold]`) fence `Acquire` and read it. A run with
  nothing asked compares against an unarmed wire of its own, which nothing can trip.
  - *VM* (`src/vm.rs`): `exec_in::<L, N>` has three instances: `L` counted (a budget), `N` with
    native code compiled to stop at the wire (builds with the JIT only; the phone build has
    two), and the plain one. Each frame push compares `frames.len() > ceiling.load(Relaxed)`;
    the tail-call reuse path compares the frame index. `CompSource` carries `lim`, the end of
    the chunk; `next_chunk_array`/`next_chunk_range` are out of line. On any error, a tripped
    wire's error replaces it before handler routing, so a `try` in the program never sees it.
  - *Walker* (`src/interp.rs`, `comprehensions.rs`): the entry check and the trampoline's hop
    compare `self.depth` with the ceiling; a stage looks every `look_every + 1` elements
    (`i & look_every == look_every`: 4095, or 0 when the run counts) through `look`, which takes
    the step under a budget and is `wire_check` otherwise, and an uncounted stage looks as it
    ends.
  - *JIT* (`src/jit/codegen.rs`): `Watched::{Fuel, Ceiling}`. Under a wire with no budget the
    poll is `atomic_load(I64, addr)` and `brif` (a plain load was hoisted out of the loop by
    Cranelift); parallel kernels stay parallel, since the ceiling is shared. Under a budget the
    poll decrements the fuel as before. Embedded builds have no JIT (`mobile`); a host that
    builds one with the `jit` feature gets the ceiling poll in native loops, since its wire is
    always armed.
  - *Builtins* (`src/limits.rs`): `wait_for`, `next_slice`, `Looks`, `or_limit`, `heavy`,
    `off_thread`, `stdin_line`, `sleep`, `clamp_ms`, `before_wait`, `after_blocking`.
    - HTTP (`src/http/wait.rs`): every agent is built with `Agent::with_parts` from a connector
      chain of our TCP connector and ureq's rustls one, and ureq's resolver. The connect (on Unix
      a non-blocking `connect` and a `poll` for writable), each read and each write wait at most
      `next_slice()` at a time, which is the whole timeout when nothing can interrupt (one
      blocking call, as ureq's own transport makes it) and a slice of 10 ms when something can;
      a tripped limit is the transport's error, and the builtin raises the limit's own
      (`or_limit`). An address written as one is not looked up. A name's lookup is the system
      resolver's, on this thread, as before (its own timeout bounds it); under a request's total
      deadline ureq times it on a thread of its own, as it always has. No thread, and no copy of
      the cookie jar: the jar is used where it lives.
    - `stream.next()` is `BufReader::read_line` on that transport: a line the reader holds is
      read with no wait at all.
    - `primes` asks `Looks::go` every 2¹⁶ marks of a prime and every 2²⁰ numbers; `lll` and
      `lll_exact` each round and each row of a Gram-Schmidt pass. `Looks` holds a `Watch` only
      above 2²⁰ units of work and when something can interrupt, so a small call looks at
      nothing.
    - `run` (`subprocess::output_within_limits`) reads the child's pipes on this thread between
      `poll`s on Unix (two reader threads elsewhere) and kills the child at a limit.
    - `heavy` runs a faer matrix product, determinant, inverse or solve on the runtime
      thread's worker (`off_thread`, one non-generic `run_on_worker` for every answer type),
      started by the first such call and kept in `HERE`, only above 2²⁸ multiply-adds and only
      when something can interrupt it; a matrix-vector product is one pass
      over a matrix that already exists, like a sum, and stays on the thread.
- **D2.** `limits::watchdog` (a `Sender` whose drop ends the thread). `App::end` trips the wire,
  drops the link and unparks the runtime's thread (a `sleep` parks). `Runtime::finish` maps the
  wire's error to `Exit::Stopped`.
- **D3.** `limits::Budget`: `fuel` (steps left before the slow path), a stack of `Scope`s
  (scope 0 is `--steps`; one per open `within`), an adaptive interval for `within`'s clock. A program
  that names `within` and asked for no count is compiled again, counted, with a budget of no
  limit of its own (`budget_for_within`); each `within` brings its scope. Step parity: `tests/cli.rs` runs every limit program on the three
  engines and compares `--count-steps`; `scripts/engineparity.py` is unchanged and passes.
- **D4.** `within` is a builtin to the checker and the walker (`a_within` in
  `src/interp/builtins/mod.rs`); the VM compiles a direct call to `WithinBegin`/`WithinOk`, a
  scope kept beside its `try` handlers (`withins`). It must be called directly: a method call
  or a `within` passed as a value is refused, so every scope is seen when the program is
  compiled. Messages: `the program took more than its N steps (--steps)`, `the program ran
  past its deadline (--timeout T)`, `the host stopped this app`, and `within`'s
  `took more than N steps` / `ran past N ms`, each with a hint.
- **D5.** `HERE { request, active, wire }`, `install(budget, wire) -> Installed` (restores on
  drop), `armed_wire`, `wire_here`, `active`.

**Cost** (callgrind instructions, measured 2026-12-05 against `main` 12132fe with the condition
change of `claude/cond-inline` — `as_bool` and `tri` with their error out of line — so the
numbers are the wire's own; interleaved runs, two of each).

Embedded (`bench/embed/run.py`, `embedbench` profile, `mobile` features, no limit but the stop,
which is always armed; the mean of two runs; "spread" is the two runs' difference):

| | main | this | change | main's spread | this one's spread |
|---|---:|---:|---:|---:|---:|
| per event, stopwatch `start` | 491,892 | 494,884 | +0.61% | 0.010% | 1.12% |
| per event, stopwatch `lap` | 525,821 | 525,364 | −0.09% | 0.003% | 0.004% |
| per event, stopwatch `stop` | 536,096 | 535,559 | −0.10% | 0.010% | 0.043% |
| per event, stopwatch `reset` | 463,444 | 463,177 | −0.06% | 0.028% | 0.039% |
| per event, gallery `tab:preferences` | 34,598,176 | 34,594,894 | −0.009% | 0.000% | 0.004% |
| per event, gallery `tab:about` | 34,508,280 | 34,503,734 | −0.013% | 0.007% | 0.010% |
| per event, gallery `tab:account` | 34,453,446 | 34,444,868 | −0.025% | 0.001% | 0.013% |
| start-up, stopwatch | 156,555,116 | 156,495,483 | −0.038% | 0.004% | 0.000% |
| start-up, gallery | 456,366,660 | 455,584,390 | −0.17% | 0.002% | 0.000% |
| idle round, clock tick | 350,567 | 350,990 | +0.12% | 0.007% | 0.003% |

Stopwatch `start` is the first event and one of this branch's two runs spent 5,000 more
instructions after its frame; its send-to-frame part is 454,900 against 454,520 (+0.08%) in
both. The clock tick's +420 instructions a round are code moved between functions by inlining
(a class walk of the view, drop glue: function by function they cancel to within a few hundred
instructions), not a check of the wire, which the tick does not reach more often than an event
does; it is stated here as a cost of 0.12% on that app.

Command line (`gate` profile, with the JIT; "spread" is `main` against itself):

| benchmark | main | spread | this, no limit (2 runs) | `--timeout 1h` | `--steps 10¹¹` |
|---|---:|---:|---:|---:|---:|
| general/records | 554,227,046 | 0.000% | -1.34%, -1.34% | -1.33% | +2.83% |
| general/nested | 588,325,188 | 0.000% | -0.87%, -0.87% | -0.86% | +2.99% |
| general/strings | 349,108,151 | 0.002% | -1.32%, -1.32% | -1.31% | +1.45% |
| general/closures | 493,591,094 | 0.002% | -1.56%, -1.56% | -1.56% | +4.15% |
| general/match | 742,187,662 | 0.031% | -1.58%, -1.61% | -1.55% | +3.92% |
| general/dicts | 455,488,946 | 0.000% | -0.69%, -0.69% | -0.68% | +1.78% |
| general/methods | 825,301,568 | 0.000% | -0.72%, -0.72% | -0.71% | +2.19% |
| general/calls | 661,484,868 | 0.000% | -1.13%, -1.13% | -1.03% | +3.81% |
| general/app | 366,801,323 | 0.002% | -0.39%, -0.41% | +0.27% | +1.79% |
| gallery `--replay` | 1,333,045,514 | 0.001% | -0.27%, -0.28% | +0.07% | +1.95% |
| fib (JIT) | 4,993,590 | 0.002% | +0.05%, +0.06% | +0.93% | +0.64% |
| fib (VM) | 4,843,630 | 0.000% | +0.07%, +0.06% | +0.78% | +0.60% |
| fibf (JIT) | 5,199,090 | 0.014% | +0.18%, +0.24% | +0.93% | +2.24% |
| sum (JIT) | 192,753,458 | 0.002% | +0.00%, +0.00% | +20.85% | +41.69% |
| sum (VM) | 3,932,026,770 | 0.000% | -1.01%, -1.01% | -1.01% | +6.11% |
| k2 mandelbrot (JIT) | 58,689,211 | 0.011% | +0.01%, +0.02% | +20.18% | +92.80% |
| k2 mandelbrot (VM) | 266,719,326 | 0.001% | -1.12%, -1.12% | -1.08% | +3.56% |
| k3 basel (JIT) | 122,723,553 | 0.000% | +0.01%, +0.01% | +32.77% | +73.63% |
| k4 all pairs (JIT) | 25,203,246 | 0.032% | +0.00%, +0.17% | +39.85% | +90.66% |
| k5 monte carlo (JIT) | 233,461,548 | 0.000% | +0.00%, +0.00% | +8.77% | +23.08% |
| k6 sieve (`primes`) | 40,753,852 | 0.004% | -20.82%, -20.81% | -10.43% | -20.82% |
| k9 matmul (JIT) | 162,353,266 | 0.001% | -1.41%, -1.41% | +1.46% | +15.96% |
| fib(22), tree-walker | 155,962,367 | 0.001% | -0.15%, -0.15% | -0.12% | +0.48% |
| fib(22), VM | 4,831,548 | 0.006% | +0.04%, +0.03% | +0.96% | +0.43% |

With no limit, every benchmark that runs Helix code is equal or faster; the ones a few
thousandths slower are the five-million-instruction programs, where a larger binary's start-up
shows (`fibf` +9,000 to +12,000 instructions, `k4` +0.17% in one of two runs, inside `main`'s
own spread of 0.03% twice over). `k6` is faster because `primes` now marks its multiples in a
loop that also looks at the limits (the sieve's rewrite here, not the wire).

**Not yet within the release-layout gate.** Measured again on 2026-12-05 the way what ships is
built (ADR 0079: `bench/perf/profile.toml` of `claude/perf-gates`, fat LTO, one codegen unit;
`main` a1b2e7c and the condition change as the base), the tables above do not hold for the VM:

| | against the condition change |
|---|---:|
| VM, general programs (`nested`, `closures`, `match`, `records`, `calls`, `gallery`, models) | +0.5% to +1.1% |
| VM, kernels (`k5` +2.3%, `k2` +1.4%, `k3` +0.8%, `k4` +0.4%) | +0.1% to +2.3% |
| tree-walker, kernels (`k3` +0.7%, `k4` +0.6%); after the chunked loops below | −0.24%, +0.07% |
| embedded events (VM) | +0.75% to +0.95% |
| embedded start-up; clock tick | +0.02% to +0.12%; +0.55% |

Two causes, both found function by function and line by line with callgrind on builds with line
tables. (1) The counted VM loop is a second instance of the same function, so every helper the
loop called from one place is now called from two and loses LLVM's one-caller inlining bonus: a
record's fields (`MakeRecord`'s `collect`, 1.4 M instructions at the gallery's start-up), the
memo's map. Routing every run to one instance (an experiment, not a design: it cannot count)
removes most of the general programs' cost. (2) What remains is register allocation in the
4,000-line dispatch function: the same source, one check different, moves 0.5 to 2% between
programs in either direction (`k5` +2.1%, `closures` −0.4%). The earlier single-instance design
(the budget tested at run time) is 3 to 6% slower, and two ways of reading the ceiling and an
inlined scalar `clone` each move it by as much again, in both directions. The walker's
comprehension loops now run in chunks with the look between them, so the loop inside a chunk is
the one without limits (`k3` −0.24%).

**Binary size: a stated budget.** Stripped, against `main` with the condition change
(`claude/cond-inline`), measured 2026-12-05:

| Build | before | after | change |
|---|---:|---:|---:|
| phone, `aarch64-linux-android` API 28, `release`, NDK r30 (CI's build) | 12,002,712 | 12,174,552 | +171,840 (+1.43%) |
| phone, x86_64 Linux, `release` | 16,709,328 | 16,920,080 | +210,752 (+1.26%) |
| `minimal-host`, `embedbench` profile, `mobile` features | 18,316,744 | 18,547,560 | +230,816 (+1.26%) |

The phone's CI budget is 12,700,000 bytes; this leaves it 525,448. The first version of this
change was +502 KB on the minimal host; what came out: one walker loop for counted and
uncounted runs (its stages look at a mask of the element's index), no channels (a mutex and a
condition between a thread and its worker, the watchdog and the stdin reader: one copy of the
code where each channel was one per type it carried), and no `helix-blocking` thread per
request, stream read or long builtin. What is left, by part (symbols of the minimal host,
`nm`; the rest of the bytes are unwinding tables, which follow the code):

| Part | Bytes | Why it is kept |
|---|---:|---|
| VM: the counted instance of the loop, and the wire's checks in the plain one | +96,000 | one loop for both cost the uncounted runs 0.4–1.5% on the command-line benchmarks (its register allocation); two are faster than `main` |
| `limits.rs`: wire, budgets, `within`, waits in slices, the worker, the watchdog | +30,000 | the feature |
| requests waiting on this thread in slices: our connector, transport and resolver (`src/http/wait.rs`), and the rustls/ureq code they instantiate | +30,000 | no thread per request or stream read |
| thread starts (worker, watchdog, stdin reader) and the rest of `std` they use | +22,000 | the feature |
| the walker's looks, `within`, the stoppable builtins (`primes`, `lll`, `run`) | +14,000 | the feature |
| everything else, net (code moved between codegen units: −15 KB `autodiff`, −13 KB `ndarray`, …) | about −33,000 | |

The phone build has no JIT, so the VM instance for native code that stops at the wire is not
in it. Nothing else here is code the phone never runs: an embedded app is stopped by the same
wire, waits on its requests the same way, and runs its matrix calls on the same worker.

**Long builtins and how each observes a stop.**

| Builtin | How a stop or a deadline reaches it |
|---|---|
| `sleep`, `read_int`, `lock_file`, `http_*`, `run`, `wait`, `accept`, stream reads | handled: waits on the evaluation's thread in slices (`wait_for`, `next_slice`); a name's lookup is bounded by the system resolver's timeout |
| `primes`, `lll`, `lll_exact` | handled: look at the wire as they go (`Looks`) |
| tensor `matmul`/`det`/`inv`/`solve` | handled: on the runtime thread's reused worker above 2²⁸ multiply-adds (`heavy`); below, a stop waits for the call (tens of ms at most) |
| methods that take a function (`sort_by`, `group_by`, …) | handled: the function's calls are checked |
| data-proportional builtins (`sort`, `unique`, `frequencies`, JSON, regex, hashes, file readers) | bounded by ADR 0024's element caps (10⁸); plan: look at the wire every 4096 elements in the packed loops |
| `align` | bounded (5·10⁷ cells); plan: look at the wire once per row |
| `sqlite_query` | plan: an `InterruptHandle` tripped from a watcher of the wire |
| PostgreSQL statements | plan: wait in slices and send a `CancelRequest` (or drop the connection) on a trip |
| `python` (feature) | plan: a watcher raises `KeyboardInterrupt` in the interpreter on a trip |
| `polars` (feature) | plan: collect through `off_thread` above a measured size, as `heavy` does |
