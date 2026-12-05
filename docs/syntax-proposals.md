# Syntax proposals (December 2026)

**Status: proposed.** Each item needs its own ADR before it is built, and lands only with tests on
all three engines, a corpus program, `helix fmt` support and docs. Ordered by value. "Today" is
valid Helix at `main` 19e9c3a; "Proposed" is not yet.

The bar for new syntax (ADR 0062): it must remove more code and more mistakes than it adds rules,
read the same to a person and an agent, and have one obvious lowering to what Helix already runs.
Several come from building a real app this month (the rust-mobile calculator).

| # | Proposal | Fixes | Cost |
|---|---|---|---|
| S1 | Tagged unions, exhaustive `match` — **designed, [ADR 0080](adr/0080-declared-types.md)–[0081](adr/0081-exhaustive-match.md) (proposed)** | untyped states and messages | checker, patterns |
| S2 | Literal union types — **designed, [ADR 0080](adr/0080-declared-types.md) (proposed)** | strings with a fixed set of values | checker |
| S3 | Record types with defaults — **designed, [ADR 0080](adr/0080-declared-types.md) (proposed)** | field typos, scattered `init` | checker, constructor |
| S4 | Nested record update | `{...m, a: {...m.a, b: v}}` noise | parser (desugar) |
| S5 | `try … else` | load-or-default boilerplate | parser (desugar) |
| S6 | Trailing blocks for children | bracket-heavy UI code | parser, careful rule |
| S7 | Exact decimal literals (decided: a `Decimal`, ADR 0087 G) | `rational(1, 10)` for 0.1 | lexer, value |
| S8 | Message lint — **built, [ADR 0072](adr/0072-the-message-lint.md)** | swallowed misspelt messages | `helix check` only |
| S9 | `fn f(x) { … }` block bodies | `= do { … }` ceremony | parser (desugar) |
| S10 | Small gaps: `t.0`, `..=`, `x in xs` — **built, [ADR 0073](adr/0073-positions-inclusive-ranges-membership.md)** | papercuts | parser |
| S11 | Destructuring in parameters | `fn area(r) = r.w * r.h` noise | parser (desugar) |
| S12 | Generic annotations — **designed, [ADR 0080](adr/0080-declared-types.md) (proposed)** | `Array[Int]` unwritable | parser, checker |
| S13-S22 | [The zero-cost tier](#further-the-zero-cost-tier) | checked, then erased | none at run time |
| S23 | [`while` loops](#s23-while) | loops of unknown length written as recursion | parser (desugar, ADR 0066 phase 2) |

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

**Decided (ADR 0087 G, 2026-12-05): the `d` suffix makes a built-in `Decimal`, not a
`Rational`.** A Decimal is a 64-bit coefficient and a scale, held in the value itself (no
allocation, where a Rational allocates per value); `+ - *` are exact and overflow is an error;
`/` asks for a scale and a rounding mode; it does not mix silently with `Float`. Exact fractions
stay `rational(a, b)`. Money (`std.money`, ADR 0084 §3) uses it at its edges.

## S8. The message lint

Not syntax: `helix check --lint` cross-references every message a view can send (`click:`,
`submit:`, markup `click="…"`) with `update`'s arms, and every arm with a sender. It reports "the
view sends `kye`; `update` has no arm for it" and "`update` handles `clear`; nothing sends it".
It works on today's string messages, so it can ship before S1.

**Built (ADR 0072).** It follows a message through wrappers' bodies (`ui.button`, an app's own,
`rm.button`) and reports only what it can prove; see the ADR for when it stays silent.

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

**Built (ADR 0073)**, each written out by the parser (bytecode identical to the old spelling).
`x not in xs` too; `not x in xs` is refused, `..=` is not a `match` pattern, and in a `let`
value membership goes in parentheses.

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

## Further: the zero-cost tier

**The rule for everything below:** a proposal either disappears at check time (the checker uses
it and the program it hands on is unchanged) or is rewritten by the parser into constructs the
three engines already run. Runtime cost is therefore zero by construction, and two tests hold it
there: the compiled bytecode equals the hand-written spelling's, and the `bench/embed` instruction
counts do not move (the CI gates of road-to-1.0.md milestone 5). The one real cost is check time, which is about a fifth
of a small app's start-up, so each proposal states its checker work and is measured on the
gallery before it lands. Several *remove* runtime work (S21, S20).

| # | Proposal | Erased at | Beats |
|---|---|---|---|
| S13 | Units of measure | check | Rust needs a crate (`uom`), Go and PHP have none |
| S14 | Tensor shapes in types | check | none of the three check shapes |
| S15 | DataFrame schemas: a misspelt column is a check error | check | Eloquent and Polars find it at run time |
| S16 | One query syntax for arrays of records and DataFrames — **extended to database tables, [ADR 0086](adr/0086-typed-data.md)** | parse | three syntaxes elsewhere |
| S17 | Injection-safe tagged strings: `sql"…"`, `html"…"` — **`sql"…"` is typed data's raw form, [ADR 0086](adr/0086-typed-data.md)** | parse | Laravel's raw queries and Go's `fmt.Sprintf` SQL |
| S18 | Patterns in function heads | parse | Rust and Go need a `match`/`switch` |
| S19 | `match` lambdas | parse | — |
| S20 | Declared effects (`pure fn`), checked | check | none of the three |
| S21 | `const`: guaranteed load-time evaluation | load | Rust `const fn` is restricted; Go has none |
| S22 | Duration literals: `500ms`, `2s` | lexer | Go's `500 * time.Millisecond` |

### S13. Units of measure

```helix
g = 9.81 m/s^2
t = 3.0 s
fall = 0.5 * g * t ** 2          # checked as m; a value in m/s^2 here is a check error
speed: Float<m/s> = fall / t
fall + t                         # check error: m + s
```

Units are part of the type, not the value (as in F#): at run time `g` is the Float `9.81`, so
arithmetic is exactly today's. Conversions are explicit (`to(fall, km)`) and fold to a constant
multiply. Unitless code is unchanged. Needs its own ADR (PLAN.md §7.5).

### S14. Tensor shapes

```helix
fn layer(x: Tensor[Float, [n, 784]], w: Tensor[Float, [784, 128]]) = x @ w   # Tensor[Float, [n, 128]]
layer(batch, weights_t)          # check error when a known dimension disagrees: [128, 784] vs [784, 128]
```

Known dimensions are checked at check time; named ones (`n`) unify; unknown ones keep today's run
time check. Shapes are erased.

### S15. DataFrame schemas

```helix
type People = Frame{name: String, age: Int, joined: Date}
people: People = read_parquet("people.parquet")      # checked once, at load: one schema compare
people.where(@agee > 30)         # check error: People has no column `agee` (did you mean `age`?)
people.agg({n: count(), m: mean(@name)})   # check error: mean needs a number, `name` is String
```

The only run-time work is the one schema comparison where the annotation meets the data, and the
reader already has the schema in hand. Every verb downstream is checked statically.

### S16. One query syntax

```helix
# Today: arrays use `it`, DataFrames use `@`
adults = people_list.where(it.age >= 18).sort_by(it.age)
adults = people_frame.where(@age >= 18).sort(@age)

# Proposed: `@field` also reads a field of each element of an array of records
adults = people_list.where(@age >= 18).sort(@age)
```

`@age` on an array of records is rewritten to `it.age` at parse time (where ADR 0052's predicate
values do not already apply), so the array path and its JIT kernels are unchanged. The same
query now reads the same over a list, a frame and (later) a SQL table.

### S17. Injection-safe tagged strings

```helix
rows = postgres_query(db, sql"select name from users where age > {min_age} and team = {team}")
page = html"<p>Hello, {name}</p>"       # {name} is escaped
```

`sql"…"` is rewritten at parse time into the text with placeholders (`$1`, `$2`) and the list of
values, which is what `postgres_query(url, text, params)` already takes; an interpolated value can
never become SQL. `html"…"` applies `html_escape` to each interpolation. A plain `"…"` given to
`postgres_query` with interpolations becomes a lint ("use sql\"…\""). It costs less than today's
string building.

### S18. Patterns in function heads

```helix
fn area(Circle(r)) = pi * r ** 2
fn area(Rect(w, h)) = w * h      # clauses of one function, checked exhaustive over Shape

fn fib(0) = 0
fn fib(1) = 1
fn fib(n) = fib(n - 1) + fib(n - 2)
```

Consecutive clauses with the same name become one function whose body is a `match`, so the JIT
still sees one function (`fib` stays eligible for native code).

### S19. `match` lambdas

```helix
labels = counts.map(match { 0 => "none", 1 => "one", n => "{n}" })
```

Rewritten to `(x) => match x { … }`.

### S20. Declared effects, checked

```helix
pure fn risk(p: Patient) = p.age * 0.02            # check error if it could reach a file, the network, a clock
fn save(inv) effects [db_write] = postgres_execute(db, sql"insert …", [])
```

Uses the effect analysis `helix effects` already does; the declaration is erased. `pure` also
lets fold evaluate and memoise calls it must skip today, so it can make programs faster.

### S21. `const`

```helix
const PRIMES = primes_below(100_000)     # evaluated at load (ADR 0050 fold), or a check error
const TABLE = build_lookup()             # never recomputed at run time
```

Today fold evaluates such calls when it can, silently. `const` makes it a promise: if fold cannot
(an effect, the fuel budget), it is an error naming why, rather than a silent run-time cost.

### S22. Duration literals

```helix
subscriptions: (m) => [ui.every(1s, "tick"), ui.after(800ms, "hint")]
```

`800ms` lexes to the Int `800` with the unit `ms` (S13), so `ui.every` keeps taking milliseconds
and a bare number still works. `2s` is `2000`, `1.5min` is `90000`.

### S23. `while`

```helix
# Today: a loop of unknown length is a tail-recursive function
fn root(x, g) = if abs(g * g - x) < 1e-12 then g else root(x, (g + x / g) / 2)

# Proposed (ADR 0066 phase 2, designed but not built)
fn root(x) = do {
  g = x
  while abs(g * g - x) > 1e-12 { g = (g + x / g) / 2 }
  g
}
```

For convergence, retries and simulations, where the number of steps is not known in advance and
`for` (a `reduce` over a known sequence) does not fit. **Lowering:** the parser writes a hidden
top-level tail-recursive function whose parameters are the names the loop carries (`g`) and the
outer names the condition and body read (`x`), and replaces the loop with a call to it:

```helix
fn __while_1(g, x) = if abs(g * g - x) > 1e-12 then __while_1((g + x / g) / 2, x) else g
```

The VM already runs a tail call as a jump (`tco_peephole`) and the JIT compiles numeric tail
loops natively, so `root` runs exactly as the hand-written recursion does: zero cost, checked by
comparing the bytecode of the two spellings. Tail calls do not count toward the recursion limit,
so a long loop does not hit it.

Rules, as for `for` (ADR 0066 phase 1): only names bound before the loop carry through it; a name
first bound inside the body is local to one pass; the loop's value is nothing, the carried names
are what it changes. No `break` or `continue`: put the stopping condition in the `while`. A loop
that never ends runs forever, like today's recursion; the runtime-control budgets of milestone 1 (instruction count,
deadline, cancel) are what will stop it.

## Declined

Still declined, with the reasons recorded where they were decided:

- **`return`, statement `if`, `break`, `continue`.** Helix is expression-oriented; ADR 0066 gives
  loops a fold meaning, and `while` (S23) a tail-recursive one. Early exit is `if … then … else`;
  a loop stops through its condition.
- **`Result<T, E>` and a `?` operator.** A raise already propagates and `try` catches it; a second
  error model would split every library (syntax-and-dx.md; ADR 0004 left it to a future ADR).
- **`|>`.** Methods resolve on the receiver (ADR 0045): `xs.map(f).sum()` already reads left to
  right.
- **Framework keywords** (`get "/path"`, `model`, `job`, `schedule`, `workflow`). Library
  functions over records carry them without growing the grammar.
- **`async`/`await` now.** The runtime model comes first (background tasks whose results arrive as events, road-to-1.0.md milestone 1), and an embedded
  runtime starts no threads of its own (ADR 0069).
- Ternary `?:`, `&&`/`||`, `!`, string `+`, chained comparisons, semicolons, mandatory `let`:
  unchanged from earlier decisions.
