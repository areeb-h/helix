# Where we are, and what is next

A running note so the thread is not lost between sessions. **Newest first.** Everything here
is measured or gated unless it says otherwise — a claim without a number in this file is a
claim nobody checked.

Last updated: 2026-12-05 (the Released list and "In flight"; the sections below them are
dated by the release they describe).

---

## Released

- **v0.16.0** — tag `v0.16.0`, release commit 2026-11-29. Helix is a library and the `helix`
  executable a client of it (ADR 0069 step 2), every process-wide state is audited and an
  embedded runtime reads no environment (step 3, `scripts/process-state.py` in the gate), and
  `helix::embed` runs an app inside a native shell's own process, with no port and no child
  process, under exactly the authority its host grants (step 4, docs/embedding.md). The JIT
  generates native code on every released target — x86-64 and AArch64 Linux and macOS, x86-64
  Windows, the static musl build — each held to it on real hardware by CI's `jit-platforms`
  job. An unannotated numeric helper called with an Int now reaches the JIT through its all-Int
  reading, and `helix jit-explain` lists each function's readings. The Python bridge carries a
  frame of either DataFrame engine exactly, and CI builds and runs it, with hash-pinned
  packages. On Windows an error names its file as `C:\…`, not `\\?\C:\…`. Release
  notes run as a program before the tag: 22 value claims and 2 refusals. See CHANGELOG.md for
  the full list.
- **v0.15.0** — tag `v0.15.0`, release commit 2026-11-29. `for` loops and `+=` (ADR 0066
  phase 1), as notation for the `reduce` they stand for. The black box tapes the whole
  program — `main`'s startup, write methods, each call's arguments, which program ran — and
  `helix replay app.helix <folder>` gates a corpus of real sessions, with `--view`, `--accept`
  and a changed stylesheet reported as its own outcome; the mobile shell's corpus replays in
  Helix's CI (ADR 0069 D6). The wire an embedding renderer reads is specified and versioned
  (ADR 0069, frame protocol v1, docs/frames.md). Libraries for apps: a dependency is THE way to
  use one, `<rm.Card>` calls its components, and std.ui yields to a design system
  (`stylesheet: "tokens" | "none"`, `ui.environment`, `data:`, `ui.spring(response, damping)`,
  `smooth:`). A `mobile` build profile held to the default build's screens and an Android size
  budget in CI (docs/binary-size.md), and the agent benchmark (ADR 0068 Part 0). Deep and
  shared values and growth past the size caps are errors, never a dead process. An app's
  start-up costs up to 43% fewer instructions, and code the JIT does not compile about a
  quarter fewer. One behaviour change: an unannotated `fn main` parameter with a literal
  default binds as that default's type. Release notes run as a program before the tag: 68
  value claims and 29 refusals. See CHANGELOG.md for the full list.
- **v0.14.0** — tag `v0.14.0`, published 2026-11-21. Apps compete by being different (ADR
  0063): a windowed app opens no port (its page talks to the app over the web view's own
  message channel); the black box records a session that `helix replay` reproduces exactly,
  reading, writing and sending nothing; and `helix build --app` makes the platform's app
  bundle with permissions inferred from the code, printed and enforced. Rules written and
  proved in Helix ship as plain Rust (`helix emit rust`, ADR 0065), with `std.model` checking
  every reachable state. See CHANGELOG.md for the full list.
- **v0.13.0** — tag `v0.13.0`, published 2026-11-07. The apps preview (ADR 0055): `import
  std.ui` is compiled into `helix`, so an app is three values — `init`, `update`, `view` —
  in a file anywhere. Views render and diff in Rust and patch the page in place; motion is
  declared and run by the compositor; each run serves on 127.0.0.1 behind a session token. A
  component library and design system, accessible by construction and checked with axe-core
  in CI, light and dark. Hot reload (`helix run --watch`) keeps an app's state across saves
  and needs no authority the app does not already hold. The renderer refuses markup
  injection — non-name tags and attributes, `<script>`, inline handlers — and makes
  `javascript:` links inert; one malformed request or one failing view no longer stops an app.
- **v0.12.0** — tag `v0.12.0`, published 2026-11-06. Helix against answers it did not compute:
  twenty of NIST's Statistical Reference Datasets, every statistic scored in correct digits
  beside the exact-arithmetic ceiling, and failing CI if one falls a digit short
  (`examples/statistics/nist.helix`, the README's Accuracy section). Writing it found the
  regression solver squaring its condition number — 0 digits on Filip, 6 on Wampler, 7 on
  Longley — and regression is Householder QR with Björck's refinement now, every coefficient
  at the ceiling, at about 3.4x the cost of a fit. A no-intercept R² is the uncentered one
  (the release's one `### Changed`), and a fit no longer depends on its predictors' units.
  Release notes run as a program before the tag: 8 value claims and 1 refusal.
- **v0.11.0** — tag `v0.11.0`, published 2026-11-04. PostgreSQL grew up (ADR 0044/0047
  addenda): a transaction is a value that rolls back when dropped uncommitted, a result larger
  than memory is read a page at a time (`c.cursor`), several statements share one round trip
  (`c.query([q1, q2, q3])`, five lookups 998 → 281 µs live), an Array or Bytes is a parameter,
  the URL says how long a statement may take, and a login is bound to the TLS session it runs
  over. Positional destructuring in every position (ADR 0053), and `@name` pins a column in
  every column-name position, a `with` key included (ADR 0054). A string built in a record
  field and a dict drained in a fold are linear on every engine. Found by an outside review
  and fixed at the root: a reference-cycle leak through a dict's log or an array's buffer, an
  example-parity gate that never read exit status, and README claims that had drifted from
  the results file. Also: the tree-walker grows its stack on demand, so recursion to the
  20,000-call limit no longer aborts it short of the VM, and `helix check` stopped refusing a
  runnable mixed `concat`. Release notes run as a program before the tag: 25 value claims and
  10 refusals.
- **v0.10.0** — tag `v0.10.0`, published 2026-09-14. A program pays less for what it already
  knows: pure calls with literal arguments are evaluated when the program loads (ADR 0050), and
  a call site's record shapes, held names and array literals reach the callee as a clone reduced
  to the work the runtime values need (ADR 0051) — on the field build's ORM harness,
  `order+limit+offset` 2.698 → 0.702 µs from element knowledge alone and `where eq` 2.039 →
  0.830 µs from inlining record results alone, each an interleaved A/B of fresh builds with the
  statements byte-identical. A condition is a value
  (ADR 0052), so a library renders `@age > lo` and a frame takes it back by name. Two semantics
  changes by the user's decision: `/` is IEEE (ADR 0048) and spreads are the sample estimate by
  default (ADR 0049). Reductions along an axis carry gradients, so a row-wise softmax
  differentiates. Found by the field builds and fixed at the root in the same window: a clone
  typed through a freed address (§1.51), later call sites starved of their clones (§1.50), a
  binding called by name losing its binding (§1.53), a clone per recursion level (§1.60, a
  tokenizer 579 ms → 7 ms to load), and a duplicate top-level `fn` accepted in silence (§1.59).
  Release notes run as a program before the tag: 36 value claims and 10 refusals.
- **v0.9.0** — tag `v0.9.0`, published 2026-09-01. PostgreSQL spoken directly with
  TLS the server cannot turn off (ADR 0044); a method call resolved by its RECEIVER
  (ADR 0045), which is what makes a fluent library writable at all; polars retired to
  the oracle seat (ADR 0033 Stage 4); and the class of bug all three kept turning up —
  a decision made where the answer was not yet available. Measured against the previous
  tag, same profile: no wall or RSS regression on any crosslang workload, `b3_groupby`
  0.11s → **0.03s**, RSS down 4–39 MB.
- **v0.8.0** — tag on `289eb3d`, published 2026-08-30. The `[workspace]` manifest table
  (ADR 0040), the durable-storage substrate (ADR 0041) with kernel-held locks, `Bytes`
  (ADR 0042), row windows and runtime schemas (ADR 0043), `html_escape`, and the
  accumulation amendment to ADR 0029.
- **v0.7.0** — tag on `4363df6`, published 2026-08-29. Regex that cannot hang the program,
  String predicates in a query (ADR 0039), a server that can hang up (a remote DoS three
  requests could trigger), peer + HTTP version on a request, a body sent in pieces, the
  capability sandbox findable and no longer failing open on a typo.

**The release guard now asks the source, not just the prose.** `release.sh` used to refuse a
patch only when `Unreleased` had a `### Changed` heading, which a language-surface addition
under `### Added` slipped past (in v0.8.0 it fired only because `html_escape` happened to
change `to_html`'s bytes). It now also compares the builtin and method names in
`src/registry.rs` against the last tag and refuses a patch when the set grew. Still blind to
one thing: a SYNTAX addition — `[a, b] = xs` this cycle — adds no name, so the release that
carries one has to be cut as `minor` by hand. This cycle is one.

## In flight for the next release

- **Interruption and budgets** (ADR 0074, milestone 1, 2026-12-05). `App::stop` ends an
  app mid-`update`; `helix run --timeout`, `--steps`, `--count-steps`; `within(limits, f)`. An
  infinite loop — a tail loop, deep recursion, a comprehension over a huge range, nested short
  stages, a JIT-compiled loop — stops within its deadline on all three engines
  (`tests/cli.rs`, the `NEVER_ENDS` programs), and an embedded host stops one mid-`update`
  (`tests/embed.rs`). A stop or a deadline is a trip wire: it drops the call-depth ceiling the
  engines already compared with, so with no limit nothing is counted and no clock is read.
  Against `main`: every command-line benchmark equal or faster, per event and start-up within
  0.1% (a clock tick +0.12%), the phone build +172 KB (the tables and the size budget are in
  the ADR). Steps are counted only when asked for,
  the same count on every engine. Not yet observing a stop: `sqlite_query`, PostgreSQL
  statements, `python` and `polars` (plans in the ADR); data-proportional builtins are bounded
  by ADR 0024's caps.

## What landed in v0.12.0

- **Helix against NIST's certified answers** (`examples/statistics/nist.helix`, the README's
  Accuracy section): twenty Statistical Reference Datasets, every statistic scored in
  correct digits and required to be within one of the exact-arithmetic ceiling. Writing it
  found the regression solver squaring its condition number (0 digits on Filip, 6 on
  Wampler, 7 on Longley); it is Householder QR with augmented-system refinement now, every
  coefficient at the ceiling, at about 3x the cost of a fit. A no-intercept R² is the
  uncentered one (a `### Changed` entry, so the next release is a minor). Gate green at
  **1,044 tests** (612 lib + 397 CLI + 3 other + 32 dual-engine), **162** dfdiff programs.

## What landed in v0.11.0

**A MINOR, not a patch** — positional destructuring is new syntax, and
`begin`, `commit`, `rollback` and `cursor` are new methods (so the
release guard would refuse a patch anyway). Gate green at **1,041 tests**
(609 lib + 397 CLI + 3 other + 32 dual-engine), **160** dfdiff programs with 0 undeclared
divergence, 99 files type-checked. The full list is `CHANGELOG.md`'s `Unreleased`; the shape
of it:

- **PostgreSQL grew up** (ADR 0044/0047 addenda). A transaction is a value that rolls back
  when dropped uncommitted (`tx = c.begin()`), and its `BEGIN` rides with its first statement
  instead of costing a round trip. A result larger than memory is read a page at a time
  (`c.cursor(sql, params?, batch?)`, `cur.next()`). Several statements share one round trip
  (`c.query([q1, q2, q3])`); an Array or Bytes is a parameter (`where id = any($1)`); a
  statement's time limit is the URL's `timeout=`; and a login is bound to the TLS session it
  runs over (SCRAM-SHA-256-PLUS, on by default). Statements are prepared once per connection
  and decoded where they arrive.
- **Positional destructuring** (ADR 0053) — `[a, b] = xs` in `let`, `do`, `where` and as a
  statement, with `...rest`; the old bare `a, b = xs` is now the same form.
- **A dict is linear to build AND to drain, and bounded by its keys** — `remove` appends a
  tombstone to the log `insert` writes, and the log settles once half of it is dead weight
  (queue item 1, below, is closed by it).
- **Specialization reaches further** — a recursion spends no depth, a call through a record
  built at run time is devirtualized, and a clone is remade for a shallower site only when the
  ceiling had cut it short.
- **CI is green again** (it had been red on four of six jobs since September): 16 dependency
  vulnerabilities patched (the TLS stack under `http_get`/`postgres_open` among them), the
  `--features python` build compiles, a CSV the reader refuses carries a `help:` line (the
  stranger baseline 303 → 265), and the first dev-profile test run in weeks found a parser
  abort on `- -9223372036854775808`, now fixed.
- **A reference-cycle leak, found by an outside review** — `d.insert("self", d)` and four
  related shapes leaked 0.4 to 1.8 KB a call through a dict's log or a shared array's buffer.
  Refused at the append now; `docs/memory-safety.md` corrected.
- **Recursion to the depth limit no longer aborts the tree-walker** — one walker call costs
  3.8-13 KB of native stack by the function's shape, so a recursive call inside a record, an
  array, a `map` callback or nested parentheses SIGABRTed short of 20,000 calls (the VM
  answered); the walker now grows its stack on demand.
- **`helix check` stops refusing a runnable mixed `concat`** — the result was typed as the
  receiver's element type, so `[5].concat(["s"])[1].upper()` never ran on any engine; it is
  now the join of every argument's.
- **Fixes**: a Bool column holds `missing` (and a nullable PostgreSQL `boolean` is a Bool
  column); `**` on floats follows one rule on every engine; `postgres_open` tries every
  address a name resolves to; `helix fmt` no longer writes `{...a,...b}`.

The four language-surface additions this section listed before (`df.rename`, a join type from
a binding, `has_feature`, `Tuple.count()`) shipped in **v0.10.0**.

The sections below shipped in **v0.9.0** and are kept for the reasoning, which is the part
that outlives the release.

### PostgreSQL, and TLS the server cannot turn off (ADR 0044)

`postgres_query(url, sql, params?)`, `postgres_open(url, mode?)` and — since 2026-09-04,
ADR 0047 — `postgres_execute(url, sql, params?)` behind `--features postgres`,
hand-rolled against the v3 wire protocol, **zero new crates**. Verified against a live
PostgreSQL 19 Beta 3: typed columns, `NULL` -> `missing`, parameters as values, read-only
enforced by the server (SQLSTATE 25006 on a write), SCRAM-SHA-256 with the server's own
signature checked, and `net` refused without the capability.

**The security decision worth arguing.** `libpq` and Go's `pgx` default to
`sslmode=prefer`: the client asks for TLS, and if the server answers `N` the session
continues in plaintext. Helix has two modes, not six -- `verify-full` (default) and
`disable` -- and no mode in which the SERVER can cause the downgrade. `require` and
`verify-ca` are refused with the reason each would have cost. Proven by the adversarial
case, not asserted: a listener that answers `N` makes both verbs fail, as a unit test that
needs no database (`src/pg/tls.rs`).

**Measured** (min of 7, load 1.41): TLS costs **+1.4 ms per connection and nothing per
query**. Five queries: 20.8 ms over five plaintext connections, 28.0 over five TLS ones,
**6.2 over one TLS connection**. The handshake is the query time, which is what makes the
connection value worth more than the transaction round trips it replaced (removing those
moved the number by 0.01 ms).

**A credential leak, found by writing the test.** `parse_url` echoed the whole raw URL --
password included -- into the error for an unparseable URL, which is the most widely copied
text a program produces. Fixed, and `the_password_never_appears_in_an_error` goes red
against the old line.

The URL policy lives in `src/pg/conninfo.rs`, deliberately OUTSIDE the feature gate, so a
build without the feature (the appliance) still runs its tests. Since 2026-09-04 the gate
builds `--features postgres` as well, so the wire-protocol tests — a fake server proving what
the client sends — run in every gate; until then they were the one feature whose tests ran
nowhere. `sslmode`'s accepted values are the security policy, and they are now pinned by
tests that run in every build.

**Writes (ADR 0047, 2026-09-04).** `postgres_execute(url, sql, params?)` and
`postgres_open(url, "write").execute(sql, params?)` answer `{affected, rows}`. A writable
session omits the read-only startup default and spends `db-write` (`HELIX_ALLOW_DB=write`)
as well as `net`, so granting the network alone still keeps a program read-only. Verified
here against a fake wire server; live verification is the field build's.

**The driver's own speed (2026-09-19/20, ADR 0044 addenda).** A connection prepares each
statement once, sends an exchange as one write, reads through a buffer that messages are
LENT from, parses cells from those bytes straight into the engine's vectors, remembers what
each statement returns (no second Describe; `int2/4/8`, `bool`, `float8` in binary from the
second run), and closes itself if an exchange does not reach `ReadyForQuery`. Live harness
against PostgreSQL 17 in a container: `target/bench/f89/`.

**Transactions (ADR 0047 addendum, 2026-09-20).** `tx = c.begin(isolation?)` is a connection
value that speaks for a transaction; `tx.commit()` / `tx.rollback()` end it, and one DROPPED
without committing rolls back — so an error between `begin` and `commit` undoes everything.
While it is open it is the only way into the session; a failed one cannot commit.

**Parameters and patience (2026-09-20).** An Array is a parameter (`= any($1)` with
`[[1, 2, 3]]`; Strings always quoted in the literal), and so is Bytes (`bytea`). The URL says
how long a statement may take: nothing (30 s of silence, as ever), `timeout=N` (the SERVER
ends it, `57014`, the connection carries on) or `timeout=0`; `connect_timeout=N`; TCP
keepalive on every connection.

**Several statements, one round trip (2026-09-21).** `c.query([q1, q2, q3])` / `c.execute([...])`:
framed together, ONE Sync — so all or nothing — an Array of answers; 5 lookups 998 -> 281 us.
Sent on a non-blocking socket while the answer is set aside, so it cannot deadlock (7 MB out /
14 MB back verified, clear and TLS). A `COPY` goes alone. The gate has TLS data-path tests
now: a certificate made at test time, rustls's server as the peer.

**The login is bound to the TLS session (2026-09-22).** `SCRAM-SHA-256-PLUS`
(`tls-server-end-point`), on by default and not something the network can switch off;
`channel_binding=require|disable` in the URL. A Bool column holds `missing`, so a nullable
`boolean` is a Bool column. `connect` tries every address a name resolves to.

**Positional destructuring (ADR 0053, 2026-09-23).** `[a, b] = xs` in `let`, `do`, `where` and
as a statement, `...rest`, the wrong length an error; the bare `a, b = xs` is the same form.

**A result larger than memory, a page at a time (2026-09-26).** `cur = c.cursor(sql, params?,
batch?)`; `cur.next()` a frame of at most `batch` rows, an empty one at the end (not
`missing`). A named portal Executed with a row limit — the plan and the formats `query` would
have had — inside a transaction of its own (begun with the first page, committed after the last,
rolled back by an early drop; the connection waits and says so) or inside the transaction it
was opened on, beside that transaction's statements. `type_of` says `Cursor`; `timeout=` bounds
a page. Live: ten pages of a million rows cost 0.79x the whole read. ADR 0044's last
functional honest cost. Found on the way and FIXED: transaction control went through the
prepared-statement cache, so a `commit` whose name went stale (`DEALLOCATE ALL`, a pooler's
other backend) failed its transaction and stranded the connection; it is never cached now.

**A transaction's BEGIN rides with its first statement (2026-09-26).** `begin()` sends
nothing; the first exchange carries the BEGIN (the snapshot is taken at the first statement
anyway). begin/update/commit 0.71x; an empty transaction never reaches the server; a stale
name in the first exchange is prepared again instead of failing the transaction (ADR 0047).

**Still open:** loading rows through `COPY … FROM STDIN` (a frame as the rows) — the driver
refuses every COPY, having nothing to hand the server.

### A method call is resolved by its receiver (ADR 0045)

**A fluent library was unwritable in Helix, and nothing said so.** UFCS was gated at parse
time on `registry::is_any_method` — a global test on a *name*, made where the receiver
does not exist. Every verb a query builder is made of is some type's method, so

    where  select  first  count  all  any  join  sort  take  drop
    insert  get  keys  values  filter  map  sum  min  max  unique

were invisible as user functions: `fn where(q, c)` two lines above `q.where(c)` failed
with ``type Record has no method `where` ``.

The decision moved to run time. A failed dispatch retries as `name(recv, args…)` against a
declared `fn`, then a builtin; a type that OWNS the name never falls back. The two
families the compiler routes by TYPE — `select`/`group`/`with`, and the comprehension
loops — have no dispatch to fail, so they emit BOTH readings behind a new
`Op::ReceiverIs`, with the receiver compiled once into a hidden local. The tree-walker
CALLS that opcode's predicate rather than restating it.

Gate green at **478 / 317 / 3 / 32**, dfdiff **136 programs, 0 divergences**, vmparity 0,
checkall 89/89.

**Two sabotages, both red.** Compiling the receiver into both branches turns the corpus
program into an outright VM-vs-tree-walker divergence; dropping `Missing` from `Iterable`
drifts it from its golden and fails the unit test. The FIRST version of the once-only
check did not go red — it watched only the branch that never received the duplicate. It
watches both sides now. That is the seventh time in this repo a guard has been found
unable to fail, and the remedy is the same one every time: break it and look.

**Found on the way.** `Op::DfColumnVerb` raised "expected a DataFrame, got Record" where
the walker raised "a Record has no method `select`" — a pre-existing divergence, reachable
whenever the checker cannot pin the receiver down. It calls the walker's own constructors
now.

**Still open, precisely.** The parser's desugars run before any receiver exists and still
win: `sort_by`, `min_by`, `max_by`, `argmin`, `argmax`, `take_while`, `drop_while`,
`zipmap`, `flat_map`, `count_where`, `position`. And `Op::GroupByAgg` still has the
divergence `Op::DfColumnVerb` just lost. Both recorded in `docs/dx-plan.md`.

### Polars is retired from the product (ADR 0033 Stage 4)

The default flipped: `default` and `bio` pull `native-df`, and polars stays behind the
`dataframes` feature **as the oracle only**. Binary 120 → **31 MB** (stripped 77 → **20**),
crates compiled 1,566 → **192**, startup 4.9 → **2.96 ms** like-for-like (**2.5 ms** for
the appliance build — not the same binary, so not the same row; a field build measuring
~4 ms was right not to reproduce the 2.5 this once claimed). Gate was green at
477 / 314 / 3 / 32 with dfdiff at **134 programs, 0 divergences** when this landed.

Keeping the oracle is the point, not a hedge: an engine cannot be its own evidence, so the
thing that says the replacement *means the same* has to outlive the thing it replaced.

**Every verb is faster.** 1.6M rows, materialised frames, every output consumed, min-of-7
(polars → native): `group` 20.7 → **5.2 ms** (4.00×), `join` 84.6 → **29.9** (2.82×),
`unique("col")` 9.0 → **3.2** (2.81×), `with` 49.0 → **19.8** (2.47×), `sort` 74.5 → **38.1**
(1.95×), `where` 26.0 → **13.6** (1.92×), `unique` 33.2 → **23.4** (1.42×).

One idea did most of it. **A hash table exists to map an arbitrary key onto a dense slot,
and a dictionary code already IS one** — `Col::Str` codes are dense in `[0, dict.len())` by
construction, so the distinct set is already computed and hashing the strings recomputes
what the column knows. An `I64` range is one scan away. The join's `Str` branch had done
this since Stage 3; it had simply never been generalized. `dense_domain`/`dense_slot` are
now one definition shared by `unique`, whole-row `unique` and `group`, because three copies
of that arithmetic are three chances to disagree about key identity.

**The flip exposed three undeclared divergences, and none of them was visible.** Native
refused ragged CSVs where polars padded them; native's join bypassed `validate_join_keys`,
the seam's shared diagnostic, which had exactly one caller; and an `allow(dead_code)` gated
on the wrong feature had been hiding the second. All three survived because **of 157 corpus
files, none read a CSV** and none joined on a bad key. A differential is evidence only for
what its corpus exercises. Five programs now cover it, taking dfdiff 129 → 134.

**The measurement lesson cost four wrong answers, one of them published.** A lazy engine's
fast number is usually a refusal: `read_csv(p).count()` parses nothing, `join(dim,@k).count()`
on a one-to-one join joins nothing, `sort(@x).count()` sorts nothing. Timed that way polars
read 0.11 ms for a sort costing 74 ms and 5.7 ms for a join costing 84 ms — turning two
native wins into reported losses. **The tell is sub-linear growth**: polars' "join" grew
1.12× for 4× the rows, which no join does. Every program in `bench/df/` now ends in
`.column(...)`.

**Still open.** `--features python` requires `pyo3-polars` — two call sites in
`src/python.rs`, the one configuration where polars reaches a shipped binary. The
replacement is the Arrow PyCapsule interface, which would also buy pandas/pyarrow/duckdb
interop; not taken because it needs either the arrow stack Stage 2 deliberately avoided or
a hand-written C Data Interface, to remove a dependency from a feature nobody gets unless
they ask for it.

### Terminal output that reads as carefully as it is computed

A field report arrived as two screenshots with the note *"looks a bit unaligned and weird"*,
which turned out to be three separate defects and one thing that is not a defect at all.

- **An axis tick is a POSITION, not a value.** `fmt_num` preserves what a reader needs to
  round-trip a result — correct for a printed value, wrong for a label. Reusing it made a
  sine plot's top tick read `9.974949866040545`: seventeen significant digits to say "about
  ten", in a gutter repeated on every row of the plot. `fmt_axis` gives three significant
  figures, keeps whole numbers whole (`10`, not `10.0`), and falls back to an exponent
  rather than growing without bound. **Gutter 21 columns → 8.** Histogram bucket bounds are
  deliberately untouched: `1.5–4` describes the data's own boundaries, which is a value.
- **A multi-line record starts every value at one column.** The multi-line form is only
  reached when a record is too wide to inline, which is exactly when a reader scans down the
  values rather than across one pair — and `count: 7` above `median: 3.0` above `min: 1.5`
  put them at three different columns. The pad is measured from the PLAIN key, since
  painting may have wrapped it in escapes that occupy no columns.
- **A bar carries its value at its own end.** Right-aligning the numbers bought a comparison
  the chart already makes — length IS the comparison in a bar chart — and paid for it by
  stranding each number up to a bar-width from its own bar. On `[1, 5, 2, 8]` at a wide
  terminal the `1` sat about a hundred columns away. Adjacent, the numbers trace the bars'
  own profile, so the comparison survives and the association returns.
- **`HELIX_PLOT=braille | blocks | ascii`,** for the reason `HELIX_BOX=ascii` exists.
  Measured first: every row a plot emits is *exactly* the same width in every glyph set
  (pinned by `plot_rows_are_column_exact`). So a sheared plot is the FONT rendering braille
  dots at a different width from the braille blank U+2800 they are padded with, and nothing
  on this side can repair that. What this side can do is offer a set the font certainly has.
  Resolution falls 2x4 → 2x2 → 1x4 per cell; the ASCII ramp keeps vertical position, so a
  rising curve still rises.

**What was NOT wrong**, and was nearly "fixed" three times: `HELIX_BOX=heavy` (invented —
the styles are rounded/square/ascii/none), the documented silent fallback on a mistyped box
style (a wrong border is self-announcing; a wrong CAPABILITY is not, which is why that one
fails hard instead), and `frequencies()` printing `[("a", 3), ("b", 2)]` — an array of
tuples is a value, its literal form is copy-pasteable, and it fits on one line.

Also on `main`: the capability denial names a grant that exists and carries the discovery
map, bare `helix` with no terminal refuses instead of hanging, and `helix build --runtime`
takes a bundle from 2.4 GB to 6.7 MB byte-identically.

---

## What landed in v0.8.0

### The module story (ADR 0040)

`helix.toml` carried two meanings at once — "this is a distributable package" and "imports
anchor here" — and `project_context` stops at the NEAREST one walking up. A repo with a
manifest per package therefore made each package its own module root, so `import ui.parse`
inside `ui/` looked for `ui/ui/parse.helix`. **A root manifest does not fix it** (that advice
was wrong; the nested one still wins). `[workspace] members = [...]` makes the root anchor
while members stay packages.

Also: `--lint` now walks the import graph (it read only the file it was handed, so a library
was never linted by any command — an O(n²) accumulation lived in helix-ui's `nn/train.helix`
for a whole release cycle because of it), and a failed import names the anchoring directory
and what set it.

### Accumulation (ADR 0029 amendment)

An array accumulated in a **record field** is linear now. At n=160,000, startup subtracted:
**2591 ms → 36 ms**, class quadratic (27.9× per 4×) → linear (3.3×).

`ArrayData::Shared` is an append-only buffer with a frozen per-value length. Sharing is safe
by construction: the buffer only grows, each value freezes its own length, so a value reads
only a settled prefix and two values cannot observe each other.

**Still quadratic, measured:**

| shape | 4n/n | n=128,000 |
|---|--:|--:|
| **dict in a record field** | 16.6× | **71 seconds** — linear since; see the queue, item 1 |
| string interpolated in a record field | 10.1× | 243 ms |

`helix check --lint` was narrowed to the dict case rather than deleted.

### The durable-storage substrate (ADR 0041)

Nine verbs: `rename`, `fsync`, `sync_dir`, `create_new`, `file_size`, `read_at`, `write_at`,
`truncate`, `remove_dir`. A durable commit is `write` → `fsync` → `rename` → `sync_dir`.

### Kernel-held locks (ADR 0041 amendment)

`lock_file` / `try_lock_file`. A `create_new` lock file does not release when its holder
crashes; these do, because the kernel hangs them on an open descriptor. Measured both ways:
after `kill -9`, the kernel lock is free and the lock file still reports busy.

### Row windows and runtime schemas (ADR 0043)

`DataFrame.tail(n)` and `DataFrame.slice(offset, len)`, and `dataframe(dict)`.

Two field-reported blockers that were the same defect twice: the language had no verb, so
the caller had to supply a closure. `tail` is NOT sugar over `slice` — expressing it as one
needs the row count, which a lazy frame does not cheaply have. Both windows CLAMP rather
than refuse (a window off the end is how a final partial chunk reads), so the clamping rule
now reads the same in `read_at`, `read_bytes_at` and the frame window. A negative offset IS
refused, because that question is `tail`'s.

`dataframe(dict)` yields columns in SORTED name order where a record keeps the written
order — a Dict has no insertion order, so inventing one would be a claim nothing supports.

Pinned by two corpus programs, which get `dfdiff` (both backends), `vmparity` (three
engines) and a golden at once. Both backends and all three engines were verified to agree
BEFORE the golden was pinned — pinning first would have recorded one backend's answer as
the language's.

### `html_escape`

One implementation, shared by the builtin and `to_html`. Scans before allocating, so text
with nothing to escape is returned unchanged rather than rebuilt four times. **Escapes the
apostrophe**, which the private copy did not — inside `<a title='...'>` an unescaped `'`
closes the attribute, so an escaper handling four of five is one you cannot rely on.
`&#39;`, not `&apos;` (the named form is undefined in HTML4). This is a `### Changed`:
`to_html` output containing `'` differs from v0.7.0.

### `Bytes` (ADR 0042)

`Value::Bytes`, ordered lexicographically by byte. `read_bytes`, `read_bytes_at`, `from_hex`,
`from_base64`, `"…".to_bytes()`, and a method surface mirroring `String`. Makes a
page-oriented **binary** store possible.

---

## The queue, roughly by value

### 1. ~~The dict cliff~~ — fixed; what remains is a constant factor

**Done.** `Dict` is a settled base plus a shared append-only log (`src/value.rs`), the
"pending-inserts log" candidate below this item used to describe. `insert` appends; `remove`
appends a tombstone (it used to settle the view, 9.3 s at n=32,000 → 0.15 s); reads extend a
cache shared along the chain; and the log settles into a fresh base at power-of-two lengths
once half of it is dead weight, so an overwrite-only dict is bounded by its keys rather than
its writes (687 MB → 16 MB for ten keys over 4M writes). Pinned by `dict_log_semantics` and
`dict_log_tombstones` in the corpus and by three ratio/memory tests in `tests/cli.rs`
(`a_dict_read_between_inserts_is_linear`, `a_dict_drained_in_a_fold_is_linear`,
`an_overwritten_dict_does_not_grow_with_its_writes`). The `--lint` note on a dict in a record
field is retired.

Still open, deliberately: **branching off an older view copies the map** (once per branch, not
per write). A backtracking search that inserts into a parent's dict at every level pays O(n)
per sibling — what it always paid. A persistent map (HAMT/CHAMP) is the general answer and a
much larger change to a core type; nothing measured so far needs it.

### 2. ~~Column-name positions~~ — done, [ADR 0054](adr/0054-column-name-positions.md)

A String binding wins in all nine column-name positions (shipped in v0.10.0, recorded by ADR
0054), `@name` pins the column in every one of them — `column`/`unique`/`rename` used to refuse
it, and a `with`/`agg` key can now say `{@name: e}` — and `helix check --lint` notes a
top-level String used as a bare `with`/`agg` key, the one place the binding winning is a
silent surprise (`name = "Ada"` then `P.with({name: e})` defines a column called `Ada`).

### 3. ~~String accumulation in a record field~~ — fixed on all three engines

`{s: "{a.s}x", k: a.k + 1}` in a fold, and `go({s: "{st.s}x", …}, i + 1, n)` in a recursion,
were quadratic (6.8 s and 7.5 s at n=512,000 on the VM; 7.7 s and 8.4 s on the tree-walker)
and are linear on every engine (0.14 s and 0.60 s; 0.21 s and 0.35 s): when the interpolation's head is the LAST read of the field on every path, the
compiler (and the walker's interpolation) takes that moves the string out of a uniquely held record and extends it in
place (ADR 0029, 2026-11-03 amendment). Open: other spellings (the field read twice on one
path, a non-interpolation append) still copy.

### 4. ~~Tighten two guards that let something through~~ — done

Both closed: `release.sh` compares the registry's names against the last tag (with the
syntax-addition gap noted at the top of this file), and the panic ratchet in `tests/cli.rs`
tells a dereference `*x.unwrap()` from a comment continuation `* `, and counts `RefCell`
borrows too.

### 5. Storage: what ADR 0041 still does not promise

- No `fsync` on an open handle (`fsync(path)` reopens; it cannot flush mid-write).
- No `O_DIRECT` and no defence against a device that lies about flushing.
- `Bytes` is not a dict key, has no JSON form, and cannot be a DataFrame column.

### 6. Smaller, still open

- `helix check --lint app.helix` output can be noisy now that it walks imports — the
  doc-example lint fires for every exported function in a library.

---

## Things to know before touching this

- **Gate with `bash scripts/gate.sh < /dev/null`**, never `cargo test`. A debug build's
  frames are ~25x a release build's, so a test driving the tree-walker to its 20,000-call
  limit touches 1-3 GB of stack there. Since 2026-11-03 the walker grows its stack on
  demand (`STACK_RED_ZONE`), so those tests no longer overflow in debug and CI's
  dev-profile run no longer needs `HELIX_STACK_MB=8192` — but they are still slow and
  memory-hungry there.
- **Never edit `src/` while a cargo build is running** — the result is a snapshot you cannot
  attribute. It cost one wasted 20-minute build this session.
- **`gh run view --json` reports `conclusion` as `""`, not `null`**, while a job runs. jq's
  `//` only replaces null/false, so `.conclusion // .status` prints blank and reads as
  "queued".
- **A backtick works fine in a Helix string literal** (`"a`b"`). Only `"\``" — an *escaped*
  backtick — fails. A report that says otherwise is almost certainly a shell heredoc eating
  it as command substitution.
- Adding a `Value` variant produces **no** exhaustive-match errors; every site has a
  catch-all. Probe each path by hand — dict key, JSON, operators, printing, sorting, three
  engines — rather than trusting the compiler's silence.
