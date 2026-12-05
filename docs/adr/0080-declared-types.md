# ADR 0080 — Types people can declare: records, unions, aliases and generics, checked and then erased

- **Status:** Accepted (design; built in milestone 3, Types people can declare)
- **Date:** 2026-12-04
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0002](0002-type-system.md): bidirectional, localized inference; a permissive checker with
    zero false positives; schemas checked once at a coarse boundary, never per value.
  - [ADR 0001](0001-missing-data.md): one `missing`; ADR 0002 left `Maybe`/`Int?` as future work.
  - [ADR 0062](0062-made-for-agents.md): make the guess work, or refuse it where it is written,
    naming the fix; new syntax must remove more code than it adds rules.
  - [ADR 0072](0072-the-message-lint.md): the message lint this milestone subsumes for typed apps.
  - [ADR 0065](0065-rules-to-rust.md): `## rust: pub enum` lines that fake enums today.
  - `docs/syntax-proposals.md` S1–S3 (unions, literal unions, record types), S8, S12 (generic
    annotations), S15 (frame schemas); `docs/road-to-1.0.md` v0.19.
  - Evidence: [the corpus study](../research/2026-12-types-corpus.md) and
    [the worked examples](../types/README.md).

## The set

Milestone 3, "types people can declare", is three decisions. Each stands on this one.

| ADR | Decides |
|---|---|
| **0080** (this) | The type language (records, unions, variants, literal types, aliases, generics), what a type means (structural), how it meets inferred records and `missing`, the JSON boundary, the run-time cost (none), and what the language server gets. |
| [0081](0081-exhaustive-match.md) | Patterns for variants, exhaustiveness and redundancy (guards, nesting), narrowing, and state machines whose illegal transitions fail checking. |
| [0082](0082-typed-messages-and-components.md) | Typed component and event boundaries: `update(m, e: Msg)`, `rm.button("Save", Save)`, how a library declares the events it emits, payloads, the message lint subsumed, and the staged migration of std.ui, the example apps, `rm` and its starter. |

The definition of done for the milestone: **a misspelt field, a missing event case and an
illegal state transition each fail `helix check`**, with one type language that also models a
scientific result, a server request and a policy state. Nothing in it is special to UI messages:
0082 is std.ui *using* 0080 and 0081, as `rm` and an app do.

## Context

Helix programs pass records and strings. The checker (ADR 0002, `src/types.rs`) infers record
shapes and refuses a field a known shape lacks, but every interesting value reaches a function
through a parameter, and an unannotated parameter is `Unknown`; users can write only 14
single-word annotations (`src/ast.rs:16`). So:

- **States and messages are strings.** An app's messages are `"add"`, `"open"`; its update is
  `match e.msg { … , _ => m }`. 45 of the corpus's 46 `match` sites end in a catch-all
  (corpus study): with nothing to say a match is complete, a catch-all is how a program copes, and
  it is also what swallows the case someone forgot.
- **Payloads are untyped.** 113 of the 189 message arms read `e.value`; 18 convert or default it
  (`to_int(e.value)`, `e.value ?? ""`) because a component sent a number as text; 18 message names
  carry a payload inside the name (`"expire:{t.id}"`, `"menu:msg"`).
- **Record shapes repeat without a name.** 1,449 record literals in 522 shapes, 176 of them
  written two or more times; 217 updates of an app's model (`{...m, …}`) and 531 reads of it
  (`m.f`), none checked, because `m` is a parameter.
- **Enums are faked.** The rules `helix emit rust` ships declare `## rust: pub enum Guess {
  Accepted, Rejected(i64), Refused(i64) }` in a comment and build `{Refused: left}`; a typo such
  as `{Refuse: left}` (planted by the corpus study; the shipped file is correct) would pass
  `helix check`, and `emit rust` would answer "`Guess` is not a
  declared struct".

The study planted the mistakes people make in the rust-mobile starter (corpus study, "Planted
mistakes"). Today's `check`, `check --lint` and the starter's own replay and assertions pass four
of eight in silence: a misspelt message (`"kep"`), a deleted arm, a payload of the wrong type and
an Int compared with a String. Three more fail only at run time, on the event that reaches them.

## Prior approaches, where they inform a decision

| Language | What it does | What Helix takes or avoids |
|---|---|---|
| Elm | Nominal custom types; constructors are functions; `Html msg` makes the view's message type part of its type; a missing case is an error. | `Node[M]` (0082); constructors usable as functions; exhaustiveness as an error. Avoided: JSON needs a hand-written decoder per type. |
| OCaml / F# | Nominal variants; Maranget's usefulness algorithm for exhaustiveness and redundancy; OCaml's *polymorphic variants* are structural, with subsets as types. | The algorithm (0081); a subset of a union as a type, which is what makes an illegal transition a type error. |
| TypeScript | Structural; a union of records discriminated by a literal field, narrowed by `switch (x.kind)`; extra fields refused only on fresh literals; `T["k"]`; types erased. `as` is an unchecked cast. | Structural records and literal unions, check-mode extra-field errors, `T.f`, erasure, narrowing on `match e.msg`. Avoided: the unchecked cast; the JSON boundary is a checked `decode`. |
| Rust | Nominal enums with a run-time tag; exhaustive `match` is an error; serde picks a JSON encoding per enum (`#[serde(tag = "…")]`). | Exhaustiveness as an error; tuple variants as functions. Avoided: per-type encodings (one encoding, below). |
| Gleam | Exhaustiveness is an error, no escape; labelled fields; field access after a match narrows to the variant. | Narrowing in arms; labelled variant fields. |
| Roc | Structural tag unions, open or closed, inferred from use without declarations. | Structural unions. Avoided: inference from use — an error would surface far from its cause (ADR 0002's reason for refusing global HM). Unions are declared. |

## Decision

### 1. The type language

A type is written in an annotation (`fn f(x: T) -> T`, `x: T = …`, a field of a record type) or
named by a declaration. The forms:

| Form | Example | Meaning |
|---|---|---|
| Today's names | `Int`, `Float`, `Num`, `String`, `Bool`, `Any`, `Record`, `Dict`, `Tuple`, `Function`, `DataFrame`, `Tensor`, `Dna` | Unchanged. `Bytes`, `Rational`, `GroupBy`, `Missing`, `Json` (below) become writable. |
| Generic built-ins (S12) | `Array[Float]`, `Dict[String, Int]`, `Tensor[Float]` | Element types. A bare `Array` stays `Array[Any]`. |
| Tuples and functions | `(Int, String)`, `(Model, Msg) -> Model` | Parentheses then `->` is a function; without `->`, a tuple. |
| Literal types | `"light"`, `0`, `true` | Exactly that value. |
| Unions | `"light" \| "dark"`, `Ready \| Waiting`, `Int \| String` | Any member. |
| Optional | `String?` | `String \| Missing`. |
| Record types | `{title: String, done: Bool = false, note?: String}` | Exactly these fields (closed); `= v` a default; `f?` may be absent. |
| Open record types | `{title: String, ..}` | At least these fields: for a function that reads two fields of anything. |
| Field type | `Msg.msg`, `Fit.iterations` | The type of field `msg` of `Msg`; of a union, the union of its members'. |
| A constructor awaiting its payload | `Msg(String)` | Any variant of `Msg` whose payload is a `String`, before it has one (0082 uses it). |

**Declarations** are top-level statements. `type` is a *contextual* keyword: only `type` followed
by a capitalised name and `=` or `[` starts one, so `rm.type(…)` and a variable named `type` keep
working (no program in the repository writes `type X` today).

```helix
type Theme = "light" | "dark" | "system"                       # a literal union: values stay strings
type Item = {id: Int, title: String, done: Bool = false}       # a record type, with a constructor
type Fit = Converged(params: Array[Float], iterations: Int)    # a union of variants
         | Diverged(reason: String, iterations: Int)
type Msg = Add | Draft(String) | Open(Int) | Back             # variants without and with payloads
type Page[T] = {items: Array[T], next: String?}                # generic, in [ ]
type Ids = Array[Int]                                          # an alias
export type Toast[M] = {id: Int, text: String, action?: {label: String, msg: M}}
```

- **Variants** are capitalised (as in Elm, OCaml, Rust, Gleam and Roc), so a pattern can tell a
  variant from a binding by looking. A variant takes nothing (`Add`), one unnamed payload
  (`Draft(String)`), or named fields (`Converged(params: …, iterations: …)`); named fields may have
  defaults. A variant name is a top-level name of its module, bound once like any other ("`Open`
  is defined twice"), so two unions in one file cannot share one, and another module's is
  qualified (`rm.Back`). Because a variant is also a type (next point), it may not share a name
  with a declared type of its module either: `Tab(Tab)` is refused ("`Tab` is already the type
  declared at line 4; name the type `Section`, or the variant `ShowTab`").
- **A variant is also a type.** `Ready` in a type position is the type of that variant alone, and
  `Ready | Waiting` a subset of its union. This is what 0081 uses for transitions.
- **Generics** are type parameters in `[ ]` on a declaration or a function:
  `fn first[T](xs: Array[T]) -> T?`. They are solved per call (below); inside the body a
  parameter's type variable is opaque and checks as `Any` does, so a generic body is never
  refused for what a caller might pass.
- **Recursion** is allowed: `type Tree = Leaf | Node(left: Tree, value: Int, right: Tree)`.
- **Types are exported** with `export type`, imported with the module, and named qualified
  (`ui.Node[Msg]`, `rm.Toast[Msg]`).

### 2. What a value of a declared type is: structural, and the record it already was

**Structural.** A declared name is an alias for the structure it names; two types with the same
structure are the same type. A variant is a record whose `msg` field holds its name:

| Written | Is the value |
|---|---|
| `Add` | `{msg: "Add"}` |
| `Draft("Buy milk")` | `{msg: "Draft", value: "Buy milk"}` |
| `Converged(params: ps, iterations: 12)` | `{msg: "Converged", params: ps, iterations: 12}` |
| `Item(id: 1, title: "Milk")` | `{id: 1, title: "Milk", done: false}` (defaults filled) |
| `"dark"` as a `Theme` | `"dark"` |

The parser writes a constructor call as that record literal, after names are resolved, the way
ADR 0073 writes `x in xs` as `xs.contains(x)`: the bytecode is the hand-written record's, and a
test holds it there. One unnamed payload is the field `value`; a named field may not be called
`msg` ("`msg` names the variant; call this field something else").

Why structural, and why this encoding:

1. **The runtime cannot back a nominal type.** Types are erased (section 5); at run time two
   nominal types with one encoding are the same record, and so are they in JSON, in a recorded
   session and in a `SESSION` list. Structural typing says what the program will actually do.
2. **Existing data is describable without changing it.** Every event an app has ever received is
   `{msg, value}` (frame protocol v1, two renderers, every recorded tape and every `SESSION` list
   in the corpus). With `msg` as the variant field, `Draft("Buy milk")` *is* the event the page
   sends; a typed `update` receives exactly what an untyped one does, at no cost per event. The
   same structure describes `try`'s result, an external API's `{"type": "push", …}` (as a union
   of record types, below) and a rule's output.
3. **Migration can change no value.** An app can declare its current messages as records,
   `type Msg = {msg: "add"} | {msg: "open", value: String}`, annotate `update`, and get every
   check in 0081 without renaming a string, re-recording a session or touching a renderer (0082,
   stage 2a). *(ADR 0087 removed the stages: every app moves to constructors at once. Point 2
   is the reason that stands.)*

The cost of structure is that two unions that both declare `Back` with no payload accept each
other's `Back`; for a library's navigation event and an app's, that is the point. Where two
things must not mix (metres and seconds), the answer is units (S13), not names.

Any union may also be written as a union of record types with any discriminant, which is how a
program types data whose shape someone else chose:

```helix
type Webhook = {type: "push", ref: String, commits: Array[Commit]}
             | {type: "ping", zen: String}
type Tried[T] = {ok: true, value: T, error: Missing} | {ok: false, value: Missing, error: String}
```

`try E` is typed as `Tried[T]` where `E` is a `T`; existing code that reads `r.ok` and `r.value`
types as it did (0081 narrows `r.value` to `T` after `r.ok` is matched).

### 3. Records: closed, checked where the type is expected, and how they meet inferred ones

- **A declared record type is closed.** A value of it has exactly its fields. Inferred record
  shapes (today's) are unchanged and keep today's permissive rules among themselves, so no
  existing program can be refused.
- **Checked where a declared type is expected** (bidirectional, ADR 0002). A literal or a record
  update in a position whose type is declared — an annotated parameter, return or binding, a
  field of a declared record, an argument to a generic function whose type is solved — is checked
  field by field: a field the type lacks is refused with "did you mean", a required field missing
  is refused naming it, and each value is checked against its field's type. Outside such a
  position a literal is an ad-hoc record as today, so `{...item, selected: true}` for a view is
  still fine; returned where an `Item` is expected, it is refused.
- **Reads.** On a value whose type is a declared record: `r.f` for a declared `f` has `f`'s type;
  for an undeclared `f` it is refused ("an Item has no field `titel`; did you mean `title`?"); for
  an `f?` field it is refused with the fix, because `r.f` raises at run time when the field is
  absent ("`note` may be absent from an Item; read it with `r.get("note")`, which gives a
  String?"). `r.get("f")` and destructuring (ADR 0046) are allowed for every declared field and
  refused for an undeclared one. This settles road-to-1.0's open "missing-field access" item for
  declared types: **a declared type's fields are always there, or say that they may not be.**
- **Defaults** fill only through the constructor (`Item(id: 1, title: "Milk")`), as S3 proposed
  and as parameter defaults work today (literal constants). A literal checked against `Item` must
  write every field without `?`, defaults included: the literal's record is what runs, and the
  checker does not add fields to it ("this Item has no `done`; add `done: false`, or build it with
  `Item(…)`, which fills defaults").
- **Updates keep the type.** `{...m, draft: s}` where `m: Model` is a `Model` if `draft` is a
  `Model` field of a compatible type; where a `Model` is expected, `{...m, drfat: s}` is refused
  at `drfat`.
- **Inferred meets declared.** An inferred record shape is accepted where a declared record type is
  expected when its fields match (the literal rule above, applied to the shape). An `Unknown` value
  (an unannotated parameter, a dynamic call) is accepted anywhere, as today: declaring a type never
  makes code that does not use it stricter.
- **Equality between types that cannot be equal** (both known, one of them declared, no value in
  common: `Int` and `String`, `"light"` and `Theme`'s other members, two different variants) is
  refused ("an Int is never equal to a String; `t.id != id` is always true"). It is a new error
  only where a declared type is involved.

### 4. `missing`

- A declared type admits `missing` only where it says so: `T?`, `T | Missing`, an `f?` field read
  with `.get`, or `Any`. `Item(title: missing)` is refused ("an Item's `title` is a String, never
  missing; declare it `String?` if it may be"). This is ADR 0001's tagged absence for scalars,
  made writable, and only where a type is declared.
- `x ?? d` has `x`'s type without `Missing`, joined with `d`'s; `if x.is_missing() then … else …`
  narrows `x` to `T` in the `else` branch (0081), as `emit rust` already reads it.
- A value whose type is not declared keeps today's rules: `Missing` is the bottom and compatible
  with everything. Only declarations draw the line.

### 5. Run time: erased, and why nothing an existing program does costs more

Types are checked and dropped. Each engine (tree-walker, VM, JIT) receives the program it would
have received with the records written by hand:

- **Construction** is a record literal (section 2): no constructor call, no tag object. `Item(…)`
  is the literal with defaults filled at the call site.
- **Patterns** over variants are written as record patterns on `msg` (0081). Where every arm of a
  `match` is a variant pattern whose sub-patterns are names or `_` — every `update` in the corpus
  — the `match` is written as `match e.msg { "Add" => …, "Open" => let id = e.value in … }`,
  which is today's hand-written form, so an event costs what it costs now.
- **A bare constructor awaiting its payload** (`Draft` passed to a text field) is the record
  `{msg: "Draft"}`; where the checker knows a function is expected (`ids.map(Open)`), it is the
  function `(v) => Open(v)` instead (0082 §3).
- **`decode`** (section 6) is the only run-time work a type adds, once per call, where written.

Programs that declare no type: the parser tests one contextual keyword at the start of each
top-level statement; the checker runs no exhaustiveness pass (it starts only when a scrutinee's
type contains a declared union or literal type) and its existing compatibility rules return
before the new cases. **Method:** the implementation lands only if (a) every program in
`examples/`, `tests/corpus/` and `bench/` compiles to byte-identical bytecode before and after
(the ADR 0073 test, run over the corpus), and (b) `bench/embed`'s start-up and per-event
instruction counts for the stopwatch and the gallery (stable to 0.1%, the v0.17 gate) do not
move. Programs that declare types: check time grows with the declarations they use; it is
measured on the typed starter and the typed gallery and reported in the implementing commit
(check is 19% of a small app's start-up today).

### 6. JSON and file boundaries: `decode`, checked once where the data enters

Data from outside has no checked shape. `read_json`, `from_json`, a response's `.json()` and a
decoded session event's payload are typed `Json`: accepted wherever `Any` or an undeclared type
is (so every existing program checks as before), and refused where a *declared* type is expected:

```helix
items: Array[Item] = read_json(FILE)
# error: read_json gives Json, whose shape nothing has checked — it is not yet an Array[Item]
# help: check it once, here: `decode(read_json(FILE))` raises at the first place it does not fit
```

`decode(v)` takes its target from the type expected where it is written (an annotation, a
parameter, a return), walks `v` once, and returns it, or raises naming the path and what was
there:

```helix
fn load() -> Array[Item] = if file_exists(FILE) then decode(read_json(FILE)) else []
r = try decode(read_json(FILE))            # {ok, value, error}: keep a damaged file, as AGENTS.md says
```

```text
error: items.json does not fit Array[Item]: [2].done is "yes", not a Bool
help: `decode` checks data from outside against its declared type; load it with `try` to keep
      a damaged file instead of losing it
```

- It checks closed records (an undeclared field is refused: a file from a newer version is not
  silently half-read), literal types, variants (an unknown `msg` names the variants), `T?`, and
  generic element types. It **fills declared defaults** for absent fields, so a file written
  before a field was added still loads.
- Where no type is expected it is refused at check time ("`decode` needs a declared type here").
- The work is one walk of the value, once, where written: ADR 0002's coarse boundary (validate at
  load, never per value) and S15's frame-schema rule, applied to JSON. A program that does not
  write `decode` runs nothing new.
- Writing is unchanged: `to_json` writes the records the values are, so a `Fit` round-trips as
  `{"msg": "Converged", "params": […], "iterations": 12}`.

Implementation note: `decode` is a builtin that receives a type descriptor (a record describing
the type) the checker supplies as a hidden second argument, written into the program after
checking and before the fold, so all three engines run the same call.

### 7. Generic calls are solved locally

A generic function's type parameters are solved at each call, left to right, never across calls
(Pierce and Turner's local type inference, the bidirectional tradition ADR 0002 chose): first from
the type expected of the call's result, if one is known, then from each argument in turn. A
parameter left unsolved is `Any`: the call is not refused for it, it is only checked less. So
`ui.app(spec)` solves `Model` and `Msg` from `spec`'s `init` and `update`, and the view is then
checked against `(Model) -> ui.Node[Msg]` (0082), while an untyped app's call solves nothing and
checks as today. A function value passed where a function type is expected is checked against it
by re-typing its body with the expected parameter and return types, which is ADR 0002's
call-site specialization (field build 1.44) given an expected return.

A constructor used without an expected type has the type of its whole union (`Save` is a `Msg`,
as TypeScript widens a literal); against an expected type it is checked as its own variant, so
`Ready(failures: 0)` is accepted where `Ready | Waiting` is expected.

### 8. Errors

Each names the fix (ADR 0062), in the house form: a sentence that starts lower-case, the caret at
the place to change, a `help:` line. The four the milestone is judged by:

```text
error: a Model has no field `drfat`
  --> app.helix:53:22
   |
53 |   Draft(s) => {...m, drfat: s, error: ""},
   |                      ^^^^^
help: did you mean `draft`? (Model is declared at line 13)

error: this `match` does not handle every Msg: `Keep` has no arm
  --> app.helix:52:40
   |
52 | fn update(m: Model, e: Msg) -> Model = match e {
   |                                        ^^^^^^^
help: add `Keep => …`, or `_ => m` if ignoring the rest is what you mean

error: `Done` carries a String, but this is a Bool
  --> app.helix:109:38
    |
109 |       rm.switch("Done", x.done, Done(x.done)),
    |                                      ^^^^^^
help: `Done(String)` is declared at line 27 — pass a String here, or change the declaration

error: `check` takes a Ready lock, but `s` may be Waiting or Wiping here
  --> lockout.helix:46:35
   |
46 |   if may_check(s, now) then check(s, correct, now) else (s, Refused(left: wait_left(s, now)))
   |                                   ^
help: a Bool test does not narrow `s`; match on `s` and call `check` in its `Ready(..)` arm
```

The line numbers are those of the worked examples, [starter](../types/starter.md) and
[lockout](../types/lockout.md), where each mistake is shown with what today's Helix says about it.

The others (unknown variant, payload count, redundant arm, absent field, `decode`) are listed
with their exact wording in 0081, 0082 and the worked examples.

### 9. What the language server gets

The language server (v0.21, branch `claude/lsp`) reads the checker. Declared types give it a
*resolution map* — for every name, field, constructor and pattern the declaration it resolved to —
which the implementation must record beside today's receiver `TypeMap`. With it:

- **Completion.** After `m.`, the declared fields with their types and the `##` doc on each field;
  in a `match` on a union, the variants without an arm (and an action that writes all of them);
  where a type is expected (an argument to `rm.button`'s `msg`, a field of a literal checked
  against `Item`, a `Theme`), the variants, the remaining fields or the literals that fit; after
  `Open(`, the payload's type and field names.
- **Hover.** The declared name, not its expansion (`m: Model`), the narrowed type inside an arm
  (`e: Open`), a constructor's declaration and its encoding (`{msg: "Open", value: Int}`), a
  field's doc.
- **Go to definition.** From a constructor, a variant pattern, a variant used as a type, a field
  read or literal key on a declared record, or a type name, to its line in the declaration; from a
  record-form message string (`"add"` where `Msg.msg` is expected) to the record that declares it.
- **Find references.** "Who sends `Open`?" is the constructor sites — the question the message
  lint answers by flow analysis today, answered exactly.
- **Rename.** A type, a field or a variant, at every place the checker resolved to it. A field
  read whose receiver is `Unknown` is listed as not renamed rather than guessed. Renaming a
  variant changes the name its records carry, so the rename says that recorded sessions and saved
  files hold the old name (0082 §6 gives the tool).
- **Diagnostics and fixes.** The errors above as you type, each with its edit: the did-you-mean,
  the missing arms, `decode(…)` around a boundary read.

## Rejected alternatives

- **Nominal types with a run-time tag** (Elm, OCaml, Rust, Gleam). The tag would be a new value
  kind on three engines (or a hidden field that JSON, tapes and renderers then carry), every
  existing value would need converting to be typed, JSON would need a decoder per type, and the
  UI wire would change. The structural reading types what already exists at no cost.
- **A per-union discriminant** (serde's `tag = "…"`, a `type Msg by msg = …` clause). One more
  rule for every declaration, and two unions over the same data would disagree about their own
  encoding. Data with someone else's discriminant is a union of record types, already.
- **`tag` (or `kind`) as the variant field.** More neutral than `msg` for a `Fit`, but every event
  is `{msg, value}` on two renderers, frame protocol v1 and every recorded session; a typed app
  would then need its events converted (an allocation per event) or the wire would change.
  Decided for `msg` (see "Decisions taken").
- **Unions inferred from use, without declarations** (Roc). An error would surface far from its
  cause; ADR 0002 refused global inference for this reason.
- **Open record types by default.** A misspelt field in a literal would be a new field, which is
  the bug the milestone exists to catch. Openness is written (`..`) where a function wants it.
- **An annotation on a JSON read that checks implicitly** (`items: Array[Item] = read_json(f)`
  silently walking the data). Run-time work appearing because a type was written breaks erasure
  and is invisible; `decode` says where the walk happens.
- **An unchecked cast** (TypeScript's `as`). A cast that lies is the bug class this ADR closes.
- **A separate message type system** (a `messages { … }` block, a UI-only `Msg` kind, a table of
  std.ui's wrappers). The user ruled it out, and 0082 shows the general facilities suffice.

## Consequences

- Existing programs check and run unchanged: every new check needs a declared type, and the
  bytecode of every undeclared program is held identical by test.
- `## rust: pub enum` lines become optional: `helix emit rust` reads a declared union as the enum
  it already writes (0082 §6), and the `## rust: struct` lines can follow from record types.
- `try`'s result has a type (`Tried[T]`), so `match try …` is checked for both outcomes.
- The checker gains: a type-annotation parser for the forms above (one AST type, extending
  `TypeAnn`, with std's compiled-in parse codec, ADR 0070, re-keyed), union and literal types,
  closed-record checks in check mode, generic solving, the resolution map, the exhaustiveness pass
  (0081) and the post-check writing of `decode` descriptors and bare constructors.
- Frames (S15) and units (S13) reuse the same declarations and the same boundary rule later.

## Decisions taken (2026-12-05)

The questions this ADR left open, answered by the user:

1. **The variant field is `msg`.** Events, tapes, both renderers and frame protocol v1 already use
   it, so a typed app's events need no conversion and the wire does not change.
2. **Equality between disjoint types is an error** (section 3), not a `--lint` note: a comparison
   that can never be true is a bug wherever it is written.
3. **The checked conversion is named `decode`** (not `conform`, `expect` or `as_type`): it reads as
   what it does to data from outside. std.ui has a private helper of the same name (the sRGB
   transfer function in its contrast code); it is renamed when the builtin lands, so the name has
   one meaning.
4. **Generic bodies check their type parameters as `Any`** in this milestone; checking inside
   generic bodies is a later step.
5. **`T.f` field types are kept**, general, so string messages in typed apps are checked against
   `Msg.msg` (an error, not a lint note) during the migration of ADR 0082.
