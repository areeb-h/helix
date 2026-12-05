# ADR 0081 — Variant patterns, exhaustive and non-redundant `match`, narrowing, and transitions that fail checking

- **Status:** Accepted (design; built in milestone 3, Types people can declare)
- **Date:** 2026-12-04
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0080](0080-declared-types.md): the type language this ADR matches on (part of the set
    0080–0082).
  - [ADR 0046](0046-record-destructuring.md), [ADR 0053](0053-positional-destructuring.md):
    record and positional destructuring, whose rules variant patterns reuse.
  - [ADR 0065](0065-rules-to-rust.md): rules shipped as Rust, and `std.model`, which checks every
    reachable state of a rule; types check every *path*, and the two compose.
  - `docs/syntax-proposals.md` S1 (exhaustive `match`), S18 (patterns in function heads);
    `docs/road-to-1.0.md` v0.19 (array patterns and `...rest` in `match`).

## Context

Patterns exist on all three engines: literals, `_`, bindings, tuples, partial records, or-patterns,
half-open number ranges and guards (`src/ast.rs:111-150`). The checker types each binding as
`Unknown` and checks nothing about coverage: a value no arm matches fails at run time with "no
arm matched". So the corpus ends 45 of its 46 `match` sites with a catch-all ([corpus
study](../research/2026-12-types-corpus.md)), and the catch-all is where a forgotten case goes:
deleting the starter's `"keep"` arm leaves an app whose alert's Keep button does nothing, and
`check`, `check --lint` and the starter's own tests all pass.

States are faked the same way. `examples/rules/lockout.helix` keeps `{failures, wait_until}` and
decides in `if` chains whether a guess may be checked; nothing in its types says that a lock which
is waiting must not check a PIN. `std.model` proves it on 951 reachable states, after the fact,
for that one rule. A type can say it where the transition is written.

## Decision

### 1. Variant patterns

| Pattern | Matches | Written as (what the engines run) |
|---|---|---|
| `Add` | the variant `Add` | `{msg: "Add"}` |
| `Draft(s)` | `Draft`, binding its payload | `{msg: "Draft", value: s}` |
| `Draft(_)` | `Draft`, any payload | `{msg: "Draft"}` |
| `Waiting(f, until)` | positionally, every named field in declared order | `{msg: "Waiting", failures: f, until: until}` |
| `Waiting(until: t)` | by name, a subset of fields; the rest any | `{msg: "Waiting", until: t}` |
| `Waiting(..)` | the variant, whatever its fields | `{msg: "Waiting"}` |
| `Open(1) \| Open(2)` | or-patterns of variants (bindings forbidden, as today) | or of the above |
| `(Ready(..), Guess(p))` | nested in tuples, records and other variants | nested record patterns |

- A capitalised name in a pattern that resolves to a variant **is** that variant. No program in
  the repository binds a capitalised name in a pattern today; to keep every existing program
  meaning what it means, a capitalised name that resolves to nothing still binds, *except* where
  the scrutinee's type is a declared union: there it is refused as a likely typo ("`Converge` is
  not a variant of Fit; did you mean `Converged`? Fit's variants: Converged, Diverged"), with the
  hint that a binding starts lower-case. That is the case where Rust's silent catch-all binding
  is a known trap.
- A payload of the wrong arity is refused ("`Waiting` has 2 fields, `failures` and `until`;
  this pattern gives 3"), and so is a named field the variant lacks.
- Every binding gets the payload's declared type (today: `Unknown`).
- `match e.msg { "add" => …, "open" => … }` stays valid. Where `e` is a declared union, `e.msg` is
  its literal union of names (`Msg.msg`), each string arm is checked against it ("`"opne"` is not
  a message of Msg; did you mean `"open"`?"), the arms are checked for exhaustiveness, and each
  arm narrows `e` (section 4). This is what lets an app type its existing `update` without
  rewriting it (0082 stage 2a). *(ADR 0087 removed that stage: apps match on `e` with
  constructors. Matching a discriminant's names stays, for unions that carry their own, such as
  another service's `type`.)*
- **Array patterns** (road-to-1.0 v0.19) slot into the same algorithm as two constructors, empty
  and non-empty: `[]`, `[x, ...rest]`, `[a, b]`. Their syntax is ADR 0053's destructuring; this
  ADR only fixes how they count for coverage.

### 2. Exhaustiveness: when, and how

**When.** A `match` is checked for exhaustiveness when its scrutinee's static type contains a
declared union, a literal type, or a declared record type (ADR 0080): a `type` declaration or an
annotation with one of the new forms. `Bool` alone, `String`, `Int`, `Any` and every inferred
type are not checked, so no existing program is refused. Inside a checked type, `Bool` counts as
`true | false` and `T?` as `T | missing`.

**How.** Maranget's usefulness algorithm ("Warnings for pattern matching", JFP 2007), the one
OCaml, Rust and Gleam use, over a pattern matrix with these constructors:

| Type | Constructors | Covered by |
|---|---|---|
| a union of variants | one per variant (its `msg`) | each variant's pattern, or `_` |
| a literal union | one per literal | each literal, or `_` |
| `Bool` inside a checked type | `true`, `false` | both, or `_` |
| `T?` | `T`'s constructors and `missing` | both, or `_` |
| a record or variant's fields | one constructor; a column per field | field patterns; an absent field is `_` |
| a tuple | one constructor; a column per position | positions |
| an array | empty, non-empty | `[]` and `[_, ..._]`, or `_` |
| `String`, `Int`, `Float`, `Num`, open records, `Any` | infinitely many | only `_` or a binding |

Number ranges count as covering nothing for exhaustiveness (a range is a guard on magnitude), so
`match n { 0..10 => …, _ => … }` keeps its `_`, as it must today.

**Guards.** An arm with a guard may fail, so it covers nothing: `Open(id) if id > 0 => …` does not
cover `Open`. A guarded arm whose pattern can never match is still refused as redundant.

**The error** lists what is missing as patterns a person can paste, at most three, then a count:

```text
error: this `match` does not handle every Msg: `Keep` and `Expire(_)` have no arm
  --> app.helix:52:40
   |
52 | fn update(m: Model, e: Msg) -> Model = match e {
   |                                        ^^^^^^^
help: add `Keep => …` and `Expire(_) => …`, or `_ => m` if ignoring the rest is what you mean

error: this `match` does not handle every (Lock, Event): `(Wiping, Pin(_))` has no arm
help: add `(Wiping, Pin(_)) => …`; nested cases are listed as patterns you can paste
```

A `match` that is checked and incomplete is an **error**, not a note. A note would be ADR 0062's
third level, for code that might be intended; a missing case in a declared type never is, and
`_ => …` says so in one line when it is.

### 3. Redundancy

An arm whose pattern matches nothing the earlier unguarded arms leave is refused, by the same
algorithm (the arm's row is not useful against the rows above it):

```text
error: this arm can never match: `Open(_)` at line 56 already handles every Open
  --> app.helix:66:3
help: delete it, or move it above line 56 if it was meant to come first

error: every Msg is already handled, so this `_` never runs
  --> app.helix:66:3
help: delete it — with no `_`, adding a variant to Msg makes this `match` fail checking until it
      handles it, which is the point of declaring Msg
```

The second is deliberate (Elm makes the same choice): a catch-all after a complete match defeats
the next addition. It applies only where exhaustiveness applies; elsewhere today's programs keep
their `_`.

### 4. Narrowing

- **In an arm**, a scrutinee that is a name has the type the arm's pattern admits, minus what the
  earlier unguarded arms took: in `Open(id) => …`, `e` is an `Open` and `e.value` an `Int`; in a
  final `_ =>` after `Ready(..) =>`, `s` is `Waiting | Wiping`. A scrutinee `e.msg` narrows `e`
  (the discriminant case TypeScript narrows on `switch (e.kind)`), and so does any field whose
  literal type tells a union's members apart: `h.type` for a webhook's `{type: "push", …} |
  {type: "ping", …}`, `r.ok` for `Tried[T]`.
- **Common fields need no match.** A field every member of a union declares with one type is
  readable on the union: `fit.iterations` on a `Fit`. A field only some members have is refused
  with the fix ("`params` is only on Converged; match on `fit` first, or read `fit.get("params")`,
  which gives Array[Float]?").
- **`missing`:** `if x.is_missing() then a else b` narrows `x` to `T` in `b`; `x ?? d` is already
  `T`.
- Narrowing is of the name only, not of other names bound to the same value earlier (no alias
  analysis), and lasts for the arm or branch. This is Gleam's variant inference and TypeScript's
  control-flow narrowing, kept to `match` and `if … is_missing()`.

### 5. State machines: an illegal transition fails checking

A variant is a type and a set of variants a subset of its union (ADR 0080 §1). A transition is a
function whose parameter names the state it may start from and whose return names the states it
may reach. Calling it from any other state, or returning a state it may not reach, is a type error
where it is written. No new construct is involved: this is the same subset typing as everywhere.

```helix
type Lock = Ready(failures: Int)                     # a PIN may be checked
          | Waiting(failures: Int, until: Int)       # wrong PINs: wait until `until`
          | Wiping                                   # too many: the phone must be wiped

# Only a waiting lock can tick; it becomes ready or keeps waiting — never wiping.
fn tick(s: Waiting, now: Int) -> Ready | Waiting =
  if now >= s.until then Ready(failures: s.failures) else s

# Only a ready lock can check a PIN.
fn check(s: Ready, correct: Bool, now: Int) -> (Lock, Guess) = …
```

```text
error: `check` takes a Ready lock, but `s` is Waiting here
  --> lockout.helix:47:24
   |
47 |   Waiting(..) => check(s, correct, now),
   |                        ^
help: tick it first: `t = tick(s, now)` gives Ready | Waiting, and `check` goes in `t`'s `Ready(..)` arm

error: `tick` returns Ready | Waiting, but this branch is Wiping
  --> lockout.helix:31:59
   |
31 |   if now >= s.until then Ready(failures: s.failures) else Wiping
   |                                                           ^^^^^^
help: a waiting lock can only become ready or keep waiting; add Wiping to `tick`'s return type if
      waiting may end in a wipe
```

A Bool test does not narrow: `if may_check(s, now) then check(s, …)`, the shape of the untyped
rules, is refused with "`s` may be Waiting or Wiping here" (ADR 0080 §8). The whole file, with
each mistake, is the [lockout worked example](../types/lockout.md).

A whole-machine `step(s: Lock, e: Event) -> Lock` with `match (s, e)` is checked exhaustively
over the pairs, so every (state, event) combination must be decided — the case `(Wiping, Pin(_))`
cannot be forgotten. Together: per-state functions make an illegal transition unwritable, and an
exhaustive step makes an undecided one unwritable. `std.model` (ADR 0065) still checks properties
over reachable states — "a correct PIN during a wait is never accepted" is a property of values,
not of types — and its `explore` takes the same typed `step`.

`helix emit rust` maps a declared union to the Rust enum it writes today; a function typed on one
variant emits as taking the enum and matching (Rust has no variant types), with the Helix check
having already proved the other arms unreachable.

### 6. S18 and S19 inherit this

Patterns in function heads (`fn area(Circle(r)) = …`, S18) are clauses written as one `match`, so
they are checked exhaustively over the parameter's declared union; `match` lambdas (S19) likewise.
Neither needs more from this ADR.

## Rationale

- Errors at the `match` the person wrote, listing pastable patterns, are local and actionable (ADR
  0002's reason for bidirectional checking).
- Making the check depend on a declared type is what keeps zero false positives for existing code:
  the strictness arrives with the declaration that asks for it.
- Subset types for transitions need no state-machine feature: the facility that types a message
  types a policy state, a fit's outcome and a server's response the same way.

## Rejected alternatives

- **Missing arms as a `--lint` note.** A note is for what might be intended; an unhandled variant
  of a declared type is not, and the milestone's definition of done is that it fails checking.
- **Exhaustiveness on every `match`, typed or not.** It would refuse existing programs whose `Bool`
  or string matches rely on run-time "no arm matched"; the corpus has them.
- **A capitalised name in a pattern always a variant** (refusing unknown ones everywhere). Correct
  in the long run, but it changes a rule for programs without types; it is applied only where the
  scrutinee is a declared union, where a typo is likely and no existing program is affected.
- **A dedicated state-machine construct** (`machine Lock { Ready -> Waiting on Pin … }`). It would
  be a second type system for one shape of program; subset types and an exhaustive `step` say the
  same with what every union already has.
- **Typestate by phantom parameters** (`Lock[Ready]`). Needs generics over states and gives worse
  errors than naming the variant.

## Consequences

- Most `_ => m` arms in typed code disappear; the ones that stay say "ignore the rest" on purpose.
- The checker gains the usefulness algorithm (worst case exponential in pathological or-pattern
  nests, linear in practice; bounded by a step budget like specialization's, past which it reports
  nothing rather than something wrong).
- `std.model` and types divide the work: types make illegal transitions unwritable; `explore`
  checks properties of the legal ones.

## Decisions taken (2026-12-05)

1. **A redundant `_` after a complete match is an error**, like any other redundant arm: it would
   swallow a variant added later, the one case exhaustiveness exists to report.
2. **Arrays count in exhaustiveness later**, with the array-pattern syntax ADR, so the rule for
   arrays is designed once, with their patterns.
