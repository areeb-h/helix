# ADR 0090 — App bundles: a built app starts from its compiled program

- **Status:** Accepted (design; built after step P lands, in §7's order). Milestone 5's
  "verified compiled-bytecode bundles" ([road to 1.0](../road-to-1.0.md)), pulled forward as the
  rest of step P. §8–§11 were added at review.
- **Date:** 2026-12-06
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0089](https://github.com/areeb-h/helix/blob/claude/std-build-time/docs/adr/0089-std-check-at-build.md): std's check done when Helix is built. It left std's
    fold and compile, and gave two ways to do them: (a) ADR 0076 D3's images or (b) bundles.
    This ADR is (b).
  - [ADR 0087](0087-breaking-now.md) §I, step P: a start pays only for the app's own code.
  - [ADR 0088](0088-engines.md): the VM is the only engine on phones. The JIT is desktop-only
    and lazy.
  - [ADR 0069](0069-an-embeddable-runtime.md): the embedding API and the authority a host
    installs.
  - [ADR 0021](0021-capability-sandbox.md): the capability gate every authority-bearing builtin passes.
  - [ADR 0079](0079-performance-gates-in-ci.md): the gate every number below is held to.

## Context

After ADR 0089, a phone start still runs the whole front end on every launch: lex and parse of
the app, then the check of the app, and the fold and compile of std and the app together. The
x86-64 `check` group prices that front end. The stopwatch's 118.0 M start spends 9.4 M in the
check, 53.6 M in the fold and 27.2 M in the compile. The gallery's 378.9 M start spends 56.1 M,
93.7 M and 36.7 M. The phone build starts the stopwatch in 108.1 M, the clock in 103.5 M and
the gallery in 366.7 M (`aarch64/startup/*`).

Apps reach phones only through `mobile package`, which already knows the program, its
modules, its features and the runtime it links. Everything the front end produces is a
function of those inputs, so it can run once, there, instead of at every launch.

ADR 0076 D3 would have made the fold and compile images of std alone. That needs a codec for the
fold's state that keeps `Rc` identity, and relocatable chunks, because std's slots shift with the
app's. That design is superseded. A bundle compiles std and the app together, so there is
nothing to relocate. It also removes the app's own front end, which an image of std never could.

## Decision

### 1. What a bundle is

`app.hxb` is one file:

- **A header:** magic `HLXBC001`, the format version, the key (§4), and the body's length and
  checksum.
- **The compiled program:** exactly what `bytecode::compile_with_types` returns after the fold
  and the receiver rewrite. That is every chunk (ops, constants, `pos`, `n_params`, `n_locals`,
  defaults), `func_names`, `builtins`, `global_init`, `global_names` and `memoizable`.
- **The kernel tables:** empty in a phone bundle, which has no JIT. A desktop bundle (§7, step 4)
  carries the kernel trees and the trees of the functions the JIT may compile, and nothing else
  of the AST.
- **What the run otherwise derives from the AST:** `fn main`'s signature, for argument binding
  and `--help`; whether the program is multi-module; the entry prefix.
- **The spans:** each module's key, file name and first line, and the app's sources. The sources
  are there for error rendering, `--help` and replay. std's sources are not copied: they are
  already compiled into the binary (ADR 0070) and are named by key.

A bundle holds no types, no checker state, no AST outside the JIT's trees, and **no authority**:
no ceiling and no grants (§3).

Constants in compiled chunks are only scalars: `Int`, `Float` as its bits, `Str`, `Bool` and
`Missing` (the compiler's `add_const` sites). Literal parameter defaults are the only other
values. A literal default is literal data built from those scalars. `global_init` holds the
seeded floats and the Python namespace handle, which is recreated at load. No `Rc` is shared
between constants, so the codec has no identity to keep. The encoder refuses any other value
kind with the function it occurs in, and the corpus test (§2) proves none occurs.

`helix bundle <app> -o app.hxb` makes it with the same pipeline as `run_program_then`: load,
check, fold, `ufcs::resolve_by_type`, compile, then encode. A program that fails its check
gives the same diagnostics as `helix check` and no bundle.

### 2. Exactness: the oracle

A bundle is the same program as its source, and every CI build proves it again:

1. **Round trip:** for every program in the corpus, `decode(encode(p))` equals `p`: chunk by
   chunk, op by op, each constant by kind and bits, and `pos`. `encode(decode(b))` is `b`, byte
   for byte.
2. **Behaviour:** each program runs from source and from its bundle, on the VM. Output, exit
   status, the rendered error text and, for apps, every frame's bytes over the replayed session
   must be identical. The corpus is `examples/`, `bench/general`, the gate's apps, the rules
   models, and rust-mobile's examples and starter. A failing program fails with the same
   message from either, because errors render against the same spans and sources.
3. **Determinism:** a program's bundle is identical across two builds, and between the x86-64
   and aarch64 runners. So the machine `mobile package` runs on never matters. The perf
   workflow already has both runners, and its arm64 job compares its bundles with the x86-64
   job's.

A program that changes in source mode without a change in its bundle is impossible: §4's key
covers Helix, and the app's own bundle is rebuilt by every `mobile package`.

### 3. Trust: a bundle grants nothing its source couldn't

- **Authority is enforced at run time, by the host, at each call.** An embedded app runs under
  the `Grants` its host installs (`launch::start`, `Mode::Enforce`). The ceiling comes from
  the manifest beside the program, as in source mode, never from the bundle. Every
  authority-bearing builtin passes `capability::gate`, and every such method passes
  `gate_method`, when it is called. This happens in the builtin dispatch both engines share and
  is keyed by the builtin's name at run time. Nothing the checker concluded is trusted for
  authority. A crafted bundle that calls `http_get` in an app without `network` is denied at the
  call, exactly as the source would be. **Test:** for every gated name in `effect_of` and
  `method_effect_of`, a hand-made bundle that calls it under `Grants::none()` is denied.
- **A damaged or crafted bundle is refused before anything runs.** The body's checksum catches
  damage. Against an adversary, a **verifier** checks the decoded program before the VM sees it:
  - every operand is in range: constant index, local slot below `n_locals`, global slot,
    function index, builtin index, kernel index;
  - every jump lands on an instruction boundary inside its chunk;
  - every path through each chunk has a balanced stack, found by abstract interpretation over
    its control-flow graph, with the depth bounded;
  - call arities match the function table; `pos` has one entry per op; strings are UTF-8;
  - decoding is bounded: every length is checked against the bytes left, nesting is limited,
    and no allocation is larger than the input implies.

  A refusal is `StartError::Program("the bundle is damaged: …")`, naming the check that failed.
- **It also runs safely if the verifier is wrong.** On phones the VM is safe Rust: the only
  `unsafe` in `src/vm.rs` is the JIT's calls, and phones have no JIT (ADR 0088). Bytecode can
  therefore reach no memory and no authority the gate does not allow. The worst a verifier bug
  can do is a panic. The embedding boundary already catches panics (`Exit::Panicked`).
- **Fuzz test, both layers.** A deterministic mutation fuzzer runs as an ordinary `#[test]`: a
  fixed seed and a bounded count in the gate, and a long run weekly in CI. No new dependency.
  It takes valid bundles from the corpus, flips bits, truncates, splices and perturbs operands.
  It asserts that each mutant is refused, or that it ends normally, with an error or out of
  fuel, under `Grants::none()` with no denied call let through. It runs once with the verifier
  on, and once with it off, against the VM alone, to prove the backstop.
- **The JIT is never fed a bundle's claims.** A desktop bundle's kernel trees go through the
  same eligibility analysis that admits kernels from source, and a tree it would not admit is
  refused. The JIT's entry guards check argument types at run time, as today.

So the answer is both: refused, by the verifier, which is the guarantee; and safe if run anyway,
by the safe VM and the run-time gate, which is the backstop. The fuzz test proves each.

### 4. The key: a bundle from another Helix build is refused

The key is computed by `build.rs`, like `HELIX_FRONT_KEY` (ADR 0089). It is a 64-bit hash over
`src/`, `std/` and `Cargo.toml`, the bundle format version, and the Cargo features that change
what the compiler emits or what the VM accepts. The list of those features lives in `build.rs`,
and a test checks it against `Cargo.toml`.

The runtime refuses a bundle whose key is not its own, and the message names both keys. It
does not fall back to anything. A mismatch is a packaging defect, and `mobile package`'s test
(§5) is where it fails. The key exists to refuse the wrong build, not as a security boundary:
§3's verifier is that, so a non-cryptographic hash is enough.

### 5. Where `mobile package` builds it

In rust-mobile's `spike/package-shell.sh`, after the assets are laid out and `helix sync` has
pinned them:

```sh
BUNDLER=$("$ROOT/spike/build-bundler.sh" "$FEATURES")   # host Helix, the device's features
(cd "$ASSETS/app" && "$BUNDLER" bundle app.helix -o app.hxb)
```

`build-bundler.sh` builds the host `helix`, with `--no-default-features` plus the same
`FEATURES` the device library is built with, at the same Helix revision (`HELIX_REV`). It caches
the build per feature set under `target/helix-bundler/<features>/`. The device library and the
bundler then have the same key by construction (§4). Determinism (§2.3) means the host's
architecture does not matter.

The native shell starts `Program::Bundle(path)`, a new `embed::Program` variant, when
`app.hxb` is in the assets. Debug and release packages both ship it. `mobile run`, `mobile test`
and `mobile shot` stay in source mode: they reload on save. rust-mobile's package test fails
unless the packaged app reports that it started from its bundle.

`helix build`, the desktop executable, carries the bundle in its archive later, as step 4.

### 6. Expected effect on each start-up line

These are estimates from the x86-64 stage shares, marked as such. Step 1 measures the decoder
and verifier before step 2 lands. A bundle start skips the app's lex and parse, std's parse
image, the check, the fold and the compile. It adds reading and verifying the bundle, estimated
at 1–4 M for the stopwatch and linear in its size.

| line | after P | with a bundle (estimate) |
|---|---:|---:|
| `aarch64/startup/stopwatch` | 108.1 M | about 20–25 M |
| `aarch64/startup/clock` | 103.5 M | about 18–23 M |
| `aarch64/startup/gallery` | 366.7 M | about 180–190 M: its first frame's render is most of what is left |
| `startup/stopwatch` (x86-64) | 118.0 M | about 25–30 M |
| `startup/clock` (x86-64) | 113.2 M | about 22–27 M |
| `startup/gallery` (x86-64) | 378.9 M | about 185–195 M |
| `memory/*/start-peak`, `start-bytes` | today | lower: no AST, no types, no checker state |
| `events/*`, `stop/*`, `idle/*` | today | unchanged: the same bytecode, which §2 checks |
| source-mode starts (`helix run`, `mobile run`) | today | unchanged: that path is untouched |

The perf gate gains `startup/<app>/bundle` lines beside the source ones, on both architectures,
held like every other line. Binary size: the encoder is host-only, behind a `bundle-write`
feature the phone build leaves out. The decoder and verifier are estimated at 30–60 KB, which
is recorded in `docs/binary-size.md` and fits the 12.7 MB budget (11.86 MB today).

### 7. Order, each step through the gate

1. The codec, the verifier, `helix bundle`, the oracle (§2), the fuzz test (§3, §11), the
   float rule and its pinned bits (§8), the environment test (§9) and the target list (§10).
   Nothing consumes bundles yet. The decoder's cost is measured here.
2. `embed::Program::Bundle` and the `startup/<app>/bundle` perf lines.
3. rust-mobile: `build-bundler.sh`, `package-shell.sh` and the native shell's choice of
   `Program::Bundle`, with the package test.
4. Desktop: `helix build` carries the bundle, with the JIT's trees, after ADR 0088's lazy JIT.

A later option, not decided here: once every phone app starts from a bundle, the phone build
could leave out the lexer, parser, checker, fold and compiler (several MB). That needs `helix
replay` and error rendering to work without them, and a decision of its own.

### 8. Floats: the host computes the bits the phone would

Today the fold runs on the device, so a folded `sin(0.5)` uses the device's libm. With a bundle
it runs on the packaging host. glibc on x86-64, glibc on arm64 and Android's bionic may differ
in the last bit of `sin`, `exp`, `pow` or `log`. Such a bundle would not be the program the
source gives on the phone, and §2's oracle, which runs both on one machine, could not see it.
So a bundle's fold evaluates a float operation only when its result is the same on every
target.

**What the fold, the checker and the compiler can evaluate.** The checker evaluates nothing.
The compiler evaluates nothing: its constants are the literals the parser read. The fold runs
the walker over pure builtins, methods and operators, so it reaches the following:

- **The same bits everywhere, so folded.**
  - IEEE 754's correctly rounded operations: `+`, `-`, `*`, `/` and `sqrt`.
  - Exact operations: `%` (fmod), `abs`, `floor`, `ceil`, `trunc`, `round`, `min`, `max`,
    `clamp`, comparisons and `is_nan` and its kin.
  - Conversions between `Int` and `Float`, both correctly rounded.
  - `degrees` and `radians`: one multiplication by a constant the Rust compiler computes.
  - Decimal parsing and formatting, which are `core`'s correctly rounded routines written in
    Rust, the same on every target.
- **Computed by the platform's libm, so not folded in a bundle.** `exp`, `ln`, `log10`, `log2`,
  `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `sinh`, `cosh`, `tanh`, `cbrt`, `hypot`,
  `**` on floats (`powf`, and `powi`, whose evaluation order LLVM chooses per target), `mul_add`,
  and everything built on them: `erf`, `normal_cdf`, `normal_pdf`, `sigmoid`, `randn` (whose
  Box–Muller transform uses `ln` and `cos`), the `stats` functions that use `ln`, `exp` or
  `powi`, and autodiff's elementary functions.
- **The `g` format.** `strfmt` finds the exponent with `log10().floor()`, which is libm and can
  be one off next to a power of ten. It will take the exponent from `core`'s exact `{:e}`
  rendering instead, which corrects it on every target as well.

**How "not folded" is made complete.** Every libm call in the code the fold can reach goes
through one module, `src/fmath.rs`. In the fold's portable mode it abandons the attempt, the way
an impure builtin does today. Outside the fold it calls the same `f64` method, so run time is
unchanged. A source test, like ADR 0069's process-state test, refuses a direct `.sin(`, `.exp(`,
`.powf(` and so on anywhere in `src/` outside `fmath.rs`, `src/jit/` and tests. A new builtin
therefore cannot reach libm unnoticed.

Whether the portable mode is the only fold, or a bundle-only mode, is decided by measurement in
step 1:

- If no start-up or event line rises with it everywhere, there is one fold.
- Otherwise source mode keeps today's fold, and the oracle compares a bundle's bytecode with
  source folded the portable way. Behaviour is compared with source as run today; it is the same
  either way, because the device then computes the call with its own libm, as source mode's fold
  did.

**Test.** A table of each folded operation's result bits for fixed inputs, including halfway
cases, subnormals, `-0.0` and NaN payloads, is pinned in the repository. It is checked on the
x86-64 and arm64 CI runners. A second table asserts that each libm-class call is still a call
after a portable fold.

### 9. The fold reads nothing outside the program

Whatever the fold can see would be baked in at package time. It must see none of: the clock,
environment variables, the locale, files, the network, processes, a random seed it did not get
from the program, the host's word size or OS, or the program's own path.

**Where this holds today, and what step 1 adds:**

- **Builtins.** The sandbox abandons on every builtin the registry marks impure, which covers
  time, sleep, readers, writers, the network, processes and output. It also abandons on
  `source_path`, a frame, and anything over its fuel.
- **Methods.** Methods have no sandbox check of their own today: only `gate_method`, which is
  off outside an embedded run. Step 1 adds one, keyed by `method_effect_of` and by a new list of
  methods that read the outside, checked complete by a test over every method table.
- **`has_feature`.** It reads the build's features, so it is context, not a value, and the
  sandbox refuses it as it refuses `source_path`.
- **Randomness.** `random`, `random_int` and the rest are pure functions of an explicit seed
  (`src/rng.rs`), so folding them is exact. `randn` is libm-class (§8).
- **The interner.** `Symbol` numbers depend on first-seen order, which is the program's, not the
  host's, and never reach output.
- **Hash tables.** Anything the fold or the compiler iterates to emit code uses `FxHash` or an
  ordered map, never `std`'s per-process random `SipHash` keys. §2.3's determinism test catches
  a violation.

**Test.** The same app is bundled under a different `TZ`, `LANG`/`LC_ALL`, `HOME`, working
directory, environment, and a clock set years apart (with `faketime`, or a test-only clock
override in the fold). The bundles must be byte-identical. Each refused builtin and method also
has a fold test that shows the call survives the fold.

### 10. No target-dependent code in the front end

A host bundle must be exactly what the device would have compiled. A search of the lexer, the
parser, the checker (`src/types*`), the fold, `ufcs`, the compiler (`src/bytecode*`), the module
loader and the std images for `cfg(target_*)`, `cfg(feature)`, `cfg!` and pointer-size
dependence finds:

- **None in the front end proper.** The one `usize::BITS` use is in the image decoder's LEB128
  overflow check (`src/stdimage/front.rs`), which refuses rather than computes.
- **Several in builtins the fold can run.** `has_feature`'s answers come from features, and
  `jit::target_supported` depends on the target; the sandbox will refuse it (§9). The `http`
  builtins are `cfg(feature = "http")`, but they are impure and refused.
- **The interpreter's stack constants** (`STACK_RED_ZONE`, `STACK_SEGMENT`) depend on
  `debug_assertions`. They change where the walker grows its stack, not any value.
- **Word size and byte order** are implicit everywhere `usize` meets an `Int`, and in `FxHash`,
  whose output differs on 32-bit targets. Both are in §4's key: `target_pointer_width` and
  `target_endian`. Bundles are made for the 64-bit little-endian ABIs `mobile package` builds,
  `arm64-v8a` and `x86_64`. A 32-bit ABI would need its own bundler build.

So §4's key includes the feature list, `target_pointer_width` and `target_endian`, and nothing
else is target-dependent. A test checks this list the way §4's test checks the features. It
fails when a `cfg(target_*)`, `cfg(feature)` or `cfg!` appears in a front-end file, or in a
builtin the fold can reach, that the list does not name. So a new dependence must be added to
the key or refused in the fold.

### 11. Resource bounds a crafted bundle cannot escape

"The worst is a panic" in §3 is not the whole story. Some failures end the process outright,
where nothing can catch them: a native stack overflow, or an allocation the system refuses. Each
bound below applies to a bundle exactly as to source, at the place named:

- **Calls.** The VM keeps its frames on the heap. Every call path checks `frames.len()` against
  `VM_MAX_DEPTH` (= `interp::MAX_CALL_DEPTH`, 20,000) and raises an error: `CallFn`, the call of
  a value, the memoized path and the closure path in `src/vm.rs`.
  - A builtin that calls back into the program (`map`, `filter`, `reduce` with a closure) is
    nested VM execution on the native stack. Step 1 finds every such re-entry and makes it count
    against the same depth. This is a defect in source mode too, if one exists, and is fixed in
    source mode as well.
  - The walker, which never runs a bundle, keeps its `stacker` guard.
- **Fuel.** The VM has no fuel today. ADR 0074's budgets add it, at no cost when off. Until
  then, a bundle can run forever only as its source could (a tail-recursive function is a loop),
  and a host stops it the same way.
  - The verifier also refuses any backward jump the compiler does not emit, so a bundle has no
    loop that its source could not have.
  - When fuel lands, it is charged in the VM's dispatch, the same for both.
- **The decoder** is iterative over flat tables. Its only nesting is literal parameter defaults,
  bounded at 64 levels. Every length is checked against the bytes left before anything is
  allocated.
- **The verifier** is iterative: a worklist over each chunk's control-flow graph, with no
  recursion. It bounds `n_locals`, the stack depth it computes, constants, functions and
  defaults by limits recorded in the format, so loading a bundle cannot allocate more than its
  size implies times a fixed factor.
- **The fuzz test** (§3) runs every mutant in a child process:
  - an abort, a signal or a stack overflow is a failure;
  - a mutant that has not ended by its time limit is recorded, and is allowed only while the VM
    has no fuel and only for a mutant whose source form could also loop (after ADR 0074, a
    timeout is a failure).

## Rejected

- **ADR 0076 D3's fold and compile images.** A codec for the fold's `Rc`-shared state, and
  relocatable chunks, for a design that leaves the app's own front end at every start.
- **Compiling at first launch and caching the result on the device.** The first start still pays
  in full, and the app's writable storage would hold executable state, a tampering surface with
  no signature over it.
- **Trusting the APK's signature instead of verifying.** The signature says who packaged the
  file, not that the packager was right. A verifier costs little, and it turns a packaging
  defect into a refusal instead of a crash.
- **serde or bincode.** A dependency, and neither gives what is needed here: bounded decoding of
  hostile input, a stable byte layout for determinism, and verification.
- **Bundles instead of source.** Errors, `--help` and replay need the source, so the bundle
  carries it.
