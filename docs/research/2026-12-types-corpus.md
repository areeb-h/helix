# Research — what declared types would reach in today's Helix programs (2026-12-04)

Evidence for [ADR 0080](../adr/0080-declared-types.md), [0081](../adr/0081-exhaustive-match.md)
and [0082](../adr/0082-typed-messages-and-components.md). Two parts: counts over every Helix
program that builds a UI or a record-heavy result, and mistakes planted in real programs to see
what today's checks say about them.

## 1. The corpus and the method

| Part | Files | Lines |
|---|---:|---:|
| `std/ui.helix` | 1 | 4,468 |
| `examples/apps/` (design-lab, explorer, files, gallery, orbit, stopwatch) | 6 | 2,169 |
| the rest of `examples/` (rules, statistics, api, data, …) | 64 | 3,014 |
| rust-mobile `ui/*.helix` (`rm`, its gallery, `rm_date`) | 4 | 1,269 |
| rust-mobile `templates/app/app.helix` (the starter, commit `43724d9`) | 1 | 116 |
| **All** | **76** | **11,036** |

The counts come from one run of [`types-corpus.py`](types-corpus.py) (standard library only):

```bash
python3 docs/research/types-corpus.py [--json] HELIX_ROOT RUST_MOBILE_ROOT
```

It reads Helix with a small tokenizer, not the real parser, so the counts are approximate where a
construct is ambiguous to a tokenizer (a `{` that opens a record or a block is decided by the
token after it). `tests/corpus/` is left out: its programs are written to exercise the engines,
not to be typical. A *message-taking function* is one with a parameter that reaches an event
prop or a `msg:` key, followed to a fixed point through wrappers (`rm.button` → `ui.button` →
`click:`).

## 2. Messages

| Measure | std.ui | examples/apps | other examples | rm | starter | All |
|---|---:|---:|---:|---:|---:|---:|
| `update` functions (`match e.msg`) | 0 | 6 | 0 | 1 | 1 | **8** |
| messages handled (arms) | 0 | 149 | 0 | 28 | 12 | **189** |
| … of which read `e.value` | 0 | 92 | 0 | 13 | 8 | 113 |
| … of which convert or default it (`to_int(e.value)`, `e.value ?? ""`) | 0 | 14 | 0 | 2 | 2 | 18 |
| `update`s that end in a catch-all | — | 6 | — | 1 | 1 | **8 of 8** |
| sent: a literal at a component's message parameter | 0 | 132 | 0 | 47 | 12 | 191 |
| sent: a literal at an event prop | 2 | 18 | 0 | 6 | 2 | 28 |
| sent: a literal in markup | 0 | 12 | 0 | 0 | 0 | 12 |
| sent: a literal at a `msg:` key (timers, menus, sessions) | 0 | 76 | 0 | 10 | 12 | 98 |
| sent: an interpolated name (`"expire:{id}"`, a payload in the name) | 0 | 17 | 0 | 1 | 0 | 18 |
| sent: computed (from the model, a parameter, data) | 62 | 22 | 3 | 35 | 1 | 123 |

Messages per `update`: design-lab 32, explorer 3, files 30, gallery 54, orbit 25, stopwatch 5,
rm gallery 28, starter 12. Message-taking functions: **50** (std.ui's and rm's components and
their wrappers: `button`, `row`/`list_item`, `text_input`, `segmented`, `tabbar`, `toasts`,
`every`, `after`, `environment`, …).

What this says for the design:

- **Every `update` ends in a catch-all**, so today a forgotten case is never reported. With `Msg`
  declared, all 189 messages are checked for an arm (ADR 0081).
- **329 of 470 sends are literal** (191 + 28 + 12 + 98) and become constructors checked where they
  are written. The 18 interpolated names become payloads (`Expire(Int)`, `Menu(String)`). The
  123 computed sends are typed by where they come from (a model field of type `Msg`, a menu item
  `{label, msg: M}`, a component's parameter `Message[M]`): the case the message lint (ADR 0072)
  must stay silent on.
- **113 arms read a payload with no type**; 18 of them convert or default it because a component
  sent a number as text or might send nothing. A payload is typed by its variant.

## 3. Records

| Measure | std.ui | examples/apps | other examples | rm | starter | All |
|---|---:|---:|---:|---:|---:|---:|
| record literals | 617 | 422 | 111 | 273 | 26 | **1,449** |
| distinct shapes (sets of keys) | 221 | 119 | 58 | 114 | 10 | 522 |
| shapes written 2+ times | 70 | 50 | 21 | 32 | 3 | 176 |
| literals of a repeated shape | 449 | 342 | 74 | 185 | 18 | **1,068** |
| record updates `{...x, k: v}` | 42 | 240 | 3 | 31 | 17 | 333 |
| … of the model | 0 | 172 | 0 | 30 | 15 | **217** |
| field reads `x.f` | 518 | 879 | 226 | 122 | 58 | 1,803 |
| … on the model `m.f` | 0 | 436 | 1 | 62 | 32 | **531** |
| … on the event `e.f` | 7 | 182 | 0 | 19 | 11 | 219 |
| `.get("k")` reads | 104 | 4 | 0 | 25 | 1 | 134 |
| single-key capitalised records (`{Refused: left}`, fake variants) | 0 | 0 | 29 | 0 | 0 | 29 |
| `## rust: enum` lines (declarations / variants) | 0 | 0 | 3 / 12 | 0 | 0 | 3 / 12 |

- **Three quarters of record literals (1,068 of 1,449) repeat a shape** written elsewhere: those
  are the types a program already has but cannot name.
- **217 model updates and 531 model reads** are where a misspelt field goes unseen today: an
  update with a new key just adds a field, and a read of a missing one is `missing`. With `Model`
  declared and closed (ADR 0080 §3), each is checked.
- **29 fake variants and 12 `## rust:` enum variants** in `examples/rules/` are unions written as
  records and comments; they become declared unions (ADR 0082 stage 5).

Elsewhere: `type_of(` 66, `.ok` 55, `try` 40, `.is_missing()` 211, `??` 113 — shapes decided at
run time that `Tried[T]`, `T?` and narrowing describe.

## 4. `match` sites

| Measure | std.ui | examples/apps | other examples | rm | starter | All |
|---|---:|---:|---:|---:|---:|---:|
| `match` sites | 8 | 22 | 13 | 2 | 1 | **46** |
| … with a catch-all | 8 | 22 | 12 | 2 | 1 | **45** |
| arms | 26 | 238 | 38 | 33 | 13 | 348 |
| arms with a guard | 0 | 0 | 4 | 0 | 0 | 4 |
| typeable exhaustively once the scrutinee is declared | 8 | 21 | 3 | 1 | 1 | **34** |

By what the arms match: messages 8, other strings 24, numbers 9, records 2, a tuple 1, mixed 1,
catch-all only 1. The 34 that the design would check are the 8 message matches, the 24 string
matches (each is a literal union waiting to be declared: a tab, a theme, a sort order) and the 2
record matches. Number matches keep their `_`: ranges cover nothing (ADR 0081 §2).

## 5. Planted mistakes

Each was planted, one at a time, in a fresh copy of the starter (in a fresh folder: see the
incidental finding below) and run through `helix check --lint` and `mobile test` (the replay of
`SESSION`, then the starter's `checks()`), with the Helix of `origin/main` at `936d537`.

| # | Mistake | `check --lint` | Replay + `checks()` | Declared types |
|---|---|---|---|---|
| m1 | `"draft" => {...m, drfat: …}` | passes | caught only by the hand-written `assert_eq` | "a Model has no field `drfat`" |
| m2 | `m.drfat.trim()` in `add` | passes | fails at run time, at the first `"add"`: "record has no field `drfat`" | "a Model has no field `drfat`" |
| m3 | `rm.button("Keep", "kep")` | **passes** | **passes** | "`Kep` is not defined" (or, at stage 2a, "`"kep"` is not a message of Msg") |
| m4 | the `"keep"` arm deleted | **passes** | **passes** | "this `match` does not handle every Msg: `Keep` has no arm" |
| m5 | `rm.switch("Done", x.done, "done", x.done)` | **passes** | **passes** | "`Done` carries a String, but this is a Bool" |
| m6 | `t.id != e.value` in `"dismiss"` | **passes** | **passes** | "these can never be equal: the left is a String, the right an Int" (with today's text ids), or no error once the toast sends an Int |
| m7 | `{itmes: load(), …}` in `init` | passes | fails at event 3: "record has no field `items`" | "`Model` has no parameter named `itmes`" |
| m8 | `m.stack.concat(e.value)` | passes | fails at event 4: "`concat` expects arrays, but argument 1 is a String" | "`concat` takes an Array[String], but `id` is a String" |

Four of eight pass everything today, and each leaves an app with a control that does nothing.
m3 passes the message lint because the starter's `update` ends
`_ => if rm.expires(e.msg, "expire") then … else m`: a catch-all that does more than return the
model makes the lint read no arm. With `_ => m` in its place the lint finds `kep`, as ADR 0072
says it finds the template's; the toast timers came later. The stopwatch's planted `"lpa"` is
found, as ADR 0072's test says.

In the rules: `{Refuse: left}` for `{Refused: left}` in `examples/rules/lockout.helix` passes
`helix check`; `helix emit rust` refuses it with "in `guess`: `Guess` is not a declared struct",
which points at the enum rather than at the misspelt key. With `type Guess` declared, it is
"`Refuse` is not defined; did you mean `Refused`?".

## 6. Real bugs and near-bugs found on the way

Found in shipped code, not planted:

1. **rm's toast drops its action's value** (`ui/rm.helix:441`, `button(act.label, act.msg,
   "glass", "sm")`): std.ui's toast passes `value: act.get("value")`, rm's does not, so an Undo
   that names what to undo arrives with `value: missing`. With the action's message carried whole
   (`{label, msg: M}`, ADR 0082 §3) there is no separate value to drop.
2. **The starter's lint blind spot** (m3, m4 above): the template every new app starts from
   defeats the message lint, so a typo in a new app's first edit goes unreported.
3. **Stringly payloads**: std.ui's stepper sends `"{max(lo, value - step)}"` (text), and the
   gallery reads it back with `to_int(e.value)`; there are 9 `to_int(e.value)` in the corpus. The
   toast's id goes out as `"{t.id}"` and every app must compare `"{t.id}" != e.value`; the natural
   `t.id != e.value` compiles, runs, and never dismisses anything (m6).
4. **Payloads in names**: 18 sends build a message name around a value (`"expire:{id}"`,
   `"menu:{id}"`) and the receiver parses it back (`rm.expires`, `starts_with`). A whole message as
   a timer's payload (`Expire(t.id)`) removes the parsing and the catch-all it forces.
5. **The native renderer sent numbers as text** until rust-mobile `ad89dad` ("numbers keep their
   type"): the same event had a different payload type on Android and in the WebView. Declared
   types would not have caught this statically, since events arrive from outside; checking
   incoming events against `Msg` in `mobile test` and `mobile run` would have (ADR 0082, open
   question 5).

Not caught by types, for honesty: the rm gallery's Retry button sends `"undo"` — a real message
with the right payload, from the wrong button.

**Incidental (not a type bug):** the starter's `checks()` starts from `{...init(), items: []}`,
but `init()` reads `next` from the `items.json` on disk, so `mobile test` passes in a fresh folder
and fails the second time in the same one (the first run's replay saved an item). The typed
starter starts from `Model(items: [], next: 1)`.

## 7. Limits of this study

- The tokenizer counts; it does not resolve names. A send through a function the fixed point does
  not reach counts as computed. The message-taking set was checked by hand against rm's and
  std.ui's components.
- The planted mistakes are eight and chosen by hand, in one app. They show which *kinds* of
  mistake pass today; they do not estimate how often each happens.
- The Helix history in this checkout is shallow (61 commits) and rust-mobile's is 30, so the
  history search for type bugs found one (item 5 above); the rest come from reading the code.
