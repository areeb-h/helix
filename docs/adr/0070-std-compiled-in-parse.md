# ADR 0070 — The standard library's parse, compiled in

- **Status:** Accepted — implemented (`src/stdimage.rs`, `src/stdimage/*.img`); amended
  2026-12-04: std's text compiled in deflated (Amendment)
- **Date:** 2026-11-30
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0069](0069-an-embeddable-runtime.md): an app starts in its host's process, so its
    front end is the phone's start-up time; embedded processes read no environment (D4).
  - [ADR 0050](0050-constant-folding.md) and [ADR 0051](0051-specialization.md): the fold and the
    specialisation, which decide what may be cached after the parse.
  - [ADR 0066](0066-for-loops.md): the loop-local notes, the parse's one effect beyond its tree.
  - `bench/embed/RESULTS.md` §1 and §8 (what start-up is made of), §9.4 (the per-process parse,
    rejected), §9.6 (this change, measured).

## Context

An app that imports `std.ui` spends most of its first frame in the front end, and most of that
on std.ui rather than on the app (`bench/embed`, stopwatch, main at `1289426`, 217.5 M
instructions from `App::start` to the first frame):

| | Ir | share |
|---|---:|---:|
| std.ui: lex and parse 300 KB of source | 67.6 M | 31.1% |
| module load (namespacing) | 10.9 M | 5.0% |
| type check | 30.0 M | 13.8% |
| fold and specialise | 63.6 M | 29.2% |
| bytecode compile | 28.9 M | 13.3% |

The clock, the smallest app with a timer, is 211.9 M: nearly all of a small app's start is the
same work on the same text, every start. §9.4 kept std.ui's parse for the life of a process; it
helped only a second start, cost the first one +1.6% and ~3.8 MB for the life of the process, and
made lambda bodies `Arc`. A phone app starts once per process, so it was rejected.

## Decision

**The parse of each compiled-in std module is made ahead of time and compiled in as an image; the
loader reads it back instead of lexing and parsing, when, and only when, the text it is about to
parse is byte for byte the compiled-in text.** Nothing after the parse is cached.

1. **What is cached: the parser's output, and only it.** The parse is a pure function of the
   text — no feature, option, environment or importer reaches it (the parser reads only fixed
   tables and pure functions of the rest of the crate) — so the tree read back IS the tree the
   parser would have built: every node, name, number (bits, `-0.0` included) and position. Its
   one effect beyond the tree, the uses of a finished loop's names it notes for the checker
   (ADR 0066), is in the image and noted the same way. Lambda bodies the parser shared stay
   shared (a body is written once, later lambdas refer back to it), because fold rewrites a body
   in place only where it is its only owner, and two closures over one body are equal functions.
2. **Keyed by the text, not by the path.** Which file the text came from does not matter: the
   compiled-in `<helix>/std/ui.helix`, a byte-identical copy on `HELIX_PATH`, beside the
   executable or in a built program's archive all read the image; a user's own `std/ui.helix`, or
   a copy that differs by a byte, is parsed. Resolution (which file `import std.ui` finds) is
   untouched, and so is what an embedded process reads: nothing new (ADR 0069 D4).
3. **It cannot be read stale.** An image is used only if its header's text length and hash are the
   compiled-in text's (an edited `std/*.helix` is parsed at once, with no step to remember), its
   codec key — a hash of `stdimage.rs`, `ast.rs` and `strfmt.rs`, computed at compile time — is
   this build's (a change to the tree's shape or to the encoding can never meet an old image), and
   it decodes completely (a damaged image is refused, never trusted, never a panic). Otherwise the
   loader parses, as it always did: an image can make a start slower, never different.
4. **It cannot be committed stale.** A test holds each committed image to `encode(parse(text))`
   byte for byte, so a std edit or a parser change that alters std's tree fails the gate until the
   images are made again (`UPDATE_STD_IMAGE=1 cargo test --lib stdimage`). Others hold the decoded
   tree to the parse (`Debug`, loop-local notes, sharing), and the whole front end to itself:
   stopwatch, gallery, clock and a `std.model` program load, fold and compile to the same folded
   tree and the same bytecode with the image as without, and errors that point into std (fold-time
   and run-time raises inside std.ui and std.model, an app's arity, export and type mistakes about
   std) are the same text, file, line, caret and help.
5. **The format** (`src/stdimage.rs`): little-endian; a header, every distinct string once, the
   loop-local notes, then the statements in prefix order — a tag byte per node, LEB128 sizes,
   zigzag integers, raw `f64` bits, and each line as the difference from the previous one, so an
   edit that shifts every later line changes few bytes of the image (git stores it as a small
   delta). std.ui's image is 220 KB against 300 KB of text. The encoder is test-only; a shipped
   binary carries the images and a ~20 KB reader.

### Why nothing after the parse is cached

Each later stage depends on the app, and a cache of it would have to prove it does not:

- **Namespacing** gives std.ui the prefix `m<N>` and the line offset of its place in the import
  order, which the app decides.
- **The type checker is whole-program** and specialises a body at its call sites (`Type::Function`'s
  `origin`): std.ui's functions are re-typed for the app's calls.
- **The fold** has one budget for the whole program (`FUEL_PER_PROGRAM`), spent in program order
  across std and app, and what it folds decides when a raise is reported (before anything runs,
  or at run time, after the program's earlier output); specialisation clones std's functions for
  the app's call sites. A cached std half would change what the app's half may fold.
- **The compile** consumes the folded program and the checker's types, keyed by node address.

A future step that wants these must first make them app-independent by construction (a check of
std's bodies that does not see the app's calls; a fold whose budget is per module), and prove
it with the same differential tests. Not done here.

## Consequences

- Start-up, `bench/embed`, `App::start` to the first frame (RESULTS.md §9.6): stopwatch
  217.5 M → 156.3 M Ir (**−28.1%**), clock 211.9 M → 150.8 M (**−28.9%**), gallery 516.9 M →
  456.5 M (−11.7%); wall, interleaved A/B, first frame in a fresh process: stopwatch 43.5 →
  30.3 ms, clock 41.2 → 29.8 ms, gallery 90.4 → 83.1 ms (medians).
- Size: the image adds 221 KB and its reader ~37 KB. The same change makes the compiled-in text
  one copy instead of two (`EMBEDDED` was a `const`, copied at each use), which saves 300 KB, so
  a stripped `helix` and the phone's minimal host are each ~45 KB smaller than before.
- A std edit is correct at once and fast after `UPDATE_STD_IMAGE=1 cargo test --lib stdimage`;
  the gate fails until then. A parser change that alters std's tree needs the same.
- The AST definition and the image codec are tied: changing either changes the codec key, so the
  images must be made again (the gate says so).

## Rejected

- **The parse kept per process (§9.4):** pays on the first start, which is the phone's only one.
- **A build script that parses std:** the parser reads tables from much of the crate (the view
  props, the builtin registry, the component docs), so a `build.rs` would have to compile most of
  Helix twice; a committed image held to the parse by a test gives the same guarantee for none of
  that.
- **Generated Rust that builds the tree:** megabytes of code where 220 KB of data does.
- **An image of the checked, folded or compiled std:** see above; not app-independent.

## Amendment (2026-12-04): the text, deflated and read only when needed

With the parse in the image, a start had no use for std's text, yet carried it: 303 KB of
std.ui in every binary, copied into the module and its span, its lines counted, and compared
with itself and hashed to find the image. Now each compiled-in module's text is in the binary
deflated (`src/stdimage/*.helix.z`, made with the images by `UPDATE_STD_IMAGE=1 cargo test --lib
stdimage`; std.ui is 92 KB) and a module's or span's source is `module::Source`, which for a
compiled-in module refers to it and inflates it once per process on first read.

- **Point 3 holds with the hash made at compile time.** The text's length, hash (the same
  `mix`, `stdimage::const_text_hash`) and line count are computed from `std/*.helix` when Helix
  is compiled; an image is still used only when its header names this build's codec key and
  that length and hash. A copy of std's text from disk or an archive is known by its length and
  hash, the check that already said an image was made from it. A `.z` made from another text is
  not used (the text is compiled in plain), so an edited std still runs at once.
- **Point 4 gains a test**: each `.z` inflates to its `std/*.helix` byte for byte, and a damaged
  one is refused (the decoder, flate2's, already in every build, errors and never panics; its
  output is checked against the length and hash).
- **Who reads the text**: an error located in std (caret line), `helix doc` on std.ui, a
  recording's program hash and a built program's archive. They read the same bytes as before,
  and each has a test. A host's stop, an error raised in std.ui's loop that nothing reads past
  its first line, is not located, so `App::stop` does not inflate it.
- **Measured** (`bench/embed`, interleaved with `12132fe`): stripped `helix` (gate build)
  24,067,416 → 23,806,680 bytes and the phone's minimal host 18,317,256 → 18,055,264 (each
  ~260 KB smaller); start-up stopwatch 156.6 M → 154.9 M Ir, clock 151.0 M → 149.3 M, gallery
  456.4 M → 454.4 M; `App::stop` 1.1 M cheaper. At the bench build's 16 codegen units a gallery
  tab switch read 0.14% dearer, from functions this change does not touch being laid out
  differently; with the release profile's layout (fat LTO, one codegen unit; `bench/perf/profile.toml`,
  five alternating rounds on one CI runner, medians against 936d537) every number is at or below
  the base: the tab switch −0.017%, stopwatch events −0.04 to −0.05%, start-up stopwatch −1.19%,
  clock −1.20%, gallery −0.43%, `App::stop` −28% (stopwatch) and −11.8% (gallery), start-up bytes
  −1.7% and −0.8%, peak −3.8% and −2.5%; frames identical.
