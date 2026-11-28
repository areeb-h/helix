# Helix examples

Runnable programs grouped by topic. Run any of them with:

```sh
helix examples/<category>/<name>.helix
```

Every example in `language/`, `numerics/`, `dataframes/`, `statistics/`, and `bio/`
is self-contained and produces identical output on every engine — the tree-walker,
the bytecode VM, and the JIT (`vm_matches_tree_walker_via_cli` runs all of them on
each engine and diffs, so an example is a regression test as well as a document).
New to Helix? Start with [`language/tour.helix`](language/tour.helix).

Looking for the *semantics* rather than a tour? [`tests/corpus/`](../tests/corpus)
holds one small program per verified behavior (130 at the last count) (scoping, tail calls,
three-valued equality, engine-dispatch edges, diagnostics) — each pinned to a
golden output on all three engines.

## language/ — the core language
| File | Shows |
|------|-------|
| [tour.helix](language/tour.helix) | A whirlwind tour of the whole language |
| [bindings.helix](language/bindings.helix) | `let`, `mut`, and immutability |
| [functions.helix](language/functions.helix) | Named functions, annotations, recursion |
| [closures.helix](language/closures.helix) | Lambdas and the implicit `it` |
| [records.helix](language/records.helix) | Records and field access |
| [tuples.helix](language/tuples.helix) | Tuples and destructuring |
| [strings.helix](language/strings.helix) | String methods |
| [interpolation.helix](language/interpolation.helix) | `"{x}"` interpolation + `:spec` formatting (`.2f`, `%`, hex, alignment) |
| [slicing.helix](language/slicing.helix) | Python-style slices `xs[1:3]`, `xs[::-1]` |
| [match.helix](language/match.helix) | Pattern matching with guards |
| [missing-data.helix](language/missing-data.helix) | `missing`: propagation, three-valued `==`/Kleene logic, `??`, `drop_missing` (ADR 0001) |
| [scoping.helix](language/scoping.helix) | Lexical scoping, closure capture, shadowing, live `mut` globals |
| [recursion.helix](language/recursion.helix) | Tail recursion as a loop, the depth budget, automatic memoization |
| [control-flow.helix](language/control-flow.helix) | `if`/`match`/`do`-blocks as expressions |
| [loops.helix](language/loops.helix) | `for x in xs { … }` and `+=`: a loop is notation for a fold (ADR 0066) |
| [operators.helix](language/operators.helix) | Arithmetic, boolean, bitwise (`& \| ^ << >>`), `??` |
| [collections.helix](language/collections.helix) | Array verbs: map/filter/reduce, zip/zipmap, min_by, ranges |
| [ordering.helix](language/ordering.helix) | Every spelling of "put these in order", and what each does with `missing`, `NaN`, signed zeros (ADR 0025) |
| [error-handling.helix](language/error-handling.helix) | `try` and recovering from runtime errors |
| [errors.helix](language/errors.helix) | What good error messages look like |
| [named-arguments.helix](language/named-arguments.helix) | Calling with named arguments |
| [typed.helix](language/typed.helix) | The permissive static type checker |

## numerics/ — math and arrays
| File | Shows |
|------|-------|
| [math.helix](numerics/math.helix) | The math standard library (broadcast + `missing`) |
| [vectors.helix](numerics/vectors.helix) | Vector ops: dot/norm/cumsum/softmax/argsort/clamp/zscores |
| [lattice.helix](numerics/lattice.helix) | LLL lattice reduction + integer-relation detection (exact laws from data) |
| [rationals.helix](numerics/rationals.helix) | Exact arbitrary-precision fractions — `rational(n, d)`, exact +−×÷** (no float drift) |
| [autodiff.helix](numerics/autodiff.helix) | Reverse-mode autodiff — `variable`/`gradient`, activations, and gradient-descent training |
| [tensors.helix](numerics/tensors.helix) | N-d tensors: matmul, transpose, solve |
| [matrices.helix](numerics/matrices.helix) | Matrices from nested comprehensions — build, convert, multiply natively |
| [kernels.helix](numerics/kernels.helix) | The native core: fused comprehensions, parallel array math, JIT'd scalar/tail/mixed functions |
| [random.helix](numerics/random.helix) | Reproducible seeded RNG (`random`/`randn`/shuffle/sample) |

## dataframes/ — tabular data
| File | Shows |
|------|-------|
| [dataframes.helix](dataframes/dataframes.helix) | Verbs: where/select/sort/group/join |
| [analysis.helix](dataframes/analysis.helix) | A fuller analysis pipeline |
| [io.helix](dataframes/io.helix) | Read/write CSV·JSON·Parquet, `vstack`, `unique`, `file_exists`, `sha256` |

## statistics/ — modeling and evaluation
| File | Shows |
|------|-------|
| [statistics.helix](statistics/statistics.helix) | Descriptive stats, t-test, correlation, regression |
| [simulation.helix](statistics/simulation.helix) | Monte Carlo: seeded RNG, a bit-exact hand-written xorshift64, bootstrap CIs, random walks |
| [regression.helix](statistics/regression.helix) | Polynomial model selection with AIC/BIC |
| [nist.helix](statistics/nist.helix) | Helix against NIST's certified answers: regression and summary statistics scored digit by digit, failing if any falls a digit short of the best possible |
| [mdl-induction.helix](statistics/mdl-induction.helix) | Few-shot learning as MDL induction — shortest rule generalizes, flexible fit overfits |
| [metrics.helix](statistics/metrics.helix) | Regression + classification metrics (RMSE, F1, confusion matrix) |
| [experiment.helix](statistics/experiment.helix) | An end-to-end experiment loop |

## bio/ — genomics (the flagship domain)
| File | Shows |
|------|-------|
| [genomics.helix](bio/genomics.helix) | DNA sequences, GC content, k-mers |
| [sequencing.helix](bio/sequencing.helix) | FASTQ reads and Phred quality |
| [alignment.helix](bio/alignment.helix) | Pairwise DNA alignment (`Dna.align`) |
| [sequence-similarity.helix](bio/sequence-similarity.helix) | General `align(a, b)` over any sequence — homology + containment |
| [alignments.helix](bio/alignments.helix) | SAM/BAM alignment records + region queries |
| [annotations.helix](bio/annotations.helix) | GFF/BED genome annotations |
| [variants.helix](bio/variants.helix) | VCF/BCF variants + region queries |

## modules/ — multi-file programs
[`shapes.helix`](modules/shapes.helix) imports [`geometry.helix`](modules/geometry.helix).
Run `helix examples/modules/shapes.helix`.

## apps/ — interactive apps (ADR 0055)
Each is built on `import std.ui` — the app runtime and component library, compiled into the
`helix` binary ([`std/ui.helix`](../std/ui.helix)). Run one and open the link it prints, or
pass `--open`; `--replay` prints every screen of a scripted session instead.
- [`apps/gallery.helix`](apps/gallery.helix) — every component: forms with validation, tabs, a
  menu, a dialog, toasts, charts and a 10,000-row virtualised table, accessible and animated.
- [`apps/explorer.helix`](apps/explorer.helix) — a polynomial regression explorer: drag the
  degree, the fit springs to its new shape, the BIC bars rescale.
- [`apps/stopwatch.helix`](apps/stopwatch.helix) — the smallest app with a timer subscription.
- [`apps/orbit.helix`](apps/orbit.helix) — a focus timer, a drag-and-drop board, habits and a
  command palette, written only in markup and utility classes (ADR 0060, ADR 0061).
- [`apps/files.helix`](apps/files.helix) — a file manager confined to its root folder, which
  never follows a link and changes nothing unless started with `--write`.
- [`apps/design-lab.helix`](apps/design-lab.helix) — the design engine's three materials side
  by side, live (ADR 0056).

## rules/ — rules proved in Helix, shipped as Rust (ADR 0065)
The policies of the mobile-os phone: [`freezer.helix`](rules/freezer.helix) (freeze apps you
can't see), [`lockout.helix`](rules/lockout.helix) (PIN lockout) and
[`updates.helix`](rules/updates.helix) (when to download, install and restart). Each has a
`*_test.helix` and/or a `*_model_test.helix` that `std.model` checks on every reachable state;
`helix emit rust rules/freezer.helix` writes the Rust the shell runs.

## tools/ — programs for other programs
- [`tools/design_tokens.helix`](tools/design_tokens.helix) — a design's tokens as a GTK theme,
  a stylesheet or JSON, with their contrast proved (ADR 0064).

## data/ — the fixtures the examples read
CSV samples and genomics files (FASTA, FASTQ, SAM/BAM, VCF/BCF, GFF, BED)
used by the examples above, plus the NIST reference datasets under `data/nist/`.

## interop/ — outside the runtime (network or optional features)
- [`python/`](python/) — CPython interop (`--features python`): DataFrames, tensors, calling Python.
- [`api/fetch.helix`](api/fetch.helix) — HTTP requests (needs network).
- [`api/event_server.helix`](api/event_server.helix) — a cooperative event-loop HTTP server: one thread, many keep-alive connections.
- [`api/stream_proxy.helix`](api/stream_proxy.helix) — proxy an upstream model's SSE token stream straight to a browser.
