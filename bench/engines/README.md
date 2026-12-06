# Engine benchmarks

Measurements for deciding what each of Helix's three engines (tree-walker, bytecode VM,
Cranelift JIT) is worth: speed, start-up, size, coverage and what it has caught. The decision
report they feed is [docs/research/2026-12-engines.md](../../docs/research/2026-12-engines.md).
Everything here is Python's standard library plus valgrind, binutils, gcc, rustc, go, python3
and NumPy (for the reference rows).

| script | what it measures |
|---|---|
| `kernels.py` | bench/kernels on the JIT, the VM, the tree-walker, the mobile build, C `-O2` and `-O3 -march=native`, Rust, Go, CPython, NumPy. `ir`: callgrind at two sizes per kernel, giving a fixed cost (start-up, JIT compilation) and a marginal cost per unit of work. `wall`: interleaved runs at the published N, median and %CPU. Anchors are compared at every size. |
| `general.py` | bench/general's 14 workloads on every engine and the mobile build: instructions, and whether the outputs are equal. |
| `jitcost.py` | What the JIT costs to compile (callgrind's inclusive cost of `jit::build`, the number of Cranelift compilations) and what the VM's compiler costs, per program; `helix jit-explain` over the kernels, bench/general and std as a coverage count. |
| `symbols.py` | A binary's stripped size and its code by engine (tree-walker's own evaluation, shared helpers, compiler, VM, JIT, Cranelift). Needs an unstripped build of the same profile (`CARGO_PROFILE_RELEASE_STRIP=false`). |
| `loc.py` | Lines of code per engine, split the same way. |
| `overflow.py` | A proxy for checked integer arithmetic, without changing Helix: Rust with `-C overflow-checks` off and on, C plain, `-ftrapv` and `-fsanitize=signed-integer-overflow` with a trap, on the integer kernels and two micro-kernels shaped like Helix's own integer code. |
| `k9sizes.sh` | k9 at four sizes on the JIT and the VM, to split the cost per multiply-add from the cost per entry into the compiled inner reduce. |
| `history.py` | From git history: paragraphs describing an engine disagreement that found a defect (heuristic; `--list` writes them to read), and which engine files the last language features touched. |

## Running

```sh
# builds: one target directory, the release profile with symbols kept (same code as shipped)
CARGO_PROFILE_RELEASE_STRIP=false cargo build --release --bin helix --target-dir T
CARGO_PROFILE_RELEASE_STRIP=false cargo build --release --bin helix --target-dir T \
    --no-default-features --features mobile          # copy it aside: same path

bench/engines/kernels.py ir   --helix T/release/helix --mobile M/helix
bench/engines/kernels.py wall --helix T/release/helix --mobile M/helix --walker
bench/engines/kernels.py report      # every row; `summary` for the report's pivot tables
bench/engines/general.py ir   --helix T/release/helix --mobile M/helix
bench/engines/jitcost.py coverage --helix T/release/helix   # also: cost, cliffs
bench/engines/general.py profile --helix T/release/helix    # the VM's self cost by bucket
bench/engines/overflow.py --reps 11
bench/engines/symbols.py T/release/helix M/helix MJ/helix
bench/engines/loc.py
bench/engines/history.py bugs --list /tmp/bugs.txt
bench/engines/history.py features -n 20
```

On a machine other agents share, wrap each in `flock target/agents.lock` so no build runs
while one measures. Instruction counts do not care about load; wall clock does, so `wall`
records `uptime` before and after, and its numbers are labelled noisy when the load was high.

## How to read the numbers

- **Marginal instructions per unit of work** is the codegen comparison: a kernel run at two
  sizes, the difference divided by the difference in work. Start-up and JIT compilation fall
  out of it and are reported as the fixed cost instead.
- **The tree-walker and CPython** run only at the small sizes. Their wall-clock rows are taken
  at a smaller N and scaled by the work ratio, and are marked `scaled`.
- **HELIX_THREADS=1** for every instruction count, so a kernel Helix parallelizes counts the
  same work it would do on one core. Wall clock runs with the default thread pool, and `%CPU`
  says what a wall-clock win cost.
