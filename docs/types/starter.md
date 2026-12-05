# Worked example: the rust-mobile starter, typed

In the syntax of [ADR 0080](../adr/0080-declared-types.md), [0081](../adr/0081-exhaustive-match.md),
[0082](../adr/0082-typed-messages-and-components.md), [0085](../adr/0085-checked-failures.md) and
[0087](../adr/0087-breaking-now.md), not built yet, so not run. This is rust-mobile's
`templates/app/app.helix` (commit `43724d9`) with its model, items and messages declared, its
file reached through a capability and saved by a request: same screens, same file, same session.
The line numbers in the errors below are this listing's.

What changed from the untyped starter:

- `type Msg` lists the 14 things that can happen. `update` matches on `e`, not `e.msg`, and has no
  catch-all, so a variant added later fails checking until it has an arm.
- The view sends constructors: `rm.button("Keep", Keep)`, `rm.row({…, click: Open(x.id)})`,
  `rm.text_input(…, Draft, …)` (a constructor the text field fills).
- The toast timer carries the toast's id in the message (`Expire(Int)`), so the catch-all that
  parsed `"expire:3"` goes, and with it the reason the message lint could not see this file.
- A toast is dismissed by its `Int` id: no more `"{t.id}" != e.value`.
- `load(fs)` checks the file once with `decode`, which also fills `done = false` for items saved
  without it, and `catch`es what can fail: no file is a first run; a damaged one is kept aside.
- **`update` is pure** (ADR 0087 D): it is given no capability, so it cannot write. The file
  follows the model instead, `requests: (m) => [fs.save(FILE, m.items, Unsaved)]`: the runtime
  writes it when `m.items` changes, after the frame is drawn, and sends `Unsaved` only if a
  write fails. The `saved` wrapper and its three calls are gone.
- **The app's reach is its parameters** (ADR 0087 E): `main` takes an `Fs`, which the runtime
  passes from the grants in `app.toml`; `init` and `requests` get it from `spec`.
- `checks()` starts from `Model(items: [], next: 1)`: the untyped one started from
  `{...init(), items: []}`, whose `next` came from the `items.json` on disk, so it passed the first
  time and failed the second ([corpus study](../research/2026-12-types-corpus.md), incidental).
- `rm.Toast`, `rm.TabItem` and `rm.Screen` are the types `rm` declares (ADR 0082 §6).

```helix
# APP_NAME, a Rust Mobile app: the starter with declared types (ADR 0080-0087, syntax not yet built).
import std.ui
import rm

# --- Types: what the app knows, and everything that can happen to it -------------------------

type Section = "open" | "done" | "you"
type Appearance = "system" | "light" | "dark"

## One thing to do. `id` is text because the items saved by earlier versions have text ids.
type Item = {id: String, title: String, done: Bool = false}

type Model = {
  items: Array[Item],
  next: Int,
  draft: String = "",
  error: String = "",
  tab: Section = "open",
  stack: Array[String] = [],
  deleting: String = "",
  look: Appearance = "system",
  system: "light" | "dark" = "light",
  toasts: Array[rm.Toast[Msg]] = [],
  next_toast: Int = 1,
}

type Msg = Add | Draft(String) | Done(String) | Open(String) | Back | Tab(Section)
         | Look(Appearance) | Env(ui.Environment) | AskDelete(String) | Keep | Delete
         | Dismiss(Int) | Expire(Int) | Unsaved(FileFailure)

# --- The model ----------------------------------------------------------------------------------

FILE = "items.json"
fn load(fs: Fs) -> Array[Item] = decode(fs.read_json(FILE)) catch {
  FileMissing(..) => [],                                   # the first run
  _ => do {                                                # damaged: keep it aside, start empty
    fs.rename(FILE, "{FILE}.damaged") catch { _ => missing }
    []
  },
}

fn init(fs: Fs) -> Model = do {
  items = load(fs)
  Model(items: items, next: next_id(items))
}
fn next_id(items: Array[Item]) -> Int = items.reduce(1, (n, x) => max(n, to_int(x.id) + 1))
fn item(m: Model, id: String) -> Item? = m.items.filter((x) => x.id == id).first()

fn toast(m: Model, text: String) -> Model =
  {...m, toasts: m.toasts.concat([{id: m.next_toast, text: text, tone: "ok"}]), next_toast: m.next_toast + 1}

# --- Update: one message in, the next model out --------------------------------------------------

fn update(m: Model, e: Msg) -> Model = match e {
  Draft(s) => {...m, draft: s, error: ""},
  Add => add(m),
  Done(id) => {...m, items: m.items.map((x) => if x.id == id then {...x, done: not x.done} else x)},
  Open(id) => {...m, stack: m.stack.concat([id])},
  Back => {...m, stack: rm.popped(m.stack)},
  AskDelete(id) => {...m, deleting: id},
  Keep => {...m, deleting: ""},
  Delete => toast({...m, items: m.items.filter((x) => x.id != m.deleting), deleting: "", stack: []}, "Deleted"),
  Tab(t) => {...m, tab: t, stack: []},
  Look(l) => {...m, look: l},
  Env(env) => {...m, system: env.theme},
  Dismiss(id) => {...m, toasts: m.toasts.filter((t) => t.id != id)},
  Expire(id) => {...m, toasts: m.toasts.filter((t) => t.id != id)},
  Unsaved(_) => toast(m, "Couldn't save the last change"),
}

fn add(m: Model) -> Model = do {
  title = m.draft.trim()
  if title == "" then {...m, error: "Write something first"}
  else {...m, items: m.items.concat([Item(id: "{m.next}", title: title)]), next: m.next + 1, draft: ""}
}

# --- View: the model as a tree, rebuilt after every message ---------------------------------------

fn view(m: Model) -> ui.Node[Msg] = ui.el("div", {}, [
  rm.nav("nav", [home(m)].concat(m.stack.map((id) => detail(m, id))), Back),
  rm.alert("delete", m.deleting != "", "Delete this?", "It can't be brought back.",
    [rm.button("Delete", Delete, "danger"), rm.button("Keep", Keep)], Keep),
  rm.toasts(m.toasts, Dismiss),
])

TABS: Array[rm.TabItem[Section]] = [{id: "open", label: "Open", icon: "inbox"}, {id: "done", label: "Done", icon: "check"}, {id: "you", label: "Settings", icon: "settings"}]
LOOKS: Array[(Appearance, String)] = [("system", "System"), ("light", "Light"), ("dark", "Dark")]

fn home(m: Model) -> rm.Screen[Msg] = {key: "home", title: "APP_NAME", content: if m.tab == "you" then settings(m) else items(m),
  bar: rm.bottom_bar([rm.tabbar(TABS, m.tab, Tab)])}

fn items(m: Model) -> Array[ui.Node[Msg]] = do {
  shown = m.items.filter((x) => x.done == (m.tab == "done"))
  rows = if shown.count() == 0 then rm.card([rm.type("body", if m.tab == "done" then "Nothing finished yet." else "Nothing to do. Add something above.", "p", true)])
    else rm.list(shown.map((x) => rm.row({key: x.id, title: x.title, lead: rm.tile("doc"), trail: rm.chevron(), click: Open(x.id)})), "Items")
  if m.tab == "done" then [rows] else [
    ui.el("form", {submit: Add, class: "rm-stack"}, [
      rm.text_input("draft", "New item", m.draft, Draft, "What needs doing?", "text", missing, if m.error == "" then missing else m.error),
      rm.submit("Add", "primary", "plus"),
    ]),
    rows,
  ]
}

fn settings(m: Model) -> Array[ui.Node[Msg]] = [rm.card([rm.segmented("Appearance", m.look, LOOKS, Look, true)], "Appearance")]

fn detail(m: Model, id: String) -> rm.Screen[Msg] = do {
  x = item(m, id) ?? Item(id: id, title: "")
  {key: id, title: "Item", content: [
    rm.card([
      rm.type("title-2", x.title, "h2"),
      rm.switch("Done", x.done, Done(x.id)),
    ]),
    rm.button("Delete", AskDelete(x.id), "danger", icon: "trash"),
  ]}
}

# --- The app, and a session that tests it (`mobile test`) ---------------------------------------

## `update` cannot touch the disk (it is given no capability); the file follows `m.items` instead.
fn spec(fs: Fs, port: Int) -> ui.App[Model, Msg] = {title: "APP_NAME", init: init(fs), update: update, view: view, port: port,
  theme: (m) => if m.look == "system" then m.system else m.look,
  subscriptions: (m) => [ui.environment(Env)].concat(rm.toast_timers(m.toasts, Expire)),
  requests: (m) => [fs.save(FILE, m.items, Unsaved)]}

SESSION: Array[Msg] = [Add, Draft("Buy milk"), Add, Open("1"), Done("1"), Back, Tab("done"), Look("dark"), Open("1"), AskDelete("1"), Delete]

# What must be true, checked by `mobile test`. The model starts empty here, not from `init()`:
# init reads items.json, and a test that reads the disk passes once and fails the second time.
fn checks() = do {
  after = SESSION.take(3).reduce(Model(items: [], next: 1), update)
  assert_eq(after.items, [Item(id: "1", title: "Buy milk")])
  assert_eq(update(after, Done("1")).items[0].done, true)
}

fn main(fs: Fs, replay: Bool = false, port: Int = 8080) =
  if replay then do {
    checks()
    ui.replay(rm.spec(spec(fs, port)), SESSION).map((h) => print(h))
  } else rm.app(spec(fs, port))
```

## The mistakes it catches

Each is a one-line change to the listing above, planted in the real starter during the corpus
study. "Today" is what `helix check --lint` and `mobile test` (replay plus `checks()`) said about
the untyped starter with the same mistake.

### A misspelt message: `rm.button("Keep", Kep)` (line 82)

```text
error: `Kep` is not defined
  --> app.helix:82:63
   |
82 |     [rm.button("Delete", Delete, "danger"), rm.button("Keep", Kep)], Keep),
   |                                                               ^^^
help: did you mean `Keep`?
```

Today (`"kep"`): passes `check --lint` and `mobile test`. The lint reads no arm of an `update`
whose catch-all does more than return the model, and the starter's catch-all parsed toast timers.
The Keep button does nothing.

### A missing case: the `Keep` arm deleted (line 61)

```text
error: this `match` does not handle every Msg: `Keep` has no arm
  --> app.helix:54:40
   |
54 | fn update(m: Model, e: Msg) -> Model = match e {
   |                                        ^^^^^^^
help: add `Keep => …`, or `_ => m` if ignoring the rest is what you mean
```

Today: passes everything. The catch-all swallows `"keep"`, and the alert never closes.

### A wrong payload: `rm.switch("Done", x.done, Done(x.done))` (line 112)

```text
error: `Done` carries a String, but this is a Bool
  --> app.helix:112:38
    |
112 |       rm.switch("Done", x.done, Done(x.done)),
    |                                      ^^^^^^
help: `Done(String)` is declared at line 27 — pass a String here, or change the declaration
```

Today (`rm.switch("Done", x.done, "done", x.done)`): passes everything. `x.id == true` is never
true, so the switch changes nothing.

### Comparing things that can never be equal: `"{t.id}" != id` (line 66)

```text
error: these can never be equal: the left is a String, the right an Int
  --> app.helix:66:56
   |
66 |   Dismiss(id) => {...m, toasts: m.toasts.filter((t) => "{t.id}" != id)},
   |                                                        ^^^^^^^^^^^^^^
help: `Dismiss` carries an Int (line 29) and a Toast's `id` is an Int: compare `t.id != id`
```

Today the mistake runs the other way: the starter must write `"{t.id}" != e.value` because the
toast sends its id as text, and the natural `t.id != e.value` is never equal, so no toast is ever
dismissed. It passes every check (planted).

### A misspelt field: `{...m, drfat: s, error: ""}` (line 55)

```text
error: a Model has no field `drfat`
  --> app.helix:55:22
   |
55 |   Draft(s) => {...m, drfat: s, error: ""},
   |                      ^^^^^
help: did you mean `draft`? (Model is declared at line 13)
```

Today: passes `check --lint` and the replay (the record just gains a field). Only the starter's
hand-written `assert_eq` on the items happens to notice, because the draft is never added.

### A misspelt field when building: `Model(itmes: items, …)` (line 44)

```text
error: `Model` has no parameter named `itmes`
  --> app.helix:44:9
   |
44 |   Model(itmes: items, next: next_id(items))
   |         ^^^^^
help: did you mean `items`?
```

The wording is today's for a misnamed argument. Today (`{itmes: load(), …}` in `init`): passes
`check`; `mobile test` fails at event 3 with "record has no field `items`", far from the cause.

### A value where an array was meant: `m.stack.concat(id)` (line 58)

```text
error: `concat` takes an Array[String], but `id` is a String
  --> app.helix:58:44
   |
58 |   Open(id) => {...m, stack: m.stack.concat(id)},
   |                                            ^^
help: put it in an array: `concat([id])`
```

Today: passes `check` (an `Array[String]`'s `concat` accepts a string), and fails at run time at
event 4: "`concat` expects arrays, but argument 1 is a String".

### Data from outside used unchecked: `fs.read_json(FILE)` without `decode` (line 34)

```text
error: read_json gives Json, whose shape nothing has checked — it is not yet an Array[Item]
  --> app.helix:34:34
   |
34 | fn load(fs: Fs) -> Array[Item] = fs.read_json(FILE) catch {
   |                                  ^^^^^^^^^^^^^^^^^^
help: check it once, here: `decode(fs.read_json(FILE))` fails `Invalid`, naming every place it
      does not fit
```

With `decode`, a damaged file is a failure, `Invalid`, that names the place (`[2].done is "yes",
not a Bool`). `load` catches it, keeps the file aside as `items.json.damaged` and starts empty,
as AGENTS.md asks; a `load` that caught only `FileMissing` would be refused, because `Invalid`,
`NotPermitted` and `IoFailure` could still leave a function that declares no failures:

```text
error: `load` can fail with Invalid | NotPermitted | IoFailure, and declares no failures
  --> app.helix:34:34
   |
34 | fn load(fs: Fs) -> Array[Item] = decode(fs.read_json(FILE)) catch {
   |                                  ^^^^^^^^^^^^^^^^^^^^^^^^^^
help: handle them in the `catch` (`_ => …`), or declare them: `-> Array[Item] fails Invalid | …`
```

Today `read_json` of a damaged file raises inside `init`, and the app does not start.

### Effects in `update`: `Done(id) => saved({…})` (line 57)

```text
error: `saved` needs an Fs, and `update` has none
  --> app.helix:57:15
   |
57 |   Done(id) => saved({...m, items: m.items.map((x) => if x.id == id then {...x, done: not x.done} else x)}),
   |               ^^^^^
help: `update` gets a Model and a Msg and returns a Model; keep the file in step with the model
      instead: `requests: (m) => [fs.save(FILE, m.items, Unsaved)]` (line 124)
```

Today the starter writes `items.json` inside `update`, on every change, before the frame is
drawn; a replay of the session writes it too.

## What types do not catch

The rm gallery's Retry button sends `"undo"`: a real message with the right payload, sent by the
wrong button. No type says which button means what; a replay with an `assert_eq` does.
