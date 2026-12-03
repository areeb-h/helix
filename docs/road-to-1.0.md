# The road to Helix 1.0

Written 2026-12-03 from [gaps-2026-12.md](gaps-2026-12.md). It replaces nothing: each item becomes
an ADR before it is built, and [STATE.md](STATE.md) stays the record of what is done. Versions
are an order, not dates. Every milestone keeps the rules Helix already lives by: one answer on all
three engines, a limit is an error and never a crash, no `unsafe` outside the places that already
justify it, nothing granted that was not asked for.

## Principles for choosing

1. **Fix what blocks serious use before adding surface.** The language's gaps are few; the ones
   that matter are types, budgets and tooling.
2. **Measure first.** Every performance item starts from a baseline in `bench/` and lands with a
   before/after table. No target is adopted without its baseline.
3. **Keep the engines independent.** A shared optimiser may feed the VM and the JIT; the
   tree-walker stays on the syntax tree as the reference, so a shared bug still shows as a
   disagreement.
4. **Small grammar.** A feature that a library function can carry is a library function
   (ADR 0062). New syntax must remove more code than it adds rules.

## v0.17 — Trustworthy runtime

The runtime can be stopped, bounded and embedded more than once.

- **Interruption and budgets.** A cooperative check in the VM's loop and the tree-walker's calls
  (backward jumps, calls, allocation of large values): an instruction budget, a deadline and a
  cancel flag, each ending the evaluation with an error, never a crash. `App::stop` interrupts a
  running `update`; `helix run --timeout`.
- **Memory accounting** for the large allocators (strings, arrays, tensors, frames) against a
  per-runtime quota.
- **An initial environment for hosts** (`Config::environment`): the first frame already knows the
  device's theme and safe areas. `ui.lifecycle(msg)` for foreground/background.
- **Benchmark gate in CI:** `bench/embed` instruction counts (stable to 0.1%) fail CI on a
  regression above a threshold; the language benchmarks re-measured as the new baseline.
- **Decide the sandbox default** (ADR): enforce by default for `helix run` with an explicit
  `--allow-*`, or keep `off` with a loud first-run notice. Recommendation: enforce for built apps
  and embedded runtimes (already true), add `--sandbox` to run, and make it the default in v0.19.

Exit: a program in an infinite loop stops within the deadline on all three engines; an embedded
host stops an app mid-`update`; the CI gate catches a planted 5% regression.

## v0.18 — Start-up and memory

Apps start in a fraction of today's time; allocation drops.

- **Cheaper fold** (41% of start-up): fewer `Expr` clones (share subtrees), a cheaper sandbox
  evaluator, memoised specialisations.
- **Checker without `core::fmt`** on the hot path (28-38% of check).
- **Shipped bytecode:** `helix build` and app packages carry the compiled bytecode, versioned and
  verified on load (a bytecode verifier is the price of loading it), so a launch skips the front
  end entirely. Source stays in the bundle for errors and replay.
- **Allocation pass** driven by DHAT: interned symbols for hot strings, `FxHash` where keys are
  trusted, fewer temporary vectors in view diffing.
- Allocator guidance for hosts (mimalloc purge options vs system allocator), measured.

Exit: a small app's first frame under 10 ms on the reference machine from a built bundle; start-up
allocations halved; per-event cost unchanged or better.

## v0.19 — Types you can write

- **Literal unions, tagged unions and record types** with exhaustive `match`
  ([syntax-proposals.md](syntax-proposals.md) S1-S3). The checker reports a missing arm.
- **Generics in annotations:** `Array[Int]`, `Dict[String, Float]`, `Tensor[Float]`.
- **Typed UI messages** and the message lint (S8).
- Array patterns and `...rest` in `match`.
- Decide missing-field access (one rule for `r.f`, `r.get`, destructuring).

Exit: std.ui and the example apps use typed messages; a misspelt message is a check error.

## v0.20 — Everyday ergonomics

Nested record update, `try … else`, exact decimal literals, `fn f(x) { … }` block bodies, `t.0`,
`..=`, `x in xs`, destructuring in parameters, `fn` inside `do`, and `while` (S4-S7, S9-S12, S23). Trailing blocks
for UI children (S6) only if the parsing rule proves unambiguous over the corpus.

Exit: every proposal has its ADR, three-engine tests and a corpus program; the agent benchmark
shows no regression.

## v0.21 — Tooling

- **`helix lsp`:** diagnostics as you type (the checker is already incremental-friendly),
  hover from `helix doc`, go-to-definition, completion from `helix describe`.
- A tree-sitter grammar and a VS Code extension.
- `helix profile`: per-function time and allocation, built on the engine's counters.
- `helix replay --step`: a debugger over recorded sessions.

Exit: the language server answers in under 50 ms on the gallery; the extension is published.

## v0.22 — Execution breadth

- **JIT without the cliff:** compile what it can and call out for the rest; method calls on
  strings and records; tensor fusion.
- **VM general path:** quickening and inline caches for method calls, a register-VM study with
  numbers, 8-byte values (NaN-boxing) study.
- Persistent code cache for desktop/server runs.

Exit: the per-element comprehension cost halved; no 100x cliffs in jit-builtin-coverage.md.

## v0.23 — Isolation and concurrency

- **Several runtimes per process**, each with its own authority, budgets and lifecycle (removes
  the `OnceLock`s in capability and launch).
- **Scoped grants:** paths, hosts and ports; capabilities as values a caller can narrow and pass.
- **Concurrency (new ADR revisiting ADR 0006):** structured, scoped tasks for I/O
  (`parallel { … }` or a library equivalent), cancellation and deadlines from v0.17, bounded
  channels. The embedding rule stands: the runtime starts no threads of its own; a host supplies
  the executor.
- `helix effects --check`: CI fails when code reaches more than it declares.

## v0.24 — Data and science

Release decisions for SQLite (with writes), PostgreSQL and the Python bridge; tensor dtypes,
slicing, stacking, BLAS; `grad(f)`; Arrow interchange; units of measure (its own ADR).

## v0.25 — Distribution

Package registry, git sources, signing and provenance, semver resolution; wasm build; iOS shell
(with rust-mobile); desktop-app release artifacts.

## Later

AOT native compilation (Cranelift object files; LLVM only if measured to be worth it), GPU
kernels (evaluate CubeCL/Burn first), adaptive tiering with on-stack replacement only if profiles
show long-running workloads that need it.

## 1.0

Stable, documented semantics with a compatibility policy; no unexplained engine divergence; no
known critical vulnerability; budgets, cancellation and isolation; a language server; reproducible
builds; three substantial applications in production use (one scientific, one mobile, one
service).

## Measured baselines (2026-12-03, x86-64 VM, Xeon 2.1 GHz)

| Measure | Now | Source |
|---|---:|---|
| Small app (stopwatch) start-up, embedded | 156 M instructions, 30 ms first frame | RESULTS.md §9.6 |
| Gallery tab switch | 34.6 M instructions, 7.0 ms | RESULTS.md §9.5 |
| Idle wake-ups, embedded | 0 | RESULTS.md §9.3 |
| Start-up allocations (stopwatch) | 456 K blocks, 51 MB total, 7.3 MB peak | RESULTS.md §5 |
| Android library (arm64, mobile profile) | 11.5 MB (budget 12.7) | binary-size.md |
| Language benchmarks | to be re-measured in v0.17 | — |
