# The invoice and remittance app: the flagship, and how it is measured (2026-12-05)

The application that proves [ADRs 0083–0086](../adr/0083-strict-typing.md) (strict typing,
contracts, checked failures, typed data) and the evaluation that decides whether they did. It
replaces the policy-and-simulation workbench as Helix's flagship in
[road-to-1.0.md](../road-to-1.0.md). Nothing here is built yet; section 4 orders the building.

The user's direction: Helix's advantage should be simple code whose types, database operations,
permissions and UI stay connected. A validated value enters the application, keeps its meaning
through the business logic and storage, and reaches the UI with checked failure and state
information. The user works on remittances, so the app is the kind of system they know: small,
money-carrying, multi-currency, and integrated with partners that fail.

## 1. Scope

A small business in the Maldives invoices its customers in rufiyaa (MVR) and is paid in MVR or,
through remittance partners, in other currencies converted at a recorded rate.

**Data** (declared once, ADR 0084/0086):

| Entity | Fields | Notes |
|---|---|---|
| `Customer` | `id: Id[Customer]`, `name: Text[max: 120]`, `phone: Phone`, `email?: Email`, `closed: Bool` | |
| `Invoice` | `id`, `number: InvoiceNumber`, `customer: Id[Customer]`, `status: Status`, `amount: Money[MVR]`, `due_on: Date`, `note?: Text[max: 500]`, `created_by: Id[User]` | `Status = Draft \| Issued(on) \| Paid(on) \| Void(reason)`; transitions typed (ADR 0081 §5): only `Draft` issues, only `Draft`/`Issued` void, a payment moves `Issued` toward `Paid` |
| `Payment` | `id`, `invoice: Id[Invoice]`, `received: Money[Currency]`, `rate?: Rate[Currency, MVR]`, `credited: Money[MVR]`, `reference: Reference`, `received_on: Date` | `reference` unique: a remittance reported twice is one payment |
| `User` | `id`, `name`, `role: "clerk" \| "manager"` | who may void is a policy function, not a type |
| `BillingEvent` (outbox) | `InvoiceIssued(id, customer)`, `PaymentRecorded(id, invoice, credited)`, `InvoiceVoided(id)` | |

**Workflows:**

1. **Issue an invoice**: `POST /invoices` with a `CreateInvoice`; a closed or missing customer is
   refused; the invoice and `InvoiceIssued` commit together.
2. **Record a payment**: `POST /invoices/{id}/payments`; a foreign-currency payment needs a rate
   in the right direction (`Rate[USD, MVR]`); a duplicate `reference` is a 409; the invoice
   becomes `Paid` when payments cover it; `PaymentRecorded` is appended in the same transaction.
3. **Void an invoice**: managers only; `Paid` cannot be voided (a type error in the transition,
   a 409 at the API).
4. **List and page**: pending and overdue invoices, filtered and paged (typed query plans).
5. **Deliver events**: the outbox worker sends a receipt through an SMS/email provider (HTTP,
   `Idempotency-Key`) and notifies the remittance partner's ledger (a second HTTP service,
   which the test harness fakes).
6. **Dashboard**: the client's home screen loads profile, open invoices and alerts together
   (scoped concurrency from milestone 1's tasks; until then, one after another).

**Parts:**

| Part | What it is | Exercises |
|---|---|---|
| `contracts.helix` | request and response types, routes with failures and statuses | ADR 0084 |
| `billing/*.helix` | schema, workflows, policies | ADRs 0083, 0085, 0086 |
| `server.helix` | `std.web` app (W2) | contracts, failures to statuses |
| `worker.helix` | the outbox worker and its two deliveries | ADR 0086 §4 |
| rust-mobile client | invoice list (`Load[Page[InvoiceView], …]`), invoice detail, new invoice and record payment forms (constraints and errors from the contracts), offline and failure states | ADR 0082 and its amendment |
| `tests/` | unit tests, `web.test` request tests, fault-injection harness (measure 4), planted mistakes (measure 2) | |

Out of scope: authentication beyond a bearer token per user, PDF rendering, tax rules, more than
one business.

## 2. Evidence from today's code

From `docs/research/connected-corpus.py` over std (2 files), `examples/` (70) and rust-mobile's
`ui/` and starter (5): 77 files.

**How failures are handled:**

| Measure | std | examples/apps | other examples | rust-mobile | All |
|---|---:|---:|---:|---:|---:|
| `try` expressions | 16 | 11 | 8 | 0 | 35 |
| … bound to a name | 15 | 11 | 4 | 0 | 30 |
| … used in place (`(try e).value ?? d`) | 1 | 0 | 2 | 0 | 3 |
| reads of `.ok` on a tried name | 29 | 11 | 3 | 0 | 43 |
| reads of `.error` on a tried name | 3 | 0 | 4 | 0 | 7 |
| places that branch on *which* failure happened | 0 | 0 | 0 | 0 | **0** |
| `raise` calls | 20 | 3 | 3 | 1 | 27 |
| … with a `help:` line | 19 | 1 | 3 | 1 | 24 |
| `??` defaults | 49 | 10 | 17 | 13 | 89 |
| `.is_missing()` tests | 109 | 46 | 20 | 38 | 213 |
| `.get("k") ?? default` | 36 | 1 | 0 | 9 | 46 |
| `type_of(…)` tests | 57 | 0 | 0 | 2 | 59 |

**How boundaries are crossed:**

| Measure | All |
|---|---:|
| boundary reads (`read_json`, `parse_json`, `read_csv`, `http_get`, `read_dir`, …) | 26 |
| … inside a `try` | 6 |
| boundary writes (`write_to`, `to_json`, …) | 21 |
| `file_exists` guards | 2 |
| reads of an HTTP `.status` | 1 |
| request bodies validated | 0 (the one server example answers a constant) |

**How records repeat:** 60 record shapes of two or more fields are written in two or more files
(410 literals); `{msg, value}` alone 73 times in 7 files. In the rust-mobile starter an item's
fields (`id`, `title`, `done`) are spelled together on 5 lines (42, 61, 74, 75, 107), and nothing
ties them to the 6th place they live, `items.json` on disk.

**How SQL is written:** no Helix program in std, `examples/` or rust-mobile runs SQL. All 47
mentions of `sqlite_query`/`postgres_*` are in `tests/cli.rs`, and 3 of its 19 literal statements
use a parameter (the rest are constant). ADR 0047 records the one Helix model layer written so
far, a field build's ORM comparison.

**How types are written:** 634 function definitions, 196 exported, 2 with a return annotation;
1,382 parameters, 46 annotated (3.3%).

What this says: today's programs treat failure as one bit (`.ok`) and a message; none decides by
kind, and most boundary reads are unguarded. Shapes are repeated by hand across files. There is
no SQL code to migrate. Strict typing starts from almost no annotations, so `helix fix` must
write them. These are the gaps the four ADRs close, and the reasons the app is a server with a
database and partners rather than another UI demo: the corpus cannot show the value of typed
failures, contracts or queries because it has no program that needs them.

## 3. The evaluation protocol

Three implementations of the same app, specified by one acceptance suite (HTTP-level `web.test`
cases and client scenarios written once, run against each):

| | Implementation | Built? |
|---|---|---|
| **B0** | **Today's Helix**: `listen` with hand routing (as `examples/api/event_server.helix`), `postgres_query`/`postgres_execute` with SQL text, `begin`/`commit` transactions, records, `raise` and `try`, validation by hand, an outbox table written by hand. | Yes: first (section 4). It is also the acceptance suite's first target. |
| **H** | **Helix with ADRs 0080–0087**: strict throughout, amounts as `Money[C]` over `Decimal`, the client's loads and saves as requests derived from its model, the server's and worker's reach given as capabilities (`net`, a `Db`, `clock`) | Yes, as the features land. |
| **C1** | **Laravel 11** (PHP): Eloquent models, migrations, FormRequest validation, API Resources, policies, queued jobs on the database queue dispatched `afterCommit` (which is a transactional outbox when the queue is the same database), Scribe or L5-Swagger for OpenAPI. | Described: a written reference design (files, classes, definitions per workflow) following the framework's documented conventions. |
| **C2** | **Axum + sqlx** (Rust): serde and `validator` for bodies, `sqlx::query_as!` checked against a live database at compile time, `thiserror` enums per module, `utoipa` for OpenAPI, `tokio::try_join!` for the dashboard, a hand-written outbox table and worker. | Built, to the same specification and acceptance suite as H, for measure 6; also counted on measures 1–5. |

Measures 1–3 are counted on all four (on C1 and C2 from their reference designs); measures 4 and
5 need running code and compare B0 and H. C2 is built for real for the performance
measure (decision 1).

### Measure 1: how many definitions change when a field changes

**Changes** (each applied to a correct implementation):

1. Add a required `reference: Reference` to invoices, shown in the list, accepted by the API,
   entered in the form.
2. Rename `due_on` to `due_date` everywhere, including the database column.
3. Add a status `Disputed(reason)`, which cannot be paid until resolved.
4. Make an invoice's amount multi-currency (`Money[MVR]` → `Money[Currency]`).

**Counted, per change and implementation:**

- **Edit sites:** distinct definitions edited until the acceptance suite passes. A definition is
  a top-level type, function, constant, route, SQL statement, migration file, test fixture,
  client type, or form field declaration. Counted from the diff by a script (`git diff` hunks
  mapped to enclosing definitions).
- **Found by:** for each edit site, what pointed to it first: the checker (an error at that
  site), a test failure, or nothing (found by reading). Recorded by applying the change to the
  type or schema only, then fixing in the order the tools report.
- **Missed:** edit sites the acceptance suite needed that no tool pointed to.

The claim to test: in H, every edit site of changes 1–3 is pointed to by the checker, and the
edit sites are fewer than B0's because the request, response, row, client and form read one
declaration.

### Measure 2: which integration mistakes the checker catches

A catalogue of planted mistakes, each a one-line diff to a correct implementation. For each, the
first place it is caught: **check** (`helix check`, `cargo check`, PHP static analysis at its
strictest practical level), **test** (the acceptance suite), **run** (only at run time on a
path the suite does not take), or **never**.

| # | Mistake |
|---|---|
| 1 | a customer id passed where an invoice id is expected |
| 2 | MVR added to USD |
| 3 | a rate applied in the wrong direction (`Rate[MVR, USD]` to a USD payment) |
| 4 | a misspelt field in a query condition |
| 5 | a projection that omits a field the screen reads |
| 6 | a string compared with a status literal that does not exist (`"payed"`) |
| 7 | a new status not handled by the list screen |
| 8 | a new status not handled by the API's response mapping |
| 9 | a failure (`CustomerClosed`) not handled by the client |
| 10 | a failure returned by a handler but not listed in the route (no status for it) |
| 11 | an HTTP call to the partner made inside the issuing transaction |
| 12 | the outbox append made after the commit instead of inside it |
| 13 | a new outbox event with no delivery handler |
| 14 | a nullable column read as always present |
| 15 | a note longer than the column allows, accepted by the API |
| 16 | a required request field made optional on the server only (contract drift) |
| 17 | a response field removed while the client still reads it |
| 18 | a user function applied to a column inside a query |
| 19 | voiding a `Paid` invoice (an illegal transition) |
| 20 | a transaction value used after its transaction |

Score: the number caught at **check**. Also recorded: the error's wording, and whether it names
the fix (ADR 0062).

**Comparison C, failures** (ADR 0085 §10, its build gate): workflows 1, 2 and 5 written in H with
checked failures and with `Result` values and a propagation operator. Counted: lines of failure
handling (lines that exist only to pass on, wrap or convert a failure), `Ok`/`Err` wrappers,
wrapper types, and the lines at `map`/`filter`/`reduce` sites with a fallible callback.

### Measure 3: how much code one must read to understand a workflow

For workflows 1, 2 and 5, four fixed questions with an answer key written in advance:

1. Which tables does it read and write?
2. What can fail, and what does the client see for each failure?
3. Which external calls does it make, and can any happen if the database work is rolled back?
4. What happens if it runs twice (a retried request, a redelivered event)?

**Counted:** the non-blank, non-comment lines of the definitions that must be read to answer all
four correctly: the smallest set of definitions containing the facts in the answer key, found by
following calls from the workflow's entry point. For H, counted twice: reading source only, and
reading `helix explain <workflow>`'s output first (its lines counted) plus the definitions still
needed. A reviewer who did not write the code checks each set against the key.

### Measure 4: behaviour under database failure, duplicate delivery and cancellation

A fault-injection harness, 100 runs per scenario, against PostgreSQL in CI:

| Scenario | Injected | Invariants checked after each run |
|---|---|---|
| F1 | the database connection killed between the invoice insert and the outbox append | no invoice without its `InvoiceIssued` row and no row without its invoice; the client got a failure it shows |
| F2 | the worker killed after a delivery's HTTP call returned and before the row is marked | the receipt provider and the partner each applied the event exactly once (they dedupe by `Idempotency-Key`); the row is eventually delivered |
| F3 | the same payment reported twice by the partner, concurrently | one payment; the second answer is 409 |
| F4 | a serialization failure on recording a payment (two payments for one invoice at once) | retried; the invoice's status matches the sum of its payments |
| F5 | the dashboard request cancelled (client disconnect, then a deadline) mid-load | no task alive after the request ends; no write made by the load; no connection left in a transaction |

**Counted:** runs in which every invariant held, out of 100, per scenario and implementation.
B0 is expected to fail F1 and F2 unless its author writes the outbox and idempotency by hand,
which measure 1 and 3 then count.

### Measure 5: how quickly a new developer makes a correct change

**Tasks**, given as written tickets:

1. Measure 1's change 1 (the payment reference).
2. Add a failure `CustomerSuspended`, answered with 403 and shown in the client's form.
3. Add `GET /reports/overdue?days=n` with a page of overdue invoices and their customers.

**Participants:** people who have not seen the codebase, at least three per implementation when
they can be found; and, always, the agent benchmark of ADR 0068 (a fixed model and prompt, five
runs per task and implementation) as a repeatable stand-in.

**Counted:** minutes to the first change that passes the acceptance suite; check and test runs
until then; defects left, found by a hidden extension of the acceptance suite and a review
checklist; for the agent, tool calls and tokens.

### Measure 6: speed and resources

**Workloads**, on the same machine and the same PostgreSQL, each implementation built as it ships
(H from a milestone 5 bundle, C2 in release): `POST /invoices` (decode, transaction, outbox
append), `GET /invoices?status=draft` (a page of 25), and the dashboard's three parallel reads.

**Counted:** requests per second at saturation; p50 and p99 latency at half of that; allocations
per request and peak memory; cold start to the first answered request; idle wake-ups of the API
and the outbox worker over 60 s; and for H, instructions per request under callgrind, gated by
ADR 0079 like every other benchmark. B0 runs the same workloads, so the effect of the new
features on Helix's own speed is measured separately from the gap to Rust.

### What counts as success

Set before building, so the result cannot move the bar:

| Measure | H must |
|---|---|
| 1 | point to 100% of the edit sites of changes 1–3 at check, and need no more edit sites than C2 |
| 2 | catch at least 16 of the 20 at check |
| C | need no more lines of failure handling than `Result` + `?`, and fewer at callback sites (ADR 0085's gate) |
| 3 | need at most half of B0's lines with `helix explain`, and no more than C2's without it |
| 4 | hold every invariant in 100 of 100 runs of each scenario |
| 5 | take no longer than B0 for the median participant, with no defects left |
| 6 | be no slower than B0 on every workload and use no more memory, with zero idle wake-ups; the gap to C2 is reported as measured |

A miss is reported as a miss, with the ADR it implicates.

## 4. Order of building

| Phase | What | Needs |
|---|---|---|
| 0 | **B0**, and the acceptance suite, in today's Helix | nothing new (PostgreSQL writes and transactions exist, ADR 0047) |
| 1 | H's types: schema, contracts as types, status transitions, typed messages in the client | milestone 3 (ADRs 0080–0082) |
| 2 | Comparison C, written as documents | ADR 0085's design |
| 3 | H's server and worker: contracts, checked failures, typed queries, transactions, outbox | milestone 3b (road-to-1.0) |
| 4 | The dashboard's parallel load | milestone 1's background tasks |
| 5 | **C2**, built to the same acceptance suite | nothing new |
| 6 | Measures 1–6 | all of the above |

Phase 0 can start now; it costs nothing the roadmap does not already have, and it gives every
later phase its baseline and its tests.

## 5. Decisions taken (2026-12-05)

1. **C2 (Axum + sqlx) is built for real**, not only described. Without it there is no measured
   evidence on speed, and the web plan already requires every server phase to land with a
   benchmark row against Axum. It is built to the same specification as H, against the same
   PostgreSQL, and adds a sixth measure: requests per second, p50 and p99 latency, allocations per
   request and peak memory for the three workflows, plus cold start-up and idle wake-ups of the
   API and the outbox worker. H's budget on that measure is the one every ADR here states: no
   slower than today's Helix doing the same work by hand, and the gap to C2 reported as measured,
   never hidden. C1 (Laravel) stays a reference design.
2. **The partner is a fake** in the test harness, so CI depends on nothing outside it; a real
   sandbox can be added as a manual demonstration later.
