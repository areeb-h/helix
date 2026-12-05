# ADR 0082 — Typed messages and components: `update(m, e: Msg)`, `rm.button("Save", Save)`, and the way there

- **Status:** Accepted (design; built in milestone 3, Types people can declare)
- **Date:** 2026-12-04
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0080](0080-declared-types.md) and [ADR 0081](0081-exhaustive-match.md): the type
    language and the `match` checks this ADR applies (the set 0080–0082).
  - [ADR 0055](0055-apps.md), [ADR 0060](0060-the-ui-platform.md): an app is `init`, `update`,
    `view`; an event is `{msg, value}`.
  - [ADR 0069](0069-an-embeddable-runtime.md) and `docs/frames.md`: frame protocol v1, the wire
    a renderer reads; it does not change.
  - [ADR 0072](0072-the-message-lint.md): the message lint, subsumed for typed apps.
  - [ADR 0065](0065-rules-to-rust.md): `## rust: pub enum`, replaced by declared unions.
  - rust-mobile `ui/rm.helix`, `templates/app/app.helix`, `AGENTS.md`.

## Context

A view names a message as a string and `update` matches it. The message lint (ADR 0072) follows
strings through wrappers to prove a typo, and stays silent whenever anything is computed. The
[corpus study](../research/2026-12-types-corpus.md) found where that leaves real programs:

- **The rust-mobile starter defeats the lint.** Its `update` ends
  `_ => if rm.expires(e.msg, "expire") then … else m`, because a toast's timer can carry no payload
  and so carries the toast's id inside its name (`"expire:3"`). A catch-all that does anything but
  return the model makes the lint read no arm, so a planted `rm.button("Keep", "kep")` passes
  `check --lint`, and so does deleting the `"keep"` arm. With `_ => m` in its place the lint finds
  the typo; ADR 0072's claim that it finds the template's typo predates the toast timers.
- **Payloads are strings by accident.** `std.ui`'s stepper sends `"{value - step}"` and the
  gallery reads `to_int(e.value)`; the toast's id is sent as `"{t.id}"` and every app compares
  `"{t.id}" != e.value`. Writing `t.id != e.value` instead is never true and passes every check
  (planted; the toast is never dismissed).
- **A message and its value travel separately, so one gets lost.** `rm`'s toast passes an action's
  `msg` to its button and drops the action's `value` (`ui/rm.helix:441`), where `std.ui`'s toast
  passes both: an Undo that names what to undo arrives with `value: missing`.

The user's constraint: no separate type system for messages. Everything below is std.ui and `rm`
declaring types with ADR 0080 and an app using them.

## Decision

### 1. An app declares its messages as a union and its `update` takes one

```helix
type Msg = Add | Draft(String) | Done(String) | Open(String) | Back | Tab(Section)
         | Look(Appearance) | Env(ui.Environment) | Dismiss(Int) | Expire(Int) | AskDelete(String)
         | Keep | Delete

fn update(m: Model, e: Msg) -> Model = match e {
  Draft(s) => {...m, draft: s, error: ""},
  Add => add(m),
  …
}
```

A variant is the event the page already sends (`Draft("Buy milk")` is `{msg: "Draft", value:
"Buy milk"}`, ADR 0080 §2), so the runtime hands a typed `update` exactly what it hands an untyped
one: no conversion, no new frame field, no renderer change. The `match` is written out as today's
`match e.msg` (ADR 0080 §5), so an event costs what it costs now.

An event no arm matches — a page left open across a reload that renamed a variant — raises in
`update`, which std.ui already treats as a failed event (the model is kept and the failure
reported), where an untyped app's `_ => m` swallowed it.

### 2. std.ui declares the view's type, and `ui.app` ties the three together

std.ui exports, as ordinary declarations:

```helix
export type Node[M] = {tag: String, props: Props[M], children: Array[Node[M]], text?: String}
export type Message[M] = M | M.msg                     # a message, or its name (the old spelling)
export type Props[M] = {
  class?: String, id?: String, role?: String, key?: String | Int, value?: Any,
  click?: Message[M], dblclick?: Message[M], contextmenu?: Message[M], dismiss?: Message[M],
  input?: M(String) | M.msg, change?: M(Any) | M.msg, submit?: Message[M] | M(Dict[String, String]),
  scroll?: M(Float) | M.msg, keydown?: M(String) | M.msg, resize?: M(Float) | M.msg,
  drag?: M(Any) | M.msg, reorder?: M(Reorder) | M.msg, drop?: M(Any) | M.msg,
  aria?: Record, style?: Record, attrs?: Record, data?: Record, …               # every prop src/view.rs renders
}
export type Sub[M] = {every: Float, msg: M(Float) | M | M.msg, once?: Bool} | {environment: M(Environment) | M.msg}
export type App[Model, M] = {init: Model, update: (Model, M) -> Model, view: (Model) -> Node[M],
  subscriptions?: (Model) -> Array[Sub[M]], theme?: (Model) -> String, title?: String, ..}
export type Environment = {theme: "light" | "dark", safe_area: Insets, corner_radius: Float, ..}
export type Reorder = {key: String, from: Int, to: Int}

export fn el[M](tag: String, props: Props[M], children: Array[Node[M]]) -> Node[M] = …
export fn app[Model, M](spec: App[Model, M]) = …
```

`Props[M]` is the one place that says which event carries what: a click sends a whole message, a
text field fills a `M(String)`, a form a record of its fields, a divider a `Float`. The list is the
renderer's (`RENDERED_PROPS` in `src/view.rs`), so a unit test holds the declaration to it, as the
markup props are held today.

`ui.app(spec)` solves `Model` from `init` and `M` from `update`'s declared parameter (ADR 0080
§7), then checks `view` against `(Model) -> Node[M]` by re-typing its body with that expected
type. The expected `Node[Msg]` flows down through `el`'s children and every component's return,
so each message in the view is checked against `Msg` where it is written. An app that declares
nothing solves nothing, and checks exactly as today.

### 3. A component declares the events it emits by the type of its parameters

```helix
# rm
export fn button[M](caption: String, msg: Message[M], variant: Variant = "secondary", size: Size? = missing,
                    icon: String? = missing, value: Any = missing, disabled: Bool = false) -> ui.Node[M] = …
export fn text_input[M](id: String, label: String, value: String, msg: M(String) | M.msg, …) -> ui.Node[M] = …
export fn segmented[M, V](label: String, value: V, options: Array[(V, String)], msg: M(V) | M.msg, …) -> ui.Node[M] = …
export fn toast_timers[M](items: Array[Toast[M]], msg: M(Int) | M.msg, ms: Int = 4000) -> Array[ui.Sub[M]] = …
export type Toast[M] = {id: Int, text: String, tone?: "ok" | "bad", action?: {label: String, msg: M}}
```

- **A whole message** (`Message[M]`): `rm.button("Save", Save)`, `rm.button("Delete",
  AskDelete(x.id), "danger")`. The payload travels inside the message, so there is no separate
  `value` to forget; a `value:` given beside a message that already carries one is refused ("`AskDelete`
  already carries its value; drop `value:`").
- **A constructor the component or the renderer fills** (`M(P)`): `rm.text_input("draft", "New
  item", m.draft, Draft)`, `rm.segmented("Appearance", m.look, LOOKS, Look)`,
  `ui.every(50, Tick)`. Written bare, a payload constructor is the record `{msg: "Draft"}` (ADR 0080
  §5); the renderer sends `{msg: "Draft", value: <the text>}`, which is `Draft(<the text>)`.
  Passing `Draft` where a whole message is expected is refused ("`Draft` needs a String:
  `Draft(…)`"), and a constructor whose payload is not what the component supplies is refused
  ("`rm.text_input` fills a String, but `Copies` carries an Int").
- **Where a function is expected** (`ids.map(Open)`), the checker writes the bare constructor as
  `(v) => Open(v)`, so the Elm habit works (ADR 0062's first level). Where nothing is known (a
  parameter of an unannotated function), it stays the record, which is what an event prop needs;
  calling it then fails with "a constructor waiting for its value is not a function here: write
  `(v) => Open(v)`".
- **The old spelling still works** (`Message[M]` includes `M.msg`): `rm.button("Save", "save")` is
  a `Msg.msg`, so in a typed app a string is checked against the names of `Msg` ("`"sve"` is not a
  message of Msg; did you mean `"save"`?") and in an untyped app `M` is unsolved and nothing
  changes. A string cannot carry a typed payload, so the string spelling's `value` is unchecked;
  the constructor spelling is checked fully.
- **Lowering on the wire, zero cost for strings.** `src/view.rs` writes an event prop's text with
  `text_of`; a record there is refused today. The new branch is taken only where that refusal was:
  an event prop holding `{msg: n}` or `{msg: n, value: v}` writes `data-<event>="n"` and, for a
  `value`, `data-value` (with its `data-value-type`), refusing a `value` prop beside a message that
  carries one, and a variant with fields other than `value` ("a view sends one value; give
  `Rect` a record payload: `Rect({w, h})`"). The frame protocol does not change: the page sends
  back `{msg, value}`, as now.
- **Timers carry payloads.** `ui.every`/`ui.after` accept a whole message (`ui.after(4000,
  Expire(t.id))`) as well as a name or a `M(Float)`; a whole message fires as itself, so a toast's
  id no longer has to ride inside its timer's name, and the starter's catch-all goes. std.ui
  normalises the timer when it is created, so the per-tick path an untyped app runs is unchanged
  (the stopwatch's per-tick count in `bench/embed` is the check).

**Known limit.** Inside a component, `{click: msg, value: o[0]}` pairs a constructor with the value
the component supplies; the checker types `msg` (`M(V)`) and `o[0]` (`V`) separately, and does not
relate the `value` prop to the `click` prop. The component's signature is the promise the app is
checked against; keeping it is the component author's job, as the doc comment's "sends `msg` with
its value" is today. Checking the pairing would need either a rule special to props (refused: a
UI-only type rule) or a helper call per message-bearing node per render (`ui.send(msg, v)`, about
30 instructions each, paid by untyped apps too). Decided: the signature carries it (see "Decisions taken").

### 4. The message lint, subsumed

| ADR 0072 finding | In a typed app |
|---|---|
| "the view sends `kye`, but `update` has no arm for it" | A misspelt constructor is an unknown name (`Kye` → "did you mean `Key`?"); a string is checked against `Msg.msg`; a message of another union is refused at the prop ("this button sends a Theme, but the view's messages are Msg"). And every variant has an arm (ADR 0081), so nothing sent can be unhandled. |
| "`update` handles `clear`, but nothing sends it" | A `--lint` note from the resolution map: "`Msg.Clear` is never constructed (handled at line 40)". It stays a note: a host can send a message the program never builds (`ui.lifecycle`). |
| Silence when a message is computed, prefixed or from data | No silence: a message from the model is typed by the model's field (`next: Msg`), a menu item's by `{label: String, msg: M}`. A prefix (`"menu:{id}"`) becomes a payload (`Menu(String)`). |

The lint keeps running, unchanged, for apps with string messages; its flow analysis is not
extended. When an app declares `update(m, e: Msg)`, the lint skips it and the checker answers.

The rust-mobile starter with all of this applied, and each planted mistake with its error, is
the [starter worked example](../types/starter.md).

### 5. Typed `SESSION`s and tests

`SESSION: Array[Msg] = [Add, Draft("Buy milk"), Add, Open("1"), Done("1"), Back]` is checked like
any other value, and is the same list of records `ui.replay` replays today. `assert_eq(update(m,
Done("1")).items[0].done, true)` likewise.

### 6. Migration, staged so that nothing breaks

Each stage ships on its own, with every existing program checking and running unchanged at every
step. rust-mobile pins a Helix release, so it moves when it chooses.

| Stage | What changes | What holds it |
|---|---|---|
| **0. Language** | ADR 0080 and 0081 land: declarations, constructors, patterns, exhaustiveness, `decode`. std.ui untouched. | Byte-identical bytecode for every program in `examples/`, `tests/corpus/`, `bench/`; `bench/embed` counts unmoved; all corpus goldens on three engines. |
| **1. std.ui declares** | The types of §2 exported; `ui.app`, `el` and the message-taking components annotated generically; record messages lowered in `src/view.rs`; timers accept whole messages; the stepper and the toast send their numbers as numbers (the gallery's `to_int(e.value)` still works on an Int). | Every example app and corpus program checks and replays unchanged (untyped: `M` unsolved). Start-up instructions of the stopwatch measured before and after: the check of std.ui's annotations is paid by every app, so it must stay inside the gate's 0.1%, or the declarations move to a module only typed apps import. |
| **2a. Apps declare their strings** | An app writes `type Msg = {msg: "start"} \| {msg: "tick", value: Float} \| …` with its existing names and annotates `update(m: Model, e: Msg)`. Nothing else changes: same strings, same tapes. | Exhaustiveness, misspelt arms, payload types inside arms, and (through `Message[M]`) misspelt sent strings, now errors. |
| **2b. Apps use constructors** | `ui.button("Lap", Lap)`, `match e { Tick(t) => … }`, `SESSION` as constructors. The names on the wire change from `"lap"` to `"Lap"`. | Payloads checked at every send. Recorded sessions are rewritten by `helix migrate messages app.helix <tapes>`, which reads the name map from 2a's declaration (`"lap"` → `Lap`); the mobile shell's replay corpus in CI is re-accepted in the same commit. |
| **3. Examples** | stopwatch (5 messages), explorer (3), orbit (25), files (30), design-lab (32), gallery (54), in that order, each 2a then 2b. | `helix check` and each app's `--replay`; the agent benchmark on the typed gallery. |
| **4. rm and the starter** | `rm` annotates its components as in §3 and declares `Toast[M]`, `Row[M]`, `Screen[M]`, `TabItem[V]`, `Variant`, `Size`; `rm.toast_timers(items, Expire)` with `Expire(Int)`; the toast passes its action's message whole (the dropped `value` cannot recur). The starter adopts typed messages; `AGENTS.md` teaches `type Msg`, constructors and `decode`; `mobile new` writes the typed starter. | `mobile test` on the starter and the gallery; the planted mistakes of the corpus study each fail `mobile test` with the error ADR 0080 §8 shows. |
| **5. Rules** | `examples/rules/` declare `type Guess = Accepted \| Rejected(Int) \| Refused(Int)`, `type Step = Wait \| Download \| …`; `emit rust` reads them; `## rust: pub enum` lines are removed. | The generated Rust is byte-identical (the enum is the same); `emit rust --check` in CI. |

Untyped apps are never asked to move. The message lint covers them as it does today.

## Rationale

- Declaring `Node[M]` and `App[Model, M]` in std.ui, with ordinary generics, is Elm's `Html msg`
  without a special case: the checker knows nothing about UI, and `rm`, an app's own wrappers and a
  third-party library declare their events the same way.
- The variant encoding is the event shape, so typed and untyped apps are the same program at run
  time: no frame field, no renderer change, no conversion per event, and the recorded corpus stays
  valid until an app chooses to rename its messages.
- Payload in the message, not beside it, removes a class of bug (the dropped toast value, ids
  stringified into names) rather than checking it.

## Rejected alternatives

- **A table of std.ui's components and which parameter is the message** (ADR 0072 rejected it
  too): it goes stale and knows nothing of `rm` or an app's wrappers. Signatures do the job.
- **Constructors as function values on the wire** (the renderer calls `Draft` with the text). A
  function cannot cross to a native renderer, and VM function values do not carry their names.
- **Template constructors that are callable** (calling `{msg: "Draft"}` builds the variant). It
  would be a run-time rule on three engines for a convenience the checker gives statically.
- **Converting events into a different variant encoding in std.ui.** A cost per event for typed
  apps and two shapes for one event.
- **Keeping `value` as a separate typed parameter** (`rm.button("Delete", AskDelete, value: x.id)`
  with `AskDelete: M(String)`). It keeps the split that lost the toast's value; a whole message is
  one argument.

## Consequences

- An app's messages, model and events are checked end to end once it declares `Msg` and `Model`,
  and `mobile test` fails on each of the planted mistakes.
- std.ui's components gain signatures that `helix doc ui.button` and the language server show
  (`msg: Message[M]`), and `helix describe events` can be generated from `Props[M]`.
- The message lint becomes the path for untyped programs only, and its second finding moves into
  the checker's resolution map for typed ones.
- `helix migrate messages` is a small tool to write: a name map applied to tapes and `SESSION`
  literals.

## Decisions taken (2026-12-05)

1. **Stage 1's cost.** std.ui's type declarations stay in std.ui only if annotating it keeps every
   app's start-up within the CI gate's threshold (ADR 0079); otherwise they go in a module only
   typed apps import. Untyped apps do not pay for types they do not use, and the gate does not
   move to make room.
2. **Pairing inside components** is the component's signature's promise (the known limit of
   section 3). No `ui.send(msg, v)`: its cost would fall on every app that uses the component.
3. **Renaming on the wire** in stage 2b is done by `helix migrate messages`, which rewrites tapes
   and `SESSION` literals. An app may still stay at 2a, with its old names, for as long as it likes.
4. **An event no arm matches** in a typed app raises; there is no `unknown` handler.
5. **Incoming events are checked in development**: `mobile test`, `mobile run` and
   `helix run --replay` `decode` each incoming event to `Msg`; release builds do not, so typed
   events stay free at run time. Development and release differ only in this check, which raises
   where release would have continued with a malformed event; it would have caught rust-mobile's
   numbers sent as text before `ad89dad`.

## Amendment (2026-12-05): `Load[T, E]` and forms from contracts

Two additions from the connected-design ADRs, using only the facilities above:

- **`Load[T, E]`** joins std.ui's types (section 2):

  ```helix
  export type Load[T, E] = Loading | Ready(T) | Failed(E)
  ```

  A screen that shows the result of a request keeps a `Load` in its model and renders it with an
  exhaustive `match` (ADR 0081); `E` is the request's failure set (ADR 0085), so a failure the
  screen does not show fails checking. Apps import the variants by name
  (`import std.ui.{Loading, Ready, Failed}`) or qualify them (`ui.Ready`).

  ```helix
  fn invoices(m: Model) -> ui.Node[Msg] = match m.invoices {
    Loading => rm.skeleton(),
    Ready(page) => rm.list(page.rows.map(row), "Invoices"),
    Failed(NetworkFailure(..)) => rm.card([rm.type("body", "Offline. Pull to try again.")]),
    Failed(Timeout) => rm.card([rm.type("body", "The server took too long.")]),
  }
  ```

- **Forms read contracts** ([ADR 0084](0084-contracts.md) §4–§6): a form submits a `Form`,
  `decode` turns it into the contract's type or fails `Invalid(problems)`, `rm.limits(T.f)` gives
  a field its constraints and `problems.at("f")` its error. Labels and layout stay the app's.
