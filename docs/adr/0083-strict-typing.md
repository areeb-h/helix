# ADR 0083 — Strict typing: every expression typed, types written at the edges

- **Status:** Accepted (design). Decided on the user's delegation, 2026-12-05; its open questions were
  decided as recorded at the end; nothing it adds may make an existing program slower.
  **Revised by [ADR 0087](0087-breaking-now.md) (2026-12-05): every module is strict from the
  change that brings strictness; there is no `## strict`, no `## loose` and no edition** (sections
  1, 3 and 5 as revised; "Revision" at the end).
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
| **0083** (this) | Strict typing: nothing silently `Any`; where types are written and where they are inferred; generic bodies checked with structural bounds; one spelling question (`.Variant`). |
| [0084](0084-contracts.md) | Contracts: refinement types and brands checked by `decode` at the boundary and carried statically after it; what one declaration derives (decoder, OpenAPI, client types, form constraints) and what it never derives (tables, access). |
| [0085](0085-checked-failures.md) | Checked failures: failure sets in function types, inferred inside and declared at the edges, polymorphic through callbacks; `catch`; relation to `raise` and `try`. |
| [0086](0086-typed-data.md) | Typed data: query plans over declared schemas, translated to parameterised SQL; transactions; a durable outbox; the tooling that explains a workflow. |
| [0087](0087-breaking-now.md) | Breaking now: no compatibility to keep, so no staging; strict everywhere, typed messages in one change, `T?` with total equality, pure `update` with requests, capabilities as values, `try` for errors only, `Decimal`; and the order of work. |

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
silently `Any`, types written at the edges and inferred inside, reached in steps; ADR 0087 later
removed the steps (there is no compatibility to keep).

## Decision

### 1. What strict means

Every module is strict (ADR 0087 A): every script, every app, std. In a module:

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

There is no non-strict module: the permissive checker of milestone 3's first steps exists on
main only until strictness lands (ADR 0087 §I), and no program is left on it.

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

> **A module is refused unless the checker can type it; every refusal names the edit that makes
> it typeable or correct.**

The first sentence accepts that some correct programs will be refused until annotated (a
heterogeneous array built by hand, a function whose result type depends on a string argument).
That is the trade every statically typed language makes; the "names the edit" clause, `helix
fix` and the escape hatch `Any` keep its cost small and visible.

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

### 5. One step (ADR 0087)

*(Revised. This section described three steps: milestone 3, then `## strict` per module, then an
edition making strict the default with `## loose` to opt out. With no compatibility to keep,
ADR 0087 A replaces them with one.)*

Strictness lands as one change, after typed messages, `T?`, checked failures and pure `update`s
(ADR 0087 §I), so the corpus's edges are already typed when it arrives. In that change `helix fix
--types` writes every exported function's signature (231 in both repositories) from the inferred
types and every file-read frame's schema from its header, and leaves an error where inference has
no answer; a person writes what must be chosen. The tool stays afterwards for new code. Nothing is
opted into or out of: no `## strict`, no `## loose`, no `strict = true`, no edition.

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
4. *(No longer applies: ADR 0087 removes record-form messages, the case this point named.)*

**Revisit trigger:** if the invoice app, written strictly, has qualified variant references
(`module.Variant`) on more than 2% of its lines after imports are used, the shorthand is
designed again, as `Type.Variant` qualification or an import form, not a leading dot.

## Costs

| | Budget | How it is measured |
|---|---|---|
| **Run time** | **Zero, and a route to faster.** Strictness only refuses programs; it adds no operation, no tag and no check to one that runs. A strict module also tells the compiler what each value is everywhere, which today it knows only where it infers it; using that to emit typed operations (no type dispatch on `+`, field reads by slot) is a separate change with its own measurement, not a promise of this ADR. Bounds are erased; a generic body is compiled once. | ADR 0080's test (bytecode identical with and without annotations) extended to strict modules: `helix fix --strict` on each example must leave its bytecode byte-identical. |
| **Check time, source mode** | **No program gets slower** (revised by ADR 0087 A). Strict checking reads bodies the permissive checker skipped, so it needs room, and the room is ADR 0087's step P: std's half of check, fold and compile done when the binary is built (116.0 M of the stopwatch's 125.8 M front end is std's; its own code is about 10 M; ADR 0076). After P a start pays the front end of the app's own code only; strictness may cost what it costs there as long as every gate app's start-up, in source mode and launched, stays at or below today's. The other milestone 5 savings (the checker without `core::fmt` on its hot path, 28–38% of check; the cheaper fold) add room. | A `check` group in ADR 0079's gates: instructions for the whole front end (check, fold and compile separately) of the stopwatch, the gallery, the starter, `files` and the invoice app, with the diagnostics' hash as its correctness check, recorded before P so the baseline is today's; and the start-up group. Report at 0.3%, fail at 1%. |
| **Check time, built apps** | **Zero at launch.** Milestone 5's verified bundles carry the compiled program, so checking happens at `helix build`, not at start. The budget above then applies to build time and to `helix run` on source. | The start-up gate measures bundles separately from source once they exist. |
| **Binary size** | The bounds and the strict pass are checker code: budgeted at 150 KB on the Android library (11.5 MB of a 12.7 MB budget today). | `binary-size.md`'s measurement on the mobile profile. |

## Rejected alternatives

- ~~**Strict everywhere at once.**~~ *Overturned by ADR 0087 A.* It was rejected because it would
  refuse most of the corpus on the day it lands; with no compatibility to keep, the corpus is
  rewritten in that change instead.
- **Hindley–Milner inference over a module.** Annotations would be needed even less, but errors
  surface where unification fails rather than where the mistake is (ADR 0002's reason), and
  structural records with optional fields make principal types fragile.
- **Annotate every function, private ones included.** The rule Java and Go apply. It doubles the
  writing for helpers whose types are evident from three callers; call-site specialization
  already checks them fully.
- **Traits or type classes for bounds** (section 4).
- **A per-file `strict` keyword**, and with ADR 0087 any module setting at all: there is one
  mode.
- **`.Variant`** (section 6).

## Consequences

- A strict module never contains an `Unknown`: every value a contract, a failure set or a query
  types keeps that type to the end of the module.
- The checker's refusals change character in strict modules: "cannot tell what this is" becomes
  a common error, so its wording and its `helix fix` edit matter as much as the type errors'.
- The language server's hover and completion are exact in strict modules, which is milestone 4's
  definition of done in the code that matters most.
- `helix fix --types` is a tool to build: inferred types written back as annotations, in the style
  the formatter uses. It rewrites the corpus once and stays for new code.

## Decisions taken (2026-12-05)

1. *(Superseded by ADR 0087 A: there is no edition and no `## loose`.)* One-file scripts are
   strict, like every module, and `helix fix --types` writes a script's types (a CSV's schema
   included) once.
2. **No check-time allowance.** No start may cost more than today's (section "Costs");
   strictness waits for the front-end savings that make that true (ADR 0087's step P first),
   rather than spending start-up on it.

## Revision (2026-12-05, ADR 0087)

Helix has one user and nothing in production, so the staging this ADR described protected no one
([ADR 0087](0087-breaking-now.md) A):

- Every module is strict; the non-strict module, `## strict`, `## loose`, `strict = true` and the
  edition are gone (sections 1, 3 and 5).
- The corpus is rewritten once, by `helix fix --types` (the tool this ADR called `--strict`),
  in the change that brings strictness.
- The check-time room is step P (std's half of the front end done when the binary is built),
  measured before strictness lands; no start may cost more than today's.
- "Strict everywhere at once", rejected here for compatibility, is what is done.
