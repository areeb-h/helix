# ADR 0085 — Checked failures: what a function can fail with is part of its type

- **Status:** Accepted (design). Decided on the user's delegation, 2026-12-05. Building it is
  gated on the comparison in section 10, measured on the invoice app; its open questions were
  decided as recorded at the end; nothing it adds may make an existing program slower.
  **Revised by [ADR 0087](0087-breaking-now.md) F (2026-12-05): `try` contains errors only, and
  `catch` is the one way to handle a failure; a builtin's failures are enforced in every module**
  (sections 2 and 6 as revised; "Revision" at the end).
- **Date:** 2026-12-05
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0004](0004-functions-errors-mutability.md): `try EXPR` gives `{ok, value, error}`;
    `raise(message, help)`; "a `Result` + `?` propagation form remains future work"; Hoare's
    argument that failure cases should be tagged unions discriminated at compile time.
  - [ADR 0080](0080-declared-types.md): declared unions and variants, which failures are;
    `Tried[T]`, the type of `try`.
  - [ADR 0081](0081-exhaustive-match.md): exhaustiveness, which `catch` uses.
  - [ADR 0083](0083-strict-typing.md): strict typing, which every module has (ADR 0087).
  - [ADR 0074](https://github.com/areeb-h/helix/blob/claude/budgets/docs/adr/0074-interruption-and-budgets.md)
    (branch `claude/budgets`): a limit is an error no `try` catches.
  - [ADR 0084](0084-contracts.md) (`decode` fails `Invalid`), [ADR 0086](0086-typed-data.md)
    (database failures, transactions).
  - `src/tape.rs`: recorded effects, which now include failures.

## Context

Helix has one failure mechanism: anything can raise a message, and `try` turns any raise into
`{ok: false, error: "<message>"}`. Over std, examples and rust-mobile
([plan](../research/invoice-app-plan.md) §2):

| | Count |
|---|---:|
| `try` expressions | 35 |
| … bound to a name, then read | 30 |
| reads of `.ok` on a tried value | 43 |
| reads of `.error` | 7 |
| places that decide what to do by *which* failure happened | **0** |
| `raise` calls (24 with a `help:` line) | 27 |
| boundary reads (files, JSON, HTTP) | 26 |
| … inside a `try` | 6 |

No program in the corpus distinguishes one failure from another, because it cannot: the error is
a string. The files app is typical: ten `try` sites, each showing "Couldn't …: {r.error}". That
is enough for a file browser and not for the user's target, where a missing customer is a 404, a
closed customer a 409, a lost database connection a retry, and a duplicate invoice number a
problem shown at the field. And nothing says which calls can fail: 20 of the 26 boundary reads
are outside any `try`, including the starter's `read_json` of its saved items.

The user's sketch:

```text
fn customer_name(id) -> String fails CustomerMissing | DatabaseFailure {
  let c = try customers.require(id); c.name
}
customer_name(id) catch { CustomerMissing => "Deleted", DatabaseFailure(e) => fail e }
```

with the conditions that it work through callbacks, cleanup and foreign libraries, and that it
earn its place against plain `Result` values.

## Decision

### 1. Failures and errors are different things

- A **failure** is an outcome a correct program must expect: the customer is not there, the
  input is invalid, the network is down. It is a **value of a declared type** (usually a
  variant), it is **in the function's type**, and the checker makes callers handle it or pass it
  on.
- An **error** is a bug or a limit: an index out of range, a failed assertion, `raise`, a
  deadline (ADR 0074). It is unchecked, as every raise is today. `try` still catches errors
  (limits excepted, ADR 0074); `catch` does not.

This is the split Rust (`Result` and `panic!`), Swift (`throws` and `fatalError`), Go (`error` and
`panic`) and Java (checked exceptions and `RuntimeException`) all make. Everything in Helix
today is an error; failures are new, and nothing existing changes kind.

### 2. Syntax: four forms, one of them new grammar

```helix
type CustomerMissing = {msg: "CustomerMissing", id: Id[Customer]}   # or a variant of a union

export fn customer_name(db: Db, id: Id[Customer]) -> String fails CustomerMissing | DatabaseFailure = do {
  c = db.customers.find(id)? ?? fail(CustomerMissing(id))     # `?`: pass find's failures on
  c.name
}

label = customer_name(db, id) catch {
  CustomerMissing(..) => "Deleted",
  other => fail(other),                        # pass the rest (DatabaseFailure) on, as itself
}
```

| Form | Meaning | Grammar |
|---|---|---|
| `-> T fails A \| B` | The function returns a `T` or fails with an `A` or a `B`. Also in function types: `(Invoice) -> Money fails Invalid`. | `fails` after a return type: a contextual word, only there. |
| `fail(v)` | Fail with `v`. Its type is `Never`, so it fits any branch (as `raise` does). | A builtin, no grammar. |
| `e?` | Evaluate `e`; if it fails, the enclosing function fails with the same value. | Postfix `?`. No expression in the corpus has a lone `?` (only `??`), so nothing changes meaning. |
| `e catch { arms }` | Evaluate `e`; if it fails, match the failure against the arms (exhaustively, ADR 0081). An arm may `fail(…)` to pass a failure on. | `catch` after a complete expression and before `{`: a position that is a syntax error today, so no identifier named `catch` changes meaning. |

`try e` contains **errors only** (revised by ADR 0087 F): a bug, a `raise`, a failed assertion
(limits excepted, ADR 0074). Its type is `Tried[T] = {ok: true, value: T, error: Missing} |
{ok: false, value: Missing, error: String}`, the error's message, exactly as today. A checked
failure inside `try e` must be handled inside it, with `?` to a function that declares it or a
`catch`: `try` never turns a failure into data, so there is one way to handle a failure (ADR
0062). `try` stays because it does what `catch` cannot: it is how a supervisor contains a bug in
code it calls (std.ui around an app's `update` and `view`; engine tests). Of the 108 `try` sites
in both repositories, 25 handled failures (directory reads, request bodies, a port) and become
`catch`; 83 contain errors and stay (ADR 0087 F).

**Why the propagation mark is required.** ADR 0004 rejected exceptions because "a reader cannot
see which calls can fail". Swift, which marks every throwing call with `try`, and Rust, with `?`,
both keep that visible; Java's checked exceptions and Koka's inferred effects do not mark the
call. A call that can fail a checked failure and is neither marked nor caught is refused (a
`try` around it does not count): "`find` can fail with DatabaseFailure: pass it on with `find(id)?`, or handle
it with `catch`". The mark is one character and is where a reader looks for early exits.

`?` is not taken from `try` because `try` means "contain an error in a record", which is a
different thing from passing a failure on, and a reader should not have to know which one a
word means from its position.

### 3. Failure sets: declared at the edges, inferred inside

- A function's failure set is the union of what its body fails and passes on (`fail(…)`, `?`,
  calls inside a `catch` excluded). It is **inferred** for private functions and lambdas,
  like their types (ADR 0083 §2).
- An **exported** function **declares** its set (ADR 0083): a caller in
  another module, the API description (ADR 0084) and `helix contract diff` read it. A declared
  set larger than the inferred one is allowed (room to grow); smaller is refused, listing what
  escapes.
- Failure sets are **unions of types**, compared structurally like everything else (ADR 0080):
  `CustomerMissing | DatabaseFailure` needs no wrapper enum, and combining two functions' sets is
  their union. This is the difference from Rust, where a function calling two libraries writes
  an enum of their errors and a `From` for each.
- A failure type can be any declared type. By convention failures are records with a `msg` field
  (variants), so `catch` arms are variant patterns and the value prints with its name.

### 4. Callbacks: failure sets are type parameters

Java's checked exceptions failed at exactly this point: `Function<T, R>.apply` declares no
exceptions, so a lambda passed to `stream().map` cannot throw a checked exception, and Java code
wraps them in unchecked ones ("sneaky throws"). Kotlin and Scala dropped checked exceptions for
that reason. Swift solved it with `rethrows` and, in Swift 6, typed throws generic over the
error (`throws(E)`, SE-0413). Koka and Effekt generalise it as effect-row polymorphism.

Helix takes Swift 6's form, in the generics it already has: a failure set is a type parameter.

```helix
fn map[T, U, F](xs: Array[T], f: (T) -> U fails F) -> Array[U] fails F
fn reduce[T, A, F](xs: Array[T], start: A, f: (A, T) -> A fails F) -> A fails F

names = ids.map((id) => customer_name(db, id)?)?     # the lambda fails F; so does map, so `?`
```

- Every higher-order builtin (`map`, `filter`, `reduce`, `sort_by`, `flat_map`, `group_by`,
  `any`, `all`, frame verbs that take functions) is declared polymorphic in `F`, solved per call
  like any type parameter (ADR 0080 §7). A lambda that fails nothing gives `F = Never`, so a
  call that cannot fail needs no `?`.
- A **stored** callback has the set its slot declares, usually none: `App[Model, M]`'s `update:
  (Model, M) -> Model` cannot fail, so an `update` whose body passes a failure on is refused
  ("`update` must not fail: catch CustomerMissing inside it and put it in the model"). This is
  where the UI meets failures: they become state (`Load[T, E]`, ADR 0084 §9), never an unhandled
  exit.
- Function-type subtyping: a function that fails less is accepted where one that fails more is
  expected (`(X) -> Y` where `(X) -> Y fails F` is wanted).

### 5. Cleanup

- **Resources clean up when they are dropped**, and a failure unwinds like a raise, dropping
  what it leaves. That is already the rule for connections (ADR 0044 D7) and transactions (ADR
  0047's addendum: a transaction dropped without `commit` rolls back, on all three engines). The
  same holds for a stop (ADR 0074): the drop is native code and runs during the unwind.
- **For cleanup written in Helix**, `using(acquire, use, release)` runs `release` after `use`
  returns, fails, or raises, and passes the outcome on. It does not run after a *stop*: a tripped
  wire stops all Helix code, and running more of it would defeat the stop. Cleanup that must
  survive a stop belongs in a native resource's drop, and the docs say so.
- There is no `finally` or `defer` keyword: drops and `using` cover the corpus's needs (it has
  no cleanup code at all today) and the invoice app's (transactions, connections, the outbox
  worker's leases).

### 6. Foreign code and builtins

Builtins that touch the world declare their failures in the registry, beside the effect labels
they already carry (ADR 0021):

| Builtin family | Fails |
|---|---|
| files (`read_text`, `read_json`, `write_to`, …) | `FileMissing \| NotPermitted \| IoFailure` |
| HTTP client | `NetworkFailure \| Timeout \| TlsFailure \| HttpStatus(code)` (the last with W4's `expect:`) |
| databases (ADR 0086) | `DatabaseFailure`, with the variants a program can act on: `UniqueViolation(constraint)`, `ForeignKeyViolation(constraint)`, `SerializationFailure` (retryable), `ConnectionLost` |
| `decode` (ADR 0084) | `Invalid(problems)` |
| Python calls (ADR 0008) | `PythonError(type: String, message: String, traceback: String)` |
| a host function an embedder registers (ADR 0069) | what its registration declares; `HostFailure(message)` by default |

A builtin's failures are **enforced in every module** (revised by ADR 0087 F: there are no
non-strict modules). A failing builtin call is marked `?` or caught; a script's top level may fail
(section 7). A user function that declares `fails` is checked the same way.

### 7. Failures at the edges of a program

- **`main`** (and a script's top-level statements, which are its `main`) may fail; a failure that
  escapes it is reported like an error, with its value, and exit status 1.
- **Web handlers** (W2): a route lists the failures it may answer with and their statuses
  (`fails: {CustomerMissing: 404, Invalid: 422}`, ADR 0084 §6); a handler failing anything else
  is refused at check time, and a raise is still a 500 with a request id. The failure's value is
  the response body.
- **Apps**: `update` and `view` cannot fail (section 4).
- **Recorded sessions** (`src/tape.rs`): a taped builtin's failure is recorded as its result, so
  a replay returns the same failure without touching the world.

### 8. Run time: the unwind Helix already has, free when nothing fails

The user's direction was to lower failures to tagged results. They are lowered to the **unwind
mechanism the engines already have** instead, because it gives the same semantics at no cost on
the success path:

- `fail(v)` raises carrying `v` (an error today carries a message; a failure carries a value and
  is marked checked). `?` compiles to **nothing**: propagation is the unwind. `catch` is a `try`
  handler (`Op::TryBegin`/`TryErr` on the VM, the handler unwind on the walker and the JIT)
  followed by a `match` on the value.
- A function that does not fail runs exactly the instructions it runs today. A tagged-result
  lowering would allocate an `{ok, value}` record for every successful call and branch on it in
  every caller: on Helix's reference-counted values, an allocation and a free per call.
- ADR 0004 measured `try` at no cost on the VM (0.009 s with and without it on a 3 M-element
  reduce); `catch` is the same handler.

The checker's view is the tagged one (a function's result is `T` or one of `F`, and every caller
decides), so the lowering is invisible to programs.

### 9. Errors the checker reports

```text
error: `find` can fail with DatabaseFailure, and this call neither passes it on nor handles it
  --> billing.helix:14:13
   |
14 |   c = db.customers.find(id) ?? fail(CustomerMissing(id))
   |       ^^^^^^^^^^^^^^^^^^^^^
help: pass it on with `db.customers.find(id)?` (and add DatabaseFailure to `fails`), or handle
      it with `catch`

error: `customer_name` fails with CustomerClosed, which its declaration does not list
  --> billing.helix:12:1
help: add it: `fails CustomerMissing | CustomerClosed | DatabaseFailure`, or catch it inside

error: this `catch` does not handle every failure of `customer_name`: `DatabaseFailure` has no arm
help: add `DatabaseFailure(..) => …`, or `other => fail(other)` to pass the rest on

error: `update` must not fail, but this arm passes on CustomerMissing
help: catch it here and keep it in the model, e.g. `{...m, invoice: Failed(e)}`
```

### 10. Against plain `Result` values, on the invoice workflow

The question the user set: are real apps clearer with checked failures than with `Result`
values? `issue_invoice` from [the invoice app](../research/invoice-app-plan.md), four ways.

**Checked failures (this ADR), 10 lines:**

```helix
export fn issue_invoice(db: Db, req: CreateInvoice, by: Id[User]) -> InvoiceView
    fails CustomerMissing | CustomerClosed | DatabaseFailure = do {
  c = db.customers.find(req.customer)? ?? fail(CustomerMissing(req.customer))
  if c.closed then fail(CustomerClosed(c.id)) else do {
    inv = db.transaction((tx) => do {
      inv = tx.invoices.insert(new_invoice(req, by))?
      tx.outbox.append(InvoiceIssued(inv.id))?
      inv
    })?
    view(inv)
  }
}
```

**`Result` values with a `?` that unwraps them (Rust's form, with Helix's structural unions), 11
lines:** the same shape, with `-> Result[InvoiceView, CustomerMissing | CustomerClosed |
DatabaseFailure]`, `Err(…)` for `fail(…)`, and `Ok(…)` around the three successful results
(`view(inv)`, the transaction body's `inv`, and `find`'s). Structural unions remove Rust's
wrapper enum and its `From` conversions, so the two are nearly equal here.

**`Result` values with `match` (Helix today has no `?` for values), 16 lines, nested four deep:**
every fallible call becomes a `match` with an `Err(e) => Err(e)` arm.

**Today's Helix (raise and strings), 9 lines, and no caller can tell the failures apart:** the
404/409/retry decision is a string comparison on the message, which no program in the corpus
makes, or is not made.

Where they differ, with the reason this ADR chooses checked failures:

| | Checked failures | `Result` + `?` |
|---|---|---|
| Straight-line workflow | equal | equal (plus `Ok(…)` on each success path) |
| A fallible lambda in `map`, `filter`, `reduce` | `xs.map((x) => f(x)?)?` | needs a `traverse` (Rust's `collect::<Result<Vec<_>, _>>()`), one per verb, or a loop |
| Run time on success | nothing (section 8) | an `Ok` record per call, allocated and freed |
| Existing code | `raise`, `try` (for errors) and tapes unchanged; 25 `try` sites become `catch` (ADR 0087 F) | a second failure style beside `raise`; the std library's fallible builtins would return `Result`, changing every call |
| Failures as data | a `catch` arm builds whatever value it wants | always |

The design is decided on this reasoning. **It is built only if the invoice app confirms it**:
before implementation, its three main workflows (issue an invoice, record a payment, deliver the
outbox) are written in both styles, and checked failures go ahead if they need no more lines of
failure handling than `Result` + `?` and fewer at the `map`/`reduce` sites; otherwise this ADR is
superseded by `Result` values with a propagation operator (the same checker work, a different
lowering). The plan's comparison C (alongside its measure 2) counts both.

## Costs

| | Budget | How it is measured |
|---|---|---|
| **Run time, success path** | **Zero**: `?` emits nothing, a non-failing call is unchanged. | ADR 0079's VM-heavy and start-up gates must not move when the invoice app's failure annotations are stripped and restored (bytecode-identity test as in ADR 0080). |
| **Run time, failing path** | One failure value allocated, plus the existing unwind; `catch` costs what `try` costs. | A `bench/general/failures` program (10⁵ calls, 1% failing) gated on three engines. |
| **Check time** | A set union per call and per `?`; polymorphic `F` solved with the other type parameters. Within ADR 0083's check budget. | ADR 0083's `check` gate on the invoice app. |
| **Tapes** | A failure is one more taped result: no cost when nothing fails. | The tape tests in `tests/cli.rs`. |

## Rejected alternatives

- **Exceptions without declarations** (Python, C#, Kotlin). What Helix has today; callers cannot
  see or handle failures by kind.
- **Java's checked exceptions** as they are. No polymorphism over callbacks (section 4), which is
  why they are worked around.
- **`Result` values as the only mechanism** (Rust, Gleam, Elm). Nearly as clear in straight-line
  code; costlier at run time in Helix and incompatible with `raise`/`try` and every fallible
  builtin. Kept as the fallback if the invoice-app comparison goes the other way.
- **Full algebraic effects** (Koka, Effekt): handlers that resume. More than failures need, and a
  continuation-capturing runtime on three engines.
- **Inferred sets everywhere, no declarations.** Precise, and a change deep inside a library
  silently changes what its callers must handle; declared sets at exported functions make that
  a visible, reviewable edit (`helix contract diff` reports it).
- **Changing `try` to mean propagate** (the user's sketch). With no compatibility to keep (ADR
  0087) the reason given here first, 35 sites that read its record, no longer decides it; what
  does is that `try` still has a job `?` cannot do, containing errors, and one word should not
  mean both.
- **A `finally`/`defer` keyword.** Drops and `using` cover the cases; a keyword can be added if
  the invoice app finds one they do not.

## Consequences

- Which calls can fail, and with what, is visible in signatures, at call sites (`?`), in the
  language server's hover and in `helix explain` (ADR 0086 §8).
- `update` handles every failure, so a failure in an app always reaches the screen as state.
- std's fallible builtins gain failure declarations, enforced in every module.
- `Tried[T]` keeps `error: String`: it is the type of a contained error, never of a failure.

## Decisions taken (2026-12-05)

1. **The `?` mark is required** wherever a failure can leave (section 2), for the reason ADR 0004
   gave: a reader sees every point where control can leave without an editor.
2. **The build gate of section 10 stands**: checked failures are built only if the invoice app,
   written both ways, shows them no longer than `Result` values and shorter at `map` sites.

## Revision (2026-12-05, ADR 0087)

- **`try` contains errors only** (section 2). `Tried[T, F]` is gone; `Tried[T]` has `error:
  String`. Every failure is handled by `?` or `catch`, the one way (ADR 0062). Corpus: 25 of 108
  `try` sites handled failures and become `catch`; 83 contain errors and stay.
- **A builtin's failures are enforced in every module** (section 6): there are no non-strict
  modules (ADR 0087 A). The corpus's 165 failing builtin calls each gain a `?` or a `catch` in the
  change that lands this.
- The build gate of section 10 stands.
