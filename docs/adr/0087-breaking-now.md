# ADR 0087 — Breaking now: the language as we would start it

- **Status:** Accepted (design). Decided on the user's direction, 2026-12-05: there is no
  compatibility to keep, and nothing may make a program slower or its start-up longer.
- **Date:** 2026-12-05
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0080](0080-declared-types.md)–[0086](0086-typed-data.md): the typed-language and
    connected-design set. This ADR removes their staging and revises
    [0082](0082-typed-messages-and-components.md) (one change, no string messages),
    [0083](0083-strict-typing.md) (strict everywhere, no edition),
    [0085](0085-checked-failures.md) (`try` for errors only), [0084](0084-contracts.md) (`Decimal`
    under `Money`) and [0086](0086-typed-data.md) (the database as a capability).
  - [ADR 0071](0071-host-requests.md): host requests as keyed requests derived from the model,
    built and reverted for its start-up cost (`12132fe`; the work is on `claude/host-requests` at
    `a3a029a`). Section D extends it to every effect an app performs.
  - [ADR 0074](https://github.com/areeb-h/helix/blob/claude/budgets/docs/adr/0074-interruption-and-budgets.md)
    (branch `claude/budgets`): the stop wire, per runtime. Section D's tasks use it.
  - [ADR 0079](0079-performance-gates-in-ci.md): the gates every cost below is held to (fail at
    3× each group's measured noise, never under 0.05%; only a correctness or security fix lets a
    number go up).
  - [ADR 0088](0088-engines.md): the engines' roles; the VM is the only engine on phones.
  - [ADR 0076](https://github.com/areeb-h/helix/blob/claude/std-compiled/docs/adr/0076-std-front-end-once.md)
    (branch `claude/std-compiled`): where start-up goes, and the cut that does std's half of the
    front end once.
  - [ADR 0004](0004-functions-errors-mutability.md) (`try`), [ADR 0021](0021-capability-sandbox.md)
    (capabilities), [ADR 0062](0062-made-for-agents.md) (one way),
    [ADR 0068](0068-written-by-agents-verified-by-people.md) (`helix fix`, `helix review`, scoped
    grants), [ADR 0072](0072-the-message-lint.md) (the message lint).
  - Evidence: [`breaking-corpus.py`](../research/breaking-corpus.py) (every number below marked
    "corpus" comes from one run of it), `bench/embed/RESULTS.md`, and the
    [types corpus study](../research/2026-12-types-corpus.md).

## Context

**The new fact.** Helix has one user and nothing in production. ADRs 0080–0086 were written as
if it had many: 0082 moves messages in six stages so that "untyped apps are never asked to move";
0083 reaches strict typing through `## strict`, then an edition with `## loose`; 0085 enforces a
builtin's failures only in strict modules, and keeps `try` catching failures because 35 sites
read its record. Every stage exists to protect a program that has no one to protect it, and each
one costs: two checker behaviours to build and test, two spellings in the docs and in agents'
habits, tools that exist only to migrate (`helix migrate messages`), and a long period in which
a mistake is caught in one module and not the next.

So the question for each piece is the one a new language would ask: *what is right*, and how is
everything that exists rewritten to it, once, in the change that makes it right.

**The performance rule is absolute.** Nothing may make a program slower or its start-up longer.
Each change below states its run-time and check-time cost and the ADR 0079 gate that proves it;
where a change needs room it says where the room comes from and what must land first.

**What a breaking change must rewrite** (corpus: every `*.helix` in both repositories, and every
recorded session):

| | std | examples | tests, bench, docs | rust-mobile `ui/`, starter | rust-mobile tests, spike | All |
|---|---:|---:|---:|---:|---:|---:|
| files | 2 | 70 | 231 | 5 | 8 | **316** |
| lines | 4,510 | 5,183 | 6,763 | 1,385 | 565 | **18,406** |

Plus 416 recorded events in 12 `.jsonl` files (bench, tests, rust-mobile's replay corpus and
device recordings), 1,086 function definitions of which 231 are exported, and rust-mobile's
`AGENTS.md`, which teaches every agent that writes an app.

## Decision

**The rule for every change below.** It lands as one change that rewrites every user: std,
every example, test, benchmark, runnable doc and AGENTS.md in Helix; rust-mobile's `rm`, gallery, starter,
tests, spike and `AGENTS.md` in the paired rust-mobile commit that moves its Helix pin. No
editions, no module pragmas, no loose mode, no deprecation period, no shims, and no migration
tool that ships. Where a script is cheaper than hand edits it is a throwaway in the commit; where
a tool is worth keeping (`helix fix --types`) it is kept because people and agents will use it on
new code, not to migrate.

### A. Strict from the start

Every module is strict: [ADR 0083](0083-strict-typing.md) §1–§4 apply to every module, every
script and std. There is no `## strict`, no `## loose`, no `strict = true` and no edition.

- Every expression has a type the checker knows; `Any` exists only where it is written, and
  `helix review` lists each one a change adds.
- Types are written at the edges (exported functions, an app's `Model` and `Msg`, data from
  outside) and inferred inside (0083 §2). A one-file script with no exported functions writes
  types only where it decodes data, because that is its only edge.
- **The corpus is rewritten once by `helix fix --types`** (the tool 0083 called `--strict`): it
  writes each exported function's signature from the strict checker's inferred types and each
  file-read frame's schema from the file's header, and leaves an error at each place inference
  has no answer. It is built rather than writing 231 exported signatures across 316 files by
  hand because it is mostly three parts that must exist anyway: the strict inference, the type
  printer that diagnostics and the language server's hover use, and `helix fix`'s edit applier
  (ADR 0068). It stays afterwards as the way a person or an agent adds types to new code. What a
  person must choose is written by hand: the 8 apps' `Msg` unions (189 messages), payload types,
  and `decode` targets.

**Cost.** Run time: zero; strictness adds no operation (ADR 0080's bytecode-identity test, run
across the rewrite: every example's bytecode before `helix fix --types` equals its bytecode after).
Check time: a stopwatch start today is 156.5 M instructions, and 116.0 M of its 125.8 M front end
is std's (`import std.ui` and `print(1)` alone cost 116.0 M; ADR 0076's measurements at
`12132fe`); the stopwatch's own code is about 10 M. Strict checking applies to the whole program,
so it needs room, and the room is **P** (section I): std's half of check, fold and compile done
when the binary or bundle is built, which ADR 0076 built and proved exact (identical folded trees
and bytecode over 30 std-importing programs). After P a start pays the front end of the app's own
code only, and strict checking of that code may cost what it costs as long as **every gate app's
start-up, in source mode and launched, stays at or below today's**. Gate: ADR 0079's start-up
group (`bench/embed startup`: stopwatch, clock, gallery) and a `check` group (front end of the
stopwatch, the gallery, the starter, `files` and the invoice app, with the diagnostics' hash as its
correctness check), recorded before P so the baseline is today's.

### B. Typed messages, in one change

[ADR 0082](0082-typed-messages-and-components.md) §1–§5 as written, with the string spelling
gone:

- `Message[M]` is `M`. An event prop holds a whole message (`click: Save`) or a constructor the
  renderer fills (`input: Draft`); a component's parameter is `Message[M]` or `M(P)`. A string
  where a message is expected is a type error: "messages are constructors: `Save`, not `"save"`".
  Hand-written `{msg: "save"}` records are not messages either.
- **Host-sent events become the app's own variants.** Everything an app receives comes from a
  constructor it handed over: `ui.every(1000, Tick)`, `ui.after(4000, Expire(t.id))`,
  `ui.environment(Env)`, `ui.lifecycle(Phase)`, and a request's answer (section D). std.ui declares
  the payload types: `Environment` (0082 §2), `Phase = Foreground | Background`, and
  `Answer[T, F]` (section D). No host chooses a name, so an app's exhaustive `match` on `Msg` is
  the complete list of what can happen to it.
- **The message lint goes** (ADR 0072, `src/msglint.rs`): an unknown constructor is an unknown
  name, a missing arm fails exhaustiveness, and "never constructed" is the checker's `--lint`
  note (0082 §4). Nothing is left for string-following flow analysis to do.
- **0082 §6's stages collapse into one change**: std.ui and `rm` declare their types; every app
  (the six example apps, the rm gallery, the starter, the test and spike apps) declares `Model`
  and `Msg`; `AGENTS.md` and `mobile new` teach and write only the typed form. `SESSION` lists (90
  events in 5 lists, corpus) are written as constructors. **Recorded sessions** (416 events in 12
  files) are rewritten in the same commit by a throwaway script with one name map per app, and
  checked by replay: every rewritten tape must reach the screen hashes it recorded, so the typed
  app is shown to draw exactly what the untyped one drew. A device recording the map cannot place
  is recorded again on the emulator. There is no `helix migrate messages`.
- The wire does not change shape: frame protocol v1, `{msg, value}`; the names on it become the
  constructors' (`"add"` → `"Add"`). 0082's decision 5 (events decoded against `Msg` in
  development, not in release) stands.

**Cost.** `update` costs what it costs today: the event is the same record and `match e`
compiles to today's match on `e.msg`. Two costs move into the view. (1) An event prop holds
`{msg: "Add"}` where it held `"add"`, so `src/view.rs` reads one field where it read text; a
nullary constructor is a constant folded once, so it allocates nothing. (2) A message with a
payload (`Open(x.id)`) is a two-field record built at each render, where today the payload rides
in the props record's `value`: one allocation per payload-carrying node per view. The budget is
that no event of any gate app costs more instructions or allocations than today. The room is in
the same code: `view::parse` looks up each of the renderer's props by name in every node's props
record (`Props::get`, 8.1 M self of the gallery's 57.8 M tab switch, `bench/embed/RESULTS.md`
§2); reading a node's props in one pass over its record lands with B or before it. Gate:
`bench/embed` events (stopwatch, gallery tab switch, and the starter's list, added before B)
for instructions and DHAT blocks, with frames byte-identical but for message names. Check time:
std.ui's and `rm`'s declarations are in std's half after P, so no start pays for them (0082's
decision 1, a separate module for typed apps, is no longer needed).

### C. `missing` becomes `T?`, and a comparison is always a Bool

1. `T?` is `T | Missing`; `Missing` is the type of the one value `missing`. The run-time value
   is unchanged (`Value::Missing`).
2. A `T?` is used as a `T` only after it is narrowed: `x ?? d`; `match x { missing => …, v => … }`;
   `if x.is_missing() then … else …` and `if not x.is_missing() then …`, which narrow `x` in the
   branch where it is present. Arithmetic, ordering (`<`, `<=`, `>`, `>=`), field reads, method
   calls and passing it where a `T` is expected are check errors: "`plan` may be missing: give a
   default (`m.plan ?? "free"`) or test it first".
3. **Equality is total.** `==` and `!=` accept a `T?` and always give a Bool: `missing ==
   missing` is true, `missing == 1` is false. This refines the direction that `T?` be unwrapped
   before any comparison: equality with a value that may be absent has one right answer, and
   asking for `(m.plan ?? "") == "pro"` adds a default whose only job is to make `==` two-valued
   (the corpus has 6 such guards, and AGENTS.md teaches the idiom only because of three-valued
   equality). Kotlin, Swift, C# and TypeScript allow `==` on optionals and refuse ordering; so does
   Helix. Ordering has no answer for `missing` and stays refused.
4. **At run time a comparison gives a Bool.** Deep equality loses its third state (`eq3`,
   `src/interp/ops.rs:833`, which today makes `[1, missing] == [1, missing]` be `missing`).
   Ordering, arithmetic and `if` on `missing`, reachable only through a value written `Any`,
   raise, as `if` on a missing condition raises today. Three-valued logic leaves scalar
   expressions.
5. **Record fields.** `f?: T` reads as `T?`; absent and missing are one thing, as today
   (`{a: missing}.get("a")` and `{}.get("a")` are both `missing`). A required field is never
   missing; building a record without it is a check error (ADR 0080 §3).
6. **JSON.** std declares `type Json = Missing | Bool | Int | Float | String | Array[Json] |
   Dict[String, Json]`: JSON's null *is* `missing`, which is what `parse_json` already gives and
   `to_json` already writes. `decode` accepts null or absence for an `f?` and reports `required`
   for a required field (ADR 0084 §4).
7. **DataFrames and query plans keep SQL's null semantics.** A nullable column is typed `T?` in
   its schema (S15: `age: Int?`); a column expression over it gives `T?` cells; `filter` keeps
   the rows whose condition is true (nulls drop out); aggregates skip nulls. Three-valued logic
   lives in column expressions (ADR 0052) and plans (ADR 0086), which are query languages
   declared as such, with their own column types. An `Array[T?]` refuses `.sort()` (`Missing` is
   not `Comparable`; today `[3, missing, 1].sort()` fails at run time), and the statistics
   methods (`mean`, `sum`) keep skipping missing elements, as documented.

**What changes in the corpus.** `.is_missing()` (226) and `??` (110) stay: they are the
narrowing. The 482 `missing` literals are values of a `T?`. Of 1,834 comparisons, 28 visibly
compare something that may be missing (7 on `.get(…)` in std.ui, which typed props remove; 16 on
`e.value`, which B types; 5 on a field the same file defaults elsewhere); the strict checker
finds the rest (A). Because C changes what some comparisons *mean*, the sites are listed by
execution, not guessed: before C lands, a build that is never shipped counts every comparison
that returns `missing` while every test suite, example and replay runs, and each site it lists is
rewritten by hand in the C change.

**Cost.** The comparison fast paths (Int, Float, String) are untouched; the `missing` branch was
already off them, and now returns a Bool instead of `Missing`. Deep equality walks two states
instead of three. Programs get faster where a `??` existed only to make a comparison two-valued.
Gate: ADR 0079's `bench/general` (comparison-heavy kernels) at or below baseline; the new
semantics pinned by three-engine corpus tests. Check time: narrowing exists already (ADR 0080 §4,
0081 §4); the rule adds one check per comparison and arithmetic operand, inside the `check`
group's budget.

### D. `update` is pure; effects are requests derived from the model

**Chosen: (ii), keyed requests derived from the model** ([ADR 0071](0071-host-requests.md) D1–D9,
as written and as built at `a3a029a`), extended from device kinds to every effect an app performs
after it starts:

- `fs.save(path, value, Unsaved)` keeps a file equal to a value. The runtime writes it when the
  value differs from the previous round's (an unchanged model field is the same reference, so the
  test is a pointer comparison first), after the round's frame is handed over. A newer value
  while a write is in flight is written after it: saves coalesce and are never cancelled half
  written. The first round sets the baseline and writes nothing. `Unsaved` is sent only if a write
  fails.
- `fs.read(path, Got)`, `fs.list(dir, Listed)`, `net.get(url, Got)` and the other one-shot kinds:
  keyed (by default, the kind and its arguments), sent once, cancelled when the key disappears.
- `task(f, args, Done)`: milestone 1's background task, as a request kind (below).
- The device kinds of 0071 (camera, notifications, clipboard, share, …).

A request is built from a capability (section E): `fs.save(…)` is a method of the app's `Fs`.
Its answer arrives as the app's own variant carrying `Answer[T, F] = Done(T) | Failed(F) |
Crashed(String) | Cancelled | Denied(rationale: Bool) | Blocked | Refused | Unsupported`, 0071
D2's statuses as a union, where `F` is the kind's failure set (ADR 0085) and `Crashed` is a task
that raised or hit a limit.

`update` is `(Model, Msg) -> Model` and is given no capability, so it cannot perform an effect:
its purity is a fact of its type (section E), not a convention. `init` is given the app's
capabilities and may read: it runs once, at start, and its effects are taped as they are today.

**Local kinds settle in the same round.** A file kind is answered before the round's view is
built, so a tap that opens a folder draws once, with the listing, as it does today. Network,
device and task kinds answer in a later round, and the screen shows the waiting state the model
holds (`Load[T, E]`, ADR 0082's amendment).

**Why (ii), by evidence:**

| | (i) `update` returns `(Model, Tasks[Msg])` | (ii) keyed requests derived from the model |
|---|---|---|
| Replay | answers are events, taped | the same, and the request list is a function of the model, so a replay can also check that the app asked for the same things |
| Cancellation | the model keeps task handles and `update` returns a cancel | a key that disappears is cancelled (0071 D1): leaving a folder cancels its listing with no code |
| Process death | a task fired from `update` is lost if the process ends before it is answered (0071's reason for rejecting Elm's commands) | the requests are restored with the model, and the host passes in-flight keys back (0071 D3, built and tested in `tests/embed_requests.rs`) |
| The starter's save-on-change | each of the 3 arms that change items returns a write; the other 10 return `(m, [])` | one line, `requests: (m) => [fs.save(FILE, m.items, Unsaved)]`; the `saved` wrapper and its 3 calls go |
| Per-event cost for every app | every `update` returns a pair: an allocation per event for every app, unless elided by special-casing | an app without requests runs the loop it runs today, chosen once at start (0071 D9: measured at 0.1–2% *fewer* instructions per event, layout noise, same frame bytes) |
| App code that changes | every `update` (8 updates, 189 arms) changes type | only apps that perform effects after start |
| Built | no | yes (`a3a029a`), reverted only for start-up |

**Which apps change** (`helix effects` on every app in both repositories): the stopwatch,
explorer, orbit, design-lab, the gallery, the rm gallery, the benchmark clock and the UI test apps
have a pure `update`. Two do not: the starter (`update → add → saved → write_to`, 3 arms) and `files` (27 of its functions hold
authority, 9 call it directly: directory listings, previews, file information on navigation;
`mkdir`, rename, trash on commands). The three copies of the `inputs` test app perform every
effect in `update` on purpose, to test effect taping; they are rewritten to test requests.

**Cost.** Per event: an app without requests runs today's loop (gate: `bench/embed` events,
unchanged). For an action that performs a file kind, the round runs `update` once more before the
view: a whole `update` costs 9,902 instructions on the stopwatch and 5,261 on a gallery tab switch
(`bench/embed/RESULTS.md` §2), and the file work is the same native work `update` does today. The
room: the starter's write leaves the input-to-frame path (it is written after the frame is handed
over, so `to_json` of the items and the write no longer delay the frame); `files` lists a folder
with one native `fs.list` that returns each entry's kind, size and time, where today it calls
`read_dir` and then a `try file_info(…)` per entry from Helix. Budget: no action of any gate app
costs more instructions to its frame than today; `bench/embed` gains the starter's add, done and
delete and `files`' open-folder and preview events, recorded before D. Start-up: 0071 cost the
stopwatch +31.2 M (+19.9%) because std.ui's new code was folded, compiled and checked at every
start; after P it is in std's half and costs nothing at start (gate: `bench/embed startup`). **D
lands after P.**

**What milestone 1's background tasks need, given (ii).** A task is the request kind
`task(f, args, Done)`, so it needs no second API:

- `f` is a top-level function, named (it crosses to another runtime by module and name, as a
  bundle names it), and `args` are plain data copied as frames are; a capability is passed as an
  argument and checked against the app's grants.
- Each running task has its own worker runtime, so ADR 0074's wire, which is per runtime and is
  tripped from another thread, stops one task without touching the app; a deadline is `within`'s.
  A key that disappears trips that worker's wire.
- At most N tasks run at once per app (N from the host, by default one fewer than the cores); the
  rest wait in key order.
- A task that raises or hits a limit answers `Crashed(message)`; one that fails answers `Failed(f)`.
- `http_all` (web-plan W9) is several `net.get` requests.

### E. Capabilities are values

1. **Types:** `Fs`, `Net`, `Db`, `Clock`, `Random`, `Env`, `Process`. They are opaque: no literal
   makes one.
2. **The builtins that touch the world become their methods, and the ambient forms are removed:**
   `read_json(f)` → `fs.read_json(f)`, `s.write_to(f)` → `fs.write(f, s)`, `http_get(u)` →
   `net.get(u)`, `listen(p)` → `net.listen(p)`, `run(cmd)` → `process.run(cmd)`, `now()` →
   `clock.now()`, `sleep(ms)` → `clock.sleep(ms)`, `aes_keygen()` → `random.aes_key()`. A
   database is made from one: `net.database(url)` or `fs.database(path)` (ADR 0086 §1). The
   effect table in `src/capability.rs` (`effect_of`, `method_effect_of`) becomes the table of
   these methods.
3. **Not capabilities.** `print`, `emit` and `elog` (standard output holds no authority, as ADR
   0021 and `src/capability.rs` already say; 1,970 calls unchanged). Seeded randomness,
   `random(n, seed)`, `randn`, `random_int`: a function of its seed is reproducible, so it is pure
   (all 23 calls in the corpus are seeded, and unchanged). `Random` is the operating system's
   entropy only: keys and UUIDs.
4. **Where they come from.** A script's top level has each granted capability in scope by its
   name (`fs`, `net`, `clock`, `random`, `env`, `process`); a `main` takes the ones it needs as
   parameters (`fn main(fs: Fs, port: Int = 8080)`) and the runtime passes them; an app builds its
   spec from what `main` was given (`rm.app(spec(fs))`), so `init(fs)` and `requests` hold them
   and `update` does not ([the starter, typed](../types/starter.md)). A `fn` body sees its parameters and the module's constants; a capability
   may not be stored in a module-level binding, so **what a function can do is its parameter
   list**. A lambda captures what its enclosing function holds (`requests` closing over `fs`).
5. **Grants are the ceiling.** Naming a capability the grants do not include is a check error
   ("`net` is not granted: add `network` to app.toml's `grants`"), where today it is a run-time
   denial. The run-time gate stays, as a second check, at the place it checks today.
6. **Narrowing is a value.** `fs.within("data/")`, `fs.read_only()`, `net.only("api.example.com")`
   give a narrower value of the same type (ADR 0068's scoped grants, web-plan W1's host-scoped
   `net`); it carries its scope as data, and its checks are the gate's.
7. **Tools read types.** `helix effects` and `helix explain` list a function's capability
   parameters and those of the functions it is handed; `helix review` lists a change that adds
   one, as it lists authority today. The call-graph closure in `src/effects.rs` is replaced by
   reading signatures.

**Cost.** Run time: zero for unnarrowed capabilities. A root capability is a singleton fixed by
the grants, so the compiler erases a root-capability parameter and argument (strict types, A,
know every value's type, and a capability may not flow into `Any`), and a method call on one
compiles to the builtin call it is today, with today's gate check. Gate: ADR 0080's
bytecode-identity test across the E rewrite: every example's bytecode after equals before. A
narrowed capability is one value per parameter that carries it, checked where the gate checks
today: a new feature, paid only by programs that narrow. Check time: capability types are opaque
named types; static grant checks replace nothing at run time.

**What changes in the corpus.** 178 call sites become methods (corpus: 83 file reads, 46 file
writes, 27 network, 9 process, 13 clock; databases are reached only from `tests/cli.rs` today).
`helix effects` over the 71 files that hold authority finds 63 functions with authority, 30 of
which call it directly; each gains the parameter.

E depends on A (erasure needs static types) and on D (no effect is left in `update` to thread a
capability into).

### F. Failures and errors: `catch` for failures, `try` for errors only

ADR 0085 stands, with its build gate (section 10: checked failures are built only if the invoice
app, written both ways, shows them no longer than `Result` values and shorter at `map` sites).
Two changes:

1. **A builtin's failures are enforced in every module.** 0085 §6's "enforced only in strict
   modules" goes with the non-strict modules. A call that can fail is marked `?` or caught by
   `catch`; a script's top level and `main` may fail, and a failure that escapes is reported with
   its value and exit status 1 (0085 §7). The corpus's 165 failing builtin calls (the 178 of E
   minus the clock's 13) each gain a `?` or a `catch`.
2. **`try e` catches errors only**: bugs, `raise`, a failed assertion (limits still excepted, ADR
   0074). It gives `Tried[T] = {ok: true, value: T, error: Missing} | {ok: false, value: Missing,
   error: String}`. A checked failure inside `try e` must be handled inside it: `try` never turns
   a failure into data, so `Tried[T, F]` of 0085 §2 goes.

**Why the record form survives.** One way to handle a failure (ADR 0062): `catch`. But `try` does
what `catch` cannot: it contains an *error*, which is what a supervisor does. Every one of the 108
`try` sites in both repositories was read: **25 handle failures** (`files` 10: directory reads,
file information, previews; std.ui 5: request bodies, the port, the browser launch; the examples'
`parse_json` 4; the `inputs` test apps 6) and become `catch`; **83 contain errors** (std.ui 11:
the calls into an app's `update`, `view`, `subscriptions` and `theme`, and the model's
`to_json`; 3 examples teaching it; 69 engine tests in `tests/corpus` and `tests/release`) and
stay. Their 94 `.ok` and 66 `.error` reads follow their sites.

**Cost.** None: `catch` is a `try` handler followed by a `match` (0085 §8); `try` is unchanged.

### G. `Decimal`, built in

1. An exact decimal number: a 64-bit integer coefficient and a scale of 0 to 18. The literal is
   `12.50d` (its scale is the digits written: 2). This takes S7's `d` suffix, which proposed a
   `Rational`; exact fractions stay `rational(a, b)`.
2. `+`, `-` and `*` are exact (a product's scale is the sum of the scales); overflow is an error,
   never a wrap. `/` between Decimals is a check error that names the fix: "say the scale and the
   rounding: `a.div(b, 2, "half_even")`". `round(d, scale, mode)` with `mode: "half_even" |
   "half_up" | "down" | "up" | "floor" | "ceiling"`. An `Int` is a Decimal of scale 0; a `Float`
   does not mix with one silently (`to_float(d)`, `decimal(f, 2, "half_even")`).
3. `Comparable`, `Numeric` and `Hashable` (ADR 0083 §4): `1.50d == 1.5d`, and they hash alike.
4. It prints its digits (`12.50`). JSON writes a number with exactly those digits, and `decode`
   reads a JSON number's text straight into a Decimal, never through a Float (the fused parse of
   ADR 0084's costs). PostgreSQL `numeric` and SQLite text or integer columns map to it (ADR
   0086's schema check).
5. **`Money[C]` stays in `std.money`, on top** (ADR 0084 §3): `{minor: Int, currency: C}`, exact
   and cheapest to add; `money.of(12.50d, MVR)` fails `Invalid` when the scale is finer than the
   currency's minor unit; `m.amount()` is a Decimal; `Rate[A, B]` holds a Decimal; `convert`
   multiplies exactly and rounds half-even to `B`'s minor unit, once.

**Cost.** `Value` stays 16 bytes: `Decimal { scale: u8, coefficient: i64 }` fits beside the tag,
which `src/value.rs:1159` asserts (`size_of::<Value>() <= 16`), so a Decimal allocates nothing.
Arithmetic gains one arm after the Int and Float fast paths on each engine, never reached by a
program without a Decimal; the JIT compiles no Decimal kernel (it falls back as for any other
type it does not compile). Gate: the size assertion; `bench/general` at or below baseline; a
`bench/general/decimal` program (invoice totals and conversions) for its own cost; the Android
library's size budget (`binary-size.md`, within 30 KB). Evidence: the corpus has almost no money
code (25 money-named fields, 24 `:.2f` formats, one `round(x, 2)`); the case is the flagship,
where every amount, rate and tax is one, and a Rational (S7) would allocate per value and has no
rounding rule.

### H. What does not change, and why

- **Leading-dot line continuation** (`src/lexer.rs:1083`). 51 lines in 11 files start with
  `.method`: query and method chains, and ADR 0086's plans are written that way. `.Variant`
  stays rejected (ADR 0083 §6).
- **Surface syntax**: `x = 1`, `fn f(x) = e`, `do { }`, `(x) => e`. Nothing in A–G needs them to
  change; types fit into them (`fn f(x: Int) -> Int = e`), and they are what the corpus, AGENTS.md
  and agents' habits are written in. Changing them would rewrite every line for no check gained.
- **The three engines**: one answer on all three, the tree-walker as the reference (road-to-1.0,
  principle 4).
- **The frame protocol.** B changes names on the wire, not its shape. D needs 0071's `requests`
  field, which docs/frames.md's own rule makes a compatible addition within version 1 (0071 as
  implemented: revision 1.1, `v` stays 1, existing frames byte-identical). rust-mobile's native
  renderer changes for D's device kinds only.
- Also kept: `raise` for errors, structural types (ADR 0080), records with symbol keys,
  reference-counted values.

### I. Order of work

Milestone 3 becomes **the typed language**: A–G, each landing with all its users rewritten. Each
step keeps main green and every gate at or below its baseline; rust-mobile moves its pin in the
paired commit.

| Step | What lands | Needs | Done when |
|---|---|---|---|
| **P** | std's half of check, fold and compile done when the binary is built (ADR 0076's cut, built and proved exact on `claude/std-compiled`; the first part of milestone 5's bundles, pulled forward); props read in one pass in `view::parse` | — | the stopwatch's start falls by about std's 116 M with frames byte-identical; the gallery's tab switch falls |
| **L** | the language core of ADRs 0080–0081: declarations, constructors, `T?`, exhaustive `match`, `decode` | P | every program checks and runs as before; declared code is checked |
| **C** | `T?` narrowing; total equality; three-valued logic only in frames and plans; the listed sites rewritten | L | the instrumented run lists no comparison returning `missing` |
| **G** | `Decimal` | L | std.money and the invoice plan use it |
| **F** | `try` for errors only; `catch`, `?`, `fails`; builtin failures enforced | L, 0085's comparison | 25 `try` sites are `catch`; every failing builtin call is marked |
| **B** | typed messages, all apps, tapes and `SESSION`s; the lint removed | L, P | every rewritten tape replays to its recorded screens |
| **D** | requests for every effect after start; `files`, the starter and `inputs` rewritten | B (answers are variants), P (start-up) | no `update` in either repository holds authority |
| **A** | strict everywhere, by `helix fix --types` | B, C, D, F (the edges are already typed) | no module has an `Unknown`; the `check` group at or below baseline |
| **E** | capabilities as values; ambient builtins removed | A (erasure), D | bytecode identical across the rewrite; `helix effects` reads signatures |

C comes before A so that strictness is introduced over the final rule for `missing`, not changed
under it; B and D come before A so that `helix fix --types` writes the corpus's signatures once,
over typed messages and pure `update`s; E comes last because its zero cost depends on A. Milestone
3b (contracts, typed data, `std.web`) builds on all of it.

**What this cycle does now, so that nothing is done twice:**

- **Runtime interruption** (ADR 0074, built): keep the wire per runtime, trippable from another
  thread. D's tasks run one worker runtime each and are stopped through it. Memory limits (next):
  a quota per runtime, so a task has its own.
- **The compatibility suite**: scenarios speak in taps, typed text and what is on screen (labels,
  focus, selection, layout), never in message names, model fields or `{msg: …}` events, so B, C
  and D rewrite none of them; a scenario drives a built app, not its source.
- **The minimal language server** (ADR 0078): built on the checker's interface (type at a
  position, definitions, the diagnostics list) and printing types with the printer `helix fix
  --types` will use; nothing in it depends on `Unknown` being accepted or on a module mode;
  completion of messages comes from a union's constructors, not from string literals the lint
  followed.
- **ADR 0079's gates**: add now the groups A–G are held to, so their baselines are today's: the
  front end per gate app (check, fold and compile separately), the starter's and `files`' events
  in `bench/embed`, allocations per event.
- **P** moves into this cycle as the first item of the typed language.

## Costs and gates

| Change | Run time | Check time / start-up | Gate (ADR 0079) |
|---|---|---|---|
| P | none | stopwatch start −116 M at most (std's half) | `bench/embed startup`, frames byte-identical |
| A | zero | strict check of the app's own code, paid from P; every start at or below today's | `check` group; start-up group; bytecode identity across `helix fix --types` |
| B | `update` unchanged; one field read per event prop; one record per payload-carrying node, paid from the props pass | std's declarations in std's half | `bench/embed` events: instructions and DHAT blocks |
| C | comparisons unchanged or cheaper; deep equality two-state | one check per comparison operand | `bench/general`; three-engine semantics tests |
| D | apps without requests: today's loop; file actions: one more `update` (≤ 10 K), paid by moving the write after the frame and listing natively | std.ui's request code in std's half | `bench/embed` starter and `files` events; start-up group |
| E | zero (root capabilities erased); narrowed: one value | opaque types | bytecode identity across the rewrite |
| F | zero (`catch` is a handler and a `match`) | failure sets inferred inside | `bench/general/failures` (0085) |
| G | zero for programs without Decimal; no allocation | one more numeric type | size assertion; `bench/general/decimal`; binary size |

## Decisions overturned or refined

| Was | Now | Why |
|---|---|---|
| 0082 §6: six stages; `Message[M] = M \| M.msg`; `helix migrate messages`; "untyped apps are never asked to move"; decision 1 (std.ui's types in a separate module if they cost start-up) | one change; `Message[M] = M`; a throwaway script checked by replay; every app moves; std.ui's types in std's half after P | no compatibility to keep; P makes std's declarations free at start |
| 0083 §5: opt-in, `## strict`, edition 2, `## loose`; decision 1 (scripts opt out with `## loose`); "strict everywhere at once" rejected | strict everywhere, from the change that brings it | that rejection's only reason was compatibility |
| 0083 costs: strict waits for milestone 5's front-end savings | it waits for P, the largest of them, pulled forward | the same rule, sooner |
| 0085 §2: `try` turns failures into `Tried[T, F]`; §6: builtin failures enforced only in strict modules | `try` contains errors only; failures enforced everywhere | one way to handle a failure (ADR 0062); no non-strict modules |
| 0071: device kinds; returns with milestone 5's bundles | every effect after start; lands after P | D |
| ADR 0072: the message lint | removed in B | typed messages check what it inferred |
| S7: `19.99d` is a Rational | it is a Decimal | G |
| road-to-1.0, after the six: capabilities as values; S7 | milestone 3 | E, G |
| The direction for C: unwrap a `T?` before any comparison | equality total on `T?`; ordering needs it unwrapped | C.3 |
| The direction for E: random as a capability | only the operating system's entropy; seeded random is pure | all 23 corpus calls are seeded |
| 0086: `database(url, mode)` | `net.database(url)`, `fs.database(path)` | E |

## Rejected alternatives

- **(i) `update` returning `(Model, Tasks[Msg])`**, Elm's commands (section D's table): an
  allocation per event for every app, every `update` rewritten, and tasks lost with the process.
- **Keeping any staging** (an edition, `## loose` for scripts, string messages beside
  constructors): each is a second behaviour to build, document and teach, for programs that do not
  exist.
- **`helix migrate messages` as a shipped tool**: it would be used once; a script in the commit
  and a replay check do the same job.
- **Effect rows in function types** (Koka's `-> T with fs`): a capability parameter says the same
  in the type the language already has, and needs no inference of effect variables.
- **A 128-bit Decimal**: it does not fit a 16-byte `Value`, so every Decimal would allocate;
  64 bits with a scale cover money to 10¹⁶ minor units.
- **Rational for money (S7 as proposed)**: an allocation per value (`Rc<BigRational>`), unbounded
  growth through a computation, and no rounding rule, which money needs at every conversion.

## Risks

1. **P is the precondition of A, B and D.** If it yields less than measured, those wait. ADR
   0076 built its cut and proved it exact, and the 116 M is measured on main at `12132fe`.
2. **The rewrites are large** (316 files, 18,406 lines, two repositories). Each step's guard is
   that outputs, frames and replayed screens are identical, except where the change means a
   different answer (C's comparisons, listed by execution); each step is revertible on its own.
3. **D blocks the loop on a slow disk** as today's `update` does (local kinds settle in the
   round); network kinds change what a person sees (a waiting state the app must draw).
4. **B's payload records** must be paid from the props pass; if that room does not materialise, B
   waits.
5. **E's erasure needs A.** If some std.ui code cannot be typed strictly without `Any`,
   capabilities that would flow through it are refused until it is.
6. **rust-mobile's device recordings** may hold events the name map cannot place; they are
   recorded again.
7. **Found while measuring, not decided here:** `Int` arithmetic wraps on overflow, silently
   (`9223372036854775807 + 1` is `-9223372036854775808`, exit 0). It is a decision on record
   (`docs/integer-semantics.md`: as C, Rust in release, Go and NumPy), taken when compatibility
   and speed were the measures. By this ADR's question, *what is right*, a wrong answer with no
   error is the kind of thing C removes for comparisons, and it is the next breaking change to
   examine; a checked add costs an overflow branch per operation on three engines and inside JIT
   kernels, so it needs its own measurement under the rule before anything is decided.

## Consequences

- An app's model, messages, effects and authority are all in its types: `update` cannot perform
  an effect, a function cannot reach what its parameters do not give it, and a host event is a
  variant the app named.
- There is one way to write each thing, and AGENTS.md teaches only it.
- The checker gets simpler in one direction (no permissive mode, no module modes, no lint) and
  stricter in the other.
- Milestone 3 is larger, and it starts with P.
