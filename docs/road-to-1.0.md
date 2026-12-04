# The road to Helix 1.0

Rewritten 2026-12-04. The first version (2026-12-03, from [gaps-2026-12.md](gaps-2026-12.md)) was
a long sequence of features, one version after another. This one is six milestones, each with a
definition of done, chosen for what makes people hesitate to trust or adopt Helix: runtime control,
reliable app behaviour, types they can declare, and editor support. Helix already has enough
interesting features to show its value; the next work makes it dependable. Each item still becomes
an ADR before it is built, and [STATE.md](STATE.md) stays the record of what is done.

## Principles for choosing

1. **Fix what blocks serious use before adding surface.** A milestone below comes before another
   collection of components or syntax shortcuts.
2. **Every cost is explicit.** No feature is required to cost nothing; every cost is measured,
   stated with its budget and justified in the change that adds it, and CI catches the ones that
   are not (milestone 5's gates). Reverting host requests when its start-up cost turned up
   (12132fe) is the case the gates exist to catch automatically.
3. **Users experience one product.** A failure in the Android renderer or the packaging is a
   Helix failure to the person using the app; the compatibility suite (milestone 2) runs Helix and
   rust-mobile together.
4. **One answer on all three engines.** A shared optimiser may feed the VM and the JIT; the
   tree-walker stays on the syntax tree as the reference. A limit is an error, never a crash; no
   `unsafe` outside the places that already justify it; nothing granted that was not asked for.
5. **Small grammar.** A feature a library function can carry is a library function (ADR 0062).
   New syntax must remove more code than it adds rules, and serve more than one domain.

## The milestones

| # | Milestone | Work | Done when |
|---|---|---|---|
| 1 | **Runtime control** | Cancellation, execution deadlines, instruction budgets, memory limits | A runaway program can be stopped without ending its host; the behaviour is tested on all three engines |
| 2 | **Reliable app development** | Input identity, focus preservation, keyboard and insets, lifecycle restoration, event diagnostics | Automated interaction tests reproduce, and then prevent, the failures met building real apps |
| 3 | **Types people can declare** | Record types, tagged unions, aliases, exhaustive `match`, typed component and event boundaries | Misspelled fields, missing event cases and invalid state transitions fail during checking |
| 4 | **Editor support** | A small language server: diagnostics, hover, completion, definitions | Someone can discover APIs and fix errors without repeatedly consulting the documentation |
| 5 | **Predictable start-up** | Benchmark gates in CI, cheaper checking and folding, verified compiled-bytecode bundles | Launching a built app skips the source front end, with measured start-up and memory improvements |
| 6 | **Easier Python integration** | Basic CPython calls separate from DataFrame interchange; better package discovery | A small Python-backed app builds without pulling in the whole DataFrame bridge |

**This cycle:** milestone 1 (runtime interruption, then memory limits), milestone 2's compatibility
suite, and milestone 4's minimal language server. Milestone 3 is designed in parallel and is the
next major language milestone; the language server is built alongside it so completion and
go-to-definition expose inconsistencies in the checker's and the registry's interfaces early.
Milestone 5's CI gates start this cycle too, because every other milestone lands through them.

### 1. Runtime control

- **Interruption** (ADR 0074, branch `claude/budgets`): a
  host's `App::stop` ends a running `update` or `view`; `helix run --timeout` and `--steps`;
  `within(limits, f)` for one call; a limit is an error no `try` catches; blocking builtins wait in
  slices and look. The stop is a trip wire on the call-depth check the engines already make, so
  an evaluation with no limit pays nothing per call; the measured costs and the binary-size budget
  are in the ADR.
- **Memory limits:** a per-runtime quota on the large allocators (strings, arrays, dicts, tensors,
  frames, files read, HTTP bodies); going over it is an error like the other limits, embedded and
  `helix run --memory`.
- **Background tasks, next:** cancellable tasks whose results arrive as events, with deadlines and
  bounded concurrency. This fits model–update–view: a slow Python call, request or calculation
  today runs inside `update` and delays the events and frames behind it. Running the embedded
  runtime on its own thread protects the host's UI thread but does not make those operations
  asynchronous. `async`/`await` syntax could come later, on this model; it does not come first.

Where Helix stands on concurrency today:

| Capability | Helix today |
|---|---|
| Parallel computation | Yes: supported large numeric operations run across CPU cores |
| Concurrent network handling | Possible, through polling and several server workers |
| Background UI timers | Yes: subscriptions deliver timer events to `update` |
| `async` / `await` | No |
| Goroutine-style or structured tasks | No |
| Non-blocking I/O by default | No: an ordinary blocking operation blocks its thread |

Done when the nine never-ending programs in `tests/cli.rs` stop under a deadline on every engine,
an embedded host stops an app mid-`update` without ending its own process, and a program over its
memory quota ends with the quota's error on every engine.

### 2. Reliable app development

Make app reliability the immediate practical target. Building real apps met invalid generated
strings, layout problems, actions that did nothing, crashes, and typing that lost focus. Some
belonged to the Android renderer or the packaging rather than Helix; users experience one product.

**A compatibility suite shared by Helix and rust-mobile.** One set of event sequences runs through
the runtime and through each renderer (the web renderer in a browser, the Android native renderer
on an emulator). Frame parity alone cannot establish correct focus, keyboard behaviour or visual
layout, so a scenario asserts those too:

- Type a full paragraph without losing focus or selection.
- Open the keyboard and keep the active field visible.
- Navigate away and back without losing state.
- Recreate the activity and restore the current screen.
- Exercise every button and check its resulting state.
- Narrow screens, large text, dark mode and rotation.

Helix's side: stable input identity across frames, focus and selection preserved, the keyboard and
safe-area insets as part of the environment the first frame already knows, lifecycle
(foreground/background) and restore, and event diagnostics (an event that names a message no
`update` arm handles says so instead of doing nothing). A failure is reproduced by a scenario
before it is fixed.

### 3. Types people can declare

Typed events are the flagship language improvement. The message lint
([ADR 0072](adr/0072-the-message-lint.md)) is useful; declared types prevent more errors and make
completion and refactoring possible. Designed together:

1. user-defined record types;
2. tagged unions;
3. type aliases and exhaustive `match`;
4. typed component and event boundaries.

There is no separate type system for UI messages: the same facilities model scientific results,
server requests and policy states. Generics in annotations (`Array[Int]`, `Dict[String, Float]`),
DataFrame schemas (S15), array patterns and the rule for missing fields follow on the same design.
Types are checked and erased before run time. The proposals are S1–S3 and S8 in
[syntax-proposals.md](syntax-proposals.md).

### 4. Editor support

`helix lsp`: diagnostics as you type, hover from `helix doc`, completion from the checker and
`helix describe`, and go-to-definition into a program, its imports and std. It answers in under
50 ms on the gallery. A minimal VS Code extension comes with it. Developed alongside milestone 3,
not after it: a polished developer experience is knowing what you can write and being told
precisely why something is wrong. Later: rename and references (with declared types), a
tree-sitter grammar, `helix profile`, and `helix replay --step` as a debugger over recorded
sessions.

### 5. Predictable start-up

- **Benchmark gates in CI:** start-up and first-frame cost, idle wake-ups, input-to-frame cost,
  allocation volume and peak memory, numeric kernels and ordinary VM-heavy code. Instruction
  counts (stable and deterministic) are gated; wall-clock is measured on controlled hardware and
  reported. A correctness check (frame bytes, output) sits beside every benchmark. A change that
  moves a number past its threshold updates the baseline in the same commit with its
  justification.
- **Cheaper checking and folding:** the bytecode compiler's linear name search; fewer `Expr`
  clones; the checker without `core::fmt` on its hot path. Done: std's source text stored
  compressed and read only when an error or `helix doc` needs it (ADR 0070's amendment: ~260 KB
  off every binary, 1.7 M instructions off every start). The measurements of where start-up goes are in
  ADR 0076 (branch `claude/std-compiled`).
- **Verified compiled-bytecode bundles:** `helix build` and app packages carry the compiled program,
  std included, versioned and verified on load, so a launch skips the source front end entirely.
  Source stays in the bundle for errors and replay. This is what returns host requests
  ([ADR 0071](adr/0071-host-requests.md)) to main: its std code then costs nothing at launch.
- **Allocation pass** driven by DHAT: interned symbols for hot strings, fewer temporary vectors in
  view diffing; allocator guidance for hosts, measured.

### 6. Easier Python integration

The CPython bridge for basic calls stands apart from DataFrame interchange (polars, Arrow), so a
small Python-backed app builds without the whole DataFrame bridge; Python package discovery
(virtual environments, `uv`, the interpreter a project names) works without configuration. See
[python-interop.md](python-interop.md).

## A flagship application

One application drives development and gives Helix a recognisable reason to exist: a **policy and
simulation workbench**. Interactive scenarios, bounded state exploration, shortest
counterexamples, replay, and export to Rust. It exercises what Helix already has (the model
checker, replay, the UI library, the Rust emitter) and every milestone above: runtime control for
exploration that must stop, typed states and transitions, the language server for writing
policies, start-up for a desktop and mobile app. It is built after this cycle, on milestones 1–4.

## After the six

Kept from the first version of this plan, in no committed order:

- **Everyday ergonomics** (S4–S7, S9–S12, S16–S23): nested record update, `try … else`, decimal
  literals, block bodies, `..=`, `x in xs`, `const`, duration literals, injection-safe
  `sql"…"`/`html"…"`; each with its ADR, three-engine tests and a corpus program.
- **Execution breadth:** the JIT without the cliff, quickening and inline caches in the VM, a
  persistent code cache.
- **Isolation:** several runtimes per process, scoped grants (paths, hosts, ports), capabilities as
  values; `helix effects --check`.
- **Data and science:** units of measure, tensor shapes in types, tensor dtypes and BLAS,
  `grad(f)`, Arrow interchange; release decisions for SQLite, PostgreSQL and the Python bridge.
- **Distribution:** package registry, signing and provenance, wasm, the iOS shell, desktop
  release artifacts.
- **Network authority:** host-scoped `net` grants, an SSRF guard checked after DNS and on every
  redirect, redaction of credentials in recordings, the port-sharing fix; and the sandbox default
  (enforce for built apps and embedded runtimes, as today; `--sandbox` for `helix run`).

## The web and network track

Runs alongside the milestones; the design is [web-plan.md](web-plan.md).

| Phase | Contents | Lands with |
|---|---|---|
| W1 | Host-scoped `net`, SSRF guard, redaction in recordings, port-sharing fix | after the six (network authority) |
| W2 | `std.web` core: router, handlers filled from their signatures, bodies, responses, CORS, security headers, request ids, graceful shutdown, `web.test` | after milestone 3 (typed requests and responses) |
| W3 | Sessions, cookies, CSRF, auth helpers, rate limits, static files, compression, forms, multipart | with W2 |
| W4 | Client: `expect`, `json()`, retries, opt-in proxy, pinning, mTLS, streaming uploads | with W2 |
| W5 | Per-request deadlines and instruction budgets | after milestone 1 |
| W6 | WebSockets (mandatory `Origin` check; handlers as `init`/`update`, replayable) | after W2 |
| W7 | Typed routes and generated OpenAPI 3.1 | after milestone 3 |
| W8 | Built-in TLS (optional; rustls, hot-reloaded certificates, HSTS) | later |
| W9 | `http_all` | with background tasks (milestone 1, next) |
| W10 | HTTP/2 | after W8, measured |

Each phase lands with a benchmark row (requests per second, p99, allocations per request) against
Go's `net/http` and Axum on the same machine.

## The mobile host track (with rust-mobile)

Helix's side and the Android shell's side of making apps feel native and ship safely.

| Item | Where | When |
|---|---|---|
| Initial environment before the first frame (no theme flash), `ui.lifecycle` | Helix (`Config::environment`) | milestone 2 |
| **Host requests** ([ADR 0071](adr/0071-host-requests.md)): camera, notifications, clipboard, share, location, sign-in, as keyed requests derived from the model, with permission outcomes, survival across process death, and permissions generated from the code | Helix (protocol 1.1, capabilities, `ui.simulate`); each kind on Android in rust-mobile | with milestone 5's bundles (reverted from main until then), then one kind at a time |
| Shipped bytecode: launch without compiling the app | Helix | milestone 5 |
| Release packages that ask for nothing they do not use: no Internet unless `network` is granted, no session recording, no developer menu, no backup, no renderer choice from intents; a growing version code | rust-mobile (`mobile package --release`) | now |
| The theme report and the Helix pin at current main (start-up −28%, screen changes −38%) | rust-mobile | now |
| Layout crates at `opt-level` 3 or "s" instead of "z" (measured: "z" costs +45% instructions) | rust-mobile | measure |
| Native libraries stored uncompressed when there is no child process; 16 KB page alignment checked | rust-mobile | now |
| **The app compatibility suite**: the same scenarios through the runtime, the web renderer and the native renderer on an emulator | both | milestone 2, now |
| Native motion (pressed states, transitions) and TalkBack accessibility | rust-mobile (NATIVE.md steps 6-7) | next |
| A release signing key held as a CI secret; AAB for Play | rust-mobile | before publishing |
| Emulator screenshots in CI (`spike/screens.py`) | rust-mobile | when Actions runs |
| Several files without a filesystem (`Program` from memory), engine choice | Helix | after the six |
| Hot reload on a device | both | after milestone 4 |
| iOS shell | rust-mobile | distribution, after the six |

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
| Language benchmarks | re-measured with milestone 5's CI gates | — |
