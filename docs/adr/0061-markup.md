# ADR 0061 — Markup: views written as elements, read by the parser

- **Status:** Accepted — implemented in `src/markup.rs` (reading) and `src/parser.rs` (meaning).
- **Date:** 2026-11-08
- **Deciders:** Areeb + Claude
- **Related:** [ADR 0055](0055-apps.md) (views are data), [ADR 0060](0060-the-ui-platform.md)
  (the platform; markup is its second layer).

## Context

A Helix view is data: `{tag, props, children}` records, built with `ui.el(tag, props,
children)`. That is right for the runtime: a view diffs, replays and tests without a browser,
and the page script never runs app code. It is wrong for people. A card with a heading, a list
and a button is four nested calls whose props records and children arrays have to be counted.
Everyone who has written a web UI, and every code-writing AI, thinks of that card as markup.

## Decision

Helix source can contain markup, and the parser turns it into the view data `ui.el` builds.
Nothing after the parser changes: the checker, the three engines, `view_html` and `view_diff`
see only records, arrays and calls.

```helix
fn plan_row(p) = <li key={p.id} class={["row", if p.best then "best" else missing]} click="pick" value={p.id}>
  <strong>{p.name}</strong> costs {p.price} a month
  {if p.best then <Badge label="Best" /> else missing}
</li>
```

### Where markup starts

A `<` followed by a letter or `>` starts markup, unless a value has just ended. A value has
ended after a name, a literal, `)`, `]` or `}`. So these keep their meaning:
- `a <b` and `xs[0]<limit` still compare;
- `<<` still shifts;
- `< b` (with a space) still compares, including at the start of a continued line.

Markup can therefore go anywhere an expression can:
- after `=`, `=>`, `then`, `else` or `do`;
- in a list or a call;
- at the start of a line.

No program in the repository changed meaning.

### What it means

| Markup | View data |
|---|---|
| `<div …>kids</div>`, `<br />` | `{tag: "div", props: {…}, children: [kids]}` |
| `class="a"`, `click="save"`, `key={k}` and the other runtime props (`id`, `role`, `value`, `input`, `change`, `submit`, `enter`, `layout`, `drag`, `reorder`…) | the prop of that name; `drag-axis` is `drag_axis` |
| `aria-label="Close"` | `aria: {label: "Close"}` |
| any other attribute (`href`, `type`, `data-row`, `disabled`) | `attrs`, spelled as written |
| `value=` on `input`, `option`, `progress`, `meter`, `data` | HTML's `value` (elsewhere it is what a click sends) |
| a bare attribute | `true` |
| `"…"` | a Helix string, so `"{n} items"` interpolates |
| `{expr}` | the expression |
| `{...rec}` | the record's fields as props, a later attribute winning |
| text | text nodes, indentation folded as JSX folds it; `&amp;`, `&lt;`, `&#x2192;` decode |
| `<>…</>` | an array of the children |
| `<Card title="x">kids</Card>` | `card(title: "x", children: [kids])`, or `Card(…)` if that is the name defined |
| `<ui.Button caption="Save" />` | `ui.button(caption: "Save")` |
| `<rm.Card title="x">kids</rm.Card>`, `rm` an imported module (a dependency or `import lib.rm as rm`) | `rm.Card(title: "x", children: [kids])` if `rm` exports `Card`, else `rm.card(…)` |

A component is any function: its attributes are its named arguments, and its children are the
argument `children`. So every existing `std.ui` component works as a tag with no change, and
defaults fill in as for any call.

A library's components work the same way, so a design system reads as std.ui does: with
`import rm` (a `helix.toml` dependency) or `import lib.rm as rm`, `<rm.Button variant="primary">Save</rm.Button>`
calls `rm.button(variant: "primary", children: ["Save"])`. Which spelling a module defines only
the module loader can see, so on an imported module the tag keeps its spelling and the loader
calls `Card` when the module exports it and `card` otherwise (added 2026-11-28: the parser
used to snake-case every qualified tag, so a library's `fn Card` could not be a tag). A
component imported unqualified (`import rm.{button}`) is not a tag, because a selectively
imported function takes no named arguments; use the module's name.

A child hole can hold:
- a node;
- a string or a number, which becomes text;
- a list, which is flattened in place;
- `missing` or a Bool, which renders nothing.

So `{items.map(row)}`, `{n} left` and `{if busy then <Spinner /> else missing}` need no
wrapping. The renderer does this flattening (`view.rs`), so a view built with `ui.el` gets it
too.

`class` also takes a list: `class={["row", if on then "on" else missing]}` joins its strings
and skips `missing`, Bools and empty strings, as `clsx` does. `style` also takes a string:
`style="--fill: 40%"`.

### Shorter forms (added after the first release of markup)

Writing a real app in markup (Orbit) showed three things people write constantly:

- **`class:name={cond}`** adds one class while `cond` holds, as in Svelte:
  - `<li class="row" class:done={it.done}>`.
  - The name may be any utility, brackets and slashes included: `class:bg-accent/10={on}`.
  - It joins `class` when there is one.
  - With a spread and no `class`, it is refused, because it would replace the spread's class
    without a word.
- **`{if c then <X />}`** needs no `else` inside markup's holes: false renders nothing, as
  `{c && <X />}` does in JSX.
  - Only markup's holes allow this. Elsewhere an `if` still needs its `else`, so a forgotten
    branch in ordinary code is still an error.
- **`{items.map(<li>{it}</li>)}`**: the implicit `it` Helix already had works inside
  markup, so a loop needs no lambda.

A component may also be used above its definition, as any function can: every signature is
read before the first call is parsed.

### Errors

A hole is parsed from the line and column where it was written, so errors point into the
markup, including type and runtime errors inside a hole. Markup's own mistakes have their own
messages:
- an unclosed tag, and a closing tag that closes the wrong one;
- a `<` or `}` in text;
- `class=4` (a number goes in braces);
- `className`;
- `onClick` (a view sends messages; it cannot carry handlers);
- a component that is not defined.

The props a node record carries are data too, so a field the renderer does not read is ignored
silently when a view is built by hand (`ui.el("button", {aira: {label: "Close"}}, [])`).
`helix check --lint` names each such LITERAL key — in `ui.el(tag, {…}, kids)`,
`ui.with_props(node, {…})` and a `{tag, props, children}` record — with the correction markup
gives for the same mistake as an attribute: a near miss of a prop (`aira` → `aria`), a handler
name (`onclick` → `click: "save"`), `className`, `htmlFor`, and an HTML attribute that belongs
in `attrs`. One list says what a node reads (`view::NODE_PROPS`; markup's names are derived from
it), and a props record built at run time, or the fields a spread brings, is never judged.

### Safety

Markup adds no authority:
- What it builds is what `ui.el` builds, and the renderer's rules apply unchanged: refused
  tags, refused `on*` attributes and inert `javascript:` URLs.
- `onClick` and the other `on*` names are refused when the file is parsed.
- Text and attribute values are escaped when written out, as before.

## Consequences

- **`helix fmt`** treats an element as one token and keeps it as written: it re-indents the
  line it starts on but never reflows inside it, as with a multi-line string.
- **Tests:**
  - `tests/corpus/ui_markup.helix` runs on all three engines. It shows that markup equals the
    `ui.el` form, and covers every row of the table above, comparisons, a diff of two markup
    views, and the utility classes a markup view uses.
  - Unit tests in `src/markup.rs` cover whitespace, holes and errors.
- **Not yet:**
  - formatting inside markup;
  - `helix check` lints for accessibility (the platform's tools layer);
  - markup in `helix docs` examples.
