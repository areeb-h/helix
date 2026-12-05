# The road to Helix 1.0

Rewritten 2026-12-04. The first version (2026-12-03, from [gaps-2026-12.md](gaps-2026-12.md)) was
a long sequence of features, one version after another. This one is six milestones, each with a
definition of done, chosen for what makes people hesitate to trust or adopt Helix: runtime control,
reliable app behaviour, types they can declare, and editor support. Helix already has enough
interesting features to show its value; the next work makes it dependable. Each item still becomes
an ADR before it is built, and [STATE.md](STATE.md) stays the record of what is done.

Amended 2026-12-05 for the connected design (ADRs 0083–0086): milestone 3 gains refinements,
brands and checked failures, with strict typing as its destination; milestone 3b (contracts,
typed data, the outbox, `std.web`) follows it; the invoice and remittance app is the flagship.
This cycle is unchanged.

Amended again 2026-12-05 for [ADR 0087](adr/0087-breaking-now.md) (breaking now): Helix has one
user and nothing in production, so nothing is staged. Milestone 3 becomes **the typed language**,
carrying seven breaking changes (strict everywhere; typed messages; `T?` with total equality; a
pure `update` with effects as requests; capabilities as values; `try` for errors only; `Decimal`),
each landing with every user in both repositories rewritten. It starts with **P**, std's half of
the front end done when the binary is built, pulled forward from milestone 5 because it is the
room every one of them is paid from.

## Principles for choosing

1. **Fix what blocks serious use before adding surface.** A milestone below comes before another
   collection of components or syntax shortcuts.
2. **Nothing makes a program slower.** No change may make an existing program slower or its
   start-up longer; every change states its run-time and check-time cost, where the room comes
   from when it needs some, and the gate that proves it (ADR 0079). Reverting host requests when
   its start-up cost turned up (12132fe) is the case the gates exist to catch automatically.
3. **No compatibility before 1.0.** With one user and nothing in production, a change that is
   right rewrites every user (std, examples, tests, rust-mobile and its AGENTS.md) in the change
   itself: no editions, module pragmas, loose modes, shims or migration tools that ship
   ([ADR 0087](adr/0087-breaking-now.md)). The compatibility policy starts at 1.0.
4. **Users experience one product.** A failure in the Android renderer or the packaging is a
   Helix failure to the person using the app; the compatibility suite (milestone 2) runs Helix and
   rust-mobile together.
5. **One answer on all three engines.** A shared optimiser may feed the VM and the JIT; the
   tree-walker stays on the syntax tree as the reference. A limit is an error, never a crash; no
   `unsafe` outside the places that already justify it; nothing granted that was not asked for.
6. **Small grammar.** A feature a library function can carry is a library function (ADR 0062).
   New syntax must remove more code than it adds rules, and serve more than one domain.

## The milestones

| # | Milestone | Work | Done when |
|---|---|---|---|
| 1 | **Runtime control** | Cancellation, execution deadlines, instruction budgets, memory limits | A runaway program can be stopped without ending its host; the behaviour is tested on all three engines |
| 2 | **Reliable app development** | Input identity, focus preservation, keyboard and insets, lifecycle restoration, event diagnostics | Automated interaction tests reproduce, and then prevent, the failures met building real apps |
| 3 | **The typed language** | P (std's front end done at build); record types, tagged unions, aliases, exhaustive `match`, `decode`; `T?` with total equality; `Decimal`; checked failures, `try` for errors only; typed messages in one change; a pure `update`, effects as keyed requests; strict everywhere; capabilities as values; refinements and brands ([ADR 0087](adr/0087-breaking-now.md)) | Every program in both repositories is strict, with no `Unknown`; misspelled fields, missing event cases, invalid transitions, a customer id passed as an invoice id, an amount in the wrong currency and an unhandled failure fail during checking; no `update` holds authority; no start-up or event costs more than before |
| 3b | **Contracts and data** | Contracts that derive decoders, OpenAPI, client types and form constraints; typed query plans; transactions with a durable outbox; `std.web` (W2–W7) | The invoice app's integration mistakes (its plan's measure 2) fail during checking, and its failure scenarios hold their invariants in every run |
| 4 | **Editor support** | A small language server: diagnostics, hover, completion, definitions | Someone can discover APIs and fix errors without repeatedly consulting the documentation |
| 5 | **Predictable start-up** | Benchmark gates in CI, cheaper checking and folding, verified compiled-bytecode bundles (std's half moved to milestone 3's P) | Launching a built app skips the source front end, with measured start-up and memory improvements |
| 6 | **Easier Python integration** | Basic CPython calls separate from DataFrame interchange; better package discovery | A small Python-backed app builds without pulling in the whole DataFrame bridge |

Milestone 3b is numbered so that the milestones after it keep the numbers other documents use.

**This cycle:** milestone 1 (runtime interruption, then memory limits), milestone 2's compatibility
suite, and milestone 4's minimal language server. Milestone 3 is designed in parallel and is the
next major language milestone; the language server is built alongside it so completion and
go-to-definition expose inconsistencies in the checker's and the registry's interfaces early.
Milestone 5's CI gates start this cycle too, because every other milestone lands through them,
and so does milestone 3's P. What each must do now so that the typed language redoes none of it
(ADR 0087 §I): the stop wire stays per runtime (a background task is a worker runtime); memory
quotas are per runtime; compatibility scenarios speak in taps, typed text and what is on screen,
never message names or model fields; the language server is built on the checker's interface and
prints types with the printer `helix fix --types` will use, with nothing that depends on `Unknown`
being accepted; the gates gain the front-end, `files` and starter groups now, so their baselines
are today's.

### 1. Runtime control

- **Interruption** *(done, ADR 0074, 2026-12-05)*: a host's `App::stop` ends a running `update`
  or `view`; `helix run --timeout` and `--steps`; `within(limits, f)` for one call; a limit is
  an error no `try` catches, on all three engines. Blocking builtins (requests, stream reads,
  `run`, `sleep`, `read_int`) wait on the evaluation's thread in slices and look; `primes` and
  `lll` look as they go; faer's matrix calls above 2²⁸ multiply-adds run on one reused worker.
  The stop is a trip wire on the call-depth check the engines already make, so an evaluation
  with no limit pays nothing per call; the measured costs and the binary-size budget (+172 KB on
  the phone) are in the ADR. Left: per-event limits inside `ui.app`, and a stop for
  `sqlite_query`, PostgreSQL statements, `python` and `polars` (plans in the ADR).
- **Memory limits:** a per-runtime quota on the large allocators (strings, arrays, dicts, tensors,
  frames, files read, HTTP bodies); going over it is an error like the other limits, embedded and
  `helix run --memory`.
- **Background tasks, next:** cancellable tasks whose results arrive as events, with deadlines and
  bounded concurrency. They are a request kind, `task(f, args, Done)` (ADR 0087 D): keyed,
  cancelled when the key disappears, each running in its own worker runtime with its own stop
  wire. This fits model–update–view: a slow Python call, request or calculation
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

### 3. The typed language

Typed events were the flagship language improvement, and the design grew into the whole language
([ADR 0087](adr/0087-breaking-now.md)): everything an app or a service knows, receives, does and
can fail with is in its types, checked before it runs, at no cost to any program. There is no
separate type system for UI messages: the same facilities model scientific results, server
requests and policy states. Types are checked and erased before run time. The designs are ADRs
[0080](adr/0080-declared-types.md)–[0082](adr/0082-typed-messages-and-components.md) (declared
types, exhaustive `match`, typed messages), [0083](adr/0083-strict-typing.md) (strict typing),
[0084](adr/0084-contracts.md) §1–§3 (refinements, brands, money), [0085](adr/0085-checked-failures.md)
(checked failures) and [0087](adr/0087-breaking-now.md), which removes their staging and sets the
order. Each step lands with every user in both repositories rewritten, keeps main green, and holds
every gate at or below its baseline:

| Step | What lands |
|---|---|
| **P** | std's half of check, fold and compile done when the binary is built (ADR 0076's cut, proved exact), and props read in one pass when a view is parsed: the room the rest is paid from |
| **L** | the language core: record types, tagged unions, literal unions, aliases, generics, constructors, exhaustive `match`, `decode` |
| **C** | `missing` as `T?`: narrowed before use, equality always a Bool, three-valued logic only in frames and query plans |
| **G** | `Decimal` (`12.50d`), exact, no allocation; `Money[C]` on top of it in `std.money` |
| **F** | checked failures (`fails`, `fail`, `?`, `catch`), enforced everywhere; `try` contains errors only; built only if the invoice app's comparison with `Result` confirms it |
| **B** | typed messages in one change: every app, `SESSION` and recording; host events as the app's variants; the message lint removed |
| **D** | a pure `update`: effects after start are keyed requests derived from the model (ADR 0071 extended); background tasks are a request kind |
| **A** | strict everywhere, the corpus's signatures written once by `helix fix --types`; refinements and brands are checked from here on |
| **E** | capabilities as values (`fs`, `net`, `db`, `clock`, `random`, `env`, `process`), ambient I/O builtins removed, root capabilities erased at run time |

ADR 0002's "never refuse a correct program" is replaced by "refuse what cannot be typed, and name
the edit". `.Variant` stays rejected and leading-dot line continuation stays (ADR 0083 §6).

### 3b. Contracts and data

The user's direction (2026-12-05): Helix's advantage is simple code whose types, database
operations, permissions and UI stay connected. A value is validated where it enters, keeps its
meaning through the logic and the storage, and reaches the UI with its failures and state
checked. On milestone 3's types:

- **Contracts** ([ADR 0084](adr/0084-contracts.md)): one declaration gives the server's decoder
  and validated types, the OpenAPI document, a Helix client's types and decoder, and a form's
  constraints and error locations; never tables, access, labels or layout. `helix contract diff`
  says whether a change breaks clients.
- **Typed data** ([ADR 0086](adr/0086-typed-data.md)): declared schemas checked against the
  database once; queries as plans built from column expressions, typed against the schema and
  translated to parameterised SQL with Helix's semantics; a database reached through a
  capability (ADR 0087 E); transactions that roll back on failure
  and refuse external calls; an outbox that commits with them and delivers at least once to
  idempotent consumers; `helix explain`, `helix query explain`, and replays that list what they
  did not capture.
- **`std.web`**: web-plan W2–W7 (router and handlers typed by their routes, sessions and auth,
  the client, per-request deadlines, WebSockets, typed routes and OpenAPI) land here, because
  they are what contracts and failures are for.

Done when the invoice app's plan ([invoice-app-plan.md](research/invoice-app-plan.md)) meets its
targets: its 20 integration mistakes caught at check (at least 16), its failure scenarios holding
every invariant in 100 of 100 runs, and a field change pointed to everywhere by the checker.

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
  off every binary, 1.7 M instructions off every start). The measurements of where start-up goes
  are in ADR 0076 (branch `claude/std-compiled`). Its first part, std's half done when the binary
  is built, moves to milestone 3 as step P (ADR 0087).
- **Verified compiled-bytecode bundles:** `helix build` and app packages carry the compiled program,
  std included, versioned and verified on load, so a launch skips the source front end entirely.
  Source stays in the bundle for errors and replay. (Host requests, [ADR 0071](adr/0071-host-requests.md),
  return to main with milestone 3's P and D instead.)
- **Allocation pass** driven by DHAT: interned symbols for hot strings, fewer temporary vectors in
  view diffing; allocator guidance for hosts, measured.

### 6. Easier Python integration

The CPython bridge for basic calls stands apart from DataFrame interchange (polars, Arrow), so a
small Python-backed app builds without the whole DataFrame bridge; Python package discovery
(virtual environments, `uv`, the interpreter a project names) works without configuration. See
[python-interop.md](python-interop.md).

## A flagship application

One application drives development and gives Helix a recognisable reason to exist: an **invoice
and remittance app** ([plan](research/invoice-app-plan.md)). Customers, invoices with a typed
status, payments in several currencies converted at a recorded rate, an HTTP API declared by
contracts, a rust-mobile client, and an outbox worker that notifies a receipt provider and a
remittance partner. It exercises every milestone: runtime control for cancelled loads, typed
states and transitions, the language server, start-up for the mobile client, and above all
milestone 3b. It is measured against the same app in today's Helix, against Axum with sqlx built
to the same specification, and against Laravel as a described comparator, on six counted
measures: definitions changed per field change, integration mistakes caught at check, code read
to understand a workflow, behaviour under database failure, duplicate delivery and cancellation,
the time a new developer takes to make a correct change, and speed and resources. Its baseline in today's Helix can be built now.

It replaces the policy and simulation workbench (2026-12-04), which stays a demonstration of the
model checker and the Rust emitter rather than the flagship: it showed what Helix already does,
while the invoice app tests what Helix claims next.

## After the six

Kept from the first version of this plan, in no committed order:

- **Everyday ergonomics** (S4–S6, S9–S12, S18–S23): nested record update, `try … else`, block
  bodies, `..=`, `x in xs`, `const`, duration literals, `html"…"`; each with its
  ADR, three-engine tests and a corpus program. (S16, one query syntax, and S17's `sql"…"` move
  to milestone 3b with typed data, ADR 0086. S7, decimal literals, is milestone 3's `Decimal`,
  ADR 0087 G.)
- **Execution breadth:** the JIT without the cliff, quickening and inline caches in the VM, a
  persistent code cache.
- **Isolation:** several runtimes per process (background tasks, milestone 1, need one per task
  first), `helix effects --check`. Capabilities as values, with narrowing as scoped grants (paths,
  hosts), moved to milestone 3 (ADR 0087 E).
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
| W2 | `std.web` core: router, handlers filled from their routes (ADR 0084 §6), bodies, responses, failures to statuses (ADR 0085 §7), CORS, security headers, request ids, graceful shutdown, `web.test` | milestone 3b |
| W3 | Sessions, cookies, CSRF, auth helpers, rate limits, static files, compression, forms, multipart | milestone 3b |
| W4 | Client: `web.call` on a typed route, `expect`, `json()`, retries, opt-in proxy, pinning, mTLS, streaming uploads | milestone 3b |
| W5 | Per-request deadlines and instruction budgets | milestone 3b (after milestone 1) |
| W6 | WebSockets (mandatory `Origin` check; handlers as `init`/`update`, replayable) | milestone 3b |
| W7 | Typed routes and generated OpenAPI 3.1, from contracts (ADR 0084) | milestone 3b |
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
| **Host requests** ([ADR 0071](adr/0071-host-requests.md)): camera, notifications, clipboard, share, location, sign-in, as keyed requests derived from the model, with permission outcomes, survival across process death, and permissions generated from the code; extended by ADR 0087 D to files, network and background tasks | Helix (protocol 1.1, capabilities, `ui.simulate`); each kind on Android in rust-mobile | milestone 3, step D (after P, which removes its start-up cost), then one kind at a time |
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
