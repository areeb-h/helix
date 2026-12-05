# ADR 0082 — Typed messages and components: `update(m, e: Msg)`, `rm.button("Save", Save)`, and the way there

- **Status:** Accepted (design; built in milestone 3, the typed language). **Revised by
  [ADR 0087](0087-breaking-now.md) (2026-12-05)**: one change, no string messages, host events
  as the app's own variants, no message lint; see "Revision" at the end. Sections 2, 3, 4 and 6
  are written as revised.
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
"Buy milk"}`, ADR 0080 §2), so the runtime hands a typed `update` exactly what it hands an
`update` today: no conversion, no new frame field, no renderer change. The `match` is written out as today's
`match e.msg` (ADR 0080 §5), so an event costs what it costs now.

An event no arm matches — a page left open across a reload that renamed a variant — raises in
`update`, which std.ui already treats as a failed event (the model is kept and the failure
reported), where today's `_ => m` swallowed it.

### 2. std.ui declares the view's type, and `ui.app` ties the three together

std.ui exports, as ordinary declarations:

```helix
export type Node[M] = {tag: String, props: Props[M], children: Array[Node[M]], text?: String}
export type Message[M] = M                             # a whole message: a constructor, with its payload
export type Props[M] = {
  class?: String, id?: String, role?: String, key?: String | Int, value?: Any,
  click?: Message[M], dblclick?: Message[M], contextmenu?: Message[M], dismiss?: Message[M],
  input?: M(String), change?: M(Any), submit?: Message[M] | M(Dict[String, String]),
  scroll?: M(Float), keydown?: M(String), resize?: M(Float),
  drag?: M(Any), reorder?: M(Reorder), drop?: M(Any),
  aria?: Record, style?: Record, attrs?: Record, data?: Record, …               # every prop src/view.rs renders
}
export type Sub[M] = {every: Float, msg: M(Float) | M, once?: Bool} | {environment: M(Environment)}
                   | {lifecycle: M(Phase)}                  # host events reach update only through these
export type Phase = Foreground | Background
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
export fn text_input[M](id: String, label: String, value: String, msg: M(String), …) -> ui.Node[M] = …
export fn segmented[M, V](label: String, value: V, options: Array[(V, String)], msg: M(V), …) -> ui.Node[M] = …
export fn toast_timers[M](items: Array[Toast[M]], msg: M(Int), ms: Int = 4000) -> Array[ui.Sub[M]] = …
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
- **There is no string spelling** (ADR 0087 B): `rm.button("Save", "save")` is a type error,
  "messages are constructors: `Save`, not `"save"`", and so is a hand-written `{msg: "save"}`.
- **Lowering on the wire.** `src/view.rs` writes an event prop from its record: an event prop
  holding `{msg: n}` or `{msg: n, value: v}` writes `data-<event>="n"` and, for a
  `value`, `data-value` (with its `data-value-type`), refusing a `value` prop beside a message that
  carries one, and a variant with fields other than `value` ("a view sends one value; give
  `Rect` a record payload: `Rect({w, h})`"). The frame protocol does not change: the page sends
  back `{msg, value}`, as now.
- **Timers carry payloads.** `ui.every`/`ui.after` accept a whole message (`ui.after(4000,
  Expire(t.id))`) or a `M(Float)`; a whole message fires as itself, so a toast's id no longer
  has to ride inside its timer's name, and the starter's catch-all goes. std.ui normalises the
  timer when it is created, so the per-tick path is unchanged (the stopwatch's per-tick count in
  `bench/embed` is the check).
- **Host events are the app's own variants** (ADR 0087 B). The environment, the lifecycle and a
  request's answer (ADR 0087 D) reach `update` only through a constructor the app handed over
  (`ui.environment(Env)`, `ui.lifecycle(Life)`, `fs.read(path, Got)`); std.ui declares their
  payload types (`Environment`, `Phase`, `Answer[T, F]`). No host chooses a name, so the
  exhaustive `match` on `Msg` is everything that can happen to the app.

**Known limit.** Inside a component, `{click: msg, value: o[0]}` pairs a constructor with the value
the component supplies; the checker types `msg` (`M(V)`) and `o[0]` (`V`) separately, and does not
relate the `value` prop to the `click` prop. The component's signature is the promise the app is
checked against; keeping it is the component author's job, as the doc comment's "sends `msg` with
its value" is today. Checking the pairing would need either a rule special to props (refused: a
UI-only type rule) or a helper call per message-bearing node per render (`ui.send(msg, v)`, about
30 instructions each, paid by every app). Decided: the signature carries it (see "Decisions taken").

### 4. The message lint, subsumed

| ADR 0072 finding | In a typed app |
|---|---|
| "the view sends `kye`, but `update` has no arm for it" | A misspelt constructor is an unknown name (`Kye` → "did you mean `Key`?"); a string is checked against `Msg.msg`; a message of another union is refused at the prop ("this button sends a Theme, but the view's messages are Msg"). And every variant has an arm (ADR 0081), so nothing sent can be unhandled. |
| "`update` handles `clear`, but nothing sends it" | A `--lint` note from the resolution map: "`Msg.Clear` is never constructed (handled at line 40)". It stays a note: a host can send a message the program never builds (`ui.lifecycle`). |
| Silence when a message is computed, prefixed or from data | No silence: a message from the model is typed by the model's field (`next: Msg`), a menu item's by `{label: String, msg: M}`. A prefix (`"menu:{id}"`) becomes a payload (`Menu(String)`). |

With no string messages left, the lint (`src/msglint.rs`) is removed in the same change (ADR 0087
B); the "never constructed" note is the checker's.

The rust-mobile starter with all of this applied, and each planted mistake with its error, is
the [starter worked example](../types/starter.md).

### 5. Typed `SESSION`s and tests

`SESSION: Array[Msg] = [Add, Draft("Buy milk"), Add, Open("1"), Done("1"), Back]` is checked like
any other value, and is the same list of records `ui.replay` replays today. `assert_eq(update(m,
Done("1")).items[0].done, true)` likewise.

### 6. One change (ADR 0087)

There are no stages. Everything below lands together, with the language core of ADRs 0080–0081
and after ADR 0087's step P (std's half of the front end done when the binary is built), and
rust-mobile moves its Helix pin in the paired commit:

| Part | What changes | What holds it |
|---|---|---|
| std.ui | The types of §2 exported; `ui.app`, `el`, the components and the subscriptions annotated generically; record messages lowered in `src/view.rs`; timers take whole messages; the stepper and the toast send numbers as numbers; string messages refused. | `bench/embed` events at or below baseline in instructions and allocations (ADR 0087 B's budget, paid from the one-pass props read); std's declarations are in std's half, so no start pays for them. |
| The example apps | stopwatch (5 messages), explorer (3), orbit (25), files (30), design-lab (32), gallery (54): `Model` and `Msg` declared, constructors in the views, `match e`, `SESSION` as constructors. | `helix check`; each app's replay. |
| rm and the starter | `rm` annotates its components (§3) and declares `Toast[M]`, `Row[M]`, `Screen[M]`, `TabItem[V]`, `Variant`, `Size`; `rm.toast_timers(items, Expire)`; the toast passes its action's message whole. The starter, the rm gallery, the test and spike apps are typed; `AGENTS.md` teaches only `type Msg`, constructors and `decode`; `mobile new` writes the typed starter. | `mobile test` on the starter and the gallery; each planted mistake of the corpus study fails with the error ADR 0080 §8 shows. |
| Recordings | The 90 `SESSION` events and the 416 recorded events (12 files, both repositories) rewritten by a throwaway script with one name map per app. | Every rewritten tape replays to the screen hashes it recorded; a device recording the map cannot place is recorded again. |
| Rules | `examples/rules/` declare `type Guess = Accepted \| Rejected(Int) \| Refused(Int)`, `type Step = Wait \| Download \| …`; `emit rust` reads them; `## rust: pub enum` lines are removed. | The generated Rust is byte-identical; `emit rust --check` in CI. |
| The lint | `src/msglint.rs` and `check --lint`'s message findings removed; the "never constructed" note moves into the checker. | Its tests become checker tests of the same mistakes. |

## Rationale

- Declaring `Node[M]` and `App[Model, M]` in std.ui, with ordinary generics, is Elm's `Html msg`
  without a special case: the checker knows nothing about UI, and `rm`, an app's own wrappers and a
  third-party library declare their events the same way.
- The variant encoding is the event shape, so a typed app's events are today's records: no frame
  field, no renderer change, no conversion per event; only the names on the wire change.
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
- The message lint is removed; its second finding moves into the checker's resolution map.
- No migration tool is written: the recordings are rewritten once, in the change, and checked by
  replay.

## Decisions taken (2026-12-05)

1. *(Superseded by ADR 0087: after its step P, std's declarations cost nothing at start, so they
   stay in std.ui.)* **Stage 1's cost.** std.ui's type declarations stay in std.ui only if annotating it keeps every
   app's start-up within the CI gate's threshold (ADR 0079); otherwise they go in a module only
   typed apps import. Untyped apps do not pay for types they do not use, and the gate does not
   move to make room.
2. **Pairing inside components** is the component's signature's promise (the known limit of
   section 3). No `ui.send(msg, v)`: its cost would fall on every app that uses the component.
3. *(Superseded by ADR 0087: no stages and no `helix migrate messages`; the recordings are
   rewritten once, by a script in the change, and checked by replay.)* **Renaming on the wire** in stage 2b is done by `helix migrate messages`, which rewrites tapes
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

## Revision (2026-12-05, ADR 0087)

There is no compatibility to keep ([ADR 0087](0087-breaking-now.md)), so:

- **One change, not six stages** (section 6 as rewritten). Every app moves; none stays on strings.
- **`Message[M]` is `M`.** The string spelling, `M.msg` in props and subscriptions, and
  hand-written `{msg: …}` messages are gone (sections 2 and 3).
- **Host events are the app's own variants**: the environment, the lifecycle and request answers
  arrive through constructors the app hands over; std.ui declares `Phase` and `Answer[T, F]`.
- **The message lint is removed** (section 4).
- **No `helix migrate messages`**: a script in the change and a replay check (decision 3
  superseded). std.ui's declarations stay in std.ui (decision 1 superseded), because ADR 0087's
  step P makes them free at start.
- **Costs** are ADR 0087 B's: `update` unchanged; in the view, one field read per event prop and
  one record per payload-carrying node, paid from reading props in one pass.
