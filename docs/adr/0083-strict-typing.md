# ADR 0083 — Strict typing as the destination: every expression typed, types written at the edges

- **Status:** Accepted (design). Decided on the user's delegation, 2026-12-05; its open questions were
  decided as recorded at the end; nothing it adds may make an existing program slower.
- **Date:** 2026-12-05
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0002](0002-type-system.md): the permissive checker, "zero false positives", `Unknown` as
    top. This ADR replaces its rule (section 3) and keeps its method (bidirectional, local).
  - [ADR 0080](0080-declared-types.md)–[0082](0082-typed-messages-and-components.md): declared
    types, exhaustive `match`, typed messages. Milestone 3 builds them; this ADR is where they
    lead.
  - [ADR 0084](0084-contracts.md), [0085](0085-checked-failures.md),
    [0086](0086-typed-data.md): contracts, checked failures and typed data. Each is only as
    strong as the checker under it: a contract whose value becomes `Unknown` one call later
    keeps nothing.
  - [ADR 0068](0068-written-by-agents-verified-by-people.md): `helix fix`, `helix review`.
  - [ADR 0079](https://github.com/areeb-h/helix/blob/claude/perf-gates/docs/adr/0079-performance-gates-in-ci.md)
    (proposed, branch `claude/perf-gates`): the CI gates that measure the cost below.
  - Evidence: [the invoice-app plan](../research/invoice-app-plan.md) §2 (annotations today) and
    [the types corpus study](../research/2026-12-types-corpus.md).

## The set this ADR opens

The user's direction (2026-12-05) is that Helix's advantage is *simple code whose types,
database operations, permissions and UI stay connected*: a value is validated where it enters,
keeps its meaning through the business logic and storage, and reaches the UI with its failures
and state checked. Four decisions carry it, on top of milestone 3:

| ADR | Decides |
|---|---|
| **0083** (this) | Strict typing is the destination: nothing silently `Any`; where types are written and where they are inferred; generic bodies checked with structural bounds; the steps from opt-in to default; one spelling question (`.Variant`). |
| [0084](0084-contracts.md) | Contracts: refinement types and brands checked by `decode` at the boundary and carried statically after it; what one declaration derives (decoder, OpenAPI, client types, form constraints) and what it never derives (tables, access). |
| [0085](0085-checked-failures.md) | Checked failures: failure sets in function types, inferred inside and declared at the edges, polymorphic through callbacks; `catch`; relation to `raise` and `try`. |
| [0086](0086-typed-data.md) | Typed data: query plans over declared schemas, translated to parameterised SQL; transactions; a durable outbox; the tooling that explains a workflow. |

The flagship that proves them, and how it is measured, is
[the invoice-app plan](../research/invoice-app-plan.md).

## Context

Milestone 3 makes the checker exact *where a type is declared* and leaves it as it is everywhere
else: an unannotated parameter is `Unknown`, `Unknown` is compatible with everything, and a
value that passes through one unannotated function loses whatever was known about it. ADR 0002
chose this deliberately ("zero false positives") when the checker was new and annotations were
rare, and it is still how the corpus is written:

| Measured over std, examples and rust-mobile (77 files) | Count |
|---|---:|
| function definitions | 634 |
| … exported | 196 |
| … with a return annotation | 2 |
| parameters | 1,382 |
| … annotated | 46 (3.3%) |
| `type_of(…)` tests (a type decided at run time) | 59 |
| `.get("k") ?? default` (a field that may or may not be there) | 46 |

([invoice-app plan](../research/invoice-app-plan.md) §2, `connected-corpus.py`.)

So 96.7% of parameters are `Unknown` today, and every check downstream of one is skipped. For the
connected program the user wants this is the weak link: a `CreateInvoice` decoded at the edge,
handed to one helper written without annotations, arrives at the database as `Unknown`, and the
brand on its customer id, the currency on its amount and the failures of the call that made it
are all gone. Contracts, failures and queries need the type to survive the whole path.

The user accepted (2026-12-05) strict typing as the destination: every expression typed, nothing
silently `Any`, types written at the edges and inferred inside, reached in steps.

## Decision

### 1. What strict means

In a strict module:

1. **Every expression has a type the checker knows.** `Unknown` is not a type a strict module can
   produce. Where the checker cannot find one it refuses, naming the annotation that would give
   one ("cannot tell what `row` is: annotate `fn total(row: Invoice)`, or let `helix fix` write
   it from its 3 callers").
2. **`Any` exists only where it is written.** `x: Any`, `-> Any` and `Array[Any]` are allowed and
   behave as today's `Unknown` (accepted anywhere, checked nowhere). Writing one is visible:
   `helix review` lists every `Any` a change adds, as it lists authority (ADR 0068 Part 5).
3. **Data from outside is `Json` until decoded** (ADR 0080 §6). In a strict module a field read
   on `Json` is refused ("`body` is Json, whose shape nothing has checked: `decode` it first"),
   so every boundary value is checked once before the program reads it. `j.get("k")` stays,
   typed `Json?`, for code that walks unknown data on purpose.
4. **`missing` only flows into `T?`.** A function that may return `missing` says `-> T?`; reading
   it as a `T` needs `??`, a match, or an `is_missing()` test (ADR 0080 §4, ADR 0081 §4).
5. **Frames have schemas.** A frame read from a file without a schema annotation (S15) is refused
   in a strict module; `helix fix` reads the file's header and writes the type
   (`type People = Frame{name: String, age: Int}`), so the cost of the rule is one command.

A non-strict module is exactly what milestone 3 delivers: declared types checked, the rest
permissive. Strict and non-strict modules import each other; a value crossing from a non-strict
module into a strict one is typed by the non-strict module's *declared* signature, or is `Any`
if it has none, and `helix check` says which imports bring `Any` in.

### 2. Where types are written, and where they are inferred

| Place | Written or inferred | Why |
|---|---|---|
| Exported functions: parameters, return, failures (ADR 0085) | **Written** | A module's interface is a contract with code its author cannot see; a change to it must be a visible edit, and the language server's hover is only as good as it. |
| An app's `Model` and `Msg` (ADR 0082) | **Written** | They are the app's whole state and every event; the corpus study's planted mistakes were all here. |
| Data from outside (`decode`, table schemas, ADR 0084/0086) | **Written** | The type is the check. |
| Top-level constants | Inferred | `WIPE_AT = 10` is an Int; nothing is gained by saying so. |
| Private (unexported) functions | Inferred from their callers | See below. |
| Local bindings, lambdas | Inferred | Bidirectionally, from the expected type and the expression (ADR 0002). |

**Private functions are typed by call-site specialization**, which the checker already has
(`src/types.rs`, 1.44: "a call whose arguments are informative re-types the body with them").
Today it adds precision where it can and falls back to the permissive answer where it cannot. In
a strict module the fall-back is gone: a private function is checked once per distinct tuple of
argument types its callers in the module pass, every body is checked fully, and a private
function no caller types (never called, or called only with `Any`) must be annotated. This is
local inference: the evidence for a function's type is in the module, its errors are reported at
the call that supplied a bad type, and no type flows across modules uninferred. It is not
Hindley–Milner over the module (ADR 0002 refused that: an error surfaces far from its cause).

The cap that bounds specialization today (one specialization per function per argument-type
tuple, recursion specialized once per chain) bounds the strict checker's cost too; past the cap a
function must be annotated, and the error says so.

### 3. ADR 0002's rule, replaced

ADR 0002's rule was **"never refuse a correct program"**: a program the checker could not prove
wrong ran, and the checker was a lint that never lied. That rule served a language whose programs
declared nothing. It is replaced by:

> **A strict module is refused unless the checker can type it; every refusal names the edit that
> makes it typeable or correct. A non-strict module is refused only for what its declared types
> and its inferred types prove wrong.**

The first sentence accepts that some correct programs will be refused until annotated (a
heterogeneous array built by hand, a function whose result type depends on a string argument).
That is the trade every statically typed language makes; the "names the edit" clause, `helix
fix` and the escape hatch `Any` keep its cost small and visible. The second sentence is ADR 0002's
rule as it stands in milestone 3, kept for modules that have not moved.

### 4. Generic bodies are checked, with structural bounds

ADR 0080 checks a generic function's body with its type parameters as `Any` for now. Strict
modules check them: inside `fn first[T](xs: Array[T]) -> T?`, `T` is opaque, so `xs[0].name` is
refused ("`T` may be any type; to read `.name`, bound it: `T: {name: String, ..}`").

Bounds are **structural**, never traits or type classes:

```helix
fn names[T: {name: String, ..}](xs: Array[T]) -> Array[String] = xs.map((x) => x.name)
fn largest[T: Comparable](xs: Array[T]) -> T? = xs.sort().last()
fn total[N: Numeric](xs: Array[N]) -> N = xs.reduce(0, (a, x) => a + x)
```

- A **record bound** (`T: {name: String, ..}`) is an open record type (ADR 0080 §3): any `T`
  with at least that field.
- **Three built-in bounds** name what the runtime already does for some types and not others:
  `Comparable` (`<`, `sort`, `min`, `max`: Int, Float, String, dates, and tuples and arrays of
  them), `Numeric` (`+ - * /`: Int, Float, Rational, tensors) and `Hashable` (dictionary keys,
  `unique`, sets: everything but functions and opaque handles). They are closed sets the
  checker knows; a program cannot add to them.
- A bound is checked at each call (`largest([{a: 1}])` is refused: "a record is not Comparable")
  and assumed in the body.

There is no dispatch on bounds: a generic body is compiled once and runs on whatever it is given,
as every Helix function does today. Bounds are erased.

**Why not traits.** A trait or type class (`impl Comparable for Invoice`) is a second way to
define behaviour, needs coherence rules and a resolution step, and serves user-defined
overloading, which Helix does not have (ADR 0017: one flat namespace of functions and methods).
What generic Helix code needs in practice is "has these fields" and "can be compared or
added"; the first is a type the language already has, the second three names. If the invoice
app or the corpus later shows a fourth bound people need, it is added by name.

### 5. The steps

| Step | What changes | Who it affects |
|---|---|---|
| **1. Milestone 3 (opt-in by declaring)** | ADRs 0080–0082 as accepted. A program that declares no type checks exactly as today. | Nobody is refused anything new. |
| **2. Per-module strict** | A module opts in with the first line `## strict` (or a project with `strict = true` in `helix.toml`). Strict modules get section 1; `helix fix --strict file.helix` writes the annotations section 2 requires, from the inferred types, and leaves `TODO` comments where inference has no answer. | Modules that ask. The invoice app, std.ui's typed module and `rm` are strict from the start. |
| **3. Strict by default, in an edition** | `edition = "2"` in `helix.toml` (and `--edition 2` for a single file) makes strict the default; `## loose` opts a module out, and `helix review` lists every module that does. The edition is a project setting, as Rust's are, so edition-1 programs keep running unchanged on the same binary. | Projects that move to edition 2, with `helix fix --edition 2` writing their annotations first. |

The directive form (`## strict`) follows the module-level `##` lines Helix already reads
(`## rust:`, ADR 0065; `## property:`, ADR 0068), so it adds no grammar.

Migration cost, measured on the corpus: strict needs the 196 exported functions' signatures
written (2 have return annotations today), the app models and messages (8 apps), and a `decode`
at each boundary read (26 reads). `helix fix` writes the first two from inferred types; the
third needs a type a person chooses, and `helix fix` marks the read.

### 6. `.Variant`: rejected, with a trigger to revisit

The user's examples write a variant with a leading dot, `.Draft`, meaning "the `Draft` of the
type expected here" (Swift's implicit member expressions). Bidirectional checking has the
expected type, so it could be resolved. It is **rejected**:

1. **It saves nothing in the common case.** A variant is a top-level name of its module (ADR
   0080 §1), so in the module that declares `InvoiceStatus`, `Draft` is already written `Draft`.
   A literal union is a string checked against the expected type (`i.status == "draft"` is
   refused if `"draft"` is not a status), so literal unions need no dot either. Another module's
   variants are imported by name (`import billing.{Draft, Issued}`, ADR 0019) or qualified
   (`billing.Draft`).
2. **It collides with how Helix reads lines.** A line that starts with `.` continues the line
   before it (`src/lexer.rs:1083`, so that `xs\n  .map(…)` chains). A `do` block whose last line
   is `.Draft` would be read as a field `Draft` of the previous line's value: a silent change of
   meaning in exactly the multi-line code the user wants readable.
3. **It is a second name-resolution rule** (by expected type, failing where none is known) that
   readers, the language server and `rename` must follow, for no capability the import gives
   less.
4. **It does not reach record-form variants.** A stage-2a message (`{msg: "add"}`, ADR 0082) has
   no name to dot.

**Revisit trigger:** if the invoice app, written strictly, has qualified variant references
(`module.Variant`) on more than 2% of its lines after imports are used, the shorthand is
designed again, as `Type.Variant` qualification or an import form, not a leading dot.

## Costs

| | Budget | How it is measured |
|---|---|---|
| **Run time** | **Zero, and a route to faster.** Strictness only refuses programs; it adds no operation, no tag and no check to one that runs. A strict module also tells the compiler what each value is everywhere, which today it knows only where it infers it; using that to emit typed operations (no type dispatch on `+`, field reads by slot) is a separate change with its own measurement, not a promise of this ADR. Bounds are erased; a generic body is compiled once. | ADR 0080's test (bytecode identical with and without annotations) extended to strict modules: `helix fix --strict` on each example must leave its bytecode byte-identical. |
| **Check time, source mode** | **No program gets slower.** Loose modules are checked exactly as today (their check is unchanged, by the same gate). A strict module checks bodies the permissive checker skipped, so strict mode may not ship until a strict module's whole front end (check, fold, resolve, compile) costs no more than today's permissive front end for the same module, on every gate app. The room comes from milestone 5's front-end work, measured before this lands: the checker without `core::fmt` on its hot path (28-38% of check today) and the cheaper fold (41% of start-up). Edition 2 makes strict the default only once that holds for every example. | A `check` group in ADR 0079's gates: instructions for the whole front end on the gallery, the typed starter and the invoice app, loose and strict, each with the diagnostics' hash as its correctness check; strict must be at or below the loose baseline recorded before this ADR is built; report at 0.3%, fail at 1%. |
| **Check time, built apps** | **Zero at launch.** Milestone 5's verified bundles carry the compiled program, so checking happens at `helix build`, not at start. The budget above then applies to build time and to `helix run` on source. | The start-up gate measures bundles separately from source once they exist. |
| **Binary size** | The bounds and the strict pass are checker code: budgeted at 150 KB on the Android library (11.5 MB of a 12.7 MB budget today). | `binary-size.md`'s measurement on the mobile profile. |

## Rejected alternatives

- **Strict everywhere at once.** It would refuse most of the corpus (96.7% of parameters
  unannotated) on the day it lands, including every rust-mobile app in the field.
- **Hindley–Milner inference over a module.** Annotations would be needed even less, but errors
  surface where unification fails rather than where the mistake is (ADR 0002's reason), and
  structural records with optional fields make principal types fragile.
- **Annotate every function, private ones included.** The rule Java and Go apply. It doubles the
  writing for helpers whose types are evident from three callers; call-site specialization
  already checks them fully.
- **Traits or type classes for bounds** (section 4).
- **A per-file `strict` keyword** (`strict` as the first token). New grammar for a module
  setting that `##` lines already carry.
- **`.Variant`** (section 6).

## Consequences

- A strict module never contains an `Unknown`: every value a contract, a failure set or a query
  types keeps that type to the end of the module.
- The checker's refusals change character in strict modules: "cannot tell what this is" becomes
  a common error, so its wording and its `helix fix` edit matter as much as the type errors'.
- The language server's hover and completion are exact in strict modules, which is milestone 4's
  definition of done in the code that matters most.
- `helix fix --strict` and `--edition 2` are tools to build: inferred types written back as
  annotations, in the style the formatter uses.

## Decisions taken (2026-12-05)

1. **One-file scripts are strict by default in edition 2**, like every module; `## loose` is the
   one-line opt-out, and `helix fix --strict` writes a script's types (a CSV's schema included)
   once.
2. **No check-time allowance.** A strict module's front end may cost no more than today's
   permissive one for the same module (section "Costs"); strict mode waits for the front-end
   savings that make that true, rather than spending start-up on it.
