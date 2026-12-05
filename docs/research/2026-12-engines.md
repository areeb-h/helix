# Helix's three engines, re-measured — 2026-12

- **Date:** 2026-12-05. **Commit measured:** `a1b2e7c` (main: "std's text compiled in deflated,
  inflated only when something reads it"). Engine code (`src/interp*`, `src/bytecode*`,
  `src/vm.rs`, `src/jit*`, `src/fold`) is byte-identical to `936d537`, where a first pass was
  taken; every table below is from `a1b2e7c` binaries unless it says otherwise.
- **Scripts:** `bench/engines/` (README there): `kernels.py`, `general.py`, `jitcost.py`,
  `symbols.py`, `loc.py`, `history.py`, `overflow.py`; start-up and events with
  `bench/embed/run.py`. Python standard library only.
- **Rule this report is held to** (the owner's): nothing may make any program slower or
  start-up longer. Each recommendation in section 9 states its effect on start-up, per-event
  cost, kernels and size, and the ADR 0079 gate that would prove it.

## In one screen

**What was measured** (instructions first; every Helix row is reproducible to the instruction):

- **Kernels.** The JIT is 1.3–3.5× the best of C/Rust/Go in marginal instructions on k1, k2, k3,
  k5 and k7, 6.4× on k4 (vectorization), and at Go's level on k2 and k4. On k9 it is 2.3× Rust at the
  published size, where entering the compiled inner reduce once per (i, j) costs more than the
  loop itself. The VM is 100–1,000×
  C, the tree-walker 2–3× the VM. A phone (`mobile`, no JIT) runs the VM column: the mobile
  build's VM is the default build's to 0.1%.
- **General programs.** The JIT changes nothing (0.0–0.3%) on eleven of the fourteen and makes
  the three apps **slower** (+0.6% to +4.7%): `std.ui`'s kernels are compiled at every start
  and barely run. The VM is 1.85× the walker overall; its dispatch loop is 27–59% of the
  language-heavy programs.
- **Start-up** (the phone's build): the front end is **92% of the stopwatch's start-up** and fold
  alone 41% — nearly all of it `std.ui`'s. The tree-walker inside fold is **7.6%** of the
  stopwatch's start-up and 5.1% of the gallery's. On the desktop build the JIT adds **15.6 M Ir
  to every app start** (+11.3% on the stopwatch).
- **Size.** The JIT costs the phone build **+4.58 MB (+27.8%)** stripped; scaled to aarch64,
  about 15.1 MB against a 12.7 MB budget (estimate). The tree-walker's own code is 73 KB.
- **Correctness.** 32 defects were caught by two engines disagreeing: 26 walker against VM (14
  times the VM was wrong, 8 the walker), 6 VM against JIT. Every semantic feature of the last
  four months was written twice, in the walker and in the compiler; the JIT was touched by none.
- **Checked integers, by proxy.** A check is nearly free in a scalar loop, costs 47–60% of wall
  clock when it sits on a loop-carried chain, and ×3–×8 where it stops vectorization.

**What this report recommends** (section 9, each gated by ADR 0079; nothing below lengthens
start-up or slows a program unless the gate shows it does not):

| decision | recommendation |
|---|---|
| tree-walker | behind an `oracle` feature (CI and dev), after fold's sandbox and the REPL run on the VM, and only if fold-on-VM is not slower |
| VM | quickening and inline caches now, step by step; a register VM over the typed IR as its replacement once strict typing and "std's front end once" have landed |
| JIT | compile lazily (−15.6 M Ir per app start); never on phones as a JIT; ahead-of-time kernels for phones (Cranelift objects at `mobile package`); LLVM only ahead of time, through `emit rust` |
| JIT-only | no: +38% start-up (estimate), and it would speed up only the dispatch share |
| checked integers | yes, with explicit wrapping operations, range facts in the JIT and a vectorizable check in the broadcast operators, landed together and gated |
| the largest gaps | the cliffs (k6 as trial division: 924×; `clamp`, `hypot`, two-argument `log`), then k9's per-call cost, then vectorization (k4, k1) |

## Environment

| | |
|---|---|
| machine | 4-core Intel Xeon @ 2.10 GHz (cloud VM, 1 thread per core, AVX-512), 15 GB, Linux 6.18 |
| Helix | `cargo build --release` (fat LTO, opt-level 3, mimalloc), symbols kept (`CARGO_PROFILE_RELEASE_STRIP=false`: the same code as the shipped binary); three builds: default (`jit` on), `mobile` (http, mimalloc, native-df, regex; no JIT), `mobile,jit` |
| embed host | `bench/embed` `embedbench` profile, `helix` with `default-features = false` + `mobile` (the phone's configuration) |
| references | rustc 1.100.0 (Helix's pin; `-O -C target-cpu=native`), gcc 13.3.0 (`-O2`, and `-O3 -march=native`), go 1.24.7, CPython 3.13.18, NumPy 2.5.3 |
| counting | valgrind 3.22 callgrind, `--collect-atstart=yes`, every thread; `HELIX_THREADS=1`, `OMP/OPENBLAS/GOMAXPROCS=1` |

Valgrind 3.22 cannot execute AVX-512, and `-march=native` / `target-cpu=native` emit it on this
machine, so **the C `-O3` and Rust rows are counted from `x86-64-v3` (AVX2) builds** of the same
source; the wall-clock rows use the native builds, as `bench/kernels/run.sh` does. Helix itself
is built for the baseline x86-64 target, as shipped.

**Instructions are the primary numbers.** They are deterministic (two runs agree to the
instruction) and independent of the machine's load. Wall clock is second: interleaved (round r
runs every implementation once), median of 11, with %CPU, on a machine other agents were using
(load averages are given with each table; read differences under ~10–15% as noise).

## 1. Kernels (bench/kernels)

Each implementation is counted at two sizes; the **marginal** cost per unit of work (the slope)
is the code-generation comparison, independent of process start and JIT compilation, which go
into the **fixed** cost (the intercept). Every implementation's output must equal the others' at
each size (the kernel's anchor) or the kernel is refused: all anchors agreed.

### Marginal instructions per unit of work

Ir per unit (ratio to the best of C, Rust and Go at the same unit); one thread everywhere.

| kernel (unit) | best ref | JIT | VM | walker | CPython | NumPy | Helix fixed Ir (JIT / VM) |
|---|---|--:|--:|--:|--:|--:|--:|
| k1_dot (element) | rust 16.9 | 59.6 (3.52×) | 1,742.3 (102.87×) | 3,538.9 (208.94×) | 3,931.0 (232.09×) | 61.6 (3.64×) | 6.0 M / 4.6 M |
| k2_mandelbrot (pixel) | rust 319.0 | 579.9 (1.82×) | 69,725.0 (218.56×) | 271,963.1 (852.50×) | 105,594.5 (331.00×) | — | 5.9 M / 8.9 M |
| k3_basel (element) | c-O3n 7.0 | 12.0 (1.71×) | 760.0 (108.57×) | 1,679.0 (239.86×) | 2,731.9 (390.28×) | 18.3 (2.62×) | 2.6 M / 2.1 M |
| k4_allpairs (n^2 (pair x2)) | rust 0.7 | 4.5 (6.43×) | 730.3 (1,051.89×) | 1,644.1 (2,367.92×) | 527.7 (760.03×) | 15.2 (21.91×) | 6.8 M / 2.7 M |
| k5_montecarlo (element) | c-O3n 36.0 | 45.8 (1.27×) | 4,873.2 (135.37×) | 16,292.6 (452.57×) | 8,562.6 (237.85×) | — | 4.3 M / 2.6 M |
| k6_sieve (element) | c-O2 15.3 | 19.0 (1.24×) | 19.0 (1.24×) | 19.0 (1.24×) | 1,444.8 (94.71×) | 9.2 (0.60×) | 2.6 M / 2.6 M |
| k6_sieve (trial) (element) | c-O2 15.3 | 14,102.7 (924.46×) | 14,102.7 (924.46×) | 34,280.8 (2,247.17×) | — | — | -102.1 M / -102.2 M |
| k7_wordcount (element) | c-O2 686.4 | 1,462.8 (2.13×) | 2,780.1 (4.05×) | 5,980.0 (8.71×) | 6,273.2 (9.14×) | 7,211.0 (10.50×) | 104.8 M / 104.8 M |
| k8_matmul (multiply-add) | — | 1.3 | 9.1 | 15.0 | — | 1.1 | 6.8 M / 16.7 M |
| k9_matmul_naive (multiply-add) | c-O3n 5.6 | 106.3 (18.96×) | 1,614.1 (287.95×) | 4,308.5 (768.61×) | 2,998.0 (534.82×) | — | 11.2 M / 9.7 M |
| k9_matmul_naive (maptemp) (multiply-add) | c-O3n 5.6 | 106.2 (18.95×) | 1,935.1 (345.21×) | 4,764.8 (850.01×) | — | — | 12.8 M / 13.9 M |

Units: k1, k3, k5, k6, k7 per element; k2 per pixel; k4 per pair (both orders); k8, k9 per
multiply-add. Counting sizes: k1 500k/1M, k2 100²/141², k3 500k/1M, k4 700/990, k5 250k/500k,
k6 1M/2M (trial division 50k), k7 100k/200k, k8 128/161, k9 48/60. The Go rows are from the first
pass (`936d537`, the same Go binaries): in this pass valgrind crashed on Go at one size of k1,
k2, k6, k7 and k9, and nothing else differs. Helix's rows agree with the first pass to 0.5%;
CPython's and NumPy's moved by up to 40% between the passes (k9, k3: interpreter state and
allocation patterns at these small sizes), so read their columns to within that.

Reading it:

- **The mobile VM is the VM**: `mobile` and the default build's `HELIX_NOJIT=1` agree to within
  0.1% on every kernel and every general program (section 2). A phone without the JIT runs the
  VM column.
- **k6 is delegated** (`primes_below` is a native builtin): every engine runs the same Rust.
  The trial-division spelling (`k6_sieve_trial.helix`) compiles nothing and runs at VM speed,
  924× C — the largest cliff in the set. Its "fixed" cost is negative because trial division is
  superlinear (n·√n), so a straight line through two sizes does not fit it.
- **k9's per-multiply-add counts at the counting sizes (n = 48, 60) are mostly call overhead.** The
  inner reduce is compiled; the VM enters it once per (i, j), n² times. Counted at four sizes
  (`bench/engines/k9sizes.sh`: n = 48, 60, 120, 240; JIT 22.9 M, 34.1 M, 135.9 M, 621.1 M Ir) and fitted to
  fixed + a·n³ + b·n²: **12.9 Ir per multiply-add in the loop and ~7,600 Ir per entry into the
  reduce**. Rust's loop is 11.9 and C `-O3`'s 5.0 per multiply-add on the same fit. At the
  published n = 512 the JIT's cost is about 12.9 + 7,600/512 ≈ 28 Ir per multiply-add, 2.3× Rust's:
  the wall-clock ratio (1.94×) agrees with that, not with the 19× of the table. The VM's loop is
  1,529 Ir per multiply-add and 6,900 per call on the same fit.

### Wall clock at the published N

Interleaved, median of 11, native builds, Helix with its threads (as `run.sh` runs it): median
seconds (%CPU, ratio to the best of C/Rust/Go).

| kernel | best ref | JIT | VM | walker | CPython | NumPy |
|---|---|--:|--:|--:|--:|--:|
| k1_dot | rust 0.335 (96%) | 0.237 (205%, 0.71×) | 12.310* (99%, 36.73×) | 21.672* (99%, 64.67×) | 17.155* (99%, 51.19×) | 1.270 (119%, 3.79×) |
| k2_mandelbrot | rust 0.140 (99%) | 0.178 (98%, 1.27×) | 14.708* (99%, 105.31×) | 46.724* (100%, 334.55×) | 13.127* (99%, 93.99×) | — |
| k3_basel | c-O3n 0.076 (97%) | 0.168 (99%, 2.22×) | 9.210* (99%, 121.83×) | 18.050* (99%, 238.76×) | 17.409* (100%, 230.27×) | 3.104* (118%, 41.06×) |
| k4_allpairs | rust 0.018 (111%) | 0.054 (239%, 2.94×) | 21.613* (99%, 1,177.50×) | 38.182* (100%, 2,080.19×) | 9.127* (100%, 497.26×) | 0.236 (250%, 12.88×) |
| k5_montecarlo | rust 0.508 (99%) | 1.107 (99%, 2.18×) | 72.378* (100%, 142.41×) | 184.784* (100%, 363.58×) | 79.566* (100%, 156.55×) | — |
| k6_sieve | c-O3n 0.054 (95%) | 0.129 (98%, 2.38×) | 0.087 (98%, 1.59×) | 0.078 (97%, 1.43×) | 1.345 (100%, 24.72×) | 0.157 (328%, 2.88×) |
| k6_sieve (trial) | c-O3n 0.054 (95%) | 17.864* (95%, 328.39×) | 19.415* (101%, 356.90×) | 43.639* (100%, 802.19×) | — | — |
| k7_wordcount | c-O2 0.452 (99%) | 2.139 (99%, 4.73×) | 2.168 (99%, 4.79×) | 3.434* (99%, 7.59×) | 3.549 (100%, 7.84×) | 4.913* (115%, 10.86×) |
| k8_matmul | — | 0.064 (165%) | 0.294 (113%) | 0.437 (111%) | — | 0.144 (331%) |
| k9_matmul_naive | c-O3n 0.283 (99%) | 0.549 (99%, 1.94×) | 30.239* (99%, 106.90×) | 58.584* (99%, 207.10×) | 24.792* (99%, 87.64×) | — |
| k9_matmul_naive (maptemp) | c-O3n 0.283 (99%) | 0.596 (99%, 2.11×) | 35.107* (99%, 124.11×) | 63.035* (99%, 222.83×) | — | — |

`*` scaled linearly (by the kernel's work exponent) from a smaller N, because a run at the
published N would take longer than `--max-secs`.

uptime before: 15:37:30 up  2:27,  0 user,  load average: 2.40, 5.30, 6.29  
uptime after: 16:12:04 up  3:01,  0 user,  load average: 1.13, 1.14, 1.71

### Against the 2026-08-13 table (bench/kernels/RESULTS.md)

The 2026-08-13 table was best-of-3 wall clock on a Ryzen 7 7700X under WSL2, Helix free to use
threads, ratio to C. This one is median-of-11 on a slower, shared Xeon, ratio to the best of
C/Rust/Go. Only the ratios are comparable, and only roughly (different machines, different
best reference):

| kernel | 2026-08-13 (Helix vs C) | now, wall (JIT vs best ref) | now, marginal instructions (JIT vs best ref, one thread) |
|---|---|---|---|
| k1 dot | 1.2× faster, at 4× the CPU | 0.71× (faster), at 205% CPU | 3.5× |
| k2 mandelbrot | tie | 1.27× | 1.8× |
| k3 basel | 1.8× | 2.22× vs `c -O3n`; **1.14×** vs C `-O2`, Rust and Go (0.144–0.147 s) | 1.7× |
| k4 allpairs | at timer grain | 2.94× (0.054 s: still near the grain) | 6.4× |
| k5 montecarlo | 2.4× | 2.18× | 1.3× |
| k6 sieve | tie (delegated) | 2.38× (VM 1.59×; see below) | 1.24× (every engine) |
| k7 wordcount | 3.4× | 4.73× | 2.1× |
| k8 matmul | 2.3× faster than NumPy | 2.25× faster than NumPy, at half its CPU | 1.9× NumPy (one thread each) |
| k9 naive matmul | 1.5× | 1.94× | see the k9 note |
| k9m (map-temp) | 1.5× | 2.11× | the same as k9 |

August has no instruction counts to compare with, so this table cannot prove the engines did not
regress since; `936d537`'s and `a1b2e7c`'s counts agree to 0.1%. The wall-clock ratios moved at
least partly with the machine and the reference: on this Xeon `-O3 -march=native` C is 1.9× faster than
`-O2` C, Rust and Go on k3 (0.076 s against 0.144–0.147 s), and wall-clock ratios on memory-bound kernels
(k1, k9) follow the memory system. **Instruction ratios are the comparison to carry forward.**

Two wall-clock readings the instruction counts do not explain, recorded rather than explained:
k6's delegated sieve reads 0.129 s on the JIT build against 0.087 s with `HELIX_NOJIT=1`
although both execute 21.5 M instructions; and k7 is 1.5× fewer instructions on the JIT than on
the VM at the counted sizes (251 M vs 383 M) but the same wall clock at N = 5 M (2.14 s vs
2.17 s), which says k7 at full size is bound by memory (5 M strings and a 10,000-key table),
not by instructions.

## 2. General programs (bench/general, 14 programs)

Instructions for the whole run (`--collect-atstart`), `HELIX_THREADS=1`. **Every program's
output is byte-identical on all four engine configurations.**

| workload | JIT | VM | tree-walker | mobile (VM) | walker / VM | JIT / VM |
|---|--:|--:|--:|--:|--:|--:|
| records | 544.0 M | 543.9 M | 1,220.4 M | 543.8 M | 2.24 | 1.000 |
| nested | 564.1 M | 564.0 M | 1,242.0 M | 563.9 M | 2.20 | 1.000 |
| strings | 339.3 M | 339.3 M | 437.0 M | 339.2 M | 1.29 | 1.000 |
| closures | 470.7 M | 470.4 M | 1,354.9 M | 470.3 M | 2.88 | 1.001 |
| match | 719.5 M | 719.2 M | 1,234.7 M | 718.9 M | 1.72 | 1.000 |
| dicts | 447.0 M | 447.2 M | 647.1 M | 446.9 M | 1.45 | 1.000 |
| methods | 786.1 M | 786.1 M | 1,063.6 M | 786.0 M | 1.35 | 1.000 |
| calls | 639.1 M | 638.8 M | 1,709.4 M | 638.8 M | 2.68 | 1.000 |
| app | 347.9 M | 332.2 M | 361.2 M | 332.5 M | 1.09 | **1.047** |
| gallery | 1,273.9 M | 1,266.1 M | 1,860.4 M | 1,266.0 M | 1.47 | **1.006** |
| orbit | 368.7 M | 362.2 M | 486.4 M | 362.0 M | 1.34 | **1.018** |
| freezer_model | 651.9 M | 649.9 M | 1,167.2 M | 649.9 M | 1.80 | 1.003 |
| updates_model | 835.9 M | 835.6 M | 1,770.0 M | 835.5 M | 2.12 | 1.000 |
| lockout_model | 383.9 M | 383.2 M | 847.7 M | 383.1 M | 2.21 | 1.002 |
| **total** | 8,372 M | 8,338 M | 15,402 M | 8,337 M | 1.85 | 1.004 |

- **The JIT makes no general program faster, and makes the three apps slower** (app +4.7%,
  orbit +1.8%, gallery +0.6%): they import `std.ui`, whose 5 kernel sites and 3 functions the
  JIT compiles at every start (section 4) and which the run barely uses.
- **The VM is 1.1–2.9× the tree-walker** (1.85× in total), least where the work is in shared
  helpers the two engines both call (app 1.09, strings 1.29, methods 1.35), most where it is
  evaluation itself (closures 2.88, calls 2.68).

### Where the VM's instructions go (`general.py profile`, self cost)

| self cost, % of the run | records | closures | match | calls | methods | strings | app | gallery |
|---|--:|--:|--:|--:|--:|--:|--:|--:|
| dispatch loop (the VM's exec closure, self) | 48.1 | 59.4 | 49.2 | 55.1 | 28.7 | 26.7 | 6.2 | 17.4 |
| allocator (mimalloc) | 11.8 | 7.3 | 9.4 | 5.2 | 16.9 | 15.1 | 18.1 | 15.2 |
| Value clone / drop / Rc | 16.1 | 13.6 | 13.2 | 11.9 | 9.3 | 7.6 | 3.7 | 5.8 |
| value module (helix::value: arrays, columns, records) | 9.8 | 14.0 | 7.0 | 11.7 | 10.4 | 8.6 | 2.1 | 6.0 |
| methods and builtins (helix::interp shared helpers) | 2.9 | 1.4 | 5.1 | 7.0 | 22.4 | 14.1 | 2.7 | 5.2 |
| views (helix::view, render, style) | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 30.1 | 20.7 |
| Vec / String / core (alloc::, core::) | 2.9 | 0.1 | 1.2 | 2.4 | 6.1 | 16.4 | 8.4 | 11.0 |
| libc (memcpy, memmove, strings) | 1.7 | 1.0 | 2.5 | 1.3 | 3.2 | 5.3 | 7.6 | 6.6 |
| other | 1.6 | 0.9 | 1.2 | 0.7 | 3.0 | 6.0 | 6.7 | 4.7 |
| front end (parse, check, fold, compile) | 0.1 | 0.1 | 0.1 | 0.1 | 0.0 | 0.1 | 13.8 | 6.9 |
| field lookup by name (eval_field) | 5.1 | 2.2 | 0.0 | 4.5 | 0.0 | 0.0 | 0.6 | 0.5 |
| pattern matching (interp::pattern_match) | 0.0 | 0.0 | 11.2 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 |
| total, M Ir | 544 | 470 | 719 | 639 | 786 | 339 | 332 | 1,266 |

The dispatch loop (`vm::exec`'s closure, with everything LTO inlined into it: operand stack,
locals, the scalar fast paths) is half of what the language-heavy programs spend, a quarter of
the string and method programs, and under a fifth of the apps, where views (diff, render, style)
and the allocator lead. `Value` clone/drop and the allocator are the next 15–30% everywhere.

## 3. Start-up, events and idle (bench/embed, the phone's build)

`bench/embed/run.py startup|events|idle-ir`: the `embed-bench` host with Helix built as a phone
links it (no JIT), callgrind from `App::start` to the first `on_frame`.

### Start-up by phase

| phase | stopwatch | % | clock | % | gallery | % |
|---|--:|--:|--:|--:|--:|--:|
| App::start to loading | 0.0 M | 0.0 | 0.0 M | 0.0 | 0.1 M | 0.0 |
| load and parse | 1.2 M | 0.7 | 0.3 M | 0.2 | 12.1 M | 2.7 |
| modules: std image, imports | 15.3 M | 9.9 | 15.2 M | 10.1 | 17.3 M | 3.8 |
| type check | 30.2 M | 19.5 | 27.4 M | 18.3 | 86.7 M | 19.1 |
| **fold** | 64.0 M | 41.3 | 62.9 M | 42.1 | 113.4 M | 24.9 |
| UFCS resolution | 2.6 M | 1.7 | 2.6 M | 1.7 | 3.2 M | 0.7 |
| bytecode compile | 28.9 M | 18.7 | 28.5 M | 19.1 | 38.9 M | 8.6 |
| run: model, first view, host link, first frame | 12.7 M | 8.2 | 12.4 M | 8.3 | 182.8 M | 40.2 |
| **App::start → first frame** | **154.9 M** | 100 | **149.4 M** | 100 | **454.4 M** | 100 |

The front end (load, modules, check, fold, UFCS, compile) is **92% of the stopwatch's start-up**, 92% of the clock's and 60% of the gallery's; the stopwatch is 82 lines against `std/ui.helix`'s 4,467, so nearly all of it is `std.ui`'s, and the clock's start-up is within 4% of the stopwatch's. Fold alone is the largest phase.

### The tree-walker inside fold

Fold proves constants by running candidate expressions in a sandboxed tree-walker
(`Interp::sandbox()`: fuel 1,000 per attempt, 10,000 per program, depth 256). Inclusive costs
inside fold:

| | stopwatch (phone build, start-up) | gallery (phone build, start-up) | stopwatch (`helix`, VM, whole `--replay`) | gallery (`helix`, VM, whole `--replay`) |
|---|--:|--:|--:|--:|
| fold, total | 64.0 M | 113.4 M | 60.5 M | 103.7 M |
| tree-walker evaluation inside fold (`Interp::eval_tail` / `Interp::eval`, inclusive) | **11.8 M** | **23.4 M** | 15.3 M | 25.1 M |
| sandbox attempts (`Sandbox::attempt`, inclusive) | | | 15.5 M | 23.9 M |
| copying functions into the sandbox (`Sandbox::hoist_fn`) | | | 8.4 M | 11.3 M |
| fold's specialization (`specialize_site`, inclusive) | 28.0 M | 62.2 M | | |
| walker's share of fold | 18% | 21% | 25% | 24% |
| walker's share of start-up | **7.6%** | **5.1%** | | |

### Per event and idle

| app: message | send → `on_frame` (median of later cycles) | `on_frame` → wait | first time | frame bytes |
|---|--:|--:|--:|--:|
| stopwatch: start | 453,788 | 37,368 | 489,787 | 262 |
| stopwatch: lap | 486,615 | 38,142 | 532,518 | 181 |
| stopwatch: stop | 494,698 | 40,439 | 492,742 | 261 |
| stopwatch: reset | 424,566 | 38,097 | 422,635 | 67 |
| gallery: tab:preferences | 33,100,258 | 1,554,584 | 33,442,168 | 344 |
| gallery: tab:about | 33,012,056 | 1,553,073 | 33,068,650 | 344 |
| gallery: tab:account | 32,947,809 | 1,554,763 | 33,115,270 | 344 |

Idle (`idle-ir`): the stopwatch, stopped, **does not wake at all** in 8 s; the clock app wakes once
a second (its timer) at **350,224 Ir per round** (median of 8).

The JIT's effect on events was not measured in the embed host (it is the phone's build, without
the JIT). From `jitcost.py` on the `helix` executable: the gallery's replay runs 20.1 M fewer
instructions on the JIT than on the VM (992.1 M vs 1,012.3 M in the VM phase), for 27.9 M of JIT
compilation at start: **a net loss of 7.8 M**.

## 4. The JIT: compile cost, coverage, cliffs

### Compile cost (`jitcost.py cost`, inclusive Ir)

| program | total, JIT | total, VM | bytecode compile | JIT build | Cranelift functions | Ir per function | JIT build ÷ compile |
|---|--:|--:|--:|--:|--:|--:|--:|
| k1_dot | 35.8 M | 875.8 M | 0.05 M | 3.36 M | 3 | 1.12 M | 69.4 |
| k2_mandelbrot | 11.6 M | 706.1 M | 0.25 M | 2.98 M | 3 | 0.99 M | 11.9 |
| k3_basel | 8.5 M | 382.0 M | 0.03 M | 0.50 M | 1 | 0.50 M | 18.2 |
| k4_allpairs | 9.0 M | 360.5 M | 0.06 M | 4.47 M | 3 | 1.49 M | 71.3 |
| k5_montecarlo | 15.7 M | 1,220.9 M | 0.18 M | 1.66 M | 1 | 1.66 M | 9.5 |
| k6_sieve | 21.5 M | 21.5 M | 0.02 M | 0.00 M | 0 | — | — |
| k6_sieve_trial | 189.6 M | 189.5 M | 0.06 M | 0.14 M | 0 | — | — |
| k8_matmul | 9.4 M | 35.8 M | 0.11 M | 1.63 M | 2 | 0.81 M | 14.4 |
| k7_wordcount | 251.0 M | 382.8 M | 0.06 M | 0.74 M | 1 | 0.74 M | 13.2 |
| k9_matmul_naive | 22.9 M | 188.2 M | 0.18 M | 0.89 M | 1 | 0.89 M | 4.9 |
| k9_matmul_naive_maptemp | 24.5 M | 227.9 M | 0.25 M | 2.49 M | 3 | 0.83 M | 9.8 |
| general/app | 347.9 M | 332.2 M | 27.94 M | 15.53 M | 18 | 0.86 M | 0.6 |
| general/calls | 639.1 M | 638.8 M | 0.33 M | 0.29 M | 0 | — | — |
| general/closures | 470.7 M | 470.4 M | 0.36 M | 0.32 M | 0 | — | — |
| general/dicts | 447.0 M | 447.1 M | 0.15 M | 0.00 M | 0 | — | — |
| general/match | 719.1 M | 718.9 M | 0.25 M | 0.19 M | 0 | — | — |
| general/methods | 786.1 M | 786.1 M | 0.21 M | 0.00 M | 0 | — | — |
| general/nested | 564.1 M | 564.0 M | 0.17 M | 0.16 M | 0 | — | — |
| general/strings | 339.2 M | 339.3 M | 0.16 M | 0.00 M | 0 | — | — |
| general/records | 544.0 M | 543.9 M | 0.16 M | 0.15 M | 0 | — | — |
| stopwatch --replay | 154.2 M | 138.6 M | 27.77 M | 15.57 M | 18 | 0.87 M | 0.6 |
| gallery --replay | 1,273.9 M | 1,266.0 M | 37.36 M | 27.93 M | 34 | 0.82 M | 0.7 |

- **One Cranelift function costs 0.5–1.7 M instructions** (0.82–0.87 M for `std.ui`'s), 5–71×
  what the bytecode compiler spends on the whole kernel file.
- **Every app start pays 15.6 M for `std.ui`'s kernels** (18 Cranelift functions: 5 kernel sites
  and 3 functions, with their element-kind specializations). On the stopwatch that is **+11.3%**
  over the VM's whole run (154.2 M vs 138.6 M).
- Programs where nothing compiles still pay `jit::build`'s analysis: 0.15–0.32 M.

### Coverage (`jitcost.py coverage`: jit-explain's header over every file)

| group | files | comprehension calls | kernel sites offered | compiled | functions | compiled whole |
|---|--:|--:|--:|--:|--:|--:|
| bench/kernels | 11 | 36 | 13 | 13 | 8 | 4 |
| bench/general (9 `.helix`) | 9 | 77 | 5 | 5 | 27 | 3 |
| examples/apps | 6 | 151 | 46 | 46 | 171 | 18 |
| std (`ui`, `model`) | 2 | 166 | 5 | 5 | 224 | 3 |

Every site offered to the JIT compiles; what limits coverage is what is offered. In the general
programs **only `app.helix` compiles anything, and all of it is `std.ui`'s**: no comprehension in
the other eight is a numeric kernel, and none of their functions compiles. In the six apps, 18
of 171 functions compile, three per app, all `std.ui`'s; the 46 sites are 5 of `std.ui`'s per
app plus 16 of the apps' own.

### Cliffs (`jitcost.py cliffs`, N = 200,000, JIT vs VM)

| shape | JIT | VM | VM ÷ JIT |
|---|--:|--:|--:|
| `clamp(x, lo, hi)` in a map | 375.1 M | 375.1 M | 1.0 |
| `log(x, base)` | 341.9 M | 342.0 M | 1.0 |
| `hypot(x, y)` | 339.9 M | 340.0 M | 1.0 |
| `if` as a tail call's argument (k5's comment) | 238.7 M | 237.0 M | 1.0 |
| strings built in a map (k7's shape) | 187.1 M | 187.1 M | 1.0 |
| records built in a map | 339.7 M | 339.7 M | 1.0 |
| `sqrt(x)` (control: compiles) | 5.8 M | 304.9 M | **52.6** |
| `abs(x)` (control: compiles) | 5.9 M | 239.9 M | **40.9** |

The cliffs stand where the last report left them: a builtin the JIT does not know (`clamp`,
two-argument `log`, `hypot`), or one `if` in argument position, and the loop runs 41–53× slower
than its neighbour that compiles. They are silent; `helix jit-explain` names them.

## 5. Binary size

`symbols.py` (x86_64, release, stripped copies; `.text` from `size -A`; code by `nm -S`):

| build | stripped | gzip -9 | `.text` |
|---|--:|--:|--:|
| default (`jit`) | 22,132,752 | 8,350,419 | 17,679,138 |
| `mobile` | 16,501,776 | 6,556,326 | 12,953,378 |
| `mobile` + `jit` | 21,084,432 | 7,920,306 | 16,848,994 |

**Adding the JIT to the phone build costs 4,582,656 bytes stripped (+27.8%)**, 1.36 MB gzipped.
Of it, Cranelift and the crates only it brings are 3.42 MB of code; the JIT's own Helix side
grows from 87 KB (the analysis `mobile` keeps for jit-explain) to 283 KB.

Code by engine (bytes of symbols; with fat LTO small functions are inlined into callers, so
each group is a lower bound):

| part | default | mobile |
|---|--:|--:|
| tree-walker's own evaluation (`Interp::eval`, `eval_comprehension`, `eval_tail`, …) | 73,346 | 73,346 |
| shared `interp` helpers (operators, builtins, methods, access) | 649,601 | 611,478 |
| bytecode compiler | 129,641 | 139,601 |
| VM | 86,563 | 86,506 |
| JIT (Helix side) | 283,169 | 86,620 |
| Cranelift and its crates | 3,454,342 | 38,409 |
| fold / type checker / parser + lexer | 110,081 / 112,949 / 275,719 | the same |

**Removing the tree-walker's loop saves about 73 KB** (0.44% of the mobile binary), not more:
the 611 KB of helpers it shares with the VM stay.

**Against the phone's 12.7 MB budget.** No aarch64 build was made here. The coordinator's
figures are aarch64 11.5 MB for the phone library today and x86_64 about 28% larger; scaling
this build's JIT cost by the same factor gives **+3.6 MB on aarch64 (4.58 / 1.28), about
15.1 MB with the JIT: 2.4 MB over the budget** (an estimate; Cranelift's aarch64 backend is not
the same code as its x64 one, so the factor is the basis's weakest point).

## 6. Maintenance and correctness

### Lines per engine

Non-blank, non-comment lines of Rust, tests excluded (`bench/engines/loc.py`):

| part | lines |
|---|--:|
| tree-walker's own evaluation (`Interp::run`…`eval_tail` in interp.rs, the `impl Interp` blocks of comprehensions.rs and dataframe_ops.rs) | 1,546 |
| shared helpers in `src/interp*` (operators, builtins, methods, access, growth): what the VM calls through its `Interp` host | 10,613 |
| bytecode compiler (`src/bytecode*`) | 3,500 |
| VM (`src/vm.rs`) | 2,577 |
| JIT (`src/jit*`) + jit-explain | 6,694 + 370 |
| fold (`src/fold`), whose constants the walker evaluates | 2,284 |
| type checker / parser + lexer (for scale) | 3,152 / 5,392 |

The tree-walker as an *engine* is small: 1,546 lines, 4.3% of the 36,128 lines above. What is
large is the helper library the walker and the VM share (10,613), and that is not optional for
either engine. Removing the walker removes 1,546 lines and keeps 10,613.

### What the last 20 language features touched

`bench/engines/history.py features -n 20` (commits to the parser or the AST whose subject says
`lang:`/`feat`, newest first, 2026-08-21 → 2026-12-04):

| touched | commits |
|---|--:|
| no engine file at all (a parser desugar: `t.0`, `a..=b`, `x in xs`, `for` loops, markup, `where`, `import lib.*`, rename in a destructure, `{a, b} = r`) | 7 |
| `src/interp*` (the walker's own files or the helpers both engines share) | 13 |
| of those, the walker's own evaluation (interp.rs, comprehensions.rs, dataframe_ops.rs) | 10 |
| the bytecode compiler | 10 |
| the VM | 7 |
| the walker's own files **and** the compiler, in the same commit | **10** (every one that touched either) |
| the JIT | 0 |
| fold | 2 |
| the type checker | 13 |

Every semantic feature of the last four months landed twice, once in the walker's `eval` and
once in the compiler; the JIT was touched by none (it compiles a numeric subset the features do
not reach). The newest features are all parser desugars that cost no engine anything.

### What disagreement between engines has caught

`bench/engines/history.py bugs` reads the 787 commit messages and CHANGELOG.md for paragraphs
that name two engines, a disagreement and a defect: 35 paragraphs in 28 commits. Read by hand,
with the line-level search the script's `--list` output points to, they come to **32 distinct
defects where two engines answered differently**:

| pair | defects | which engine was wrong |
|---|--:|---|
| walker vs VM | 26 | VM (and the JIT, which runs the VM's bytecode) 14; walker 8; error wording on one side or the other 4 |
| VM vs JIT | 6 | JIT 5 (a wrong value twice, an `unreachable` in a kernel, a swallowed error, an abort only the JIT reached); wording 1 |

The defects themselves, with the commit that records each:

| # | commit | what disagreed | wrong engine | found by |
|---|---|---|---|---|
| 1 | 69419b6 | `drop_nan` missing from the compiler's frame-verb table | VM (+JIT, same bytecode) | hand probe, then pinned by the doc catalog on 3 engines |
| 2 | 9a0fe54 | NaN as one key identity: the VM's float fast path kept IEEE | VM | engine oracle ("tw vs vm disagree") |
| 3 | a785608 | float `% 0`: `eval_binary` fixed, VM fast path still NaN | VM | the fix itself (walker moved first) |
| 4 | d693a4b | duplicate fold binders `(a, a)`: `[9, 9]` vs `[2, 9]`, shipped in v0.2.1 | VM (+JIT) | design recon, read-only agents |
| 5 | ac972d4 | memoized function reading a mutable global through a function value: 12 vs 705 | VM | stabilization pass |
| 6 | 5f34547 | closure captured the outermost shadowed binding: 10 vs 11 | VM (+JIT) | full-breadth sweep |
| 7 | 5f34547 | a `mut` global's definition-time type frozen into compiled dispatch | VM | full-breadth sweep |
| 8 | 8acf896 | `fn f; f = 5`: walker errored, VM created a shadowing global | VM | alignment review |
| 9 | 71b94bb | a counting loop fused on the VM while the walker called the user fn | VM | test |
| 10 | 2dbc0a1 | a let-bound closure | VM | tests |
| 11 | be892a7 | `q.select(1)`: VM refused, walker answered | VM | field build |
| 12 | CHANGELOG | `xs.join(",")` through an untyped parameter: VM raised, walker answered | VM | CHANGELOG |
| 13 | 0af8ef4 | reassigning a seeded constant: three of five compiler raise sites had other words | VM | corpus |
| 14 | d4c68de | lazy materialization: VM half missed | VM | review |
| 15-18 | 7417688 | four error-wording/position divergences (where/filter naming, match guards, join arity, interpolation positions) | both (wording) | full-breadth sweep |
| 19 | 8acf896 | walker's dynamic scoping: 42 vs 10 | walker | alignment review |
| 20 | 8acf896 | tail call under a caller's shadowing parameter: walker depth error | walker | alignment review |
| 21 | 47c8e33 | closure capture of an immutable global re-declared `mut`: 1/1 vs 1/100 | walker | caught before landing |
| 22 | 4b74056 | a top-level `fn` resolved at call time vs compile time, silent | walker (it moved) | ADR 0027 work |
| 23 | 1c6c2fa | frame-verb arguments evaluated lazily vs first | walker | refactor |
| 24 | 1e75294 | `missing.map()` succeeded on the walker, raised elsewhere (escaped through `try`) | walker | deep audit (three-engine sweep) |
| 25 | 88e15e0 | `[].map(() => 5)` succeeded on the walker | walker | test |
| 26 | CHANGELOG | deep recursion: walker SIGABRT where VM/JIT answered | walker | debug build of an example |
| 27 | c16a9e7 | JIT applied a user `round` to earlier call sites: `[99,...]` vs `[1,2,3,4]` | JIT | corpus (j14) |
| 28 | 295beb1 | f64 map kernel computed what the interpreter wraps in i64 | JIT | test of an extension |
| 29 | a785608 | `1.0 // 0.0`: "integer division by zero" vs "division by zero" | VM vs kernel wording | the same fix |
| 30-31 | fd04881 | `>>` by 63 hit `unreachable` in a kernel; a swallowed error | JIT | opfuzz (before landing) |
| 32 | b293985 | `unique` on an 80M packed array: only the JIT aborted | JIT (robustness) | ADR 0024 sweep |

What the record says:

1. **The walker earns its keep against the compiler, not against the JIT.** Every
   walker-vs-VM defect was in the bytecode compiler's lowering or the VM's fast paths (14) or in
   the walker itself (8); the JIT's defects were all caught against the VM, which is a complete,
   simpler engine for every program the JIT compiles. Removing the walker loses the check on
   the compiler, not on the JIT.
2. **A quarter of the "catches" were the walker being wrong** (8 of 26 walker-vs-VM): dynamic
   scoping, a `missing` receiver silencing an arity error, a zero-parameter lambda working only
   on empty input, a native-stack abort. An oracle that is itself the less-used engine costs
   fixes of its own.
3. **The shared helpers are invisible to the oracle.** "Three engines, one wrong function"
   (ac3709a: `arg_as_column_name`, shared by design so the engines cannot diverge); d3b3ee7: a
   VM bug that passed vmparity, opfuzz, deepvalues and stranger and was caught by the CLI
   suite's pinned outputs. Most of Helix's semantics (10,613 lines) sit where no engine
   comparison can see them; the corpus `.expected` files and `tests/compat/` are what guard
   them.
4. **How they were found.** Few of the 32 were found by a differential *gate* failing on its
   own (the corpus caught 2, opfuzz 2, the doc catalog 1, the oracle by name 1); most were found
   by a sweep, an audit or a review that *ran programs on the engines and compared*. The value
   is having two independent implementations to compare when someone looks, which an
   `oracle`-feature build keeps.

The count is a lower bound: a defect fixed without a commit message saying so is not in it, and
the 26 commits before 2026-06 squashed several fixes each.

## 7. Phones: the mobile VM against the JIT, and ahead-of-time compilation

On the phone today Helix runs the VM: the mobile build's VM is the default build's VM
instruction for instruction (sections 1–2). What a phone gives up without the JIT is the
kernel column of section 1 (k1, k3, k5: the VM is 100–135× C where the JIT is 1.3–3.5×). What
it gains is 4.6 MB (x86_64; ~3.6 MB aarch64, estimate), no compile at start-up (15.6 M Ir per
app start on the desktop build), and no writable-then-executable memory. For the apps Helix
runs on phones today (views, lists, forms) the JIT does nothing but cost: gallery, orbit and the
general app are slower with it.

### Ahead-of-time compilation instead of a JIT on phones (researched, not built)

**What the JIT does today.** `jit::build` (src/jit/codegen.rs) runs once at program start,
after the bytecode compiler, and compiles every eligible function and kernel site of the whole
program, std.ui's included, into a `cranelift_jit::JITModule`; the VM then finds the code by
index (`map_ptrs[kernel_idx]`, `reduce_ptrs[loop_idx]`, ... in `struct Jit`, src/jit.rs) and
calls it through `extern "C"` function types. A kernel calls back into the binary only
through named host functions (`jit_host_*`, `ceil`/`floor`/`trunc`, `jit_host_pow`), which the
`JITBuilder` binds to their addresses (`builder.symbol(...)`, codegen.rs:1190–1201).

**What AOT would be.** The same codegen, pointed at `cranelift_object::ObjectModule` instead
of `JITModule`, at `mobile package` time, for the phone's target (`aarch64-linux-android`).
Cranelift's codegen is target-independent and the aarch64 backend is the one `jit-platforms`
already runs on real hardware, so cross-compiling from the packaging host is supported by the
library. Feasibility in this codebase, piece by piece:

1. **The module type.** `JITModule` is named in 26 places in codegen.rs, mostly for the
   `cranelift_module::Module` trait's methods (`declare_function`, `define_function`); making
   the builders generic over `M: Module` is mechanical. `get_finalized_function` (5 call sites)
   becomes "emit a symbol `hx_k<site>_<spec>` into the object".
2. **Finding the code.** Today the index → pointer tables are filled from the JIT. With AOT the
   object also carries a table (a data object of function addresses, relocated by the linker),
   and the VM fills `struct Jit` from it instead of from a JIT build. That table must be
   matched to the bytecode exactly: kernel indices are assigned by the bytecode compiler, so
   the object is valid only for the bytecode it was built with. Milestone 5's verified bytecode
   bundles give that identity (a hash of the bundle in the object and in the bundle, compared
   at load; a mismatch means no native code, the VM runs the bytecode — never a wrong kernel).
3. **Host calls.** `jit_host_*` become undefined symbols the linker resolves against the
   runtime library. They must be exported from `libhelix`; that is a public-ABI surface
   (versioned with the bundle format).
4. **Linking.** rust-mobile's `mobile package` already runs `cargo build` per app
   (`spike/package-shell.sh` → `build-native-android.sh`, with features chosen from the app's
   source), so a per-app object can be linked into `libhelix_native.so` by a build script, with
   no `dlopen` and no writable-then-executable memory: the code is in the APK's own library,
   signed with it. That is the only route on iOS, which forbids a JIT outright (no `MAP_JIT`
   without the entitlement Apple grants only to browsers), and it sidesteps Android's W^X
   caveats too.
5. **What is no longer known at package time.** Nothing the JIT uses is a run-time fact: it
   compiles at start-up, from the program alone, before any input. The specializations by
   element kind (i64/f64/mixed/value-scalar) are all compiled eagerly today and chosen at
   dispatch, so AOT produces the same set.

**Cost.** The phone build does not carry Cranelift (the packaging host does); what the APK
gains is the kernels' machine code and the address table. The code itself was not measured (Cranelift does not report its
output size through Helix today); estimated at 1–3 KB per compiled function, tens of KB for an
app with `std.ui`'s 18. The gain is the JIT's kernel speed (the VM ÷ JIT ratios in section 1)
without the JIT's start-up compile (15.6 M Ir of every app start on the desktop build, +11.3% on the
stopwatch) and
without 4.6 MB of Cranelift on the phone.

**Risks.** (1) A stale object: the code is valid only for the bytecode it was built from; the
bundle hash check turns a mismatch into "run on the VM", which is slower but never wrong.
(2) The host functions become an ABI between the object and `libhelix`, versioned with the bundle
format. (3) The aarch64 code is produced on the packaging machine and run only on devices: the
JIT's aarch64 backend is already exercised by `jit-platforms`, but AOT needs its own device (or
`qemu-user`) run of the kernel corpus in CI, comparing against the VM, as the JIT's defects were
caught. (4) Packaging time grows by the Cranelift compile, 0.5–1.7 M Ir per function: well under
a second for an app. (5) On the desktop nothing changes: the JIT stays where it is (lazily, 9.3).

**An alternative AOT: LLVM through the Rust emitter.** `helix emit rust` (ADR 0065) already
turns pure rule functions into checked, dependency-free Rust. Emitting the JIT-eligible
kernels the same way and letting the per-app cargo build compile them would give LLVM's code
(vectorization, the C/Rust column of section 1) at package time, at no binary cost beyond the
code. It needs the emitter to cover the kernel subset (numeric map/filter/reduce/scan, tail
loops) and the same identity check against the bundle. Its risk is the oracle: the native code
would come from a fourth implementation (LLVM's lowering of emitted Rust) whose float
semantics must match the VM's bit for bit (no fast-math, no FMA contraction: `-C
target-feature` and Rust's default `fp-contract=off` give that).

## 8. Checked integer arithmetic

Helix's `Int` wraps today, silently and identically on all three engines
(docs/integer-semantics.md). The proposal: overflow of `+`, `-`, `*` (and unary `-`, `abs` at
`i64::MIN`) raises an error by default, with explicit wrapping operations for hashes and PRNGs.
Nothing in Helix was changed to measure this; the numbers are a proxy.

### The proxy, measured (`bench/engines/overflow.py`)

The same kernel sources as `bench/kernels`, built twice: Rust with `-C overflow-checks=off`
(today's semantics) and `=on` (an add, then a branch to a cold panic); C plain, with `-ftrapv`
(a libgcc call per signed operation) and with `-fsanitize=signed-integer-overflow
-fsanitize-undefined-trap-on-error` (an inline check and `ud2`, which is what a compiler that
owns the check would emit). C checks only signed arithmetic, so k5's unsigned xorshift stays
wrapping, as the proposal would have it; Rust's xorshift is shifts and xors, which the checks
do not touch. Two micro-kernels stand for what Helix itself does with integers: `micro_vecadd`
(element-wise `i64` array + array, Helix's `pz_i64` broadcast in `interp/ops.rs`) and
`micro_dotsum` (`s += (i % 97) * (i % 89)`, a scalar integer reduce).

Instructions: one whole run at the callgrind size, x86-64-v3 builds. Wall clock: native
builds at the published size, interleaved, median of 11; load average 3.08 → 2.07 during the
run (busy: read wall-clock differences under ~10% as noise; the same signs reproduced in an
earlier run, at load ~5).

| kernel | Rust: checks on, Ir | Rust: wall | C `-ftrapv`: Ir | wall | C inline trap: Ir | wall |
|---|--:|--:|--:|--:|--:|--:|
| k1 dot (i64 mul + add) | 0.0% (its source wraps explicitly; see `micro_dotsum`) | −19% (noise) | +99% | +36% | +25% | +17% |
| k3 basel (`k*k`, then float) | 0.0% | +3% | +152% | +6% | +14% | +89% |
| k4 allpairs (`acc + abs(a - b)`) | **+502%** | **+720%** | +413% | +345% | +456% | +378% |
| k5 montecarlo (xorshift wraps; `hits + 1`, `n - 1`) | +2.3% | **+60%** | +41% | +60% | −1% | +45% |
| k6 sieve | −0.6% | −3% | +160% | +48% | +16% | −1% |
| k7 wordcount | +0.3% | +11% | +3.2% | +7.5% | +0.6% | 0% |
| k9 matmul (index `i*n + k`) | +22% | +20% | +3.9% | +4.9% | +146% | +31% |
| micro_vecadd (i64 array + array) | **+206%** | +16% | | | | |
| micro_dotsum (scalar i64 reduce) | **+112%** | **+47%** | | | | |

What the proxy says:

1. **Where the compiler cannot prove the range, the check is nearly free in a scalar loop and
   very expensive in a vector one.** k3, k6, k7: within noise. k4 and `micro_vecadd`: the
   checked loop is no longer vectorized (LLVM cannot vectorize a loop with an early exit):
   ×6 instructions and ×8 wall clock on k4. That loss is what Helix would pay in its own
   Rust code (the broadcast operators in `interp/ops.rs` are vectorized by LLVM today).
2. **A loop-carried check costs wall clock out of proportion to its instructions** (k5: +2%
   Ir, +60% wall in Rust and C alike; `micro_dotsum` +47%): the check sits on the dependency
   chain of the accumulator.
3. **Index arithmetic is the common integer arithmetic** (k9: +22% Ir in Rust): `i*n + k` must
   be checked unless the compiler proves it in range.

### Where Helix does integer arithmetic today, and what a check would cost there

| engine | sites | a checked add would be | estimate (not measured) |
|---|---|---|---|
| tree-walker | `interp/ops.rs` `arith` (scalars) and `iop` (the `pz_i64` broadcast) | `checked_add` → error | scalar: ≤1 instruction on an evaluation of ~150–300 Ir per node, <0.5%. Broadcast: as `micro_vecadd` (+206% Ir, +16% wall at 10 M elements) unless written as a vectorizable check (wrapping sum, then an OR-reduced overflow mask `(a^r) & (b^r)`, an estimated +30–50% Ir) |
| VM | `vm.rs` `binary()` fast path (`wrapping_add/sub/mul`, lines 41–43), falling back to `arith` | `x.checked_add(y)` → the error path that already exists for `% 0` | +1 instruction (`jo`) per integer `+ - *` executed; a VM op costs tens to hundreds of Ir (dispatch-loop self cost is 27–59% of `bench/general`, section 2), so under 1% on every general program, even one that only adds (estimate from the op cost, not measured) |
| JIT | 59 `ins().iadd/isub/imul/ineg` sites in `jit/codegen.rs` (24 `BinOp` arms); constant folding with `wrapping_*` and the affine index algebra in `jit/analysis.rs` (`affine_split`, line 845), which is exact only because `Int` is the ring Z/2^64 | `sadd_overflow` / `ssub_overflow` / `smul_overflow` (Cranelift 0.136 has them on x64 and aarch64) and a branch to the existing poison out-param, which bails to the bytecode loop to raise the exact error | +1 instruction per checked operation per iteration: k1 +2 on 59.5 Ir/element (+3%), k3 +1 on 12.0 (+8%), k5 +2 on 45.8 (+4%), k4 +2 on 4.5 Ir/pair (**+44%**); k9 +4 per multiply-add on its index arithmetic unless the affine bound proves `i*n + k < n*n` (it can: the array's length bounds it) |

The JIT does not vectorize today, so it cannot lose vectorization; its cost is one predicted
branch per operation, plus the loop-carried effect of point 2 on reduces (k1's and k4's
accumulators). The affine algebra must change from "exact mod 2^64" to "exact when no
intermediate overflows", which holds when the index is bounded by an array length (the case
it is used for), so it keeps working with a proof obligation it does not have today.

### Recommendation

Checked by default is affordable on the VM and the walker (under 1%, estimate) and costs the
JIT 3–8% on typical kernels, up to ~44% on a tight integer reduce like k4 (estimates from the
instruction counts above). It breaks the owner's rule only where LLVM vectorizes Helix's own
integer broadcasts and where the JIT cannot prove a range. To keep "nothing gets slower":

1. **Range facts first.** Indices bounded by a length, counters of a `range`, `% m` results:
   no check. These cover k1's index, k3's counter, k9's index arithmetic.
2. **Vectorizable checks** in `iop`: wrapping sum plus an overflow mask reduced once per chunk
   (the error is raised after the chunk; no partial result escapes because the result array is
   not published until the loop ends).
3. **Explicit wrapping operations** (`wrapping_add` or `+%`) for hashes and PRNGs, and use them
   in k5 and the std hash helpers.
4. **Gate it**: the change lands with ADR 0079's instruction gates on bench/general (VM, walker)
   and the kernels (JIT); an increase over 1% fails CI, so k4-like loops must get their range
   proofs in the same change.

## 9. Decisions

Every decision below is judged by the owner's rule (nothing slower, no longer start-up) and states
its effect on the four things the ADR 0079 gates measure: **start-up** (`bench/embed` startup:
stopwatch, clock, gallery), **per event** (`bench/embed` events), **kernels** (bench/kernels and
bench/general on each engine), **size** (stripped `mobile`, and the phone library). ADR 0079
(on main since this report) gates instruction counts at 3× each group's measured noise, never
under 0.05% (0.05–0.62% by group). "Gated" below
means the change lands only with those numbers at or under main's on every row.

### 9.1 The tree-walker: in shipped binaries, or behind an `oracle` feature

**What it is today.** 1,546 lines and 73 KB of code of its own (section 5–6); everything else it
runs is shared with the VM. Users reach it only through `HELIX_NOVM`, the REPL, and **fold**,
which runs every constant candidate in a sandboxed walker: 11.8 M Ir of the stopwatch's
154.9 M phone start-up (7.6%) and 23.4 M of the gallery's 454.4 M (5.1%). Its value is as the
oracle: 26 of the 32 recorded engine disagreements were walker against VM (section 6).

**Recommendation: an `oracle` feature, on in CI and `dev` builds, off in `mobile` and release;
but only after fold and the REPL run on the VM.** In order:

1. **Fold's sandbox on the VM.** Compile the candidate expression to bytecode and run it with
   the same fuel (1,000 per attempt, 10,000 per program) and depth limit. The VM has no fuel
   counter today; it needs one that costs nothing when off (a counter decremented on backward
   jumps and calls, checked only in the sandbox's `exec`). Risk: per attempt, compiling may cost
   more than walking a tiny expression (fold makes many small attempts: `hoist_fn` alone copies
   8.4 M Ir of functions into the sandbox on the stopwatch). The gate decides: if fold-on-VM is
   not at or under 11.8 M on the stopwatch and 23.4 M on the gallery, it does not land. The
   bigger lever on this same cost is not an engine: fold is 41% of the stopwatch's start-up and
   nearly all of it is `std.ui`'s, which ADR 0076's "std's front end once" (branch
   `claude/std-compiled`) removes from every start, the walker's share with it.
2. **The REPL on the VM**: each line compiled against the session's globals. Not on any gated
   path (the REPL is interactive); its risk is behaviour (redefinition, `mut` globals), which
   the oracle build's tests keep checking.
3. **Then the feature.** `HELIX_NOVM`, `helix test --engines` and the doc examples' three-engine
   runs exist only in the oracle build; CI runs them there.

| effect | |
|---|---|
| start-up | step 1 only, and only if gated at or under today's (−0 to −7.6% on the stopwatch if the VM is cheaper; estimate, not measured) |
| per event | none (the walker is on no event path) |
| kernels | none |
| size | −73 KB of code (0.44% of mobile), a lower bound, measured as symbol sizes |
| maintenance | none saved while the oracle is kept: every semantic feature still lands in both engines (10 of the last 10 that touched either) |

The honest summary: removing the walker from shipped binaries is cheap and saves little. The
reason to do it is fold's dependence on a second engine at every start, not size.

### 9.2 The VM's future

**Today.** 1.85× the walker over bench/general; its dispatch loop is 27–59% of every
non-view program's instructions, 6–17% of the apps'; `Value` clone/drop 4–16%, the allocator
5–18%, name-keyed field lookup (`eval_field`) up to 5%, `pattern_match` 11% of `match`.

| option | what it removes | gain | costs and risks |
|---|---|---|---|
| **A. As is** | nothing | 0 | none |
| **B. Quickening and inline caches** | the type tests in `binary()` and friends after the first execution of a site (specialized ops rewritten in place), a per-site cache for field reads by name (`eval_field`) and method calls, superinstructions for the commonest op pairs | **estimate 5–15%** on records/closures/match/calls (a third to a quarter of the dispatch share, as specializing interpreters report: CPython 3.11's PEP 659 gave ~1.25× on pyperformance); ~0 on the apps (views bound) | a writable op stream (or a side table) and the invariants that keep it equal to the walker; a new class of disagreement (a stale cache) the oracle can catch; ~20–50 KB of code (estimate). Start-up: none (quickening happens at run time). |
| **C. A register VM over a typed IR** (after ADR 0083/0087's strict typing: every expression typed) | the operand stack's pushes and pops (register VMs execute ~45% fewer VM instructions, Shi, Gregg, Beatty & Ertl, *Virtual Machine Showdown*, 2008), boxing of `Int`/`Float` in registers, type tests in arithmetic, name lookup of record fields (a declared record has slots) | **estimate 1.3–2×** on bench/general, from the profile: most of the dispatch share, most of the scalar `Value` clone/drop, all of `eval_field` | a new compiler and VM (today's are 3,500 + 2,577 lines) and a typed IR between checker and compiler; **start-up** is the risk: bytecode compile is already 18.7% of the stopwatch's start-up (28.9 M), and register allocation costs more than stack code. Lands only after the compile is done once for `std` (ADR 0076), and as a **replacement** for the stack VM, never a fourth engine. It is also the IR the JIT re-derives today (`jit/analysis.rs`), so the JIT would shrink onto it. |

**Recommendation: B now, in small steps each gated; C as the VM's replacement once strict
typing and std-compiled-once have landed.** Effects: B — start-up 0, per event ≤0 (event cost
is mostly views, 21–30%; dispatch is 6–17% of the apps), kernels ≤0, size +20–50 KB (estimate).
C — the gates decide; its only plausible regression is start-up, which must be paid for by
ADR 0076 first.

### 9.3 The JIT: optional, on phones, ahead of time; what LLVM would buy

**Today.** The JIT is eager: it compiles every eligible site and function of the whole program
at start, `std.ui`'s included, 0.5–1.7 M Ir per Cranelift function. On kernels it is the
difference between 100× and 1.3–3.5× C (section 1). On everything else it is a cost: no general
program gets faster, the three apps get 0.6–4.7% slower, and every app start pays 15.6 M Ir for
`std.ui`'s 18 functions (+11.3% on the stopwatch). On the phone it would add 4.58 MB (x86_64;
about 3.6 MB aarch64, estimate), over the 12.7 MB budget.

Recommendations, each with its effect:

1. **Lazy compilation (desktop).** Compile a kernel site on its first execution over at least
   N elements (or a loop's first trip count over N), and a function on its K-th call; run the
   VM until then. Start-up: **−15.6 M on every app start** (−10% of the stopwatch's run on the
   `helix` build), measured as the JIT build's inclusive cost. Kernels: the compile moves from
   start to first use; k1–k9 compile the same functions once, so their totals stay within the
   gates' noise. Per event: the first event that crosses a threshold pays 0.5–1.7 M per
   function — up to three stopwatch events' worth, once. To keep that off the event path,
   compile on a background thread and switch the site's pointer when ready (the VM keeps
   running meanwhile; the gate measures the event, not the thread). Gated by: embed startup
   (−), embed events (=), kernels (=), general (=, and app/orbit/gallery −0.6 to −4.5%).
2. **No JIT on phones.** Keep `mobile` without `jit` (today's state): the size cost alone fails
   the budget.
3. **Ahead-of-time code on phones** (researched in section 7, not built): Cranelift writes an object
   file at `mobile package` time; the phone gets the JIT's kernel speed with zero start-up cost
   and no Cranelift. Start-up: 0. Per event: 0. Kernels: the JIT's column on the phone.
   Size: the kernels' machine code and a table, estimated 1–3 KB per compiled function
   (Cranelift output for a loop of 200–600 instructions; not measured), so tens of KB for an app
   with `std.ui`'s 18. Risks: section 7.
4. **What LLVM would buy.** The remaining kernel gaps are vectorization and LLVM's scalar
   optimizations (section 10): k4 6.4×, k1 3.5×, k3 1.7×, k2 1.8×. LLVM as a JIT (ORC) would cost
   tens of MB of binary and a compile per function one to two orders of magnitude above
   Cranelift's (estimate: LLVM's -O2 pipeline against Cranelift's single pass), failing the
   start-up and size rules on every target. LLVM **ahead of time** costs neither: `helix emit
   rust` (ADR 0065) already turns pure rule functions into dependency-free Rust; extending it to
   the kernel subset and compiling the result in the per-app `cargo build` that `mobile package`
   already runs gives LLVM's code on phones at package time. Risk: a fourth lowering whose float
   semantics must match the VM's bit for bit (no fast-math, no FMA contraction, no
   reassociation: k3's comment is the rule), and the bundle identity check of section 7.

### 9.4 A JIT-only design

**Not under the owner's rule.** The basis, all measured above unless marked:

- **Compile cost.** A Cranelift function costs 0.5–1.7 M Ir; the bytecode compiler spends
  37.4 M on the whole gallery program (its 32 functions, `std.ui`'s 220 and the top level:
  about 0.15 M per function, estimate from those totals). Compiling everything with Cranelift
  at start: ~256 functions × 0.82 M ≈ 210 M Ir, against 38.9 M of bytecode compile in the
  gallery's 454.4 M phone start-up: **start-up +38% (estimate)**. Lazily, each first call pays
  0.8 M instead: a gallery tab switch costs 33 M today and would pay that for every function it
  reaches for the first time.
- **What it would speed up.** The JIT compiles a numeric subset; a JIT-only engine would have
  to compile everything, and for strings, records, views and dictionaries the code would call
  the same shared helpers the VM calls, which are 41–94% of every general program (section 2).
  The most a baseline JIT removes is the dispatch share: 27–59% of the language-heavy programs,
  **6–17% of the apps**.
- **Phones.** iOS forbids a JIT; the phone's budget does not fit Cranelift (section 5).
- **Correctness.** The JIT's 6 recorded defects were all caught against the VM.

### 9.5 Checked integer arithmetic

See section 8. **Recommendation: checked by default, with explicit wrapping operations; land it
with range facts in the JIT and a vectorizable check in the broadcast operators, gated.**
Start-up: 0. Per event: under 1% (estimate; the VM's added `jo` per integer operation). Kernels:
+3–8% on typical JIT kernels and up to ~44% on a k4-shaped integer reduce unless the range is
proved (estimates from instruction counts); the broadcast operators lose vectorization unless
the check is written to keep it (`micro_vecadd`: +206% Ir measured in Rust). Size: negligible.
The gates fail any kernel that the range facts do not cover, which is the intended forcing
function.

### Summary

| decision | start-up | per event | kernels | size | gate |
|---|---|---|---|---|---|
| walker → `oracle` feature, after fold and REPL on the VM | 0 to −7.6% if fold-on-VM is cheaper, else not landed | 0 | 0 | −73 KB | embed startup |
| VM: quickening + inline caches | 0 | ≤0 | −5 to −15% on general (estimate) | +20–50 KB (estimate) | general ×3 engines, events |
| VM: register VM over typed IR | the risk; only after ADR 0076 | ≤0 | −25 to −50% on general (estimate) | ± | all |
| JIT lazy (desktop) | **−15.6 M per app start** | first use pays, unless compiled off-thread | = | 0 | startup, events, kernels |
| JIT on phones | +15.6 M per app start | | kernels 2–160× faster (VM ÷ JIT: k7 1.9, k1 29, k3 63, k5 106, k4 162) | **+4.6 MB** (fails budget) | not recommended |
| AOT kernels on phones | 0 | 0 | the JIT's column | +tens of KB (estimate) | size, kernels on device |
| JIT-only | +38% (estimate) | +0.8 M per first call | = | +4.6 MB | not recommended |
| checked integers | 0 | <1% (estimate) | +3–8%, k4-like up to +44% unless proved (estimate) | ~0 | kernels, general |

## 10. Gaps to Go and Rust, largest first

Marginal instructions per unit of work, the JIT against Go and against Rust (section 1's
counting builds; a ratio under 1 means Helix is ahead). Ordered by the larger of the two gaps.
"What closes it" names the cause where it is known from the counts and the code, and says
"not diagnosed" where it is not.

| kernel | JIT ÷ Go | JIT ÷ Rust | the cause | what closes it |
|---|--:|--:|---|---|
| k6 as trial division | — | — | JIT 14,103 Ir/element = VM 14,103: a cliff: `(2..isqrt(k)+1).all(...)` inside a `filter` that calls a user function; nothing is offered to the JIT, which runs it at VM speed (the references run a sieve, a different algorithm, so the ratio is to the VM: JIT = VM) | compile `all`/`any` as short-circuiting reduces, and inline calls to pure numeric functions into a kernel |
| k9 (106.3 vs Go 18.9, Rust 12.6) | 5.62 | 8.41 | entering the compiled inner reduce from the VM costs ~7,600 Ir per call, once per (i, j): at n = 512 that is 15 Ir per multiply-add on top of the loop's 12.9 (Rust's loop: 11.9). Fitted from four sizes (48, 60, 120, 240), not at the counting sizes, where the call cost dominates | compile the nest: the `map` over `j` whose body is the reduce, as one kernel (the reduce entered once per row, or once); failing that, a cheaper entry (the captured arrays resolved once per enclosing loop, not per call) |
| k4 (4.5 vs Go 5.5, Rust 0.7) | 0.81 | 6.43 | vectorization: Rust and `-O3` C sum `abs(a - b)` four lanes at a time; the JIT's scalar loop costs exactly what `-O2` C's does (4.5 per pair) | SIMD in the kernel builder (Cranelift's 128-bit vectors: at best 2×), or LLVM ahead of time (9.3) |
| k1 (59.6 vs Go 30.6, Rust 16.9) | 1.95 | 3.52 | Rust vectorizes the two `map(j => j % m)` passes and the dot product; Go does not and is still 1.9× ahead, so scalar code is part of it. Not diagnosed further; the candidates are the modulo by a constant (strength-reduced to a multiply by LLVM and Go) and per-element checks | measure the JIT's code for `j % 97` first; then fusion of the two maps into the reduce (they exist only to be read once), then SIMD |
| k2 (579.9 vs Go 563.0, Rust 319.0) | 1.03 | 1.82 | Cranelift's scalar code is Go's (1.03×); Rust's LLVM is 1.6× better than either (and than `-O2` C) | only LLVM-class optimization: ahead of time through `emit rust` (9.3) |
| k7 (1,462.8 vs Go 865.6, Rust 1,017.9) | 1.69 | 1.44 | per word, a formatted string (`"w{...}"`) in an `Rc<String>`, which is two allocations, and the histogram's hashing and growth; not profiled further | `Rc<str>` (one allocation per string) or short strings inline in the `Value`; formatting straight into the final buffer |
| k3 (12.0 vs Go 9.0, Rust 8.0) | 1.34 | 1.50 | 3–4 more instructions per term than Go around the serial `1.0 / (k*k)` chain; not diagnosed. Candidates: the poison flag the raising reduce threads through the loop (k3's own comment), and the `Int` to `Float` conversion | inspect the loop against Go's; if the poison test is per term, a range fact (`k ≥ 1`) removes it |
| k5 (45.8 vs Go 39.1, Rust 36.5) | 1.17 | 1.25 | not diagnosed (one tail-recursive function, 25% over Rust) | inspect the kernel's code; a candidate is the division by 2^53, exact as a multiply by 2^-53 |
| k6 (19.0 vs Go 18.7, Rust 19.9) | 1.01 | 0.95 | delegated to a native builtin: the gap is the builtin's Rust against the references | nothing in the engines |

Three groups:

1. **Cliffs, not code generation** (k6 written as trial division): the program never reaches the
   JIT. Each is closed by teaching the JIT a shape (`all`/`any`, a call to a pure numeric
   function inside a kernel, the builtins of section 4's cliffs), and each is worth 40–900×.
   They are the largest gaps and the cheapest to close: no code generation changes.
2. **Vectorization** (k4, k1): Rust and C at `-O3` run four `i64` lanes at once; Cranelift
   emits scalar code. Cranelift has 128-bit SIMD types (two `i64` lanes) on x64 and aarch64, so a
   vectorizing kernel builder would at best halve these gaps; closing them takes LLVM, which
   only an ahead-of-time path can afford (9.3).
3. **Scalar code quality and per-element overhead** (k9, k7, k3, k5, k2): within 1.0–2.1× of Go
   except k9, whose per-call overhead is the one large item. These are per-shape fixes inside
   the JIT and the runtime (a range fact, a cheaper call into a compiled reduce, one allocation
   per string).

## 11. What was not measured, and how far to trust what was

- **No aarch64 build.** Phone sizes are scaled from x86_64 by the coordinator's 1.28; phone speed
  is assumed to follow x86_64's instruction counts.
- **Wall clock was taken on a shared 4-core VM** with other agents' builds and benchmarks queued
  on the same lock; load averages are printed with each table. Instruction counts are not
  affected.
- **Go's references were not page-equalized** (`GLIBC_TUNABLES` reaches C and Rust only), as in
  the 2026-08-13 table.
- **Checked arithmetic was measured only by proxy** (Rust and C); the Helix-side costs in section 8
  are estimates from instruction counts, labelled as such.
- **Estimates** (quickening and register-VM gains, AOT code size, LLVM's effect, JIT-only
  start-up) are labelled where they appear, with their basis.
- **Defect counts are a lower bound**: a fix whose commit message does not say two engines
  disagreed is not in them.

## Reproduce

```bash
B=...  # three unstripped release builds: default, mobile, mobile+jit (bench/engines/README.md)
bench/engines/kernels.py build
bench/engines/kernels.py ir   --helix $B/helix-default --mobile $B/helix-mobile
bench/engines/kernels.py wall --helix $B/helix-default --mobile $B/helix-mobile --walker --reps 11
bench/engines/kernels.py summary
bench/engines/general.py ir --helix $B/helix-default --mobile $B/helix-mobile
bench/engines/general.py profile --helix $B/helix-default
bench/engines/jitcost.py coverage --helix $B/helix-default     # also: cost, cliffs
bench/engines/symbols.py $B/helix-default $B/helix-mobile $B/helix-mobile-jit
bench/engines/loc.py; bench/engines/history.py features -n 20; bench/engines/history.py bugs
bench/engines/overflow.py --reps 11
bench/engines/k9sizes.sh $B/helix-default
bench/embed/run.py build; bench/embed/run.py startup; bench/embed/run.py events; bench/embed/run.py idle-ir
```
