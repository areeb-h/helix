# ADR 0072 — The message lint: what the view sends, held against what `update` handles

- **Status:** Accepted — implemented (`src/msglint.rs`, `helix check --lint`)
  **To be removed by [ADR 0087](0087-breaking-now.md) B (2026-12-05)**: with typed messages in one
  change and no string messages, the checker reports what the lint inferred; its "never sent"
  finding becomes the checker's "never constructed" note.
- **Date:** 2026-12-03
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0062](0062-made-for-agents.md): nothing fails silently; a mistake that might be
    intended is a `--lint` note, never an error.
  - [ADR 0055](0055-apps.md) and [ADR 0060](0060-the-ui-platform.md): an app is `init`,
    `update`, `view`; an event is `{msg, value}`.
  - [ADR 0061](0061-markup.md): `<button click="save">` is the record `ui.el` builds.
  - `docs/frames.md`, "Runtime hooks": the props a renderer reads as a message.
  - `docs/syntax-proposals.md` S8 (branch `claude/roadmap-1.0`); S1, tagged unions, is the
    eventual answer in the type system.

## Context

An app's messages are strings. The view names one (`ui.button("Lap", "lap")`, `click="save"`,
`ui.every(1000, "tick")`) and `update` matches it:

```helix
fn update(m, e) = match e.msg {
  "lap" => {...m, laps: [m.elapsed].concat(m.laps)},
  _ => m,
}
```

A misspelling on either side fails in silence. The view's `"lpa"` falls into `_ => m` and the
button does nothing; an arm nothing sends is dead code that reads as alive. ADR 0062 measured
this class: a mistyped `clik="save"` was one of the worst failures because it made no noise.
`clik` is now refused, being a prop no renderer reads; a misspelt *message* cannot be, because
any string is a valid message.

Tagged unions (S1) would make it a type error, but they are a language change and today's apps
are strings. The check that ships now must work on today's programs, and must never be wrong:
a lint that cries wolf teaches people to ignore lints (`lint_source`'s own rule).

## Decision

`helix check --lint` reports two findings, as notes (never an error, never a change to the exit
code), each at a `file:line` with a `help:` line:

1. **Sent, not handled.** "the view sends `kye`, but `update` has no arm for it — `update`'s
   `_ => m` drops it without a word", with "did you mean `key`?" when an arm is close. Reported
   for a string literal that reaches a message from the code the app's `view` and
   `subscriptions` reach, when `update` is one `match e.msg` whose arms this pass can read and
   whose catch-all returns the model unchanged (or there is no catch-all, and the event fails
   with "no arm matched").
2. **Handled, not sent.** "`update` handles `clear`, but nothing sends it". Reported for a
   literal arm when no live code can send its string.

### What is a message

Where the renderer reads one (`docs/frames.md`): the event props of a node — `click`,
`dblclick`, `contextmenu`, `input`, `change`, `submit`, `dismiss`, `scroll`, `keydown`, `drag`,
`reorder`, `resize`, `drop` — and its `attrs` `data-carousel` (and `data-<event>`); a timer's
`msg` (`{every, msg}`, what `ui.every` and `ui.after` build); and an environment subscription
(`{environment: msg}`). A node is a record with `tag` and `props` — what `ui.el` builds and what
markup lowers to — or a record update that sets `props` beside a spread (`ui.with_props`). The
lint knows no function by name: `ui.button` is seen to send its `msg` because its body puts it in
`{click: msg}` and `el` puts that record in a node's `props`.

### How a value is followed

The pass reads the program as loaded (every module, std.ui included, names resolved), before the
fold rewrites it. A value is a set of atoms: a literal; a literal prefix (`"open:{id}"`);
*dynamic*; or *parameter `i` of function `f`, then a path of fields and elements*. It follows:

- literals, `if`, `match`, `??`, `let`/`do`, record and array literals and record updates
  (a later field overrides a spread, as at run time), `.field`, `[i]`, `.get("k")`, `first`,
  `last`, `concat` and the element-keeping methods (`filter`, `take`, `sort`, …), and a lambda's
  parameter over the elements of the array a `map`/`filter`/… is called on;
- a call of a user function, by projecting its body with its parameters bound to the arguments
  (so `el(…).props.click` is the `click` of the record passed to `el`);
- a parameter, by resolving it at every *live* call site of its function. A function used as a
  value — passed, stored or named in a record (`update: update`) — has callers this pass cannot
  see, so its parameters are dynamic. A method call that may fall back to a user function
  (`x.f(a)`, ADR 0045) counts as a call of it with the receiver first.

Anything else is dynamic: a field of the model, a call of a builtin, an interpolation that
starts with a hole. Recursion (in calls, parameters or globals) contributes nothing to the
result being computed and is not memoised; a budget of 400,000 steps, if reached, makes the
pass report nothing.

*Live* code is what the top-level statements, `main` and `test_*` reach through calls and
references. A sender in a library function nobody calls sends nothing.

### When it stays silent

The requirement is no false positives, so each finding needs proof:

- **Sent, not handled** needs a literal from the app's own view or subscriptions (a second app
  in the same program is not this one's), at an event prop or a timer (not merely any prop), and
  an `update` whose every arm it can read: string literals and or-patterns of them, a guard of
  the one form `x if x.starts_with("lit")` (it handles what starts with `lit`), and a catch-all.
  Any other pattern or guard, or a catch-all that does anything but return the model
  (`_ => more(m, e)` forwards to code this pass does not follow), silences it for every
  message. An `update` that is not `match e.msg` directly (after `let`/`do` bindings) is not
  read at all.
- **Handled, not sent** needs all of: no live message position anywhere in the program is
  dynamic (one `click: m.next` and nothing is dead, because `m.next` could be anything); no
  prefix sent is a prefix of the arm; no live position sends it — counting every prop of a node
  but the ones that are never a message (`class`, `id`, `key`, `value`, `style`, `aria`, …) and
  every `data-` attribute, so a renderer's prop this pass does not know still counts; and the
  string is written nowhere else in the program's own (non-std) source, as a literal or as an
  interpolation whose literal pieces all occur in it. The last rule is the backstop: a message
  sent through a shape this pass does not model (a native renderer's own prop, a record the app
  hands a library) is still written somewhere.

A message the app means to drop is said with an arm: `"noop" => m`. The two example apps that
relied on `_ => m` for one (`files`, `gallery`) now do.

## Consequences

- `tests/lint/` holds a planted typo (both findings: the sender and the arm it misses), a planted
  dead arm, and two programs that must stay silent (messages from the model, a prefix guard, a
  menu's items, a forwarding catch-all). `the_message_lint_finds_a_typo_and_a_dead_arm_and_nothing_else`
  holds the lint to them, and to silence on every example app and every corpus program that uses
  std.ui. The rust-mobile template, its gallery and tests are silent too (checked by hand; the
  typo planted in a copy of the template is found through `rm.button`).
- The pass loads the program a second time (only with `--lint`), because `helix check` hands
  back the folded program, in which specialisation has cloned functions for their call sites.
- Messages sent from data — a menu built from a file, `click: item.msg` with `item` from the
  model — make the second finding silent for the whole program. That is most of its reach given
  up for soundness; S1's tagged unions are the complete answer.
- **Not covered:** a message composed by string functions (`"OPEN".lower()`) at a prop the pass
  does not know as a node's (a record shape of a third-party renderer that is not a node), and a
  message passed through a library function that reaches the view by a value call
  (`(rec.render)(x)`) rather than a call. The first is the residual risk of the second finding;
  the backstop covers it whenever the string is written as a literal.

## Rejected

- **Direct props only** (`click: "save"` written in the app). Almost every message reaches a prop
  through a wrapper (`ui.button`, `rm.row`), so the first finding would miss most typos and the
  second would report every arm whose sender is a wrapper — wrong on every app.
- **A table of std.ui's wrappers and which parameter is the message.** It would go stale with
  every component and know nothing of an app's own wrappers or of `rm`; following bodies
  handles all three.
- **An error.** A swallowed message can be intended (`"noop"`), and a dead arm can be a test's;
  ADR 0062's third level is the right one.
