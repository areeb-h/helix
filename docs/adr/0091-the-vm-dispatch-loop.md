# ADR 0091 — The VM's dispatch loop: what may live in it

- **Status:** Accepted — implemented (`src/vm.rs`, `tests/vm_dispatch.rs`)
- **Date:** 2026-12-05
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0088](0088-engines.md): the engines decided; the VM's dispatch is restructured first.
    This is that step.
  - [ADR 0079](0079-performance-gates-in-ci.md): the gate every change here is measured by.
  - [ADR 0074](https://github.com/areeb-h/helix/blob/claude/budgets/docs/adr/0074-interruption-and-budgets.md)
    (branch `claude/budgets`): budgets add a check to this loop. They could not be added at no
    cost to the loop as it was, and that is what led to this ADR.

## Context

Every program the VM runs goes through one function: `exec`'s dispatch closure in `src/vm.rs`,
a `match` over every opcode, 2,042 lines of code. LLVM allocates its registers as a whole. A
change to any arm can therefore move another op's state between a register and the stack.

Building budgets (ADR 0074) showed how badly this behaves. Small source changes that the hot ops
never execute moved VM programs by 0.5% to 6%, in both directions. Doing something useful in
the loop at no cost was not possible, because the loop's cost depended on everything else in it.

The variants below were built with the shipped layout: `bench/perf/profile.toml`, fat LTO and one
codegen unit. Each was measured with callgrind instruction counts, which are exactly repeatable,
on the gate's programs. The table shows the change against main.

| variant | what changed (each on the one before, unless said) | k1 VM | k5 VM | match | calls | closures |
|---|---|---|---|---|---|---|
| A1 | seven `TryJit*` arms moved to `#[inline(never)]` functions, given `&mut ip` | +4.87% | +4.96% | +3.34% | +3.23% | +3.44% |
| A2 | A1, with the op's line and column read lazily | −3.00% | +1.01% | −2.88% | −1.48% | −2.91% |
| A3 | A2, with `ip` passed by value and returned; `DfColumnVerb`, `DfJoin` and `GroupByAgg` moved out | −4.53% | −0.60% | −3.66% | −1.98% | −3.22% |
| **A4** | A3, with `if`, guard and `and`/`or` tests deciding a Bool inline, and everything else going to a `#[cold]` helper | **−4.53%** | **−1.69%** | **−6.70%** | **−3.29%** | **−3.34%** |
| A5a | A4, with `materialize_refused` and `interp_too_long` made `#[cold]` | −4.53% | −1.69% | −6.70% | −3.21% | −3.34% |
| A5b | A4, with four warm string, array and dict accumulator arms moved out | −2.78% | −0.61% | −4.70% | −1.10% | −0.57% |
| A6 | A5a + A5b, with the remaining formatted errors in `#[cold]` helpers and four error builders in other files made `#[cold]` | −2.38% | +0.42% | −4.76% | −0.91% | −0.71% |

What the variants show:

1. **Taking `ip`'s address costs every op.** `ip` is a local of the closure. Passing `&mut ip` to
   a function that is not inlined forces it into memory for the whole loop: A1 added a load and a
   store to every instruction of every program. An outlined op takes `ip` by value and returns the
   next one (A3).
2. **Positions are dead weight in registers.** Main read `chunk.pos[ip]` at the top of every op
   into `line` and `col`. Those two values are needed only where something may raise, so they were
   live across every arm. `ln!()` and `cl!()` now read the table by the op's index at the point
   of use.
3. **The common case decides inline, the rest goes out.** A condition is a Bool in every program
   that does not fail. `JumpIfFalse`, `GuardCheck`, `AndCheck` and `OrCheck` match `Value::Bool`
   in the arm. Anything else, which is `missing` or a type error, goes to a `#[cold]
   #[inline(never)]` helper. That helper keeps the old path exactly, word for word. Before,
   every condition called `as_bool` or `tri` and then dropped the popped value.
4. **Moving a warm arm out is not free.** A5b moved four arms out that run once per element of
   a string, array or dict accumulation. Programs that never execute those arms got 0.5% to 2.9%
   slower. The callgrind listings show why: the loop head's register assignment changed, and
   ordinary arms gained moves on their way back to it (`mov 0x70(%rsp),%r14; mov %r15,%rbp; jmp`
   before the jump that A4 makes directly). Only rare ops go out: the JIT entries run once per
   comprehension, and the DataFrame verbs once per call.
5. **Making a cold error `#[cold]` is neutral, not a gain.** A5a moved nothing measurable. A6 also
   made errors in other files `#[cold]`, and the tree-walker moved by +0.07%. The loop's existing
   error builders stay where they are. A new one goes out from the start, so the count does not grow.

## Decision

A4 is the loop. Its dispatch closure is 1,170 lines of code, down from 2,042. perf.yml measured
it against main's baseline, on every group and on both architectures:

| group | x86-64 | arm64 |
|---|---|---|
| VM programs (`vm/*/vm`) | −0.61% (`app`) to −6.70% (`match`); `updates_model` −5.98%, `freezer_model` −5.01% | not measured |
| the same programs on the JIT (`vm/*/jit`) | −0.58% to −6.75% | not measured |
| kernels on the VM | −0.64% (k8) to −4.51% (k1); k6 +0.008% | not measured |
| kernels on the JIT | k7 −0.77%, k9 −1.29%; the rest −0.03% to +0.10%, within the group's noise (0.17%) | not measured |
| tree-walker | −0.06% to +0.034%, within the group's noise (0.04% kernels, 0.21% programs) | not measured |
| start-up | gallery −0.69%, clock −0.04%, stopwatch −0.03% | gallery −1.02%, clock −0.07%, stopwatch −0.07% |
| events (per message) | gallery −1.34% to −1.35%, stopwatch −1.13% to −1.26% | gallery −1.55% to −1.56%, stopwatch −1.30% to −1.43% |
| idle (a timer round) | −1.61% | −1.88% |
| memory (DHAT) | unchanged, to the byte | not measured |

The 58 numbers that crossed their threshold downwards are lowered in `bench/perf/baseline.tsv`
with `faster:`.

### The rule for the loop

What may be in an arm:

- **A hot op's own work.** Push, pop, load, store, arithmetic through `binary`, jumps, calls and
  returns.
- **The common case of a test,** decided by a `match` on the value in the arm. Every other case
  calls a `#[cold] #[inline(never)]` helper that returns the result or the error.
- **Calls to functions that do the op's work** (`eval_field`, `binary`'s full path and so on),
  given only what they need.

What may not:

- **Anything that takes the address of `ip`.** An outlined op takes `ip: usize` and returns
  `Result<usize, HelixError>`, and the arm assigns it.
- **A source position read before something needs it.** Use `ln!()` and `cl!()`, never a `line`
  or `col` read at the top of the op.
- **A new error built in the loop.** A `HelixError::new` or `format!` added to an arm goes in a
  `#[cold] #[inline(never)]` helper instead.
- **A rare op's large body.** An op that runs once per comprehension, per call of a whole-frame
  verb, or more rarely, goes in an `#[inline(never)]` function. That function takes the loop's
  state as parameters, with `ip` by value.

### How a change is checked

1. **`tests/vm_dispatch.rs`, in every `cargo test`.** It checks four things:
   - The closure is within its code budget: 1,170 lines of code. Growing it means raising the
     constant in the same commit, where a reviewer sees it. A commit that moves code out lowers
     it.
   - Its lines that build an error's text are within budget: 25, down from 31.
   - `src/vm.rs` never takes `&mut ip`.
   - `chunk.pos` is read only by `ln!()` and `cl!()`.
2. **`bench/perf/run.py ab` on the release layout**, against the base, before pushing:
   `run.py build` for each tree, then `run.py ab --bin-dirs base,new --runs 3`. No number may rise
   beyond its group's noise in `bench/perf/baseline.tsv`. On the branch, perf.yml is the arbiter
   (ADR 0079).
3. **Measure the whole set, not the program the change is for.** A5b, aimed at string building,
   moved `strings` by +0.30% and every other VM program by up to +2.9%. Only the whole table
   shows that.

## Consequences

- Most of the gain came from two changes. Line and column no longer occupy registers for the whole
  loop, and a condition no longer costs a call. Every VM program, and every JIT program that falls
  back to the VM, runs 0.6% to 6.7% fewer instructions. Apps run their `update` and `view` here,
  so each event costs 1.1% to 1.6% less.
- The loop is not yet stable against every change. Variants A5b and A6 show that moving code out
  can still cost something elsewhere, through the loop head's register assignment. The tests catch
  the shapes known to cost. Anything else is caught only by measuring, which is why step 2 is
  part of the rule and not advice.
- Budgets (ADR 0074) are rebuilt on this loop with one dispatch instance. They poll in the cheapest
  form that measures free, decided there with the same table.
