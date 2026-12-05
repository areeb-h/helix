# ADR 0084 — Contracts: refinements and brands checked once at the boundary, and everything one declaration derives

- **Status:** Accepted (design). Decided on the user's delegation, 2026-12-05; its open questions were
  decided as recorded at the end; nothing it adds may make an existing program slower.
  **Revised by [ADR 0087](0087-breaking-now.md) (2026-12-05):** `Decimal` is built in, and
  `std.money` uses it at its edges (section 3); `decode` always fails with `Invalid` (no
  non-strict modules); boundary reads go through capabilities (`fs.read_json(f)`).
- **Date:** 2026-12-05
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0080](0080-declared-types.md) §6: `decode`, the checked conversion at the boundary, and
    the type descriptor the checker hands it. This ADR extends what `decode` checks and what
    else reads the descriptor.
  - [ADR 0083](0083-strict-typing.md): strict typing, without which a validated type is lost one
    unannotated call later.
  - [ADR 0085](0085-checked-failures.md): `decode` fails with `Invalid(problems)`, a checked
    failure.
  - [ADR 0086](0086-typed-data.md): table schemas, a separate declaration that may reuse a
    contract's types.
  - [ADR 0082](0082-typed-messages-and-components.md): forms and `Load[T, E]` in std.ui.
  - [web-plan.md](../web-plan.md) W2 (handlers typed by their signatures), W4 (the client), W7
    (typed routes and OpenAPI).
  - [ADR 0068](0068-written-by-agents-verified-by-people.md) Part 5: `helix review`, which
    `helix contract diff` extends.
  - [The invoice-app plan](../research/invoice-app-plan.md): the contracts below are its API.

## Context

The user's direction: a declaration such as

```text
type CreateInvoice {customer: Id<Customer>, amount: Positive<Money<MVR>>, due_on: Date, note: Option<Text<max: 500>>}
```

describes a value. It does not create a table or decide access. From it a first-party contract
system derives the HTTP decoder, the server's types of validated values, the API description, a
client's types and encoder, and form constraints with error locations; labels, layout,
authorization and policy stay explicit. Input is validated at run time where it enters; after
that the value carries the stronger type statically.

What exists: ADR 0080's `decode` checks shape (records, unions, literal types, `T?`) once at the
boundary and fills defaults; structural typing means two types with the same shape are the same
type. Two things a contract needs are missing:

1. **Properties beyond shape.** "More than zero", "at most 500 characters", "a valid date" are
   not shapes. Today they are checked by hand, if at all: the corpus has 27 `raise` calls, and
   no Helix program in it validates a request body (the one server example answers whatever it
   is sent; [plan](../research/invoice-app-plan.md) §2).
2. **Meaning beyond shape.** A customer id and an invoice id are both Ints. Structurally they are
   the same type, so passing one for the other is invisible: the bug class that typed ids exist
   for (Rust newtypes, Haskell `newtype`, TypeScript "branded" types, Flow opaque types).

And one thing exists five times over: the shape of a request is written today in the handler's
reads, in validation, in documentation, in the client and in the form, with nothing holding them
together. In the rust-mobile starter alone an item's three fields are spelled on 5 lines
(`connected-corpus.py`), and 60 record shapes are written in two or more files of the corpus
(410 literals).

## Decision

### 1. Refinement types: a base type and a predicate `decode` checks

```helix
type Positive[N: Numeric] = N where it > 0, "must be more than zero"
type Text[max: Int] = String where it.length() <= max, "must be at most {max} characters"
type Email = String where email.valid(it), "is not an email address"
type Date = String where date.valid(it), "is not a date (YYYY-MM-DD)"
```

- `T where predicate, message` declares a **refinement**: a value of the base type for which
  the predicate holds. `it` is the value, as in `where(it.age > 18)` on arrays today. The message
  is what a person sees (a form, a 422); it may interpolate the type's parameters.
- A refinement may take **constant parameters** (`Text[max: 500]`): Int, Float or String
  literals, named, part of the type's identity. `Text[max: 500]` and `Text[max: 400]` are
  different types; no implication between them is computed (converting one to the other is a
  `decode`, which checks).
- The predicate must be pure and total: `helix effects` must find it pure, and a raise inside it
  is reported as the refinement's own bug, never as invalid input.
- **Statically, a refinement is a subtype of its base.** A `Positive[Int]` is accepted wherever an
  `Int` is; an `Int` is not a `Positive[Int]`. Arithmetic on refinements gives the base type
  (`a + b` of two `Positive[Int]` is an `Int`): no refinement is ever inferred, so the checker
  does no arithmetic reasoning (the line Liquid Haskell crosses and this ADR does not).
- **A value becomes refined in exactly two ways:** `decode` (at a boundary, or on any value: a
  `Money` computed in the program becomes an `Amount` by `decode(total)`, which runs the
  predicate and fails `Invalid` if it does not hold), and **a literal the checker can evaluate**:
  `limit: Positive[Int] = 25` is checked at check time by folding the predicate (ADR 0050's
  folder), and `= 0` is refused there.

Library refinements live in std: `Positive`, `NonNegative`, `Text[max]`, `Text[min, max]`,
`Email`, `Url`, `Date`, `Uuid`, `Slug`. The user's `Positive<Money<MVR>>` is spelled
`money.Amount[MVR]` (section 3), because a refinement states its predicate over its base, and
"positive" for a record has to say which field.

### 2. Brands: a nominal tag on a structural type, erased

```helix
brand type Id[T] = Int            # Id[Customer] is not Id[Invoice], and neither is a plain Int
brand type Reference = String     # a remittance reference: text that must not mix with other text
```

- `brand type B = Base` declares a type that is **its base at run time and a distinct type
  statically**. Type parameters of a brand are phantom (`Id[Customer]` carries no `Customer`);
  they only make `Id[Customer]` and `Id[Invoice]` different.
- **Subtyping:** a `B` is accepted where its base is read (printing an id, comparing two
  `Id[Customer]`s, using one as a dictionary key); a base value is never accepted as a `B`.
  Comparing an `Id[Customer]` with an `Id[Invoice]` is ADR 0080's "these can never be equal"
  error.
- **Making one:** `Id[Customer](raw)` is an explicit, unchecked conversion: it states a meaning
  and is greppable, and `helix review` lists the ones a change adds. `decode` makes one from
  boundary data, and a table read makes one from a key column (ADR 0086). A brand guards against
  *accidental* mixing, which is the bug; it is not a capability.
- **A refinement checks, a brand names.** `Positive[Int](x)` is not a spelling: a refinement is
  only entered through `decode`. A brand's conversion is a statement of meaning with nothing to
  check. A type can be both: `brand type InvoiceNumber = Text[max: 20]`.

**How a brand works in a structural system.** Every type in ADR 0080 compares by structure. A
brand is the one exception, and it is a narrow one: the checker's type for a brand is the base's
type plus a tag (the brand's declared name and its arguments), and two types are equal only if
their tags are. Structure still decides everything else: a record with an `Id[Customer]` field
is structurally compared field by field, and each field's tag is part of its type. Brands are
the only nominal element because names are exactly what distinguishes two Ints, and two Ints is
where the bugs are.

**What a brand costs.** At run time nothing: the value is the base value, `to_json` writes the
base, `decode` checks the base and attaches the tag statically. At check time, a tag comparison
in type equality, and one more case in subtyping. Measured by ADR 0080's bytecode-identity test:
a program with brands compiles to the same bytecode as with the brands removed.

### 3. Money, with its currency in its type

```helix
# std.money
type Currency = "MVR" | "USD" | "EUR" | "INR" | "LKR" | …       # ISO 4217, as a literal union
type MVR = "MVR"
type Money[C: Currency] = {minor: Int, currency: C}           # minor units: laari, cents
type Amount[C: Currency] = Money[C] where it.minor > 0, "must be more than zero"
type Rate[From: Currency, To: Currency] = {from: From, to: To, per_unit: Decimal}   # ADR 0087 G

fn add[C: Currency](a: Money[C], b: Money[C]) -> Money[C]
fn convert[A: Currency, B: Currency](m: Money[A], r: Rate[A, B]) -> Money[B]
fn same(a: Money[Currency], b: Money[Currency]) -> Money[Currency] fails CurrencyMismatch
fn of[C: Currency](amount: Decimal, currency: C) -> Money[C] fails Invalid  # 12.50d MVR; 12.505d fails
fn amount[C: Currency](m: Money[C]) -> Decimal                            # 1,250 laari is 12.50d
```

This is ADR 0080 with no new mechanism: `Money["MVR"]` is a record whose `currency` field has
the literal type `"MVR"`, so `add(mvr, usd)` is refused at check time (`C` is solved as `"MVR"`
from `a`, and `b`'s currency is `"USD"`), and `convert(mvr_amount, usd_to_mvr)` is refused
because the rate's direction is in its type. Where the currency is only known at run time (a
remittance in whatever the sender chose), the value is a `Money[Currency]` and combining two
needs `same`, which fails `CurrencyMismatch`. Minor units in an `Int` keep amounts exact and the
cheapest to add, as payment APIs do. The currency is data, stored with every amount: it costs one
field, and a remittance system needs it at run time anyway.

**With `Decimal` (ADR 0087 G).** `Decimal` is built in (`12.50d`: a 64-bit coefficient and a
scale, no allocation), and `Money` uses it at its edges rather than in its representation:
`money.of(12.50d, MVR)` makes 1,250 laari and fails `Invalid` when the amount is finer than the
currency's minor unit; `m.amount()` gives the Decimal back for display and arithmetic with rates
and taxes; a `Rate`'s `per_unit` is a Decimal (rates have more places than any currency), and
`convert` multiplies exactly and rounds half-even to `B`'s minor unit once. A Rational, which this
section used for rates before, allocates per value and has no rounding rule.

### 4. `decode` checks contracts, and reports every problem

ADR 0080's `decode` is extended:

- It runs each refinement's predicate where the refined type occurs, once per value.
- It **reports every problem, not the first** (up to 100), because a form shows all its errors
  at once: `decode` fails with `Invalid(problems: Array[Problem])` (ADR 0085), where
  `type Problem = {path: String, code: String, message: String}`. `path` is the field's location
  (`items[2].amount`), `code` is the refinement's or rule's name (`Positive`, `Text.max`,
  `required`, `unknown_field`, `type`), `message` is the declared message.
- **It reads a form as well as JSON.** A form submits text (`M(Dict[String, String])`, ADR
  0082 §2). Given a `Form`, `decode` parses each field's text by its declared type: Int and
  Float from digits, `Money[C]` from a decimal written in `C`'s minor units ("12.50" MVR is
  1,250 laari; "12.505" is a problem), Bool from a checkbox's presence, a literal union from its
  value, an empty optional field as absent.

### 5. A type in a schema position

Several things below need the *description* of a type at run time: `decode` (ADR 0080 gives it a
hidden descriptor argument), forms, OpenAPI, the route table. One rule serves all of them: a
parameter declared `Schema[T]` takes a **type written in value position**, and the checker
writes the type's descriptor there (a constant record, folded once):

```helix
rm.limits(CreateInvoice.note)       # {required: false, max_length: 500}: form attributes
web.openapi(ROUTES)                 # each route's Schema values, already in the route
```

`CreateInvoice.note` is ADR 0080's field-type expression (`T.f`), here in a value position the
expected type `Schema[_]` asks for. Outside a `Schema` position a type name in value position is
an error, as today. This is the only way a type reaches run time, and it costs one constant.

### 6. What one contract derives

A contract module holds the types and the routes; the server and every Helix client import it.

```helix
# contracts.helix
import std.web
import std.money.{Amount, MVR}

type CreateInvoice = {customer: Id[Customer], amount: Amount[MVR], due_on: Date, note?: Text[max: 500]}
type InvoiceView = {id: Id[Invoice], number: InvoiceNumber, status: Status, amount: Money[MVR], due_on: Date}

export CREATE_INVOICE = web.route("POST", "/invoices", CreateInvoice, InvoiceView,
  fails: {CustomerMissing: 404, CustomerClosed: 409, Invalid: 422})
```

`web.route(method, path, In, Out, fails:)` is a value of type `Route[In, Out, F]` whose `In` and
`Out` are `Schema` positions, so it carries both descriptors; `fails:` names each failure the
route may answer with and its status (ADR 0085 §7), and `F` is their union. From it:

| Derived | How | Where it is designed |
|---|---|---|
| **The server's decoder** | `web.handle(CREATE_INVOICE, create)`: the body is decoded to `CreateInvoice` before `create` runs; `Invalid` becomes a 422 whose body is the problems. | W2 in this form |
| **The server's types** | `create` must have type `(CreateInvoice, …) -> InvoiceView fails F` with `F` within the route's failures; the checker holds the handler to the route. Inside, `body.amount` is an `Amount[MVR]` and `body.customer` an `Id[Customer]`. | here, ADR 0085 |
| **The API description** | `helix web openapi app.helix` writes OpenAPI 3.1 (JSON Schema 2020-12) from the routes (mapping below). | W7 |
| **A Helix client** | `web.call(CREATE_INVOICE, base, body)` is typed `(String, CreateInvoice) -> InvoiceView fails F \| NetworkFailure`: it encodes with `to_json` (a record is its JSON), and decodes the response with `Out`'s descriptor, so a server that changed its answer fails `Invalid` at the client instead of being read wrong. | W4 |
| **Other clients** | From the OpenAPI document, with any generator; a TypeScript emitter (`helix contract emit ts`) later. | later |
| **Form constraints and error locations** | `rm.limits(CreateInvoice.note)` gives a field its `required`, `maxlength`, `min`, `inputmode`, `type="email"`; `problems.at("note")` gives the field its error. The form's labels, order and layout are written by the app. | ADR 0082, rm |

The JSON Schema mapping:

| Helix | JSON Schema |
|---|---|
| declared record | `object`, `required` = fields without `?` or a default, `additionalProperties: false` |
| `f?` | the field is not in `required` |
| `T?` | `{"type": [T, "null"]}` (`missing` is written as `null`) |
| literal union | `enum` |
| union of variants | `oneOf`, with `discriminator: {propertyName: "msg"}` |
| `Positive`, `NonNegative` | `exclusiveMinimum: 0`, `minimum: 0` |
| `Text[max]`, `Text[min, max]` | `maxLength`, `minLength` |
| `Email`, `Url`, `Date`, `Uuid` | `format: email`, `uri`, `date`, `uuid` |
| `Money[C]` | `{minor: integer, currency: {const: C}}` |
| a brand | its base's schema, plus `x-helix-brand: "Id[Customer]"` |
| any other refinement | its base's schema, plus `x-helix-refinement` (its name) and its message as `description`: checked by the server, not expressible in JSON Schema |

### 7. What a contract never derives

- **Tables.** A table is declared in the database schema (ADR 0086), which may reuse a contract's
  types for its columns. A contract field is not a column: `CreateInvoice` has no `id` and no
  `status`, and the row has both.
- **Access.** Who may call a route is the route's `auth:` and the handler's policy functions,
  written in the handler (W3). A contract says what a valid request is, never who may send it.
- **Labels, layout, wording.** A form field's label and place are the app's. The contract gives
  constraints and error locations only.

### 8. `helix contract diff`: will this change break clients?

`helix contract diff <base> [<head>]` compares the routes and their types at two revisions and
classifies every difference. It is also a section of `helix review` (ADR 0068 Part 5), after
authority. Exit status 1 when anything is breaking, for CI.

| Change | Request (`In`) | Response (`Out`) |
|---|---|---|
| field added, optional or with a default | compatible | compatible for clients that decode with a schema that allows it; **breaking** for Helix clients (closed records, ADR 0080 §3) unless they move first |
| field added, required | **breaking** | compatible |
| field removed | compatible | **breaking** |
| refinement tightened (`Text[max: 500]` → `[max: 200]`) | **breaking** | compatible |
| refinement loosened | compatible | **breaking** |
| literal or variant added to a union | compatible | **breaking** (an exhaustive client match no longer covers it) |
| literal or variant removed | **breaking** | compatible |
| brand changed | **breaking** both ways (the meaning changed) | |
| failure added to `fails` | n/a | **breaking** (a client's `catch` no longer covers it) |
| route removed or its method or path changed | **breaking** | |

The response row for an added optional field is the one real tension: closed records catch the
misspelt field (ADR 0080's reason for them), and closed records refuse a field a newer server
adds. Decided: a contract's **response** types are decoded at the client with unknown fields
ignored (`decode` in "response" mode), so adding an optional response field is compatible, as
every API style guide expects; requests stay closed at the server.

### 9. UI state

`Load[T, E] = Loading | Ready(T) | Failed(E)` joins std.ui's types (ADR 0082, amendment
2026-12-05). A screen that shows a request's result holds a `Load[InvoiceView, CustomerMissing |
NetworkFailure]` in its model and renders it with an exhaustive `match`: no new mechanism.

## Costs

| | Budget | How it is measured |
|---|---|---|
| **Run time: brands, refinements statically** | **Zero.** | ADR 0080's bytecode-identity test, with brands and refinements stripped. |
| **Run time: `decode`** | **No slower than reading the data untyped today.** Where `decode` is applied to data as it is read (`decode(fs.read_json(f))`, a request body, a form, a table row), the checker rewrites the pair into one schema-directed parse: the descriptor says which keys to expect, field names are interned once per type rather than per value, and the target records are built directly, so no intermediate `Json` value is made and thrown away. Budget: a fused decode of a 10-field `CreateInvoice`, refinements included, costs at most what `read_json` of the same text costs today (and is expected to cost less, since it builds by slot and stops at the first malformed byte). `decode` of a value already in memory is one walk, paid only where written. A program that does not decode runs nothing new. | A `bench/general/decode` program (10,000 bodies, valid and invalid), fused and unfused, instructions gated by ADR 0079 on three engines against today's `read_json` of the same bodies, with the problems' hash as its correctness check. If the fused path misses the budget, `decode` does not land. |
| **Run time: forms** | `rm.limits` is a constant folded once. | The gallery's start-up gate. |
| **Check time** | Refinements are named types (a name and arguments compared); folding a predicate on a literal is bounded by the folder's existing budget. Budget: within ADR 0083's check budget. | ADR 0083's `check` gate on the invoice app. |
| **Build time** | `helix web openapi`, `helix contract diff`: tools, never at launch. | Not gated; timed in CI. |

## Rejected alternatives

- **Validation as functions the developer calls** (`validate_invoice(body)`), Laravel's
  FormRequest and Rust's `validator` style. The rules then live beside the type, not in it, and a
  validated value has the same type as an unvalidated one, so nothing downstream knows the check
  happened.
- **Refinements inferred through arithmetic** (Liquid Haskell, F*). Powerful, and it needs an SMT
  solver in the checker: a large dependency, slow and unpredictable checks, and errors people
  cannot read. Checking once at the boundary and carrying the name is what Zod, Pydantic and
  serde-with-validation users get, with the type kept afterwards.
- **Brands by structure** (TypeScript's `Int & {__brand: "Customer"}`). Works without a feature,
  and the brand leaks into the value's apparent shape, error messages print the trick, and
  `decode` would need to know about it. One declared form is clearer.
- **Every declared type nominal.** ADR 0080 decided structural for reasons that still hold
  (erasure, existing data, migration). Nominality is wanted only for meaning, so only brands have
  it.
- **Currency as a phantom only** (`Money[MVR]` an Int at run time). A remittance's currency is
  known only at run time; the type must be able to say "some currency, stored".
- **Deriving tables or access from contracts** (Rails scaffolds, some API frameworks). The user
  ruled it out, and the invoice app shows why: the request has 4 fields, the row 9, and the
  people allowed to issue an invoice are not a property of its shape.
- **A schema language beside Helix** (OpenAPI first, JSON Schema files, protobuf). A second
  source of truth to keep in step; deriving the document from the types makes drift impossible.
- **Generating client code** for Helix clients. A client that imports the contract module needs
  no generated code; generation is for other languages.

## Consequences

- An API is declared once; the server, its documentation, a Helix client and a form read the same
  declaration, and `helix contract diff` says when a change breaks the others.
- Ids and amounts cannot be mixed up by accident anywhere a type reaches, which, with every
  module strict (ADR 0083, ADR 0087), is everywhere.
- std gains `std.money`, the refinements in section 1, `Schema[T]`, `web.route`, and `decode`'s
  form and response modes.
- `decode` names a user function in one corpus file (`examples/apps/files.helix:154`); ADR
  0027's file-scoped shadowing keeps that file working, and its function should be renamed when
  the file is next edited.

## Decisions taken (2026-12-05)

1. **Clients decode response types leniently** (section 8): an unknown field in a response is
   ignored, so adding an optional response field breaks no Helix client. Requests stay closed.
2. **`Id[T](raw)` is allowed anywhere** (section 2) and `helix review` lists each one: tests and
   fixtures need ids, and a brand protects against mistakes, not against the program's author.
3. **`std.money` declares all of ISO 4217** (about 180 literals), so any remittance corridor
   type-checks. They are names in a type, loaded only by a program that imports `std.money`.
4. **A fused `decode` costs no more than an untyped read today** (section "Costs"), or `decode`
   does not land.
