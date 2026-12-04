# ADR 0076 — std's front end, done once: start-up that does not grow with the standard library

- **Status:** Proposed — the split is prototyped and proved exact (`claude/std-compiled`); the
  image that makes it pay is designed here, not built
- **Date:** 2026-12-04
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0070](0070-std-compiled-in-parse.md): std's parse compiled in. Its "Why nothing after
    the parse is cached" is the question this ADR answers again, stage by stage.
  - [ADR 0069](0069-an-embeddable-runtime.md): an app starts in its host's process, once per
    process; embedded processes read no environment (D4).
  - [ADR 0050](0050-constant-folding.md), [ADR 0051](0051-specialization.md): the fold, its one
    program-wide budget, and the clones it makes for call sites.
  - [ADR 0071](0071-host-requests.md): host requests, reverted at `12132fe` because their 500 lines
    of std.ui made every start 19.9% dearer; ADR 0075's environment work is held for +3.1%.
  - `bench/embed/RESULTS.md` §9.7 (this prototype, measured).

## Context

Every start of every app runs the whole front end — check, fold, receiver rewrite, compile — over
all of std.ui (4,467 lines), whatever the app uses of it. ADR 0070 took the parse out; what is left
is most of a small app's start (`bench/embed startup`, main at `12132fe`):

| stopwatch, `App::start` → first frame | Ir | share |
|---|---:|---:|
| app: load and parse | 1.2 M | 0.7% |
| std.ui: image read and module load (ADR 0070) | 16.9 M | 10.8% |
| type check | 30.2 M | 19.3% |
| fold and specialise | 64.0 M | 40.9% |
| receiver rewrite (`ufcs`) | 2.6 M | 1.7% |
| bytecode compile | 29.0 M | 18.5% |
| running: `runtime`, `serve`, the first view and frame | 12.6 M | 8.1% |
| **total** | **156.5 M** | |

A program that is only `import std.ui` and `print(1)` spends 116.0 M in the check, fold, rewrite
and compile, against the stopwatch's 125.8 M: the stopwatch's own code is 10 M of it. So start-up is priced by std's size, and every line added to std is paid by every
app at every start: host requests' fold +13.9 M, compile +10.5 M, read and check +5.3 M (stopwatch
+19.9%, gallery +5.3%), though no app in the bench uses them.

The goal: start-up that does not grow with std code an app does not run, lower than today for
every app, with nothing traded — the same results on all three engines, the same errors, the same
fold and specialisation of the app's own code, the same frames byte for byte, no `unsafe`, and
nothing weaker in security (an image compiled into the binary is trusted like code; anything
loaded from disk must be verified).

## What depends on the app, stage by stage

The loader puts modules in post-order, dependencies first and the entry last. std.ui imports
nothing, so when an app imports it first it is **module 0**: its statements come first, under the
prefix `m0$`, at line offset 0, whatever the app is. Every stage then walks the program in order.
ADR 0070 listed four reasons the stages after the parse depend on the app. Measured against the
code, three of them hold only for the app's half; one held for a small part of std's.

1. **Namespacing** — app-independent for module 0. The prefix and the line offset depend on the
   module's place in the import order, and module 0's place is fixed. The fast path applies only
   when module 0's text is byte for byte a compiled-in std module (`module::Loaded::std_prefix`);
   any other order takes today's path.
2. **The type check** — std's half is app-independent. The checker is whole-program but runs in
   order, with a pre-pass that declares a module's signatures before its bodies; std's statements
   are checked before any of the app's and can name none of them (the app's names are `m1$…`, and
   std imports nothing). What depends on the app is the **specialisation of std's bodies at the
   app's call sites** (`Type::Function`'s `origin`), which happens while the checker is on the app's
   statements — the app's half — reading std's unchecked bodies and the memo of specialisations
   std's own calls made. Both are std's, fixed.
3. **The fold** — std's statements are app-independent; **std's clones were not**. The fold has one
   budget (`FUEL_PER_PROGRAM` 10,000, at most 1,000 an attempt), spent in program order. std's
   statements come first and spend 4,879 of it, the same for every app. But the clones the fold
   makes for call sites (`name$N`) are appended after the *whole* program and folded after all of
   its statements, so std's clones (94 fuel) were folded with whatever the app's statements left.
   In five programs of the corpus (the gallery, `design-lab`, `ui_design`, `ui_gestures`,
   `v0.15.0-claims`) that is nothing: std's clones were folded with no fuel, an app-dependent
   result. Everything else the fold carries from std to the app — the sandbox's hoisted functions,
   the top-level bindings it evaluated, the labels it found futile, the specialiser's memo and
   clone numbering — is a function of std's text.
4. **The receiver rewrite** — std's half is app-independent: it reads the checker's types and
   the program's names, and std's calls can resolve only to std's names.
5. **The compile** — std's chunks are app-independent; the analyses are incremental. Pass one
   declares every function; the whole-program fixpoints (memoisable functions; the JIT's
   int-eligible functions and mixed signatures) only ever ask about callees, and std calls no app
   function, so std's answers are the same with or without the app, and the app's are a fixpoint
   over its own functions with std's answers fixed. The one exception is an app that declares a
   name in `JIT_SCALAR_BUILTINS`, which the analysis treats specially; it takes the whole-program
   analysis.

So the front end splits at the end of module 0 into **std's half, a function of std's text
alone**, and **the app's half, which continues from the state std's half left** — once std's
clones are made part of std's half (D2).

## Decision

### D1. The front end runs a module at a time when module 0 is compiled-in std

When module 0's text is a compiled-in std module's, the front end runs std's statements alone —
check (`types::check_first`), fold (`fold::Folder`), receiver rewrite, compile
(`bytecode::Compiling`) — and stops at a cut point (`run::std_prefix_ready`). Then the app's
statements are appended and each stage continues from where std's half left it:
`Checker::check_rest`, `Folder::fold_module`, `ufcs::resolve_by_type_from`,
`Compiling::compile_from`. Each stage's state is a value that outlives its first call; nothing is
recomputed for the second.

Two details carry over from whole-program order and are kept exactly:

- the checker's copy of each std body is its own (`Checker::own_bodies`), so the fold remains a
  body's only owner and rewrites lambdas in place as before; the app's bodies are dropped from the
  checker when its check ends, for the same reason;
- each module's hoisted captures go at the start of that module (`Folder::place_hoisted`), and the
  sandbox's notes of where a binding is move with them.

### D2. std's clones are folded with std; what they did is applied where it used to happen

std's half folds std's clones too (`Clones::Deferred`), with the fuel std's statements left. What
folding them did to the shared state — fuel spent, labels found futile, top-level bindings
evaluated, the specialiser's memo, devirtualisations, bound-name cache, globals and node count —
is taken back before the app's statements (`Folder::take_back`, `Specializer::take_since`) and
applied after them, just before the app's clones (`Clones::AfterDeferred`,
`Folder::apply_deferred`; fuel saturating at 0). Clone numbering is not taken back, so no name
collides.

So the app's statements fold in exactly the state they fold in today, and the app's clones too:
today they got `max(0, R − 94)` fuel after std's clones took `min(94, R)` of the `R` the app's
statements left; with D2, `R` saturating minus 94 — the same number. What changes is std's clones
in the five starved programs: they are now folded fully, always, as in every other program. They
are function bodies, so the difference is seen only as speed, and it is the same for every app.

### D3. The image: std's half, compiled in and read lazily

Everything before the cut point is a function of std's text and this build, so it is made ahead
of time and compiled in, like ADR 0070's parse image, and the app's half starts from it. What the
app's half reads, and so what the image holds:

| stage | state at the cut | read by the app's half | how it is read |
|---|---|---|---|
| check | each std global's type; the name sets (`fn_decls`, `mut_globals`, `value_globals`, …); std's **unchecked** bodies; the specialisation memo and count | the types of the names the app uses; a body when the app's call specialises it | the env and sets eagerly (small); each body on first specialisation |
| fold | fuel left, futile labels, the top-level bindings evaluated (as values), the specialiser's `FnDefs` (unfolded body + its types in preorder), memo, devirt maps, next clone id; D2's deferred delta; the sandbox's functions | a std function when the app's fold calls it or specialises it | each `FnDef` and each sandbox closure on first use; the rest eagerly |
| rewrite | the names in scope | all | eagerly (a name list) |
| compile | global slots, function table, each function's chunk, the main chunk, the analyses' answers | slots and the table at once; a chunk when the VM first calls it | the table eagerly; chunks on first call |
| walker, JIT | std's folded statements | the walker runs std's top level; the JIT reads a hot function's body | per function, on first use |

The unit of laziness is the std function: an app pays to read what its own check, fold and run
touch. A function no app calls — host requests' helpers in an app that makes no requests — is
bytes in the binary and nothing at start-up.

### D4. Staleness and trust: ADR 0070's rules, extended

- **Keyed by text and by build.** The image is used only if its header's text hash is the
  compiled-in text's and its key is this build's. 0070's codec key hashes the files that shape the
  parse; this image is also a function of the checker, the fold (and every builtin it may
  evaluate), the rewrite and the compiler, so its key hashes the crate's `src/` as compiled
  (computed at compile time, as 0070's is). A key or hash mismatch, or an image that does not
  decode completely, falls back to D1 run live: same results, slower. An image can make a start
  slower, never different.
- **Held to the code by a test.** A test makes the image from std's text with D1's std half and
  compares it byte for byte with the committed one (`UPDATE_STD_IMAGE=1 cargo test --lib
  stdimage` makes it again), so a change that alters std's half fails the gate until the image is
  remade; and the differential tests of the prototype (below) run with the image as without.
- **Trusted like code, because it is code's.** The image is only ever compiled in (`include_bytes!`);
  nothing is read from disk. A std.ui on disk is used only through its text, as 0070 says: a
  byte-identical copy takes the compiled-in image, any other text runs today's path. The decoder is
  total (a damaged image is refused, never a panic) and has no `unsafe`.

### D5. The engines

- **The VM** runs std's compiled chunks from the image and the app's from the continuation, in
  one `Program`; the program it runs is the one D1 compiles live.
- **The tree-walker stays an independent reference.** It never reads bytecode: it runs std's folded
  statements (from the image) and the app's (from the continuation). The fold it shares with the
  VM is shared today too; the parity scripts compare it with the VM and the JIT as before.
- **The JIT** takes `&Expr`: it reads a hot std function's folded body from the image when it
  first compiles it.

## Measurements

The prototype (`claude/std-compiled`, D1 and D2, the std half run live, no image) against base
`12132fe`, `bench/embed`, Ir under callgrind; `RESULTS.md` §9.7 has the full tables.

**It is exact.** Over all 30 std-importing programs in `tests/` and `examples/` (apps through a
replay), split against whole-program: output identical in all; the app's fold — its statements and
its clones — identical modulo clone numbers in all; std's clones differ in the five starved
programs only (above). Stopwatch and gallery replays are byte-identical to base on the VM and the
walker. The gate passes with the split on (`GATE_RC=0`, RESULTS.md §9.7).

**What the app's half costs** — from the cut point to the first frame, which is what an app pays
once std's half is read from an image (plus the image read, below):

| app | base, start → first frame | app's half (its front end, then its run to the first frame) | app's parse | base minus both |
|---|---:|---:|---:|---:|
| stopwatch | 156.5 M | 27.0 M | 1.2 M | −128.3 M (−82%) |
| clock | 151.0 M | 22.5 M | 0.3 M | −128.2 M (−85%) |
| gallery | 456.3 M | 313.7 M | 12.1 M | −130.5 M (−29%) |

The app's half includes 4.1–4.8 M of freeing the std-sized state the prototype builds live; most
of it is never built from a lazily read image.

**It does not grow with std.** The same, with unused std code added (copies of std.ui's chart
section, renamed and unexported, 139 lines each; std.ui read from the text, so the parse is
counted in neither):

| program | std copies added | today: whole front end | split: app's half |
|---|---:|---:|---:|
| `import std.ui` + `print(1)` | 0 / 4 / 8 | 116.0 / 150.9 / 186.4 M | 0.68 / 0.95 / 1.23 M |
| stopwatch | 0 / 4 / 8 | 125.8 / 161.0 / 196.2 M | 10.15 / 10.56 / 10.82 M |
| gallery | 0 / 4 / 8 | 242.3 / 276.9 / 312.9 M | 125.2 / 126.1 / 126.9 M |

Today 556 lines of std (four copies; host requests' size) cost every app ~35 M. The app's half
grows by 0.3–0.9 M for them, 1–2.5% of that, from two passes that still walk a std-sized list:
the bytecode compiler resolves a name by a linear search of its globals and functions
(`Compiler::resolve`), and hoisting re-keys every statement's root type
(`Folder::place_hoisted`). The image keeps both per module (D3: the name tables as maps).

**The image read is not measured**, because the image is not built. It is bounded: reading all of
std's parse back costs 16.9 M (ADR 0070); a lazy read costs in proportion to the functions the app
touches.

**Run live, the split costs** (`startup`, two interleaved runs each; the per-event rows):

| | base | prototype | change |
|---|---:|---:|---:|
| stopwatch start-up | 156.57 / 156.55 M | 169.48 / 169.51 M | +8.3% |
| gallery start-up | 456.32 / 456.32 M | 469.20 / 469.18 M | +2.8% |
| stopwatch events, send → `on_frame` | 424.8–495.5 K | 424.1–493.5 K | −0.4% to 0.0% |
| gallery tab switch | 32.87–33.03 M | 33.00–33.04 M | +0.05% to +0.5% |

Per event is outside the ±0.1% the goal asks. The stopwatch runs the same program (clone numbers
aside) and its events are slightly cheaper; the gallery's std clones are now folded (D2: its own
statements used to leave them no fuel), and a tab switch is up to 0.5% dearer while the work after
the frame is 3% cheaper. This has to be measured again with the image, which changes the heap
again, and traced if it stays.

## Consequences

- With the image, a small app's start becomes its own front end plus what it touches of std: the
  stopwatch from 156.5 M to about 24 M plus the image read; the gallery from 456 M to about 321 M
  plus the read. Adding code to std costs an app start only if the app's check, fold or run
  reaches it.
- ADR 0071's host requests and ADR 0075's environment work can land at no start-up cost once the
  image exists.
- Every change to `src/` that alters std's half needs the image remade (the gate says so), as a
  parser change needs 0070's.
- The prototype alone is not worth landing: run live, the split costs more than the whole path
  (stopwatch +8.3%, gallery +2.8%), because it adds the bookkeeping of D1 and D2 and saves nothing.

## Not done

- **The image (D3, D4).** It needs codecs for the checker's `Type`s, the fold's values and
  closures, the specialiser's state, bytecode chunks and their constants, and lazy hooks in the
  checker (`fn_bodies`), the sandbox (globals), the specialiser (`FnDefs`), the VM (chunks) and
  the walker and JIT (bodies). That is the bulk of the work, and it is where the start-up is won.
- **`helix check`** (the CLI's whole-program path) still checks whole; it can take the split
  when the image exists.
- **The compiler's name lookups** (`Compiler::resolve`, `ufcs_fn_slot`) search the globals and
  functions linearly; with std's tables read from an image they should be maps, which would also
  speed up today's whole path.
- **Per-event cost** is outside ±0.1% for the gallery (above), not yet traced.

## Rejected

- **Reachability alone** — checking, folding and compiling only the std functions the app can
  reach. Host requests sit on the path every app runs (`app` calls `begin_asking` for every
  app, and `serve_asking` is a branch of `app`), so an app reaches them whether it makes requests
  or not; the gallery reaches most of std.
  It would also move the fold's budget: dropping std statements changes what the app's statements
  find left, unless std's spend is replayed as a constant — which is D2's bookkeeping, without D2's
  guarantee.
- **A budget per module** (ADR 0070's own suggestion). It makes std's half app-independent, but it
  changes the app's fold in every program where std's statements and the app's together now
  compete for the budget (the gallery's statements fold differently), which the goal forbids.
- **std's state kept per process** (RESULTS §9.4): a phone app starts once per process.
- **Generated Rust that builds std's state**: megabytes of code where an image is data.
