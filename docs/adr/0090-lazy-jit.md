# ADR 0090 — The lazy JIT: when a site or a function compiles, and where

- **Status:** Accepted (implemented)
- **Date:** 2026-12-06
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0088](https://github.com/areeb-h/helix/blob/claude/engine-decisions/docs/adr/0088-engines.md)
    (branch `claude/engine-decisions`), section 2: the JIT compiles lazily, off the event thread.
    This ADR is the rules that section asked for.
  - [ADR 0079](https://github.com/areeb-h/helix/blob/claude/perf-gates/docs/adr/0079-performance-gates-in-ci.md):
    the gate every number below is held to.

## Context

The JIT compiled every site and function it could before the program started. On the desktop
build every app start paid for that: 15.6 M instructions for `std.ui`'s 18 Cranelift functions
on the stopwatch (154.2 M with the JIT against 138.5 M without, +11.3%), 7.8 M on the gallery's
replay and 6.4 M on orbit's, for code that runs over a handful of elements and never repays its
compile. Kernels, where the JIT is 30–160× the VM, compile a few functions and run them over
millions of elements; they must lose nothing.

## Decision

### 1. What compiles, and when

Nothing compiles before the program runs. The JIT keeps a **heat** per site and per function:

| what | becomes hot | why that number |
|---|---|---|
| a kernel site (`map`, `filter`, `any`/`all`, `reduce`, `scan`, a fused pipeline, a nested reduce) | at its first execution over **16** elements or more, or once the elements it has run over, plus **16** per execution, add up to **1,024** | below 16 elements the VM's loop costs less than the call into native code and its marshalling; a site run many times over small arrays is a loop in disguise, and 1,024 elements of VM work is about what one Cranelift function costs to compile (0.87 M instructions per function in the engine report, against 300–14,000 per element on the VM) |
| a user function | at its **1,024th** call; a function that calls itself (a loop) at its first | a function called a few hundred times over a program's life never repays its compile; a tail-recursive loop runs once and does all its work inside that call |

A site asks once per execution, before it touches any entry point, so it switches engine only
between executions, never inside one. A function switches between calls. Whatever runs on the
VM before that is the same program the JIT runs after it: both engines are checked to give the
same answers (section 4), so when the switch happens is unobservable in what the program
prints.

The heat lives in the JIT (`Jit::hot`, one compare once a site is hot) and, for functions, in
the VM's per-program table of function entries (`FnCells`), so it carries from one event to the
next: a function called 300 times per event compiles in its fourth event.

### 2. Where it compiles

Cranelift's back end runs on one thread, `helix-jit`, started at the first compile. The VM's
thread builds the IR, hands it over, and keeps the module: it copies the finished code in and
makes it executable, so only that thread ever writes or publishes executable memory (W^X is
unchanged).

- **In the background** when Helix may use more than one thread (`HELIX_THREADS`, else
  `RAYON_NUM_THREADS`, else the machine's cores, read without building the thread pool). The
  VM runs the site or function until the code is ready, and installs it between executions.
  **No event waits for Cranelift.** An execution over at least **4,096** elements compiles
  where it is instead: running it on the VM would cost more than waiting.
- **At the trigger** with one thread (`HELIX_THREADS=1`, which ADR 0079's gate runs with): the
  same code, compiled when it becomes hot, so a run does the same work every time and the gate's
  numbers are exact.

### 3. What is the same

- The code generated for a site or a function is the eager JIT's, unit for unit: the same
  analyses decide what is eligible and the same Cranelift settings compile it. No fast-math,
  no reassociation.
- A function's units compile together with the functions it calls, as before.
- Embedded hosts and phones have no JIT and are unchanged.

### 4. How both modes are tested

- `on_every_jit` (`src/vm/tests.rs`): every test that runs a program on the JIT runs it on the
  eager JIT and on one lazy JIT, in turn: compiling everything at its first use; part-way
  through (a site after 40 elements of work, a function at its third call), so the same site
  and the same function run on the VM and then natively in one run; and on the background
  thread, where the VM runs on until the code arrives. The answers must agree.
- `the_lazy_jit_compiles_what_the_eager_one_does` (`src/jit/codegen.rs`): over every kernel,
  general program and app, warms every function and asks for every site, and checks the lazy
  JIT compiles exactly what the eager one does, with the same shapes.
- ADR 0079's gate runs the synchronous mode.

## Consequences

Measured on the release layout (`bench/perf/run.py ab`, callgrind, HELIX_THREADS=1):

NUMBERS

- A program that compiles nothing no longer pays for the JIT, beyond a table of heat.
- A kernel's first execution runs on the VM only when it is under 16 elements.
- Cranelift's memory is the compiler thread's, so the VM's heap is what it would be without
  the JIT.
- The thresholds are constants (`Tuning::measured`); there is no setting for them.
