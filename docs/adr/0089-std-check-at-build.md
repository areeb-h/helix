# ADR 0089 — std's check, done when Helix is built

- **Status:** Accepted — the check half implemented (`src/stdimage/front.rs`,
  `src/types/image.rs`, `src/stdimage/*.front`, `build.rs`); the fold and compile halves not
  built (see "What is not done"). Step **P** of [ADR 0087](0087-breaking-now.md) is therefore
  partly done.
- **Date:** 2026-12-05
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0087](0087-breaking-now.md) §I, step P: std's half of check, fold and compile done when
    the binary is built, so a start pays only for the app's own code; props read in one pass.
  - [ADR 0070](0070-std-compiled-in-parse.md): std's parse compiled in. Its rules for an image
    (keyed by the text, held to the code by a test, refused when damaged) are followed here.
  - [ADR 0076](https://github.com/areeb-h/helix/blob/claude/std-compiled/docs/adr/0076-std-front-end-once.md)
    (branch `claude/std-compiled`): the cut between std's half and the app's, and what an image
    of the fold and the compile would have to hold.
  - [ADR 0079](https://github.com/areeb-h/helix/blob/claude/perf-gates/docs/adr/0079-performance-gates-in-ci.md):
    the gates every number below is held to, and the `check` group this ADR adds first.

## Context

An app that imports `std.ui` has std.ui as its module 0: its statements come first in the
program, under the prefix `m0$` at line offset 0, whatever the app is. ADR 0070 compiled in the
parse of them. Everything after the parse still ran over all of std at every start. The new
`check` group (release layout, callgrind, CI's x86-64 runner, main at `b06118b`) prices the
front end of four apps by stage:

| app | check | fold | compile |
|---|---:|---:|---:|
| stopwatch | 26.6 M | 57.7 M | 30.0 M |
| starter | 37.5 M | 82.6 M | 45.3 M |
| files | 59.7 M | 73.4 M | 44.8 M |
| gallery | 73.8 M | 102.7 M | 40.1 M |

`import std.ui` and `print(1)` alone spend about 22 M of it in the check. ADR 0087 B and A (typed
messages, strict checking) put more of the language's weight on the check, and P is the room for
it.

## Decision

**The checker's state where std's statements end is made ahead of time and compiled in as a
front-end image per compiled-in std module (`src/stdimage/ui.front`, `model.front`); a check whose
module 0 is that module, read from its compiled-in parse image, starts from the image and checks
the app's statements only.** The fold and the compile run as before.

1. **What is held.** Everything the check of the app's statements reads of std's: the type of
   every name in the environment; the six name sets (mutable globals, declared functions, value,
   deferred and function globals, literal temporaries); the specializations memoised and their
   count; the receiver types the check recorded for std's nodes; and, for each function, which of
   std's statements holds its body (`Body::In`, a borrow of the program's own statement, so a
   specialization at an app's call site checks std's real body, exactly as before). The receiver
   types are keyed by address in the checker, so the image names each node by its place in a
   preorder walk (`visit::walk_stmt`) of std's statements; reading it back walks the program's
   own statements once and keys the types by their addresses.
2. **Why it is the same check.** The check runs in program order and std's statements can name
   nothing of the app's, so what it knows on reaching the app's first statement is a function of
   std's text and of this build alone. The image is made by that check (`types::write_std_image`
   runs `Checker::check_module` over std on its own) and read back into the same `Checker`; the
   app's statements are then checked by unchanged code (`types::check_prefixed`). The only order
   the maps are read in is the suggestion for an unknown name, which now sorts its candidates.
3. **When it is read.** `module::Loaded::std_prefix` says that module 0 is a compiled-in std
   module and how many statements are its, and `from_image` says they came from the compiled-in
   parse image (ADR 0070), which the front-end image describes by position. The image is read
   only if its header's key is this build's, its text length and hash are the compiled-in
   text's, the parse image's hash and the statement count are those it was made over, and it
   decodes completely (every index in range, every type entry in terms of earlier ones, depth
   bounded). Anything else, and std is checked from source, as it always could be: an image can
   make a check slower, never different. A `helix eval` and a program whose module 0 is not std
   check as before.
4. **It cannot be read stale.** The key (`HELIX_FRONT_KEY`, `build.rs`) is a hash of every
   source Helix is compiled from — every file under `src/` and `std/`, and `Cargo.toml` (which
   says which features and dependencies there are) — by path and content, excluding the derived
   images (`*.front`, `*.img`, `*.z`), which are each held to the sources by a test. An edit
   anywhere in the checker, the parser, a builtin's signature or std makes every committed image
   unreadable at once. (0070's codec key hashes three files because the parse depends on three;
   the check depends on most of the crate, so this one hashes all of it.) The key is a value
   `build.rs` hands to rustc, never read at run time (`envdocs::INTERNAL` says so).
5. **It cannot be committed stale.** `stdimage::front::tests::the_images_are_what_this_build_makes`
   makes each image twice, holds the two to each other byte for byte and the committed one to
   them, and fails until they are made again:
   `UPDATE_STD_IMAGE=1 cargo test --lib stdimage` (the same command as 0070's images; run it,
   then the tests). The gate therefore fails on any source edit until the images are remade.
6. **Exact, by an oracle.** `every_program_importing_std_is_the_same_program_either_way` loads
   every program in the tree that imports std (examples, tests, bench, scripts, docs: 35, every
   one of which reads the image) and runs its front end both ways — from the image and with std
   checked from source — and compares, in order: every receiver type by place, every error (text,
   file, line, caret, help), the folded program, and the compiled bytecode (every chunk, constant,
   name and global). `a_damaged_image_is_refused` truncates and flips every byte region of the
   image and requires a refusal, never a panic.
7. **Deterministic.** The image is written from sorted maps (names, keys, places) with types
   deduplicated by their printed form into a table; nothing in it depends on a hash map's order,
   an address, the host or the time. The test makes each image twice in one process and requires
   the same bytes; CI makes them again on its own runners — the gate profile with `postgres`
   (the test job), the dev profile with `dataframes` (the features job) and the phone build
   (`--no-default-features --features mobile`, the mobile job) — and requires the committed
   bytes, so a key or an image that depended on the host, the profile or a feature would fail
   there. The checker reads no feature (ADR 0032: a feature gates a builtin's body, never its
   name or signature), which is why the phone build can read the image the default build makes.
8. **Trusted like code.** Only ever compiled in (`include_bytes!`, an immutable static in ADR
   0069's audit table); never read from disk, the environment, an archive or a bundle. The reader
   is total (LEB128 with overflow checks, bounded type depth, every index checked) and has no
   `unsafe`.

### The props pass (ADR 0087 P's second half)

`view::parse` read a node's props record once per prop it looked for. It now reads it in one
pass, dispatching on each key once, with the same results for every key, value and error
(`view` tests, the gallery's frames byte for byte). The gallery's tab switch falls 5.5–5.7%.

### The fold and the compile hash names with FxHash

With std's check read from the image, the fold measured 0.24–0.39% more instructions on every
gate app (stopwatch 57.68 M → 57.87 M on CI), all of it in the allocator: the check no longer
allocates and frees std's temporaries, so the fold's first allocations of each size extend
fresh pages (`mi_page_free_list_extend`, `_mi_malloc_generic`) where they used to reuse freed
blocks. The work moved, it did not grow — the check fell by 17 M — but the gate holds each stage
to its own number, and a stage that costs more is a cost. So the fold and the compile were made
cheaper where they spent the most on nothing: the specializer's memo (keyed by a function name
and its arguments' bindings), its function, devirtualisation and closure tables, the fold's
name sets, the compiler's function sets and the JIT's analyses hashed program names with std's
randomly keyed SipHash (about 6 M of the stopwatch's fold, 2 M of its compile). They now use
the FxHash the checker, the interpreter and the VM already use for the same names. This is no
security change: the keys are the program's own names and literals, which the checker already
hashes with Fx before the fold sees them, and a program that wanted to burn time could already
loop; SipHash stays where the keys are data (ADR 0033's frame dictionaries). Nothing read these
maps in order (with random keys, an order-dependent result would already have differed from run
to run), and the folded program and the kernel sites of all 303 programs under `examples/`,
`tests/`, `bench/` and `docs/` (277 of which compile) are byte for byte the same across the
change (`HELIX_FOLD_DUMP=all helix jit-explain`, before and after).

## Measurements

CI's perf gate (`perf.yml`, release layout, callgrind), the branch's head against main
`b06118b`, median of 4 runs interleaved with main's code:

| | main | after | change |
|---|---:|---:|---:|
| start, stopwatch (x86-64) | 141.9 M | 118.0 M | −16.9% |
| start, clock (x86-64) | 136.9 M | 113.2 M | −17.3% |
| start, gallery (x86-64) | 412.4 M | 378.9 M | −8.1% |
| start, stopwatch (arm64) | 130.9 M | 108.1 M | −17.4% |
| check, stopwatch | 26.6 M | 9.4 M | −64.5% |
| fold, stopwatch | 57.7 M | 53.6 M | −7.1% |
| compile, stopwatch | 30.0 M | 27.2 M | −9.3% |
| gallery tab switch | 30.8 M | 29.1 M | −5.7% |
| stopwatch start allocations (DHAT blocks) | 362,560 | 300,085 | −17.2% |

Every gate number is at or below main's but two, both inside their thresholds or explained:
`aarch64/stop/stopwatch` +0.57% (+16 K instructions, all in mimalloc's `_mi_page_free_collect`
while the process frees the same objects in the same order; on x86-64 the same number falls
0.33%), and `vm/nested/walker` +0.21% against a 0.62% threshold (`memcmp` on differently aligned
strings; the program does not import std). See "Costs".

## What is not done, and why

The fold and the compile are std's larger half (stopwatch, after this ADR: 53.6 M and 27.2 M
against the check's 9.4 M, most of it still std's). Their state at the cut was measured
(stopwatch, `b06118b`):

- the fold's sandbox: fuel left 5,027, one futile label, 18 pending bindings, 169 typed copies,
  232 hoisted functions and about 28 data values (closures among them, shared by `Rc`), a take
  cache of 22 entries keyed by address;
- the specializer: 220 function definitions, a memo of 266, 6 bound closures, the next clone id
  267, 718 nodes in its budget, 44 globals.

Making them images needs, as ADR 0076 D3 found:

- a codec for `Value` and function values that keeps `Rc` identity (closures share bodies and
  captures, and the fold rewrites a body in place only when it is its only owner);
- std's folded statements with their types, and std's clones left pending at the cut and folded
  after the app's statements (0076 D2), so that clone numbering and fuel are the whole path's;
- relocatable compiled chunks: std's global and function slots shift with the captures the app's
  fold hoists and the clones it makes, and the compiler's kernel analyses read callees' facts;
- lazy reading per function (checker bodies, sandbox globals, the specializer's definitions, the
  VM's chunks), so that unused std code costs nothing, measured against the per-event bar.

Each is a change to the fold's or the compiler's data model, and each must be proved exact by
the oracle above. They are not built here. The options are: (a) build them as ADR 0076 D3 lays
out, one stage at a time behind this ADR's oracle and key (the fold first, then the compile);
(b) go straight to milestone 5's bundles, which compile std and the app together and so need no
relocation, for built apps only (source-mode starts keep today's fold and compile).

## Costs

- **Size.** The images are 55.5 KB (std.ui) and 238 bytes (std.model), with a reader of a few
  KB. The phone build (aarch64-linux-android, release, stripped) is 11,799,832 bytes on main and
  11,869,656 with the check image (+69,824; budget 12,700,000).
- **An edit under `src/` or `std/` needs `UPDATE_STD_IMAGE=1 cargo test --lib stdimage`** before
  the gate passes (a std edit already did, for 0070's images). Until it is run, the build checks
  std from source, so nothing is wrong, only slower, and the test says what to run.
- **The arm64 stopwatch's stop** (from its last frame to the end of the process) is +0.57%,
  16 K instructions in mimalloc's page collection as the process frees the program: Helix's own
  instructions there are the same as main's to the instruction, and on x86-64 the same number
  falls 0.33%. The start the image saves (−22.8 M on arm64) pays for it 1,400 times over, but
  the gate holds stop to its own number, so this line is not lowered and is reported as a cost.

## Rejected

- **Reading the image from disk or a bundle beside the binary:** an image is code's output and is
  trusted like code; one that could be swapped would let a file decide what the checker believes.
- **A key from a few files, like 0070's:** the check depends on the checker, every builtin's
  signature, the module loader and std; a narrow key would let an edit meet an old image.
- **Running the check in `build.rs`:** it would compile most of Helix twice. A committed image
  held to the code by a test gives the same guarantee.
- **Imaging the fold's and the compile's state now, without relocation and Rc-preserving codecs:**
  not exact (0076's withdrawn first D2 folded std's clones differently in five programs).
