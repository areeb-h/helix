# ADR 0073 — `t.0`, `a..=b` and `x in xs`: three spellings the parser writes out

- **Status:** Accepted — implemented (`src/lexer.rs`, `src/token.rs`, `src/parser.rs`,
  `src/fmt.rs`, `src/syntaxdocs.rs`)
- **Date:** 2026-12-03
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0062](0062-made-for-agents.md): make the first guess work, or refuse it naming the fix.
  - [ADR 0066](0066-for-loops.md) and [ADR 0061](0061-markup.md): the precedent — notation the
    parser turns into what already exists, so nothing after it changes.
  - `docs/syntax-and-dx.md` Proposal 3 (`a..b`, which left `..=` "for later if a need
    appears"); `docs/ROADMAP.md`, "Syntax gaps"; `docs/syntax-proposals.md` S10 (branch
    `claude/roadmap-1.0`).

## Context

Three things a newcomer (and an agent) writes first did not parse:

- `pair.0` — "expected a name after `.`, found a number". `pair[0]` works, and records use
  `.name`, so the asymmetry surprises.
- `1..=10` — `..` is exclusive, so an inclusive bound is `1..n + 1`.
- `x in xs` — `in` is reserved (for `let … in` and `for x in xs`), so the Python spelling was a
  parse error, and the answer is `xs.contains(x)`.

Each has one obvious meaning in terms of what Helix already runs.

## Decision

Each is written out by the parser into the existing construct, so the type checker, the fold, the
compiler, the VM and the JIT see exactly the program the old spelling is. A test compiles both
spellings through the whole front end and compares the bytecode
(`parser::spelling_tests`): there is nothing new to run and nothing to pay at run time.

### `t.N` is `t[N]`

- After a `.`, a whole number is a position: `t.0` is `Expr::Index` of `t` by `0`, at the
  position of the `.` (where `t[0]` puts it at the `[`), so every error is `t[0]`'s — `t.5` on a
  pair is "index 5 is out of bounds for a tuple of 2 values", the same words at the same column.
- The lexer reads a number straight after a `.` token as digits only, so `t.1.0` is two
  positions, not `t` then the Float `1.0`. A digit straight after a lone `.` parsed nowhere
  before (`x.5` was "expected a name"), so no working program changes; `3.mean()` and `1.5`
  lex as they did.
- It works on anything `[N]` does (an array's `xs.1` too), because it is `[N]`. A position too
  large for an integer is refused: "a position after `.` is a whole number". A computed position
  is `t[i]`.

### `a..=b` is `range(a, b + 1)`

- `..=` is one token. `a..b` was already `range(a, b)`; `a..=b` is the same call with the end
  `b + 1`. So it binds like `..` (looser than `+`: `0..=n - 1` is `0..=(n - 1)`), does not chain
  with either, a reversed `5..=1` is empty exactly as `range(5, 2)` is (a range counts up;
  `range(hi, lo, -1)` counts down), and the JIT's range fusion sees the call it always saw.
  `..` has no step, so neither has `..=`.
- `b + 1` is Helix's `+`: a Float end is refused by `range` as `0..2.5` is, and an end of
  `i64::MAX` wraps as `+` does, giving an empty range rather than one of 2^63 elements.
- **Not a pattern.** A `match` arm's `200..300` matches any NUMBER in `[200, 300)`. `1..=5` as a
  pattern would have to match 5.5 too, and `lo..hi + 1` would not; rather than pick, `..=` in a
  pattern is refused with the half-open spelling (`1..6`).

### `x in xs` is `xs.contains(x)`; `x not in xs` is `not xs.contains(x)`

- **Semantics are `contains`'s, whatever the right side is.** An array: an element (by `==`'s
  value equality). A string: a substring (`"" in s` is true, as `s.contains("")` is). A dict, or
  HTTP headers: a key. A range: an element (`9 in 0..=9`). A record has no `contains`, and `in`
  does not invent one: `"a" in rec` is refused as `rec.contains("a")` is, whose help names
  `rec.has(k)`. Choosing one method keeps one meaning: whatever `contains` comes to mean on a
  new type, `in` means too, and a user type answers `in` through its own `contains` (ADR 0045).
- **Precedence: `<`'s.** `x in xs and y` is `(x in xs) and y`; `a + 1 in xs` is
  `(a + 1) in xs`; `x in 0..n` is `x in (0..n)`; `x in xs == true` is `(x in xs) == true`. It
  does not chain, with itself or with `<` (`a < b in c`): "comparisons cannot be chained", as for
  `a < b < c`.
- **`not x in xs` is refused.** `not` binds tighter than every binary operator in Helix
  (`not a == b` is `(not a) == b`), so it would test whether `not x` is in `xs` — Python's
  reading is the opposite. Refused at the `in`, naming `x not in xs` and `not (x in xs)`. `x not
  in xs` is the spelling: `not` directly followed by `in`, after an operand, parsed nowhere
  before.
- **The other `in`s keep their meaning.** `for x in xs` reads its pattern before any expression,
  so its `in` is the loop's. In a `let` binding's value, an `in` outside any bracket opened since
  the value began is the `let`'s (`let x = 1 in x + 1` is unchanged); membership there is written
  in parentheses, `let ok = (x in xs) in …`. A body that is itself a membership,
  `let x = a in b in c`, reads two ways and is refused, naming both parenthesisations; a second
  `in` after a complete `let` body says membership in a value needs parentheses. In markup holes
  and interpolations each hole is parsed on its own, so `{x in xs}` is membership.
- **Order of evaluation** is `xs.contains(x)`'s: the collection, then the item. It differs from
  the written order only when both sides have effects (`print`), and is recorded rather than
  paid for with a temporary, which would make the program differ from the `contains` spelling.
- A `do` block's `x = e in body` (a `let` habit) still gets "unexpected `in` inside a `do`
  block" with the hint it had, when it is the block's last line: it would read as
  `x = body.contains(e)`, and a block that ends on a binding is refused anyway. Followed by
  more lines, `ok = x in xs` in a block is membership.

### `helix fmt`

`..=` never takes a space on either side, as `..` and `.` do (`1..=n`, `pair.0`); `in` and `not
in` are words and spaced as words. A file using all three is unchanged by `helix fmt`.

## Consequences

- `tests/corpus/syntax_gaps.helix` pins each form on the three engines, with the edge cases
  (reversed and one-element ranges, the empty substring, dict keys, the `let` and `for` `in`s,
  a match range, an out-of-range position's error being `t[5]`'s).
  `positions_inclusive_ranges_and_membership_say_what_their_old_spellings_say` (tests/cli.rs)
  holds the refusals and the formatter; `parser::spelling_tests` holds the bytecode identity.
- `helix describe range`, `helix describe in` and `helix describe position` document them, with
  executed examples.
- No AST node was added, so std.ui's compiled-in parse (ADR 0070) is unchanged, and so is its
  codec key.

## Rejected

- **`t.0` as a new field-like node.** It would be a second way to index that every pass must
  learn; `[N]` is already exhaustive across the engines.
- **`a..=b` as `range(a, b, inclusive)`, or a new builtin.** The JIT fuses `range(a, b)` by
  shape; a new form would need it taught again for no gain.
- **`in` as its own operator node.** `contains` already dispatches on every type, user types
  included (ADR 0045); a node would need three engines and the checker taught the same table.
- **Reading `not x in xs` as Python does.** It would make `not` bind differently before `in`
  than before `==`, which is the inconsistency the refusal avoids.
- **Records answering `in` by key.** A record's fields are its shape, not data, and the type
  checker already refuses a name a known record cannot have; `has` asks the run-time question.
