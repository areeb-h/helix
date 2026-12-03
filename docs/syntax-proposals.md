# Syntax proposals (December 2026)

**Status: proposed.** Each item needs its own ADR before it is built, and lands only with tests on
all three engines, a corpus program, `helix fmt` support and docs. Ordered by value. "Today" is
valid Helix at `main` 19e9c3a; "Proposed" is not yet.

The bar for new syntax (ADR 0062): it must remove more code and more mistakes than it adds rules,
read the same to a person and an agent, and have one obvious lowering to what Helix already runs.
Several come from building a real app this month (the rust-mobile calculator).

| # | Proposal | Fixes | Cost |
|---|---|---|---|
| S1 | Tagged unions, exhaustive `match` | untyped states and messages | checker, patterns |
| S2 | Literal union types | strings with a fixed set of values | checker |
| S3 | Record types with defaults | field typos, scattered `init` | checker, constructor |
| S4 | Nested record update | `{...m, a: {...m.a, b: v}}` noise | parser (desugar) |
| S5 | `try … else` | load-or-default boilerplate | parser (desugar) |
| S6 | Trailing blocks for children | bracket-heavy UI code | parser, careful rule |
| S7 | Exact decimal literals | `rational(1, 10)` for 0.1 | lexer, value |
| S8 | Message lint | swallowed misspelt messages | `helix check` only |
| S9 | `fn f(x) { … }` block bodies | `= do { … }` ceremony | parser (desugar) |
| S10 | Small gaps: `t.0`, `..=`, `x in xs` | papercuts | parser |
| S11 | Destructuring in parameters | `fn area(r) = r.w * r.h` noise | parser (desugar) |
| S12 | Generic annotations | `Array[Int]` unwritable | parser, checker |

## S1. Tagged unions and exhaustive `match`

The largest gap. States and messages are strings or ad-hoc records today, and a value no arm
matches fails only at run time.

```helix
# Today
fn update(m, e) = match e.msg {
  "key" => calc.press(m, e.value),
  "env" => {...m, theme: e.value.get("theme") ?? m.theme},
  _ => m,                                   # a misspelt "kye" from the view lands here, silently
}

# Proposed
type Msg = Key(String) | Env(Environment) | Clear

fn update(m, e: Msg) = match e {
  Key(k) => calc.press(m, k),
  Env(env) => {...m, theme: env.theme ?? m.theme},
  Clear => calc.fresh(),
}                                           # helix check: "Msg.Clear has no arm" if one is missing
```

- `type` is a **contextual** keyword: only `type <Capitalised> =` at the top level starts a
  declaration. It cannot be reserved: `rm.type(...)` and other libraries use it as a name.
- Constructors are functions (`Key("7")`); a variant with several fields takes named ones:
  `Rect(w: Float, h: Float)`, built `Rect(w: 2.0, h: 3.0)`, matched `Rect(w, h)`.
- **Lowering:** a variant is a record with a tag the program cannot forge by spelling a record
  literal. Its JSON form is the UI event shape, `{"msg": "Key", "value": "7"}`, so a renderer's
  events decode into the declared message type and the frame protocol does not change.
  Printing shows `Key("7")`.
- **Exhaustiveness** is a check error when the scrutinee's type is known; `_` still allowed.
  With the type unknown, behaviour is today's (run-time "no arm matched").
- Engines: patterns already exist on all three; a variant pattern lowers to a record pattern on
  the hidden tag, so the VM and JIT need no new instruction.

## S2. Literal union types

```helix
type Theme = "light" | "dark"
type Op = "+" | "−" | "×" | "÷"

fn theme_of(m: {theme: Theme}) = m.theme
x: Theme = "drak"                           # check error: "drak" is not a Theme
```

The values stay plain strings at run time (zero cost, JSON unchanged); only the checker knows
the set. A `match` over a literal union is checked for exhaustiveness like S1.

## S3. Record types with defaults

```helix
# Today
fn init() = {toks: [], done: false, before: "", error: "", theme: "dark"}

# Proposed
type Model = {toks: [Token] = [], done: Bool = false, before: String = "", error: String = "",
              theme: Theme = "dark"}
init = Model()                              # every default
light = Model(theme: "light")               # named arguments, as Helix calls already work
m.thme                                      # check error: Model has no field `thme`
```

Values are ordinary records (structural, as today); the type gives the checker the field set and
`Model(...)` a constructor. Defaults follow the existing rule for parameter defaults (literal
constants), so construction is predictable.

## S4. Nested record update

```helix
# Today
{...m, settings: {...m.settings, sound: {...m.settings.sound, volume: v}}}

# Proposed
{...m, settings.sound.volume: v}
```

A path key is allowed only after a spread of the same record, and desugars to today's nested
spreads, so all engines already run it. A path through a missing field is the same error as
today's `m.settings.sound` would raise.

## S5. `try … else`

```helix
# Today
items = (try read_json("items.json")).value ?? []

# Proposed
items = try read_json("items.json") else []
```

Desugars to `do { r = try E; if r.ok then r.value else D }`. It differs from `??`: it falls back
on an error, not on `missing` (a successful `missing` stays `missing`). `try E` alone is
unchanged.

## S6. Trailing blocks for children

```helix
# Today
rm.card([rm.type("title-2", "Totals"), rm.row({title: "VAT", meta: vat})], "Summary")

# Proposed
rm.card("Summary") {
  rm.type("title-2", "Totals")
  rm.row({title: "VAT", meta: vat})
}
```

The block is one more argument, a list: each line one element, no commas. The rule must not
collide with record literals, so it applies **only** to `{` directly after a call's `)` on the
same line, and a block line of the form `name: value` is an error ("this is a block of children,
not a record"). The parameter it fills is the library's `children` parameter (named, so a
component chooses where children go). Markup (ADR 0061) stays; this is the non-markup spelling.
Ships last: it needs a corpus-wide check that no existing program changes meaning.

## S7. Exact decimal literals

```helix
# Today
price = rational(1999, 100)

# Proposed
price = 19.99d                              # an exact rational; prints 19.99
total = price * 3                           # 59.97, exactly
```

The `d` suffix makes a `Rational` (arbitrary precision, already a value type). Printing a
rational whose denominator is a power of ten as a decimal is part of the proposal (today it
prints `1999/100`). Mixing with `Float` follows today's rational rules.

## S8. The message lint

Not syntax: `helix check --lint` cross-references every message a view can send (`click:`,
`submit:`, markup `click="…"`) with `update`'s arms, and every arm with a sender. It reports "the
view sends `kye`; `update` has no arm for it" and "`update` handles `clear`; nothing sends it".
It works on today's string messages, so it can ship before S1.

## S9. Block bodies

```helix
# Today
fn add(m) = do {
  title = m.draft.trim()
  {...m, items: m.items.concat([title])}
}

# Proposed (PLAN.md §7.2)
fn add(m) {
  title = m.draft.trim()
  {...m, items: m.items.concat([title])}
}
```

Desugars to `= do { … }`. The last line is still the value; there is still no `return`.

## S10. Small gaps

```helix
pair.0                                      # today: pair[0]
1..=10                                      # today: 1..11
x in xs                                     # today: xs.contains(x); `in` is already reserved
```

## S11. Destructuring in parameters

```helix
# Today
fn area(r) = r.w * r.h

# Proposed
fn area({w, h}) = w * h
fn first([a, ...]) = a
```

Desugars to a parameter plus the destructuring that ADR 0046/0053 already define.

## S12. Generic annotations

```helix
fn mean(xs: Array[Float]) -> Float = xs.sum() / xs.count()
fn index(d: Dict[String, Int], k: String) -> Int = d.get(k) ?? 0
```

The checker already models `Array(T)` internally; this lets users write it. `Bytes`, `Rational`
and `GroupBy` become writable too.

## Declined

Still declined, with the reasons recorded where they were decided:

- **`return`, `while`, statement `if`, `break`.** Helix is expression-oriented; ADR 0066 gives
  loops a fold meaning. Early exit is `if … then … else`.
- **`Result<T, E>` and a `?` operator.** A raise already propagates and `try` catches it; a second
  error model would split every library (syntax-and-dx.md; ADR 0004 left it to a future ADR).
- **`|>`.** Methods resolve on the receiver (ADR 0045): `xs.map(f).sum()` already reads left to
  right.
- **Framework keywords** (`get "/path"`, `model`, `job`, `schedule`, `workflow`). Library
  functions over records carry them without growing the grammar.
- **`async`/`await` now.** The runtime model comes first (road-to-1.0.md v0.23), and an embedded
  runtime starts no threads of its own (ADR 0069).
- Ternary `?:`, `&&`/`||`, `!`, string `+`, chained comparisons, semicolons, mandatory `let`:
  unchanged from earlier decisions.
