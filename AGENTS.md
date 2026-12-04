# Working on / with Helix

Helix is self-describing — ask the binary before guessing:

```
helix search <term>       # FIND a capability by what it does — searches names,
                          #   signatures, docs AND notes. START HERE when you do
                          #   not know the name; `--json` for tools
helix describe <Type>     # ONE type's whole method table as JSON — sig, doc, example,
                          #   effect. ~6% of the full dump: ask this, not the catalog
helix describe <name>     # one builtin/method entry as JSON (every owner of the name)
helix describe            # the WHOLE API as JSON — ~250 KB, rarely what you want
helix doc <Type>          # the same table, printed for a human
helix doc <name>          # a method or builtin by name: owners + an example receiver
helix doc builtins        # every free function
helix check file.helix    # fast type-check; never rejects a runnable program
helix check --json f.helix # the same diagnostics as data: line, col, message, hint,
                          #   AND the rendered prose. `--lint` notes come through too
helix effects f.helix     # what each function REACHES, closed over the call graph:
                          #   authority (fs/net/exec) and whether it is reproducible
helix jit-explain f.helix # which numeric kernels compiled, by line (`--json` too)
helix test <dir>          # runs *_test.helix files AND every `## >>>` doc example
helix test --engines <dir> # …and re-runs each on all three engines, failing on any
                          #   disagreement. Nothing else can check this; use it in CI
helix eval "print(1 + 2)" # one-liner
helix run tool.helix --n 3 # a script's own args bind to its `fn main` (ADR 0037)
helix run --watch app.helix # hot reload: rerun on save if it checks, keeping an app's state
helix run tool.helix --help # generated from `fn main` + its `##` doc; does NOT run it
helix fmt file.helix      # token-stream formatter; provably cannot change a program
```

The right loop for generated code is **generate → `helix check` → run**. If a method
might not exist, `helix doc <name>` answers in one command — this project's costliest
mistake was months of building around a "missing" `scan` that `helix doc Array` printed
all along.

Ask `helix search <word>` when you do not know the name, and `helix describe <Type>`
before writing against an unfamiliar type. Those are the two questions you have *before*
you know any names, and both cost a few KB rather than the ~250 KB catalog. This is not a
hypothetical: two field reports independently resorted to dumping that catalog and
grepping it, and the words they had ("repeated header", "group by") were never the names
they needed (`get_all`, `frequencies`) — which is why `search` reads the docs and notes,
not just names. And read the diagnostics — in a 14-case sweep of the mistakes agents
actually make, **eleven named the exact fix** (`to_json(x)` answers "``to_json`` is a
method: `x.to_json()`"; a C-style body answers ``fn f(x) = x + 1``). Reading the error
is usually faster than reading anything else, this file included.

## Building an app (`import std.ui`)

Ask the binary, not the examples: `helix doc ui` lists every component with its parameters,
`helix doc ui.text_input` gives one in full (with the markup to write), `helix describe events`
lists every event and prop, `helix describe markup` the markup rules. `helix search bar chart`
finds components by what they do.

```helix
import std.ui

fn update(m, e) = match e.msg {
  "add" => {...m, items: m.items.concat([m.draft]), draft: ""},
  "draft" => {...m, draft: e.value ?? ""},
  "remove" => {...m, items: m.items.filter((x) => x != e.value)},
  _ => m,
}

fn view(m) = <div class="mx-auto max-w-md space-y-4 p-6">
  <form submit="add" class="flex gap-2">
    <input input="draft" value={m.draft} aria-label="New item" class="flex-1 rounded-control bg-surface-2 px-3 py-2" />
    <ui.Button caption="Add" msg="add" variant="primary" />
  </form>
  {if m.items.count() == 0 then <p class="text-muted">Nothing yet.</p>}
  <ul>{m.items.map(<li key={it} class="flex justify-between">{it}<button click="remove" value={it} aria-label="Remove {it}">×</button></li>)}</ul>
</div>

SESSION = [{msg: "draft", value: "milk"}, {msg: "add", value: missing}]
spec = {title: "List", init: {items: [], draft: ""}, update: update, view: view}
fn main(replay: Bool = false, port: Int = 8080) = if replay then ui.replay(spec, SESSION).map((h) => print(h)) else ui.app({...spec, port: port})
```

- **The loop:** `helix check app.helix` → `helix run app.helix --replay` on all three engines
  (outputs identical) → `helix run --watch app.helix --open` to look at it. A replay prints one
  screen per event, the state AFTER it; an error names the event that caused it.
- **Markup:** a lowercase tag is an element; a capitalised one calls a function by its parameter
  names (`<TodoItem done />` calls `todo_item(done: true)`; children are `children`); a library's
  is `<ui.TextInput …/>`. Attributes are HTML's lower-case names (`class`, `for`, `tabindex`),
  `aria-*`, and Helix's props. `class:done={c}` adds a class when `c`; `{if c then <X />}` needs
  no `else`; `{xs.map(<li>{it}</li>)}` loops. Mistyped props (`clik`), React names (`onClick`,
  `className`, `htmlFor`) and events Helix does not have (`blur`, `onMouseEnter`) are errors that
  name the fix.
- **Events** carry a message, not a handler: `click="save" value={item.id}` sends `{msg: "save",
  value: item.id}` to `update`, with the value's own type (a number stays a number). `input` is
  every keystroke (React's `onChange`); `submit` sends the form's named fields; `dismiss` is a
  press outside or Escape; keys are `keydown="key" shortcuts="Enter Escape Ctrl+K"`. Timers:
  `subscriptions: (m) => [ui.every(1000, "tick")]`, and `ui.after(800, "flip-back")` once.
- **The device** (share sheet, clipboard, notifications, camera): `requests: (m) => if m.sharing
  then [ui.request("shared", "share", {text: m.note})] else []` (ADR 0071). Each key is sent
  once; the answer is the event `{msg: "shared", value: {status, …}, key}` — `ok`, `cancelled`,
  `denied`, `blocked`, `refused`, `unsupported`, `error`. A one-shot takes a fresh key
  (`"copy-{m.n}"`). Test it with `ui.simulate(spec, events, {requests: {shared: {status:
  "ok"}}})` on every engine; `helix describe requests` has the kinds.
- **Styling** is Tailwind's class names (v4), generated as the view renders, plus the design's
  tokens: `bg-accent`, `text-muted`, `bg-card`, `ring-line`, `rounded-card`, `p-card`,
  `shadow-1`. Dark mode is `theme: (m) => if m.dark then "dark" else "light"` and the tokens
  follow it. An unknown class renders nothing, silently — `helix check --lint` names the ones
  that look like utilities but are not.
- **A props key the renderer does not read is ignored, silently** (`aira:`, `onclick:`,
  `className:`, `href:` outside `attrs`). `helix check --lint` names each one written
  literally in `ui.el(tag, {…}, kids)`, `ui.with_props(node, {…})` or a `{tag, props, children}`
  record, with the fix markup gives (`aria`, `click: "save"`, `class`, `attrs: {href: …}`); a
  props record built at run time, or a spread's fields, is not checked.
- **A misspelt message is swallowed by `_ => m`.** `helix check --lint` holds the messages the
  view and the subscriptions send (through `ui.button`, your own wrappers and markup) against
  `update`'s `match e.msg` arms: "the view sends `kye`, but `update` has no arm for it", and
  "`update` handles `clear`, but nothing sends it". It says nothing when a message is computed
  (from the model, or `"open:{id}"` against an arm it cannot match), so give a message you
  mean to drop an arm of its own: `"noop" => m`.
- **The cascade, and a design system's own look:** the page's CSS is `@layer hx-components,
  hx-utilities;`, then std.ui's tokens and components in `hx-components`, then the app's `style:`
  UNLAYERED (it beats both), and the utilities in `hx-utilities` (they beat components, whatever
  the selector). A library ships its CSS as a string the app passes as `style:`, with its
  component rules inside `@layer hx-components { … }` so utilities still win over them.
  `stylesheet: "tokens"` keeps only std.ui's custom properties, `"none"` only what the page's
  script needs (gestures, morphs, reduced motion); token utilities (`bg-accent`) still read
  `var(--accent)`, so define the names — under `"none"` the runtime names one that is missing.
  Variants are `data: {variant: "primary"}` (markup `data-variant="primary"`); the runtime's own
  hooks (`data-click`…) are refused there. `ui.spring(0.4, 0.85)` is `{easing, ms, duration}`;
  `ui.environment("env")` in `subscriptions` sends the safe area, light/dark, reduced motion,
  contrast, pointer and size. `helix describe styling` / `helix describe environment` have it all.
- **Bug reports reproduce exactly:** `HELIX_RECORD=s.jsonl helix run app.helix` records a
  session from the program's first line: what `main` read before `ui.app` (the startup tape),
  each event, and what `update`/`view` read (clock, files, responses), each call fingerprinted
  with its arguments; write methods are taped too, and the session names the program (its
  hash and command line). `helix replay app.helix s.jsonl --engines` replays it with nothing
  read, written or sent and says whether every screen is identical; a screen is its tree and
  theme, and a stylesheet that changed is reported as just that ("every screen identical; the
  stylesheet changed" — still a failure, since it is visible). A replay that reads something
  else stops there and names it. `helix replay app.helix folder/` replays every session in a
  folder as a CI gate; `--view out.html` writes a viewer of every screen; `--accept` records
  new screens (or a new stylesheet) after an intended change. Replaying needs no permission.
  `window: true` runs in a native window with no port open.
- **Shipping:** `helix build app.helix --app` (from a `--features desktop` helix) makes the
  platform's app bundle; its permissions are inferred from the code, printed, and enforced.
- **Footguns:** a comparison with a `missing` field is `missing`, not `false` — give it a
  default first, `(m.plan ?? "") == "pro"`. The runtime supplies the page's `<main>`; it steps
  aside if your view's root is one. A busy port moves to the next free one, and says so.

## Rules shipped as Rust (`helix emit rust`)

A rule is pure functions over records, maps, lists, options, integers, strings and booleans.
Declare its Rust shapes in `## rust:` lines (Rust syntax: `pub struct`, `pub enum`, `impl Name`,
and a `## rust: pub fn …` signature directly above each `fn`), then `helix emit rust rule.helix
-o policy.rs`. `&mut self` means the Helix function takes the state first and returns
`(new_state, output)`; an enum variant is written `{Freeze: id}`; `missing` is `None`. Prove
properties with `import std.model` (`model.explore(init, inputs, step, check)`), and see
`examples/rules/freezer.helix` and ADR 0065.

## The correctness model

One program, one answer, on three engines: the tree-walker (`HELIX_NOVM=1`), the
bytecode VM (`HELIX_NOJIT=1`), and the Cranelift JIT (default). They must agree
**byte-identically** — values *and* error text. Differential check:

```
helix run p.helix > a.out; HELIX_NOJIT=1 helix run p.helix > b.out; HELIX_NOVM=1 helix run p.helix > c.out
cmp a.out b.out && cmp a.out c.out
```

**Any divergence is a Helix bug. Report it; never code around it.**

## Syntax that trips up agents

- Function bodies use `=`: `fn double(x) = x * 2`. Multi-statement bodies use `do { }`.
- `if c then a else b` is the expression form — no ternary, no parenthesized `if (c)`.
- **`match` exists** and is what a long `else if` ladder on one value should be:
  `match n { 0 => "none", x if x > 10 => "big", _ => "small" }` — literal arms, an
  optional `name if cond` guard, `_` for the rest, commas between.
- **`"""raw strings"""` do not interpolate and have no escapes.** THE form for a regex
  (`{4}` in an ordinary string is interpolation and silently becomes the number 4 —
  `helix check` refuses that), a Windows path, or any text with braces or backslashes.
- Strings have no `+`: use interpolation `"{a}{b}"` or `parts.join("")`. Both are linear.
- `{ }` in a string is interpolation; a literal brace is `{{`.
- **`/` always gives a Float**: `7 / 2` is `3.5` and `10 / 2` is `5.0`, so a score printed as
  `"{right / total}"` shows `0.5`. `//` is integer division (`7 // 2` is `3`) and `%` the
  remainder; `round(x, 1)` or `"{x:.1f}"` formats a Float.
- `try` binds tighter than operators: `try (a + b)`, never `try a + b`.
- One binding per line; `do { }` separates statements by newline, never `;`.
- `fn` is item-level only — inside `do { }` bind a lambda: `f = (x) => …`.
- A function value in a record field is called parenthesized: `(rec.f)(x)`.
- Imports are `import lib.stats` (for `lib/stats.helix`), `import lib.stats as st`, or
  `import lib.stats.{mean, sd}` to bring names in unqualified. Not `use`, not
  `from … import …`. **Only `export fn` / `export` names can be imported**: mark what a
  test file or another module needs (`export fn total(xs) = …`). A module CONSTANT is
  `export NAME = value` (`export STYLE = """…"""`, `export N = 3`), imported like a
  function: `import lib.theme.{STYLE}`, or `th.STYLE` after `import lib.theme as th`.
  A library from another directory or repository is a dependency, not a path: see
  Packaging. **`import std.ui`** is built in (bound as `ui`): the app library —
  `helix describe app` for the whole surface, `examples/apps/gallery.helix` for every component.
- **A `for` loop is a fold: only names bound before it survive it.** `for x in xs { total += x }`
  is notation the parser turns into `xs.reduce(…)` (ADR 0066), so nothing is mutated and all
  three engines agree. A name the body assigns that was bound BEFORE the loop — an earlier
  line of the `do` block, a parameter — is carried from one iteration to the next and holds
  the last value afterwards; a name FIRST bound inside the body, and the loop variable, are
  gone after the loop (the error says so: bind it before the loop). Patterns: `for (k, v) in
  d.items() { … }`, `for [a, b] in pairs { … }`; the sequence is an array, `range(n)`, `0..n`.
  It is a statement with no value (`ys = xs.map(…)` builds a collection); there is no `break`
  or `continue` (cut the sequence first: `xs.take_while(p)`, `xs.filter(p)`), no `while` (a
  tail-recursive function is that loop), and no assignment inside `if` — write
  `total = if x > 0 then total + x else total`. `n += 1` (also `-=`, `*=`, `/=`) is
  `n = n + 1`, on any name already bound.
- **`mut` is top-level only, and this is a design question, not a spelling one.** A
  function body evolves state by *rebinding* — `do { n = 0` / `n = n + 1` / `n }`, each
  line shadowing the last — and state that crosses a sequence is *threaded*: by a `for`
  loop, which carries the names bound before it, or by `reduce`. Reach for `mut` only for
  state that must outlive a call; a top-level `for` may assign only `mut` names.
- Most things are methods on a receiver, not free functions: `x.to_json()`,
  `s.parse_json()`, `xs.join(", ")`. `helix doc <name>` answers which in one command,
  and calling a method as a function tells you so by name.
- **Three ways to find something, in the order to try them.** `helix search <words>` when
  you know the JOB but not the name ("repeated header", "count occurrences", "session") —
  it covers builtins, methods AND the language forms above, every word has to match, and
  each row says which field it matched. `helix doc <Type>` for everything one receiver can
  do. `helix describe <name>` for one full entry, syntax included (`helix describe match`).
  Not finding something here is worth one more query before concluding it is absent: this
  project's costliest recorded mistake was months of building around a `scan` that
  `helix doc Array` printed all along.

## Footguns — wrong answers, not errors

1. **`missing` never equals anything, itself included** (`missing == missing` is `missing`).
   Comparing against the literal, `x == missing`, is refused with the fix: `x.is_missing()`,
   `where(@v.is_missing())`, or `drop_missing` (on Array and DataFrame). A *field* that may be
   missing still compares as missing, so give it a default first: `(m.plan ?? "") == "pro"`.
2. **i64 arithmetic wraps silently** — `9223372036854775807 + 1` is min-i64, exit 0.
   Deliberate; see `docs/integer-semantics.md`.
3. **`sum()` and its `reduce` spelling diverge at the i64 edge**: `sum()` widens to
   float where the reduce wraps. Documented divergence, same doc.
4. **Float `==` is exact**: `[0.1, 0.2].sum() == 0.3` is `false`. Use `assert_close`.
5. **Falling off a JIT kernel is silent** — same answer, much slower. If a hot loop is
   slow, suspect the shape, not the math: `helix jit-explain prog.helix` lists every
   kernel site the compiler offered the JIT, with its line and whether native code was
   generated, PLUS the functions compiled whole (a tail-recursive numeric function is
   native but is not a kernel site). A comprehension whose line is absent was never
   offered at all. It reports
   what the JIT was asked and what it answered, **not yet why** a shape was refused.
   Native code is generated on x86-64 and AArch64 Linux and macOS and on x86-64 Windows;
   on any other target, or where the system refuses executable memory (a macOS app signed
   with the hardened runtime), nothing compiles and `jit-explain` says that instead of
   blaming the shapes. `has_feature("jit")` is true only where native code is generated.

A lookup miss is *distinguishable* on request: `d.expect(k)` raises where `d.get(k)`
and `d[k]` return `missing` (ADR 0001 keeps the propagating default).

## Packaging

`helix.toml` is a full manifest — `helix new <name>` writes the template:

```toml
[package]
name = "physics"
version = "0.1.0"            # must be MAJOR.MINOR.PATCH — it is an ordering claim
description = "Orbital mechanics and physical constants"
authors = ["You <you@example.com>"]
license = "MIT"
helix = ">=0.2.1"            # toolchain floor — ENFORCED with one clear error
[dependencies]
```

The `helix` floor is the field to always set: an older binary opening the project says
*"this project requires Helix >= X, and this binary is Y"* once, instead of failing
sixty confusing ways on syntax it doesn't know. Dependencies are hash-pinned in
`helix.lock` (`helix sync` / `helix verify`).

**A library is used as a dependency — THE way, not `HELIX_PATH`.** Declare it, then sync:

```toml
[dependencies]
rm = { path = "../rm" }               # a checkout beside this project
# or a release on GitHub: the archive of a tag, pinned by the tarball's sha256
# rm = { url = "https://github.com/OWNER/rm/archive/refs/tags/v0.3.0.tar.gz", sha256 = "<64 hex>" }
```

`helix add rm --path ../rm` (or `--url <tarball>`, which downloads it once and writes the
`sha256` for you) edits the manifest; `helix sync` writes `helix.lock`. The key is the
package's own `name` (`helix add` refuses a mismatch). It is the first segment of every
import of the library, from any file in the project, with no environment variable:

- `import rm` loads the package's `rm.helix`; `rm.button(…)`, `rm.STYLE`;
- `import rm.widgets.button.{button}` loads `widgets/button.helix` inside it;
- markup reads it as std.ui reads: `<rm.Button variant="primary">Save</rm.Button>`.

A `url` download is refused unless its bytes match the `sha256`, and the lockfile pins
both kinds by content, so a changed dependency is an error (`helix verify` says which)
rather than a silently different program. A GitHub archive's single top folder
(`rm-0.3.0/`) is the package root. `HELIX_PATH` is for developing the toolchain's
own `std/`, not for libraries.

## For contributors

- Gate before any commit: `bash scripts/gate.sh < /dev/null` (the stdin redirect is
  mandatory). **Never run `cargo fmt`.** Mid-change, `bash scripts/gate.sh --quick < /dev/null`
  runs clippy, the unit tests, `helix check`/`fmt --check` on the changed `.helix` files and
  the CLI tests related to the changed files (by a table of name words in the script) in a
  few minutes. It is NOT the merge bar and says so.
- Every fix ships with a regression test confirmed to FAIL on the previous binary
  first, on all three engines.
- Design decisions live in `docs/adr/`; read the ADR before changing a semantics.
