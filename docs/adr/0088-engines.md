# ADR 0088 — The engines: what each is for, and what replaces what

- **Status:** Accepted. Decided 2026-12-05 from the engine report; each step lands only through
  [ADR 0079](0079-performance-gates-in-ci.md)'s gate.
- **Date:** 2026-12-05
- **Deciders:** Areeb + Claude
- **Related:**
  - Evidence: [the 2026-12 engine report](../research/2026-12-engines.md) (every number below is
    from it; estimates are marked) and its scripts in `bench/engines/`.
  - [ADR 0079](0079-performance-gates-in-ci.md): the gate every step below is held to.
  - [ADR 0087](0087-breaking-now.md): step P (std's front end at build time) and step A (strict
    typing), which two of these steps wait for.
  - [ADR 0065](0065-rules-to-rust.md): `helix emit rust`, the ahead-of-time path.

## Context

Helix has three engines: a tree-walker, a bytecode VM and a Cranelift JIT. The owner asked
whether all three are needed, and for decisions. The rule they are judged by is the owner's:
nothing slower, no longer start-up, no security trade-off. What the report measured:

- **The VM** runs every program and is the only engine on phones (the mobile VM equals the VM to
  within 0.1%). It is 1.85× the walker over `bench/general`; its dispatch loop is 27–59% of the
  language-heavy programs and 6–17% of the apps.
- **The walker** has 1,546 lines and 73 KB of code of its own; the 10,613 lines of helpers it
  shares with the VM stay either way. Users reach it through `HELIX_NOVM`, the REPL and **fold**,
  which proves constants in a sandboxed walker at every start: 11.8 M instructions of the
  stopwatch's 154.9 M phone start-up (7.6%). As the oracle it found 26 of the 32 recorded
  engine defects (the VM was wrong in 14 of them).
- **The JIT** is the difference between 100–1,000× C and 1.3–3.5× C on kernels, and a cost
  everywhere else: it compiles eagerly, so every app start pays 15.6 M instructions for
  `std.ui`'s 18 functions (+11.3% on the stopwatch), no general program gets faster, and it adds
  4.58 MB to the binary, which a phone's 12.7 MB budget cannot take.

## Decision

### 1. Three roles, no fourth engine

| engine | role | where it ships |
|---|---|---|
| VM | runs every program | everywhere |
| JIT | compiles numeric kernels, lazily | desktop and server builds only; never on phones |
| tree-walker | the oracle the other two are checked against | CI and `dev` builds, behind an `oracle` feature, once step 3 below has landed |

No change adds an engine. A faster VM **replaces** the stack VM (step 4); it is never a fourth.

### 2. The JIT compiles lazily, off the event thread

A kernel site compiles on its first execution over enough elements, and a function on its
K-th call; the VM runs it until then, and the compile happens on a background thread that swaps
the site's entry in when ready, so no event waits for Cranelift. Effect: −15.6 M instructions on
every desktop app start; kernels compile the same functions once, so their totals stay within
the gate. The thresholds are chosen by measurement and recorded in `bench/perf/baseline.tsv`.

### 3. Fold's sandbox and the REPL move to the VM; then the walker leaves shipped builds

Fold compiles a candidate to bytecode and runs it under the same fuel and depth limits (the fuel
counter is the one ADR 0074's budgets work adds, at no cost when off). It lands only if fold
costs no more than today on every start-up number. It is measured **after P**: P moves std's
fold to build time, so what remains at start is the app's own code, and that is what the walker
and the VM are compared on. The REPL compiles each line against the session's globals. Then
`HELIX_NOVM`, `helix test --engines` and the three-engine doc runs move behind the `oracle`
feature, which CI always builds. Saving: at least 73 KB in shipped binaries, and start-up
independent of a second engine.

### 4. The VM: dispatch first, then quickening, then a register VM

1. **Dispatch restructured** (in progress with ADR 0074): cold arms and error paths out of the
   dispatch loop, so the hot loop is small and its register allocation stable. The report and
   the budgets work both found that today a small change to the loop moves programs by
   0.5–6% either way; nothing else in this list can be measured cleanly until that is fixed.
2. **Quickening and inline caches**, in small gated steps: specialized ops after a site's first
   execution, a per-site cache for field reads and method calls, superinstructions for the
   commonest pairs. Estimate: 5–15% on records, closures, match and calls; about 0 on the apps.
3. **A register VM over the typed IR**, as the stack VM's replacement, after ADR 0087's steps P
   and A (every expression typed, std compiled at build time). Estimate: 1.3–2× on
   `bench/general`. Its risk is start-up (register allocation costs more than stack code), so it
   lands only at or under the start-up numbers of that day. The JIT's analysis then works on the
   same IR instead of re-deriving it.

### 5. Phones get compiled kernels ahead of time, through `helix emit rust`

`mobile package` emits the app's kernels as Rust (ADR 0065's path, extended to the kernel
subset) and compiles them with LLVM in the per-app build it already runs. The phone gets
compiled kernels with no compiler in the binary, no code generated at run time (which iOS
forbids anyway) and no start-up cost; LLVM's vectorization reaches the gaps Cranelift cannot
close (k4 6.4×, k1 3.5×, k2 1.8× against the best reference). Chosen over Cranelift object files
because it is one path with the larger optimizer, and it already exists for rules. Conditions:
float semantics bit for bit with the VM (no fast-math, no FMA contraction, no reassociation),
checked as a fourth column of the engine-parity tests; the bundle records which source each
compiled kernel came from and is checked at load.

### 6. Rejected

- **A JIT-only design.** Compiling everything with Cranelift: start-up +38% (estimate); the
  most it removes is the dispatch share (6–17% of the apps); iOS forbids it; 4.6 MB on phones.
- **LLVM as a JIT.** Tens of MB of binary and a compile per function one to two orders of
  magnitude above Cranelift's (estimate): fails both start-up and size on every target. LLVM
  is used ahead of time only (5).
- **The JIT on phones.** +4.58 MB and +15.6 M per start.
- **Removing the walker outright.** The oracle catches the VM's mistakes; the cost of keeping
  it in CI is nothing at run time.

### 7. Integers are checked

`Int` arithmetic that overflows is an error, not a wrap; wrapping arithmetic is spelled
explicitly. A silent wrap is a wrong answer (an amount, an index, a size) and a known class of
security defect, so this is a correctness fix. It lands together with what keeps it off the hot
paths: range facts in the JIT, so a proven loop index carries no check, and checks in the
broadcast operators written so they still vectorize. Measured by proxy in Rust: free on k3, k6
and k7, +22% on k9 and +502% on k4 without those (vectorization lost). The change lands under
ADR 0079's `fix:` reason only for whatever remains after range facts and vectorizable checks,
and that remainder is reported per number before it lands.

### 8. Where the gaps to Go and Rust close, in order

1. **Cliffs** (40–900×, no code generation changes): `all`/`any` as short-circuiting reduces;
   calls to pure numeric functions inlined into a kernel; `clamp`, `hypot` and two-argument
   `log` compiled.
2. **k9:** compile the loop nest as one kernel (the VM enters the inner reduce at about 7,600
   instructions per call today).
3. **k7:** one allocation per string (`Rc<str>` or short strings inline) and formatting into
   the final buffer.
4. **k1:** the JIT's code for modulo by a constant, then fusion of the maps into the reduce.
5. **k3, k5:** diagnose against Go's loops (a per-term poison test and the `Int`→`Float`
   conversion are the candidates in k3).
6. **Vectorization:** ahead of time through LLVM (5).

## Consequences

- One engine runs apps on phones; the JIT is a desktop accelerator that no start pays for; the
  walker costs shipped builds nothing and keeps checking the other two.
- VM work has an order: nothing that moves the dispatch loop lands before the restructure.
- Every step is a separate change held to ADR 0079's gate; the estimates above are replaced by
  measurements as each lands.
