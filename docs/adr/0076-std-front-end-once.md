# ADR 0076 — std's front end, done once: start-up that does not grow with the standard library

- **Status:** Superseded by the bundle milestone (start-up, milestone 5 of 6), 2026-12-04.
  Proposed before that: the split of check and fold is built and proved exact
  (`claude/std-compiled`, which does not land); the image was designed, not built. Its
  measurements and the D1 cut analysis are kept for the bundle work.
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

## Superseded

Milestone 5's definition of done is that launching a built app skips the source front end:
verified compiled-bytecode bundles, with measured start-up and memory gains. A bundle skips the
check, the fold and the compile for std and the app together, so an image of std's half (D3,
and the check-and-fold image proposed as its first stage) would be superseded by it and is not
built. What carries over to the bundle work:

- **The cut (D1).** std's check and fold are a function of std's text, up to the clones they
  make; those wait and fold after the app's statements. Split there, the program is exactly the
  whole path's: the folded tree and the bytecode are identical over 30 std-importing programs.
- **What the front end costs, by stage** (Context, and Measurements below): of the stopwatch's
  156.5 M Ir to its first frame, 100.1 M falls before the cut; the rewrite and the compile after
  it are 31.7 M. The gallery's own code is the largest part of its 461 M.
- **What an image cannot hold without relocation (D3):** std's compiled code depends on the
  app (its clones' slots, the app's hoisted captures). A bundle compiles both together, so it
  does not meet this.

std's text compiled in deflated and inflated only when read (ADR 0070's text, not this ADR's
image) is a separate change on `claude/std-text-lazy`.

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
alone**, and **the app's half, which continues from the state std's half left** — for the check
and the fold, with std's clones left pending at the cut (D2). The compile does not split so
simply (D3).

## Decision

### D1. Check and fold run a module at a time when module 0 is compiled-in std

When module 0's text is a compiled-in std module's, std's statements are checked
(`types::check_first`) and folded (`Folder::fold_statements`) alone, up to a cut point
(`run::std_prefix_ready`). Then the app's statements are appended, checked from where std's check
left (`Checker::check_rest`), learnt by the fold (`Folder::add_module`), and folded from where
std's statements left it (`Folder::fold_from`). From the receiver rewrite on, the program and its
types are the whole path's, and the same code runs on them. The checker's copy of each std body is
its own (`Checker::own_bodies`), so the fold remains a body's only owner, as before.

### D2. std's clones stay pending at the cut and fold where a whole program's fold folds them

The clones std's statements make are not folded in std's half. They are taken out of the program
at the cut (unfolded; the specialiser's memo, clone numbering and budget already account for
them), and put back after the app's statements, where a whole program's fold appends them, so
they fold after the app's statements with the fuel those left, and before the app's own clones.
Hoisted captures from both halves go at the program's start in the order they were made, as a
whole program's fold puts them.

So the fold is the whole path's in every respect, clone numbers included: over all 30
std-importing programs the folded program (`HELIX_FOLD_DUMP=all`, in order) and the compiled
program (every chunk, constant, function name and global) are identical to the whole path's.

(A first version folded std's clones inside std's half and replayed what that did after the
app's statements. It was exact for the app's code but folded std's clones differently in five
programs, and the gallery's tab switch cost up to 0.5% more. It is withdrawn.)

### D3. The image: std's half, compiled in and read lazily

Everything before the cut point is a function of std's text and this build, so it can be made
ahead of time and compiled in, like ADR 0070's parse image, and the app's half started from it:
each std global's type and the checker's name sets and memo; std's unchecked bodies; the fold's
fuel, futile labels, pending bindings, evaluated top-level values, sandbox closures, the
specialiser's `FnDef`s, memo, devirtualisations and next clone id; std's folded statements and
pending clones; and the types of their nodes, by preorder position, since the type map is keyed by
address.

That alone does not take std out of start-up, because the receiver rewrite and the compile still
run over all of std after the cut: 31.7 M of the stopwatch's 60.1 M after it, and ~12 M for every
556 unused lines of std (below). Imaging std's compiled code is harder than it looked with the
withdrawn D2. std's compiled code now depends on the app:

- a std function's call to one of std's clones names a function slot after the app's functions;
- the captures the app's fold hoists are compiled before std's statements, so std's global slots,
  its kernels' numbers and its top-level code all move by what the app's fold hoisted;
- the analyses the compiler consults for kernels (int eligibility, mixed signatures) and the
  memo analysis read callees' facts, and std calls its clones, whose bodies the app's fold
  decides.

So the image needs std's chunks stored relocatable (slots, kernel numbers and jumps patched per
app), the analyses proved independent of the clones when the image is made (or recomputed for the
std functions that reach a clone), and, for unused std code not to show, every reader lazy per
function: the checker's bodies, the sandbox's globals, the specialiser's `FnDef`s, the fold's
pending std statements, the VM's chunks and the JIT's bodies. The VM's laziness is on its call
path and must be measured against the per-event bar.

### D4. Staleness and trust: ADR 0070's rules, extended

- **Keyed by text and by build.** The image is used only if its header's text hash is the
  compiled-in text's and its key is this build's: 0070's codec key extended to the crate's `src/`
  as compiled, since the image is a function of the checker, the fold (and every builtin it may
  evaluate) and the compiler. A key or hash mismatch, an app whose module 0 is not std, or an image
  that does not decode completely takes the whole-program path — not D1 run live, which costs
  more than it (below).
- **Held to the code by a test**, byte for byte, as 0070's is.
- **Trusted like code, because it is code's.** Only ever compiled in; the decoder is total and has
  no `unsafe`.

### D5. The engines

- **The VM** runs std's relocated chunks and the app's in one `Program`, the whole path's.
- **The tree-walker stays an independent reference**: it runs std's folded statements, never
  bytecode.
- **The JIT** reads a hot std function's folded body when it first compiles it.

## Measurements

`bench/embed`, Ir under callgrind, against base `12132fe` (156.5 M stopwatch, 151.0 M clock,
456.3 M gallery, measured earlier on this machine); `RESULTS.md` §9.7 has the tables.

**It is exact** (D2): fold and bytecode identical to the whole path's over all 30 std-importing
programs; the program the engines run is the whole path's, so per-event cost is too.

**Where the cut falls** (D1 run live, no image; App::start to the first frame):

| app | total, live | before the cut (std's parse, check, fold) | after the cut | of which rewrite + compile |
|---|---:|---:|---:|---:|
| stopwatch | 161.4 M | 100.1 M | 60.1 M | 31.7 M |
| clock | 155.7 M | 99.8 M | 55.5 M | 31.2 M |
| gallery | 461.2 M | 102.0 M | 347.0 M | 42.3 M |

Run live, the split costs 1–3% more than the whole path; it saves only with an image.

**How each stage grows with unused std code** (the whole path, eight copies of std.ui's chart
section, 1,112 lines, added to `import std.ui` + `print(1)`): check +18.6 M, fold +27.5 M,
rewrite +1.7 M, compile +22.5 M. An image of check and fold alone leaves the last two, ~12 M per
556 lines, plus reading the image.

## Consequences

- An image of check and fold alone would take the stopwatch from 156.5 M to 60.1 M plus the image
  read, and the gallery from 456.3 M to 347.0 M plus the read, with the program exactly the whole
  path's; but unused std code would still cost ~12 M per 556 lines and more with the read. It is a
  trade-off against the bar, and is not built.
- Meeting the bar needs D3 in full: relocatable, lazily read compiled code. Until then ADR 0071's
  host requests and ADR 0075's environment work still cost start-up.
- D1 alone should not land: it costs 1–3% more than the whole path.

## Not done

- **The image (D3, D4)**, in full: codecs for the checker's types, the fold's values and closures,
  the specialiser's state and relocatable chunks; lazy readers in the checker, the sandbox, the
  specialiser, the fold's pending statements, the VM and the JIT.
- **`helix check`** checks whole.
- **The compiler's name lookups** (`Compiler::resolve`, `ufcs_fn_slot`) search linearly; a separate
  change.

## Rejected

- **Reachability alone** — checking, folding and compiling only the std functions the app can
  reach. Host requests sit on the path every app runs (`app` calls `begin_asking` for every
  app, and `serve_asking` is a branch of `app`), so an app reaches them whether it makes requests
  or not; the gallery reaches most of std.
  It would also move the fold's budget: dropping std statements changes what the app's statements
  find left, unless std's spend is replayed as a constant — the withdrawn first D2's bookkeeping, without its
  guarantee.
- **A budget per module** (ADR 0070's own suggestion). It makes std's half app-independent, but it
  changes the app's fold in every program where std's statements and the app's together now
  compete for the budget (the gallery's statements fold differently), which the goal forbids.
- **std's state kept per process** (RESULTS §9.4): a phone app starts once per process.
- **Generated Rust that builds std's state**: megabytes of code where an image is data.
