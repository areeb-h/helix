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
  device's theme and safe areas. `ui.lifecycle(msg)` for foreground/background. **Built, held**
  ([ADR 0075](adr/0075-the-device-environment-and-lifecycle.md)) for embedding hosts: every
  app's start-up would cost 1.6–3.1% more (std.ui's new code is checked and compiled at every
  start); the page script's part waits on D8.
- **Benchmark gate in CI:** `bench/embed` instruction counts (stable to 0.1%) fail CI on a
  regression above a threshold; the language benchmarks re-measured as the new baseline.
- **Network authority (web plan W1):** host-scoped `net` grants, an SSRF guard checked after DNS
  and on every redirect, redaction of credentials in session recordings, and the fix for two
  `helix run` apps sharing one port (`SO_REUSEPORT`).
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
- **DataFrame schemas** (S15): a misspelt column is a check error.
- Array patterns and `...rest` in `match`.
- Decide missing-field access (one rule for `r.f`, `r.get`, destructuring).

Exit: std.ui and the example apps use typed messages; a misspelt message is a check error.

## v0.20 — Everyday ergonomics

Nested record update, `try … else`, exact decimal literals, `fn f(x) { … }` block bodies, `t.0`,
`..=`, `x in xs`, destructuring in parameters, `fn` inside `do`, and `while` (S4-S7, S9-S12, S23);
one query syntax over arrays and frames (S16), injection-safe `sql"…"`/`html"…"` (S17), patterns in
function heads (S18), `match` lambdas (S19), `const` (S21) and duration literals (S22), all
rewritten or erased before run time (the zero-cost rule in [syntax-proposals.md](syntax-proposals.md)). Trailing blocks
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
- `helix effects --check`: CI fails when code reaches more than it declares; `pure fn` and
  `effects [...]` declarations checked by the same analysis (S20).
- `http_all` once the threads question is settled (web plan W9).

## v0.24 — Data and science

Units of measure (S13) and tensor shapes in types (S14), both erased before run time.
Release decisions for SQLite (with writes), PostgreSQL and the Python bridge; tensor dtypes,
slicing, stacking, BLAS; `grad(f)`; Arrow interchange; units of measure (its own ADR).

## v0.25 — Distribution

Package registry, git sources, signing and provenance, semver resolution; wasm build; iOS shell
(with rust-mobile); desktop-app release artifacts.

## The web and network track

Runs alongside the milestones; the design is [web-plan.md](web-plan.md).

| Phase | Contents | Lands with |
|---|---|---|
| W1 | Host-scoped `net`, SSRF guard, redaction in recordings, port-sharing fix | v0.17 |
| W2 | `std.web` core: router, handlers filled from their signatures, bodies, responses, CORS, security headers, request ids, graceful shutdown, `web.test` | v0.18 |
| W3 | Sessions, cookies, CSRF, auth helpers, rate limits, static files, compression, forms, multipart | v0.19 |
| W4 | Client: `expect`, `json()`, retries, opt-in proxy, pinning, mTLS, streaming uploads | v0.19 |
| W5 | Per-request deadlines and instruction budgets | v0.20 (needs v0.17 budgets) |
| W6 | WebSockets (mandatory `Origin` check; handlers as `init`/`update`, replayable) | v0.21 |
| W7 | Typed routes and generated OpenAPI 3.1 | v0.21 (needs S2, S3) |
| W8 | Built-in TLS (optional; rustls, hot-reloaded certificates, HSTS) | v0.22 |
| W9 | `http_all` | v0.23 (threads ADR) |
| W10 | HTTP/2 | after W8, measured |

Each phase lands with a benchmark row (requests per second, p99, allocations per request) against
Go's `net/http` and Axum on the same machine.

## The mobile host track (with rust-mobile)

Helix's side and the Android shell's side of making apps feel native and ship safely.

| Item | Where | When |
|---|---|---|
| Initial environment before the first frame (no theme flash), `ui.lifecycle` ([ADR 0075](adr/0075-the-device-environment-and-lifecycle.md)) | Helix (`Config::environment`, `Event::lifecycle`) | **built, held** (v0.17; its start-up cost, ADR 0075); rust-mobile passes it at start and reports `onStart`/`onStop` |
| **Host requests** ([ADR 0071](adr/0071-host-requests.md)): camera, notifications, clipboard, share, location, sign-in, as keyed requests derived from the model, with permission outcomes, survival across process death, and permissions generated from the code | Helix (protocol 1.1, capabilities, `ui.simulate`); each kind on Android in rust-mobile | v0.18 (first kinds), then one kind at a time |
| Shipped bytecode: launch without compiling the app | Helix | v0.18 |
| Release packages that ask for nothing they do not use: no Internet unless `network` is granted, no session recording, no developer menu, no backup, no renderer choice from intents; a growing version code | rust-mobile (`mobile package --release`) | now |
| The theme report and the Helix pin at current main (start-up −28%, screen changes −38%) | rust-mobile | now |
| Layout crates at `opt-level` 3 or "s" instead of "z" (measured: "z" costs +45% instructions) | rust-mobile | measure |
| Native libraries stored uncompressed when there is no child process; 16 KB page alignment checked | rust-mobile | now |
| Native motion (pressed states, transitions) and TalkBack accessibility | rust-mobile (NATIVE.md steps 6-7) | next |
| A release signing key held as a CI secret; AAB for Play | rust-mobile | before publishing |
| Emulator screenshots in CI (`spike/screens.py`) | rust-mobile | when Actions runs |
| Several files without a filesystem (`Program` from memory), engine choice | Helix | v0.20 |
| Hot reload on a device | both | v0.21 |
| iOS shell | rust-mobile | v0.25 |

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
