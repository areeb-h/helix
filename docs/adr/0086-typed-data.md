# ADR 0086 — Typed data: query plans over declared schemas, transactions, and a durable outbox

- **Status:** Accepted (design). Decided on the user's delegation, 2026-12-05; its open questions were
  decided as recorded at the end; nothing it adds may make an existing program slower.
  **Revised by [ADR 0087](0087-breaking-now.md) (2026-12-05):** a database is made from a
  capability (`net.database(url)`, `fs.database(path)`), and a `Db` is itself one; `Decimal`
  columns; nullable columns are `T?` with SQL's null semantics in plans (section 1).
- **Date:** 2026-12-05
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0038](0038-database-access.md), [0044](0044-postgresql.md),
    [0047](0047-database-writes.md): SQLite and PostgreSQL today: SQL text with parameters as
    values, results as DataFrames, read-only by default, `db-write` as its own grant, and a
    transaction as a value that rolls back when dropped.
  - [ADR 0052](0052-predicates-are-values.md): a column expression (`@age > 30`) is a value, a
    record a library can read; [0028](0028-query-name-resolution.md) (a binding wins over a
    column; `@` pins the column); [0039](0039-string-predicates-in-queries.md) (string predicates
    in queries); [0036](0036-one-semantics.md) (one semantics); [0048](0048-ieee-division.md).
  - [ADR 0033](0033-native-dataframe-engine.md): the native frame engine, which runs the same
    verbs locally.
  - `docs/syntax-proposals.md` S15 (frame schemas), S16 (one query syntax), S17 (`sql"…"`).
  - [ADR 0080](0080-declared-types.md), [0083](0083-strict-typing.md),
    [0084](0084-contracts.md), [0085](0085-checked-failures.md): the types, contracts and
    failures this ADR stores and reads.
  - [ADR 0068](0068-written-by-agents-verified-by-people.md): `helix effects`, `helix review`;
    `src/effects.rs`, `src/tape.rs`.
  - The background-tasks ADR of milestone 1 (to be written): scoped concurrency, section 6.

## Context

Database access in Helix today is SQL text: `postgres_query(url, "select … where id = $1",
[id])` returns a DataFrame, `execute` writes, `c.begin()` gives a transaction value that rolls
back if dropped. Injection is unrepresentable (parameters are values), and authority is exact
(`net` to read, `db-write` to write). What it does not have is types: a column name in the SQL
text is unchecked, the result's columns are discovered at run time, and nothing connects a
declared `Invoice` to the `invoices` table.

How SQL is written now ([plan](../research/invoice-app-plan.md) §2): **no Helix program in std,
`examples/` or rust-mobile runs SQL.** Every one of the 47 uses is a test in `tests/cli.rs`, and
3 of its 19 literal statements use a parameter. The one Helix model layer written so far, the
field build's ORM that led to ADR 0052, rendered SQL from predicate records. So there is no
installed base of SQL code to keep; there is a query language (`@` column expressions) that
already compiles to the frame engine and is already a value a library can translate.

The user's direction: queries as typed plans, checked against the schema and translated to
parameterised SQL, executed only when asked; transactions in which an insert and an outbox entry
commit or roll back together; an outbox worker that delivers afterwards, at least once, to
idempotent consumers; external calls inside a transaction diagnosed.

## Decision

### 1. A schema is a declared type; it creates nothing

```helix
# billing/schema.helix
type Status = Draft | Issued(on: Date) | Paid(on: Date) | Void(reason: Text[max: 200])

type Invoice = {id: Id[Invoice], number: InvoiceNumber, customer: Id[Customer], status: Status,
                amount: Money[MVR], due_on: Date, note?: Text[max: 500], created_by: Id[User]}

type Db = {
  customers: Table[Customer, key: "id"],
  invoices: Table[Invoice, key: "id"],
  payments: Table[Payment, key: "id"],
  outbox: Outbox[BillingEvent],
}

db: Db = net.database(env.get("DATABASE_URL")?, "write")?   # checks Db against the database once
```

- `Table[R, key: "f"]` names a table whose rows are `R`; the table is the field's name, a column
  is a field's name. `Outbox[E]` is section 4.
- **A database is reached through a capability** (ADR 0087 E): `net.database(url, mode)` for
  PostgreSQL, `fs.database(path, mode)` for SQLite, and the `Db` value is itself a capability: a
  function that queries takes a `Db` (or a `Tx`, section 3), so what it can touch is in its
  signature, and `helix explain` reads it there.
- **The declaration creates nothing.** `net.database(url, mode)` reads the catalogue once when it
  opens (`information_schema`, or SQLite's `pragma table_info`) and fails `SchemaMismatch` with
  every difference ("`invoices.note` is `varchar(200)`, but Invoice declares Text[max: 500]") —
  S15's rule of one schema comparison where the declaration meets the data. Migrations are SQL
  files the application owns. `helix db diff` prints the DDL that would make the database match
  the declaration, for a person to put in a migration; nothing runs it.
- Column types:

| Field type | Column |
|---|---|
| `Int`, `Float`, `Bool`, `String` | `bigint`, `double precision`, `boolean`, `text` |
| `Text[max: n]` | `varchar(n)` (or `text` with a check) |
| `Date` | `date` |
| a brand (`Id[Customer]`) | its base's column; the brand is restored on read |
| a literal union | `text`, with a `check` constraint `helix db diff` writes |
| a union of variants without payloads | `text` (the variant's name) |
| a union of variants with payloads (`Status`) | `jsonb` (the record as written; SQLite: `text` JSON) |
| `Money[C]`, `C` a literal | one `bigint` column of minor units; the currency is the type's |
| `Money[Currency]` | two columns, `<f>_minor` and `<f>_currency` |
| `Decimal` (ADR 0087 G) | `numeric` (SQLite: `text`), read from its digits, never through a float |
| `T?` or `f?` | the column is nullable; `NULL` is `missing` (ADR 0001). In a plan, a comparison on it is SQL's three-valued one and `where` keeps the rows where it is true; in Helix code the value is a `T?` (ADR 0087 C) |

### 2. Queries are plans: built from column expressions, executed when asked

```helix
pending = db.invoices
  .where(@status == Draft and @due_on <= today)
  .sort(@due_on)
  .select({id: @id, number: @number, amount: @amount})

page = pending.page(number: 1, size: 25)?       # here, and only here, the database is asked
```

- **The query language is Helix's column expressions** (ADR 0052), the same `@field` syntax
  frames use and S16 extends to arrays: one query syntax over a list, a frame and a table. The
  user's sketch wrote a lambda (`i => i.status == .Draft`); a column expression is chosen
  because it already is the restricted language: it is a value (a predicate record) that a
  translator reads, its name resolution is settled (ADR 0028: a binding in scope wins, `@` pins
  the column), and the frame engine already compiles the same grammar. A lambda looks like
  arbitrary code and invites what cannot run in the database; LINQ shows the result, where
  Entity Framework compiles any lambda and throws "could not be translated" at run time.
- **What translates**, checked at check time: `@field` (and `@name.field` after a join), literals,
  bindings and calls on values that are not columns (evaluated in Helix before the query and sent
  as parameters, ADR 0052's `lit`), arithmetic, comparisons, `and`/`or`/`not`, `in`, `between`,
  `.is_missing()`, the string predicates of ADR 0039 (`starts_with`, `ends_with`, `contains`,
  `lower`, `upper`; `re_match` on PostgreSQL only), and comparisons of variants without
  payloads. Anything else on a column is refused where it is written:

```text
error: `format_money(@amount)` cannot run in the database
  --> billing.helix:31:25
help: a query can use columns only in column expressions (comparisons, arithmetic, `in`, string
      predicates); run the query, then format: `.all()?.map((r) => format_money(r.amount))`
```

- **Types.** On a `Table[R]` or `Query[R]`, `@f` must be a field of `R` (S15's rule: "Invoice has
  no column `stauts`; did you mean `status`?"); comparisons are typed (a brand compared with
  another brand, a literal not in a union, a currency mismatch are ADR 0080/0084 errors);
  `select` gives `Query[P]` where `P` is the projected record's type, so a view reading a field
  the projection dropped is refused at the view.
- **Verbs:** `where`, `sort` (`-@f` descending, as frames), `select`, `join`, `join_left`, `head`,
  `slice`, `group(…).agg({…})`. A plan is an immutable value; each verb returns a new one.
- **Execution** is a method that fails (`DatabaseFailure`, ADR 0085) and needs authority (`net`
  for PostgreSQL, `fs-read` for SQLite): `.all()?` (an `Array[R]`), `.first()?` (`R?`),
  `.page(number, size)?` (`Page[R] = {rows, number, size, more: Bool}`, fetching `size + 1` rows
  instead of counting), `.count()?`, `.exists()?`, `.frame()?` (a columnar frame for analysis,
  the existing ADR 0038 path).
- **Writes:** `table.insert(row)?` gives the row back (`RETURNING`, ADR 0047 D2);
  `query.update({status: Issued(on: today)})?` checks the record against `R`'s fields and gives
  the count; `query.delete()?`. Writes need `db-write`.
- **Relationships are loaded explicitly.** `db.invoices.join(payer: db.customers, on:
  @customer)` gives rows of `Invoice` with a field `payer: Customer`; `on` must be a column whose
  brand is the joined table's key type (`Id[Customer]`), so joining on the wrong id is refused.
  `join_left` gives `payer: Customer?`. Nothing is loaded lazily: a row is a value and its
  `customer` is an `Id`, so the N+1 query pattern cannot be written by accident; a batch is
  `db.customers.where(@id in ids).all()?`.
- **The receiver says where it runs.** The same verbs on an `Array[R]` or a `Frame` run locally
  and immediately; on a `Table[R]` or `Query[R]` they build a plan, and nothing happens until an
  execution method, which is the only part that can fail and needs `?`. `Query` has no `map`
  or `filter` with a function ("`map` runs Helix code on each row: run the query first,
  `.all()?.map(…)`").
- **Raw SQL** stays available for what plans cannot say, through S17's `sql"…"` (interpolations
  become parameters) with a declared result: `rows: Array[Overdue] = db.raw(sql"…").all()?`
  decodes each row with `Overdue`'s descriptor (ADR 0084).

**One semantics** (ADR 0036). The translation keeps Helix's meaning where SQL's differs:

| Helix | SQL written |
|---|---|
| `missing` sorts first ascending (frames) | `ORDER BY … ASC NULLS FIRST`, `DESC NULLS LAST` |
| `/` is IEEE division (ADR 0048: `7 / 2` is 3.5) | `CAST(a AS double precision) / b` |
| `//` floors | `floor(a / b)` (PostgreSQL `div` truncates) |
| strings compare by code point | nothing per query: the columns are byte-ordered (below) |
| `==` with `missing` is `missing`, and `where` drops it | `=`, whose `NULL` `WHERE` drops |
| `s.contains(x)`, `starts_with` | `LIKE` with `%` and `_` in the parameter escaped |
| `x in xs` | `= ANY($n)` (PostgreSQL), an expanded list (SQLite) |

Code-point order is kept without writing `COLLATE` into queries, which would stop an index built
with the column's own collation from being used. UTF-8 bytes sort in code-point order, so a
byte-ordered column already sorts as Helix does: SQLite's default collation (`BINARY`) is that,
and on PostgreSQL the column is declared `COLLATE "C"`, which `helix db diff` writes. The schema
check when `database()` opens (section 1) reads each text column's collation from the catalogue;
a column that is compared or ordered in a plan and is not byte-ordered is an error naming the
`ALTER TABLE … ALTER COLUMN … TYPE text COLLATE "C"` that fixes it, or the schema declares the
column `Text[collate: "<name>"]`, and plans on it then sort as the database does, which the type
says. Queries use the indexes the database has.

### 3. Transactions

```helix
inv = db.transaction((tx) => do {
  inv = tx.invoices.insert(new_invoice(req, by))?
  tx.outbox.append(InvoiceIssued(id: inv.id, customer: inv.customer))?
  inv
})?
```

- `db.transaction(body, isolation?, retry?)` runs `body` with `tx`, a `Db` whose tables use one
  connection inside one transaction. It **commits when `body` returns** and **rolls back when it
  fails, raises, or is stopped** (ADR 0074): the last two are ADR 0047's drop rule. Its type is
  `body`'s result, failing `body`'s failures plus `DatabaseFailure`. A nested `tx.transaction` is
  a savepoint.
- **`tx` cannot escape `body`.** A type that contains a transaction may not be in `body`'s
  result, and a closure that captures `tx` may not be returned or stored: "`tx` is only valid
  inside its transaction". This is a check on one type (`Tx`), not a lifetime system.
- **Retry** (`retry: 3`) re-runs `body` only on `SerializationFailure` and deadlocks, and is
  allowed only when `body` does nothing but database work (next point), because a retry repeats
  everything `body` does.
- **External effects inside a transaction are refused.** The checker asks `helix effects`' does
  closure (`src/effects.rs`) of `body`: an effect other than the database's own (`net` to a
  host other than the database, `fs-write`, `process`) is an error, and an `unknown` (a callback
  the analysis cannot see) is a note:

```text
error: `notify_partner` sends an HTTP request inside a transaction
  --> billing.helix:44:7
help: if the transaction rolls back, the request has still been sent, and if it commits after a
      retry, it is sent twice. Append it to the outbox instead:
      `tx.outbox.append(PartnerNotified(id: inv.id))?`. To send it anyway, say so:
      `db.transaction(body, allow: ["net"])`, which `helix review` lists
```

  `helix effects` already separates the database connection's own `net` from other hosts once
  network grants are host-scoped (web-plan W1); until then the check counts a `net` call other
  than the transaction's own methods.

### 4. The outbox: committed with the transaction, delivered at least once

```helix
type BillingEvent = InvoiceIssued(id: Id[Invoice], customer: Id[Customer])
                  | PaymentRecorded(id: Id[Payment], invoice: Id[Invoice], amount: Money[MVR])

fn deliver(d: Delivery[BillingEvent]) -> Unit fails NetworkFailure | Timeout = match d.event {
  InvoiceIssued(..) => receipts.send(d.event, key: d.key)?,
  PaymentRecorded(..) => partner.notify(d.event, key: d.key)?,
}

fn main() = outbox.run(db, deliver, batch: 50, max_attempts: 10)?
```

- **`Outbox[E]` is a table the schema declares**, with a fixed layout `helix db diff` writes:
  `key uuid primary key, event jsonb, partition text?, created_at, available_at, attempts int,
  last_error text?, locked_until?, delivered_at?, dead_at?`.
- **`tx.outbox.append(e, partition?)`** inserts one row **in the transaction**, so the event
  exists if and only if the transaction committed (the transactional outbox pattern; Chris
  Richardson's *Microservices Patterns*, Debezium's outbox router). `e` must be an `E`.
- **`outbox.run(db, handle, …)`** is the worker: it claims a batch of due rows (PostgreSQL:
  `FOR UPDATE SKIP LOCKED` with a lease in `locked_until`, so several workers share the table;
  SQLite: one worker, holding ADR 0041's advisory lock), calls `handle` for each, and marks a
  row delivered in its own short transaction **after** `handle` returns. A failure records
  `last_error`, increments `attempts` and sets `available_at` by exponential backoff with
  jitter; after `max_attempts` the row is dead (`dead_at`), and `outbox.dead(db)` lists dead rows
  for a person to retry or drop. It never polls: on PostgreSQL it waits on `LISTEN`/`NOTIFY` (an `append`
  sends a `NOTIFY` at commit); in one process (SQLite), the commit that appended wakes it
  directly; and its only timer is set to the earliest `available_at` among rows waiting for a
  retry. With nothing to deliver it has no wake-ups.
- **Delivery is at least once.** A worker that stops after `handle` returned and before the mark
  committed delivers the event again. That is stated in the type: `handle` receives a
  `Delivery[E] = {key: Uuid, event: E, attempt: Int}`, and `key` is the same on every attempt.
- **Consumers must be idempotent, and the library makes that the easy path:**
  - an HTTP consumer is sent the key as `Idempotency-Key` (the convention Stripe's API set);
  - a Helix consumer with its own database writes inside `db.inbox.once(key, (tx) => …)?`,
    which inserts `key` into its `inbox` table in the same transaction as its effect; a second
    delivery finds the key and does nothing, so the *effect* happens exactly once even though
    the delivery is at least once.
- **`handle` is checked exhaustively** over `E` (ADR 0081), so a new event with no delivery
  fails checking.
- **Ordering** is not promised across rows. Events appended with the same `partition` (an
  invoice's id) are delivered one at a time in order, at the cost of that partition waiting on
  its slowest event.
- **Where the worker runs:** as its own process (`helix run worker.helix`) today, or inside the
  server as a background task once milestone 1's tasks exist.

### 5. What does not change

- `sqlite_query`, `postgres_query`, `postgres_execute` and connection values stay, untyped, for
  scripts and analysis; their results are frames.
- Authority stays exact: plans that read need what reads need; writes need `db-write`.
- SQLite writes (ADR 0038 Stage 2) must land before typed writes work on SQLite; PostgreSQL has
  them now.

### 6. Scoped concurrency: what this design needs from milestone 1's tasks

The user's `parallel { profile: …, invoices: …, alerts: … }` is milestone 1's background-tasks
ADR, not this one: it owns cancellation (through ADR 0074's wire), bounded concurrency and the
embedding rule that a host supplies the executor. Typed data needs these properties of it:

1. **Results keep names and types.** `parallel({profile: () => …, invoices: () => …})` returns
   `{profile: P, invoices: I}` and fails the union of the children's failures. The checker needs
   one typing rule for it (a record of thunks to a record of results, like `decode`'s), not a
   general mapped-type feature.
2. **A failure cancels the siblings** and the scope fails with the first failure; cancellation
   trips each child's wire, so a child stopped mid-query has its connection's transaction rolled
   back by the drop rule.
3. **Cleanup completes before the scope returns**: children's resources are dropped before the
   parent continues.
4. **Cancellation does not undo external effects.** A child that committed a transaction stays
   committed; work that must happen together goes in one transaction or the outbox. The docs
   say so, as web-plan's per-request deadlines do.
5. **A transaction belongs to one task**: capturing a `tx` in a child is refused (section 3's
   `Tx` rule), because one connection cannot run two statements at once.
6. **Mutable state stays local**: a child gets values, and returns values; there is no shared
   mutable state to type.
7. **Recorded sessions record each child's effects under the child's name**, so a replay
   returns each child its own results in any interleaving.

### 7. Prior art

| System | What it does | Taken | Avoided |
|---|---|---|---|
| Ecto (Elixir) | Query macros over schemas, composable, explicit `preload`, `Repo.transaction`, changesets for validation | composable plans; explicit loading; validation apart from the schema | macros as the query language |
| Diesel (Rust) | Schema in a `table!` macro, projections typed at compile time | typed projections | generated schema code, very long type errors |
| LINQ / Entity Framework | Lambdas compiled to expression trees, translated at run time | the plan-as-value idea | "could not be translated" at run time: Helix refuses at check time |
| jOOQ | A SQL-shaped DSL generated from the database | SQL's verbs | code generation from the database |
| sqlx (Rust) | SQL text checked against a live database at compile time | the schema check against the database, here at `database()` | a database at build time |

### 8. Tooling that explains

Each command maps onto what exists, and only the difference is new:

| Command | Exists | New |
|---|---|---|
| `helix explain issue_invoice` | `helix effects issue_invoice` gives the authority closure (does and carries, `unknown` where it cannot see), `src/effects.rs`. | One report adding: the declared and inferred failure set (ADR 0085); the tables read and written, from the plans in the closure; external calls, and whether any is inside a transaction; outbox events appended. `helix explain H0412` (ADR 0068's diagnostic codes) keeps working: a code is recognised by its form. |
| `helix query explain pending` | `q.sql()`, a pure method giving `{text, params}`. | The command evaluates the named plan with no authority (building a plan is pure), prints the SQL, the parameters (named after the bindings they came from), the result type, and with `--connect` the database's `EXPLAIN`, noting when a cast prevents an index. |
| `helix contract diff` | `helix review`'s two-revision comparison (ADR 0068 Part 5). | ADR 0084 §8. |
| `helix replay failed-session.json` | `src/tape.rs`: every impure builtin's result is taped and returned on replay, a different call stops the replay and is named, and an unwritable value is taped as `{"opaque": "<type>"}`. | Query results are written as rows (they are arrays of records, so no longer opaque) with the plan's SQL fingerprint, so a replay that builds a different query stops and names it. Each run ends with a list of **uncaptured effects**: every opaque value the replay needed, every effect a non-recording build made, and every outbox event the session appended (delivered later, outside the session). Failures are taped as results (ADR 0085 §7). |

## Costs

| | Budget | How it is measured |
|---|---|---|
| **Run time: building and translating a plan** | **No slower than the same query written by hand.** A plan whose shape is fixed in the source (the usual case: every `where`, `order_by` and `select` is a direct call) is translated when the program is compiled, so at run time it is a constant SQL text plus its parameters, which is what `sql"…"` already costs. A plan whose shape depends on run-time values (a `where` added in an `if`) is translated once per shape and cached; budget for that first translation: 50 k instructions, against a database round trip of 1–5 ms. | `bench/general/query`: the invoice app's 12 plans run 10⁴ times with no database, against the same queries written as `sql"…"`, gated by ADR 0079 on three engines; fixed-shape plans must be at or below the hand-written cost; correctness: the SQL texts' hash. |
| **Run time: schema check** | One catalogue query when `database()` opens. | Timed in the invoice app's integration test. |
| **Run time: outbox** | One extra `INSERT` per event, inside a transaction that was being made anyway; the worker has no wake-ups when nothing is due (it never polls). | The invoice app's benchmark (writes per second with and without an event) and ADR 0079's idle measurement on the worker. |
| **Run time: programs that use none of this** | Zero: the old verbs are unchanged and plans exist only where written. | ADR 0079's existing gates. |
| **Check time** | Column expressions are checked against the row type as record field reads are. Within ADR 0083's budget. | ADR 0083's `check` gate on the invoice app. |
| **Binary size** | The translator, the outbox and the schema check are behind the existing `db` and `postgres` features; budget 150 KB with both. | `binary-size.md`'s measurement. |

## Rejected alternatives

- **Lambdas as the query language** (section 2). A column expression is the same thing already
  built, already a value, with its name-resolution question already answered.
- **An ORM with lazy relations** (ActiveRecord, Hibernate). Hidden queries and the N+1 pattern;
  rows as values make loading visible.
- **Generating types from the database** (jOOQ, sqlx's offline data). The database becomes the
  source of truth for the program's types, and the contract types the user wants declared in
  Helix would be derived from DDL. The schema is declared and checked against the database.
- **Exactly-once delivery.** Not achievable across a network without the consumer's help;
  promising it would be false. At least once, with idempotency made easy, is what holds.
- **Two-phase commit with the broker or the HTTP consumer.** Couples availability of the
  database to the consumer's; the outbox decouples them.
- **Allowing external calls in transactions with a warning.** The failure it hides (a request
  sent for a transaction that rolled back) is silent in production; an explicit `allow:` keeps it
  possible and visible.

## Consequences

- An invoice, from the request that creates it to the screen that lists it, keeps one declared
  type: decoded at the route (ADR 0084), stored by a typed insert, read back by a typed plan,
  shown through `Load[T, E]`, with every failure on the way in a signature.
- A field renamed in `Invoice` is refused at every query, projection, insert and view that names
  it, and by `database()` if the table was not migrated: the invoice plan's measure 1 counts how
  many places that is.
- std gains `database`, `Table`, `Query`, `Page`, `Outbox`, `Delivery`, `db.inbox`, and the
  translator; `helix` gains `db diff`, `query explain`, `explain`, and uncaptured-effect reports
  on replay.

## Decisions taken (2026-12-05)

1. **Queries use column expressions (`@status == Draft`)** rather than lambdas (section 2): they
   are already restricted, already values and already compiled by the frame engine, and anything
   that cannot become SQL is a check error, never a run-time "could not be translated".
2. **External calls in a transaction are refused unless `allow:`ed** (section 3).
3. **No `COLLATE` in queries.** Code-point order comes from byte-ordered columns, checked against
   the catalogue when the database opens (section 2), so plans keep the database's indexes; a
   column declared `Text[collate: …]` sorts as the database does, and its type says so.
4. **Fixed-shape plans are translated when the program is compiled** and cost no more at run
   time than the same query written as `sql"…"`; the outbox worker never polls (section
   "Costs").
