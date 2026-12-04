//! The catalog of LANGUAGE FORMS — syntax, which has no name to look up.
//!
//! **Why this file exists.** `helix search` indexed the API catalog, so every builtin and
//! method was findable and *none of the syntax was*. A field report caught the sharpest
//! version: `helix search raw` returned four rows, all of them `d`**raw**`n at random`,
//! while `"""…"""` — the exact form the report was about — was invisible, because a raw
//! string is not a builtin. `helix search interpolation` returned nothing at all.
//!
//! The same report found `match` this way: a real control-flow form with guards and a `_`
//! default, absent from `AGENTS.md`, invisible to search, and unused across 2,315 lines
//! written by this project's own author — whose router is a twelve-arm `else if` ladder on
//! a String, which is what `match` is for. Nobody was wrong; the two places a writer looks
//! did not mention it.
//!
//! **Every example here is EXECUTED by the gate on all three engines**, exactly like the
//! API catalog's. A syntax note that has rotted is worse than none, because syntax is what
//! a reader trusts without checking.
//!
//! **`notes` carries the vocabulary the form does not contain.** A reader hunting for
//! `match` types "switch" or "case"; one hunting for `missing` types "null" or "none".
//! Searching by intent only works if the words a newcomer brings are somewhere in the
//! corpus, so they are put here deliberately rather than left to chance.

/// One language form: syntax rather than a callable, so it has a `form` where an API entry
/// has a signature.
pub struct SyntaxDoc {
    /// What a reader types after `helix describe`, and the primary search key.
    pub name: &'static str,
    /// The form as written, e.g. `match x { pat => expr, _ => expr }`.
    pub form: &'static str,
    /// One sentence of what it is.
    pub doc: &'static str,
    /// A complete program — run AS WRITTEN, not wrapped in `print`, because most forms
    /// here are statements rather than expressions.
    pub example: &'static str,
    /// Exact stdout of running `example`.
    pub example_out: &'static str,
    /// The surprise worth reading first, plus the words a searcher would arrive with.
    pub notes: &'static str,
}

/// Every language form, in rough order of how often not knowing it has cost someone.
pub static SYNTAX: &[SyntaxDoc] = &[
    SyntaxDoc {
        name: "match",
        form: "match x { literal => expr, name if cond => expr, _ => expr }",
        doc: "Dispatch on a value: literal arms, an optional guard, and `_` for the rest.",
        example: "fn size(n) = match n { 0 => \"none\", x if x > 10 => \"big\", _ => \"small\" }\nprint(size(0), size(20), size(3))",
        example_out: "none big small",
        notes: "The switch/case form. A long `else if` ladder on one value is what this replaces. \
                Arms are separated by commas and `_` is the default; a guard is `name if cond`. \
                Keywords a reader might arrive with: switch, case, pattern, dispatch, cond, ladder.",
    },
    SyntaxDoc {
        name: "raw-string",
        form: "\"\"\"text\"\"\"",
        doc: "A string with NO interpolation and no escapes — every character is literal.",
        example: "print(\"\"\"[0-9]{4} and a \\n stay literal\"\"\")",
        example_out: "[0-9]{4} and a \\n stay literal",
        notes: "THE form for regex patterns, because `{4}` in an ordinary string is interpolation \
                and silently becomes the number 4 (helix check refuses that). Also for Windows \
                paths, JSON templates, and any text with braces or backslashes. \
                Keywords: raw, verbatim, literal, escape, backslash, regex, pattern, template, heredoc, triple quote.",
    },
    SyntaxDoc {
        name: "interpolation",
        form: "\"text {expr} more\"",
        doc: "Embed any expression in a string; `{{` and `}}` are literal braces.",
        example: "n = 3\nprint(\"n={n} sum={n + 1} brace={{lit}}\")",
        example_out: "n=3 sum=4 brace={lit}",
        notes: "Strings have no `+`. This and `join` are the two ways to build one, and both are \
                linear. A `{` you mean literally must be doubled, or use a raw string. \
                Keywords: format, template, concatenate, concat, plus, append, f-string, sprintf, building.",
    },
    SyntaxDoc {
        name: "missing",
        form: "missing",
        doc: "The absent value. It PROPAGATES: any operation on it answers missing.",
        example: "print([1, missing, 3].drop_missing(), missing + 1, missing == missing)",
        example_out: "[1, 3] missing missing",
        notes: "Because `missing == missing` is missing, filtering with `== missing` finds NOTHING \
                silently; the keep-non-missing idiom is `where(@v == @v)` and the explicit form is \
                `drop_missing`. `d.get(k)` answers missing where `d.expect(k)` raises. \
                Keywords: null, none, nil, NA, NaN, absent, undefined, optional, empty, nothing.",
    },
    SyntaxDoc {
        name: "do",
        form: "fn f() = do { stmt\\n stmt\\n result }",
        doc: "A multi-statement body; the last expression is the value. Newlines separate, never `;`.",
        example: "fn f(x) = do {\n  a = x + 1\n  a = a * 2\n  a\n}\nprint(f(3))",
        example_out: "8",
        notes: "`fn` is item-level only — inside a `do` bind a lambda instead. Rebinding a name \
                shadows the previous one, which is how a body evolves state without `mut`. \
                Keywords: block, braces, statements, sequence, multiline, body, begin.",
    },
    SyntaxDoc {
        name: "for",
        form: "for x in xs { line\\n line }",
        doc: "A loop over a sequence. A name bound BEFORE the loop keeps what the body assigns to it.",
        example: "fn mean(xs) = do {\n  total = 0.0\n  n = 0\n  for x in xs {\n    total += x\n    n += 1\n  }\n  total / n\n}\nprint(mean([1, 2, 6]))",
        example_out: "3.0",
        notes: "A `for` loop IS A FOLD, written by the parser: the loop above is \
                `xs.reduce((total, n), (st, x) => …)` with the tuple packed and unpacked for you, so it \
                means the same on every engine and nothing is mutated — `total += x` rebinds a name. \
                Two rules follow. A name the body assigns that was bound before the loop (an earlier \
                line, a parameter) is CARRIED: each iteration starts with what the last one left, and \
                the name holds the final value afterwards. A name FIRST bound inside the body, and the \
                loop variable itself, belong to one iteration and do not exist after the loop. \
                The pattern is a name or positions: `for (k, v) in d.items() { … }`, \
                `for [a, b] in pairs { … }`; the sequence is anything `reduce` takes — an array, \
                `range(n)`, `0..n`, `d.items()`. It is a STATEMENT — a line of a `do` block or of \
                another loop, or a top-level statement, where the names it carries must be `mut` — \
                and has no value: build a collection with `xs.map(…)`. There is no `break` or \
                `continue` (cut the sequence first: `xs.take_while(p)`, `xs.filter(p)`), no `while` (a \
                tail-recursive function is that loop), and no assignment inside `if` (write \
                `total = if x > 0 then total + x else total`). A closure made in the body keeps that \
                iteration's values. \
                Keywords: loop, iterate, iteration, foreach, each, while, repeat, accumulate, counter, \
                running total, break, continue, range, imperative.",
    },
    SyntaxDoc {
        name: "+=",
        form: "name += value",
        doc: "Compound assignment: `n += 1` is `n = n + 1`. Also `-=`, `*=` and `/=`.",
        example: "fn f(x) = do {\n  n = x\n  n += 1\n  n *= 2\n  n -= 3\n  n /= 2\n  n\n}\nprint(f(4))",
        example_out: "3.5",
        notes: "A REBINDING, not a mutation: nothing that held the old value sees a new one. It is \
                allowed wherever `name = …` on an existing name is — a line of a `do` block or of a \
                `for` body, and the top level for a `mut` name — and refused on a name that is not \
                bound yet. Only a name can be updated: a field or an element is rebuilt \
                (`r = {...r, n: r.n + 1}`). `/=` divides as `/` does, so the result is a Float. \
                Keywords: increment, decrement, add assign, plus equals, augmented assignment, \
                compound, update, accumulate, counter, ++.",
    },
    SyntaxDoc {
        name: "where",
        form: "fn f(x) = expr where a = ..., b = ...",
        doc: "Bindings written AFTER the expression that uses them.",
        example: "fn hyp(a, b) = root where sq = a * a + b * b, root = sq.sqrt()\nprint(hyp(3.0, 4.0))",
        example_out: "5.0",
        notes: "Lets the answer lead and the scaffolding follow, so a one-line function stays one \
                line. Bindings may refer to earlier ones. \
                Keywords: let, local, helper, binding, temporary, intermediate, subexpression.",
    },
    SyntaxDoc {
        name: "if",
        form: "if cond then a else b",
        doc: "The conditional EXPRESSION — it has a value, and `else` is required.",
        example: "x = 5\nprint(if x > 3 then \"big\" else \"small\")",
        example_out: "big",
        notes: "There is no ternary `?:` and no parenthesized `if (c)`. For dispatch on one value \
                with several outcomes, `match` reads better. \
                Keywords: ternary, conditional, else, elif, branch, question mark.",
    },
    SyntaxDoc {
        name: "fn",
        form: "fn area(w: Int, h: Int) -> Int = w * h",
        doc: "Define a function. Parameter and return annotations are optional, checked by `helix check` before the program runs, and cost nothing at run time. A top-level name is bound once: a second `fn` of the same name is refused by `check`, naming the first — as `x = 1` then `x = 2` is refused.",
        example: "fn area(w: Int, h: Int) -> Int = w * h\nprint(area(3, 4))",
        example_out: "12",
        notes: "Type names: `Int`, `Float`, `Num` (either), `String`, `Bool`, `Array`, `Record`, `Dict`, \
                `Tuple`, `Function`, `DataFrame`, `Tensor`, `Dna`, `Any`. An `Int` annotation refuses a \
                Float argument; a `Float` one accepts an Int. `Record`, `Dict`, `Tuple` and `Function` say \
                what KIND of value arrives without fixing its shape: a wrong kind is refused at the call, \
                and inside the body the value's fields and methods are open. A lambda takes the same \
                annotations: `(x: Int) => x + 1`. A call to a function whose parameter is unannotated, or \
                annotated with an open kind (`Record`, `Dict`, `Tuple`, `Function`, `Array`), re-types its \
                body with what the call passes, so a shape computed from an argument reaches the caller; \
                `x: Any` opts a parameter out of that. A call with literal arguments to one of the \
                program's own functions is evaluated ONCE, before the program runs, and replaced by \
                its value (ADR 0050) — a library's render of a literal spec costs nothing at run time, \
                and a spec the library refuses is refused before the program runs, as a type error is. \
                A call whose arguments carry a record literal's keys, a top-level constant or a scalar \
                literal runs a clone of the function made for exactly that (ADR 0051), so a render on a \
                literal shape with request values pays only for the keys it was given. \
                Anything impure (output, time, a file, the network, a mutable global) is left to run \
                time exactly as written. \
                Keywords: function, define, signature, type, annotation, parameter, return, static, check, typed, constant folding, pure.",
    },
    SyntaxDoc {
        name: "destructure positions",
        form: "let [a, b] = pair in expr",
        doc: "Bind the parts of a tuple or an array by position; `[first, ...rest]` takes the rest.",
        example: "fn f(p) = let [a, b] = p in a * 10 + b\n[h, ...t] = [1, 2, 3]\nprint(f((1, 2)), f([3, 4]), h, t)",
        example_out: "12 34 1 [2, 3]",
        notes: "The same four positions as a record pattern: `let [a, b] = p in …`, `[a, b] = p` inside \
                `do { }`, `… where [x, y] = v` after a function, and `[a, b] = p` as a statement (with \
                `mut` and `export` as for any assignment) — and `a, b = p`, the bare statement, is the \
                same form. The value is evaluated once. It must be a tuple or an array of exactly as many \
                parts as the pattern names (or at least as many, with a `...rest`, which is then an \
                array's array or a tuple's tuple); the wrong length is an error, not `missing`, as \
                `xs[5]` on a short array is. Where the checker knows a tuple's shape, each part gets its \
                own type and the wrong length is refused before anything runs. Parentheses make a tuple, \
                not a pattern; a pattern does not nest — an element that is a pair is destructured in turn. \
                Keywords: pattern, unpack, tuple, array, positions, rest, head, tail, ADR 0053.",
    },
    SyntaxDoc {
        name: "destructure",
        form: "let {where, limit: lim} = spec in expr",
        doc: "Bind fields of a record by name; an absent field is `missing`, and `field: name` binds it under another name.",
        example: "fn build(spec) = let {where, limit: lim} = spec in \"{where} {lim}\"\nprint(build({where: \"x\"}), build({where: \"y\", limit: 3}))",
        example_out: "x missing y 3",
        notes: "The statement form `{where, limit} = spec` works at the top level and inside `do { }` \
                (with `mut` and `export` as for any assignment). The value is evaluated once; each read is \
                `spec.field` that answers `missing` instead of refusing an absent field. Where the checker \
                knows the record's shape, a name it cannot have is refused. Rename a field when the name \
                is taken — a module that defines `select` destructures a spec's `select` as `{select: sel}`. \
                Keywords: pattern, unpack, fields, spec, options record, rename, alias.",
    },
    SyntaxDoc {
        name: "lambda",
        form: "(x) => expr",
        doc: "An anonymous function value, bindable to a name or passed to a method.",
        example: "double = (x) => x * 2\nprint([1, 2, 3].map(double(it)), [1,2,3].reduce(0, (acc, x) => acc + x))",
        example_out: "[2, 4, 6] 6",
        notes: "The form to use inside `do { }`, where `fn` is not allowed. A function stored in a \
                record field is called as a method: `rec.f(x)`. Parameters take the annotations a `fn` \
                does: `(x: Int, y: Int) => x + y` — and they hold wherever the lambda is called from: by \
                name, as a record field `rec.f(x)`, or as a value `(rec.f)(x)`, `helix check` refuses a \
                wrong argument or count the same way. \
                Keywords: closure, anonymous, arrow, callback, function value, higher order.",
    },
    SyntaxDoc {
        name: "spread",
        form: "{...base, field: value, ...more}",
        doc: "A record built from other records: each `...spread` contributes a record's (or a dict's) fields, each named field one value, and a later part wins.",
        example: "base = {name: \"Ada\", age: 41}\nprint({...base, age: 42}, {...base, ...{city: \"oslo\", age: 43}})",
        example_out: "{age: 42, name: \"Ada\"} {age: 43, city: \"oslo\", name: \"Ada\"}",
        notes: "The one way to derive a record from an immutable one, and the one way to MERGE two: \
                `{...ADULTS, ...NEWEST}` combines two reusable query fragments, later fields winning, \
                exactly as `{...base, field: value}` lets a named field win. The spread comes first; \
                any number of spreads and fields may follow, in written order. A dict spreads as its \
                string keys. The checker follows a spread of a known record, so a typo after a merge is \
                refused; a spread whose shape it cannot see (a parameter, parsed JSON, a dict) makes \
                the result an open record. A field named twice in one literal is refused. \
                Keywords: spread, merge, update, copy with, combine records, object spread, scope.",
    },
    SyntaxDoc {
        name: "it",
        form: "xs.map(it * 2)",
        doc: "The current element inside a comprehension — no parameter to name.",
        example: "print([1, 2, 3].map(it * 2).where(it > 2).sum())",
        example_out: "10",
        notes: "These chains are the loop to reach for first — a `for` loop (`helix describe for`) is \
                for state that changes across the sequence. A numeric chain over packed arrays is \
                also what the JIT compiles — `helix jit-explain` says whether yours was. \
                Keywords: loop, for, each, iterate, element, current, implicit, placeholder, underscore.",
    },
    SyntaxDoc {
        name: "range",
        form: "a..b, a..=b",
        doc: "The whole numbers from `a` up to `b`: `..` stops before `b`, `..=` includes it.",
        example: "print(0..3, 1..=3, (1..=100).sum())",
        example_out: "[0, 1, 2] [1, 2, 3] 5050",
        notes: "`a..b` is `range(a, b)` and `a..=b` is `range(a, b + 1)`, written by the parser, so \
                they cost what `range` costs and the JIT fuses them the same. `..` binds looser than \
                `+` (`0..n + 1` is `0..(n + 1)`) and does not chain; a reversed range is empty, never \
                counting down — `range(hi, lo, -1)` does that — and `..=` cannot end at the largest Int, \
                which has no next one (`a..b` stops before it). In a `match` arm, `200..300` matches \
                any NUMBER in the half-open interval; `..=` is not a pattern there, because `1..=5` \
                would have to match 5.5. \
                Keywords: range, interval, inclusive, exclusive, upto, through, sequence, count, \
                integers, 1 to n.",
    },
    SyntaxDoc {
        name: "in",
        form: "x in xs, x not in xs",
        doc: "Membership: `x in xs` is `xs.contains(x)`; `x not in xs` is `not xs.contains(x)`.",
        example: "print(2 in [1, 2], \"ell\" in \"hello\", \"b\" not in [(\"a\", 1)].to_dict(), 3 in 1..=3)",
        example_out: "true true true true",
        notes: "It means what `contains` means on the right-hand value: an ELEMENT of an array, a \
                SUBSTRING of a string, a KEY of a dict or of headers. A record has no `contains`; \
                ask it `rec.has(\"key\")`. It binds like `<`, so `x in xs and ok` is \
                `(x in xs) and ok`, and it does not chain. `not x in xs` is refused, because `not` \
                binds tighter than any operator: write `x not in xs`. Inside a `let` value, `in` \
                ends the value — `let ok = (x in xs) in …` needs the parentheses — and `for x in xs` \
                is still a loop. The item is evaluated before the collection, as written. \
                Keywords: in, membership, contains, includes, has, element of, member, not in, \
                substring, key exists.",
    },
    SyntaxDoc {
        name: "position",
        form: "t.0, t.1",
        doc: "A part of a tuple (or an element of an array) by position: `t.0` is `t[0]`.",
        example: "pair = (\"Ada\", 36)\nnested = (1, (2, 3))\nprint(pair.0, pair.1, nested.1.0)",
        example_out: "Ada 36 2",
        notes: "Written by the parser as `t[0]`, so an out-of-range position is `t[5]`'s error and \
                costs nothing more. `t.1.0` is two positions. The position is a literal whole \
                number; a computed one is `t[i]`. \
                Keywords: tuple, field, index, element, first, second, pair, position, .0, .1.",
    },
    SyntaxDoc {
        name: "column",
        form: "df.where(@name > 1)",
        doc: "`@name` refers to a DataFrame column inside a frame verb. Anywhere else a column expression is a VALUE — the record that describes it (ADR 0052): `@age > lo` is `{kind: \"bin\", op: \">\", left: {kind: \"col\", name: \"age\"}, right: {kind: \"lit\", value: lo}}`, which a library reads like any record and a frame verb takes back through a name: `p = @age > lo` then `df.where(p)`.",
        example: "p = @a > 1\nprint(p.op, p.left.name, dataframe({a: [1, 2, 3]}).where(p).count())",
        example_out: "> a 2",
        notes: "A bare `name` would be an ordinary binding, so the `@` is what makes a column \
                reference visible at the call site. \
                A column takes the String tests too — starts_with, ends_with, contains and re_match — so a text filter is a query rather than a round trip through JSON. \
                The kinds of a predicate record: col {name}, lit {value}, bin {op, left, right}, not {expr}, neg {expr}, is_missing {expr}, is_nan {expr}, is_finite {expr}, str {name, expr, args}; a lit whose value is a predicate is that predicate (`p and @x > 1` writes `p` as a leaf). To combine two predicate values, write the record: `{kind: \"bin\", op: \"and\", left: p, right: q}`. The argument of a frame verb's name is the frame's: a record's `where` receives a predicate through a binding, never as `@age > 1` written in place. Keywords: dataframe, column, field, select, filter, expression, reference, table, regex, text, string, predicate, condition, value, record, kind, orm, sql, where.",
    },
    SyntaxDoc {
        name: "try",
        form: "try (expr)",
        doc: "Run an expression that may raise, answering {ok, value, error} instead.",
        example: "r = try (1 % 0)\nprint(r.ok, r.error)",
        example_out: "false modulo by zero",
        notes: "It binds TIGHTER than operators, so write `try (a + b)` — never `try a + b`. Do not \
                use it as a type test: it is far more expensive than `type_of`. \
                Keywords: error, exception, catch, rescue, result, fallible, handle, recover, panic.",
    },
    SyntaxDoc {
        name: "mut",
        form: "mut n = 0",
        doc: "A rebindable top-level binding — the only mutable state in the language.",
        example: "mut n = 0\nn = n + 1\nprint(n)",
        example_out: "1",
        notes: "TOP-LEVEL ONLY, and that is a design question rather than a spelling one: a function \
                body evolves state by rebinding inside `do { }`, and state crossing a sequence is \
                threaded — by a `for` loop, which carries the names bound before it, or by `reduce`. \
                Reach for `mut` only for state that must outlive a call. \
                Keywords: mutable, variable, assign, reassign, update, counter, accumulator, global, state.",
    },
    SyntaxDoc {
        name: "import",
        form: "import lib.stats as st",
        doc: "Bring in another module: whole, aliased, specific names, or every export.",
        example: "print(1)",
        example_out: "1",
        notes: "`import lib.stats` for `lib/stats.helix`, `as st` to alias, `import lib.stats.{mean, sd}` \
                to bring names in unqualified, or `import lib.stats.*` for every export — \
                `import lib.stats.* except {mean}` declines some. A glob name that is a builtin is \
                refused unless the file also imports it by name or declines it; an `except` name must \
                be an export. Not `use`, not `from … import …`. A LIBRARY is a dependency, not a path: \
                declare it in `helix.toml` (`[dependencies] rm = { path = \"../rm\" }`, or a `url` tarball \
                pinned by its `sha256`), run `helix sync`, and its name starts every import of it from any \
                file — `import rm` (the package's `rm.helix`), `import rm.widgets.button.{button}`, and \
                `<rm.Button>` in markup — with no `HELIX_PATH`. \
                Keywords: module, use, require, include, package, library, namespace, dependency, glob, star, wildcard, helix.toml.",
    },
    SyntaxDoc {
        name: "export",
        form: "export fn total(xs) = xs.sum()",
        doc: "Make a function or a constant importable: only `export` names cross a module boundary.",
        example: "export N = 3\nexport fn twice(x) = x * 2\nprint(twice(N))",
        example_out: "6",
        notes: "`export fn name(…) = …` for a function and `export NAME = value` for a module constant \
                (`export STYLE = \"\"\"…\"\"\"`, `export SIZES = [8, 12, 16]`). Both import the same way: \
                `import lib.theme.{STYLE, twice}`, or `th.STYLE` after `import lib.theme as th`. A name without \
                `export` is private to its file, and importing it is refused at the import, naming the module. \
                An exported function may use the file's private names. \
                Keywords: export, public, pub, visibility, constant, const, module constant, library, api.",
    },
    SyntaxDoc {
        name: "app",
        form: "import std.ui",
        doc: "Build an app: model, update and view in Helix, rendered in a browser — components, charts, motion.",
        example: "print(view_html({tag: \"b\", props: {class: \"note\"}, children: [{tag: \"#text\", text: \"hi\"}]}))",
        example_out: "<b class=\"note\">hi</b>",
        notes: "THE APP LIBRARY (ADR 0055), compiled into `helix`, so it imports from any directory. An app is \
                `ui.app({title, init, update: (model, event) => model, view: (model) => tree})`; an event is \
                `{msg, value}`. Components: `column`/`row`/`cluster`/`grid`, `card`, `button`, `text_input`, \
                `textarea`, `select`, `checkbox`, `toggle`, `slider`, `form` with `required`/`min_length`/`pattern`, \
                `tabs`, `menu`, `dialog`, `sheet`, `toasts` (with an action), `tooltip`, `progress`, `ring`, `skeleton`, \
                `badge`, `segmented`, `chips`, `radio_group`, `stepper`, `search_field`, `list`/`list_item`, `avatar`, \
                `stat_tile`, `breadcrumbs`, `icon`, `fab`, `shell`/`rail`/`toolbar`, `context_menu`, `command_palette`, `split_view`, `sortable`, \
                `tree`, `disclosure`/`accordion`, `popover`, `spinner`, `stack` (screens pushed, popped and \
                swiped back), `large_title`, `swipe_row`, `board`, \
                `carousel`, `symbol`, `data_table` (a DataFrame, \
                virtualised), `line_chart`/`scatter_chart`/`bar_chart`; timers with `every(ms, msg)` and the window's \
                environment with `environment(msg)` (see `environment`) in `subscriptions`; the device (share sheet, clipboard, \
                notifications, camera) with `request(msg, kind, args, key)` in `requests` (see `requests`). Accessible by construction, light and dark, motion run by the GPU. A DESIGN is \
                `ui.design({seed: \"#4f46e5\", material: \"hybrid\" | \"glass\" | \"tonal\", shape, density})` given as \
                `design:` (ADR 0056): colours computed in OKLCH with contrast proven (`ui.contrast_report`), \
                concentric corners (`ui.geometry`), spring motion and shared elements (`share:`). GESTURES \
                (ADR 0057) are props too: `drag` (with `drag_axis`, `drag_commit`), `reorder`, `resize` and \
                `handle`, `reorder_group` and `drop` — the page drags, the app gets one event when it is \
                let go. \
                STYLING is Tailwind's class names, generated by Helix as the view renders (ADR 0060): \
                `class: \"p-4 rounded-card bg-accent hover:bg-accent/90 md:grid-cols-3\"`, with the \
                design's tokens as names (`bg-accent`, `text-muted`, `rounded-card`, `shadow-2`) — no \
                build step; `stylesheet: \"tokens\"` or `\"none\"` drops std.ui's look for a design system's own, and `data:` \
                carries its variants (see `styling`). Views can be written as MARKUP (ADR 0061; see `markup`): \
                `<ui.Button caption=\"Save\" msg=\"save\" />`, `<li class=\"row\">{x}</li>`. \
                `ui.replay(spec, events)` returns every screen as HTML — testable without a browser, the same \
                on all three engines. `helix run app.helix` prints a link (add `--open`, or `window: true` in a `--features desktop` build for a native \
                window); `helix run --watch app.helix` reloads on save with the \
                model kept, and keeps the running app when a save does not check; see \
                `examples/apps/gallery.helix`. A `std/ui.helix` on `HELIX_PATH` overrides the built-in copy. \
                Keywords: std.ui, gui, ui, interface, window, desktop, web, dashboard, component, widget, button, form, \
                chart, plot, interactive, elm, model view update, drag, gesture, swipe, reorder, sortable, resize, split, tree, tailwind, css, utility, class, style.",
    },
    SyntaxDoc {
        name: "markup",
        form: "<li class=\"row\" click=\"open\" value={f.id}>{f.name}</li>",
        doc: "Write a view as markup: elements, attributes, text and `{expr}` holes, turned into view data by the parser.",
        example: "name = \"Ada\"\nprint(view_html(<p class=\"note\">Hi, <b>{name}</b></p>))",
        example_out: "<p class=\"note\">Hi, <b>Ada</b></p>",
        notes: "MARKUP (ADR 0061) is the record `ui.el` builds: `<div class=\"card\">…</div>` is `{tag: \"div\", \
                props: {class: \"card\"}, children: […]}`, so nothing after the parser knows it exists. A `<` \
                followed by a letter or `>` starts markup unless a value just ended (`a <b` still compares). \
                Attributes: the runtime's props by name (`class`, `click`, `value`, `key`, `enter`, `drag-axis`…), \
                `aria-label` into `aria`, `data-variant` into `data` (checked: a plain lower-case name, never a runtime hook \
                like `data-click`), anything else (`href`, `type`) into `attrs`; a bare one is \
                `true`; `\"…\"` interpolates; `{expr}` is any expression; `{...rec}` spreads props. `class` takes a \
                list (`class={[\"row\", if on then \"on\" else missing]}`). A child `{…}` may be a node, text, a \
                number, a list (flattened), or `missing`/a Bool (nothing). `<>…</>` is a list. A capitalised tag is \
                a COMPONENT, any function: `<TodoItem label=\"x\" done />` calls `todo_item(label: \"x\", done: \
                true)`, children are its `children`, and `<ui.Button caption=\"Save\" msg=\"save\" />` calls \
                `ui.button`. `onClick` is refused: a view sends messages (`click=\"save\"`). \
                `class:done={it.done}` adds one class while the condition holds; inside markup an `if` \
                may leave out `else` (`{if busy then <Spinner />}` renders nothing when false); and \
                `{items.map(<li>{it}</li>)}` loops without a lambda. \
                Keywords: jsx, tsx, html, markup, element, tag, template, component, props, children, react, view.",
    },
    SyntaxDoc {
        name: "events",
        form: "<button click=\"save\" value={item.id}>",
        doc: "Every prop a view can carry: the events it sends to `update`, keys, motion, gestures and focus.",
        example: "print(view_html(<button click=\"save\" value={7}>Save</button>))",
        example_out: "<button data-click=\"save\" data-value=\"7\" data-value-type=\"number\">Save</button>",
        notes: "EVENTS (each names the message; `update` gets `{msg, value}`): `click` (with `value={…}` as \
                its payload), `dblclick`, `contextmenu` (value `{value, x, y}`), `input` (every keystroke; \
                value is the text, a number for `type=\"number\"`/`\"range\"`, a Bool for a checkbox), `change` (a \
                committed field: checkbox, select, radio), `submit` (a `<form>`; value is a record of its \
                named fields), `dismiss` (a press outside the node, or Escape: how to close a menu, cancel an \
                edit, close a dialog), `scroll` (value is the offset in px). KEYS: `keydown=\"key\" \
                shortcuts=\"Enter Escape Space ArrowUp ArrowDown Ctrl+K Alt+ArrowLeft /\"` sends the chord typed as \
                `value`; a chord is modifiers (`Ctrl` — Command on a Mac counts —, `Alt`, `Shift` only for \
                keys that print nothing) then the key: a letter in upper case (`S`, `Ctrl+K`), a printed \
                character as itself (`/`, `?`), `Space`, `Enter`, `Escape`, `Tab`, `Backspace`, `Delete`, \
                `ArrowUp`…, `Home`, `End`, `F2`. The nearest node with `keydown` listing the chord gets it; in \
                a text field only Ctrl/Alt chords, Escape, Enter and the vertical arrows do; inside \
                `role=\"tree\"`, `\"menu\"`, `\"tablist\"` or `\"radiogroup\"` the arrows, Home, End and Enter belong to \
                the widget. There are NO focus, blur, hover, key-up or mouse-move events: use `dismiss`, \
                `hover:` utilities and `ui.tooltip`. FOCUS: `autofocus` focuses a node when it appears \
                (change its `key` to focus it again). MOTION: `enter=` and `exit=` play a preset when a node \
                arrives or leaves — `fade`, `rise`, `pop`, `grow`, `sheet`, `push`, and the emphasis \
                presets `bounce`, `wiggle`, `pulse`; `layout` animates a node to its new place; `share=\"name\"` \
                morphs a node into the next one with the same name. A re-keyed node (`key=\"n{count}\"`) \
                replays its `enter`. GESTURES: `drag=\"msg\"` (`drag_axis`, `drag_commit`), `reorder=\"msg\"` on a \
                list of keyed children (`reorder_group` to trade between lists), `drop=\"msg\"`, `resize=\"msg\"`, \
                `handle`. TIMERS: `subscriptions: (m) => [ui.every(1000, \"tick\")]` sends `{msg: \"tick\", value: \
                <seconds since 1970>}` every second while the model asks for it (the first \
                one period after it first asks; clicks and keys carry no time, so keep the last tick's); `ui.after(800, \"flip-back\")` \
                is sent ONCE, 800 ms after the model first lists it (stop listing it and ask again to rerun \
                it). `ui.environment(\"env\")` sends the safe area, light or dark, reduced motion, contrast, pointer and \
                size, and again when they change (see `environment`); `ui.lifecycle(\"life\")` sends \"foreground\" or \
                \"background\" (see `lifecycle`). DATA: `data: {variant: \"primary\"}` is \
                `data-variant=\"primary\"` (see `styling`). A `value` reaches `update` as the type \
                the view gave it — `value={7}` is 7, `value={true}` is true, text is text — in a browser as \
                in `ui.replay`. \
                Keywords: event, events, onclick, on click, handler, listener, dblclick, double click, keydown, \
                key, keyboard, shortcut, shortcuts, hotkey, chord, blur, focus, hover, mouse, escape, submit, \
                change, input, animation, animate, transition, enter, exit, timer, interval, timeout, delay.",
    },
    SyntaxDoc {
        name: "hooks",
        form: "<div onscreen>",
        doc: "The runtime hooks: the attributes a renderer gives behaviour to, on any markup — public, and versioned with the frames.",
        example: "print(view_html(<div onscreen>Menu</div>))",
        example_out: "<div data-onscreen=\"true\">Menu</div>",
        notes: "A view's behaviour is DATA on its nodes, never a handler, and it is the same on any markup: std.ui's \
                components set these, and so can yours. Each is written by its prop (`click` is `data-click`, \
                `drag` is `data-drag`, `onscreen` is `data-onscreen`; see `events`), the dialog's and the \
                carousel's by `ui.dialog` and `ui.carousel`; all are reserved, so a view's `data:` cannot set \
                one. EVENTS: `data-click` \
                (with `data-value`, `data-value-type`), `data-dblclick`, `data-contextmenu`, `data-input`, \
                `data-change`, `data-submit`, `data-dismiss`, `data-scroll`, `data-keydown` with \
                `data-shortcuts`, `data-copy`. GESTURES: `data-drag` (`data-drag-axis`, `data-drag-commit`, \
                `data-drag-handle`), `data-reorder` (`data-reorder-group`), `data-drop`, `data-resize`. MOTION: \
                `data-enter`, `data-exit`, `data-layout`, `data-share`. FOCUS AND PLACE: `data-key` (identity), \
                `data-reveal`, `autofocus` (and focus goes back to the opener when it closes), \
                `onscreen` (kept inside the window: a menu at the pointer), `roving` (one tab \
                stop among siblings, moved by the arrow keys), `tree_select` and `tree_toggle` (a \
                `role=\"treeitem\"`'s row and its open/close control, for the tree's keys), `<dialog \
                data-modal data-open=\"true\">` (shown modally while open). SCROLLING: `data-carousel` (sends the \
                page index it settles on), `data-scroll-target` with `data-scroll-index` or `data-scroll-step` \
                (buttons that scroll it). A renderer never looks a node up by a class name: classes are \
                styling. The list is part of the frame protocol's version (docs/frames.md, \"Runtime hooks\"): \
                a hook may be added within a version, and none changes or goes without a new one. \
                Keywords: hook, hooks, data attribute, behaviour, renderer, dialog, modal, focus trap, menu, \
                tree, carousel, roving tabindex, keep on screen, contract, api.",
    },
    SyntaxDoc {
        name: "styling",
        form: "ui.app({..., style: lib.CSS, stylesheet: \"full\" | \"tokens\" | \"none\"})",
        doc: "Where an app's CSS lands: std.ui's two cascade layers, the utilities, the app's `style`, and how a design system brings its own look.",
        example: "import std.ui\nprint(view_html(<button class=\"btn\" data-variant=\"primary\" data-size=\"sm\" aria-pressed={true}>Go</button>))",
        example_out: "<button class=\"btn\" aria-pressed=\"true\" data-variant=\"primary\" data-size=\"sm\">Go</button>",
        notes: "THE CASCADE, in page order. The page's first `<style>` is (1) `@layer hx-components, hx-utilities;` — the only \
                two layers, declared first, in that order; (2) `:root { --spring-… }`, the springs the page's own motion reads \
                (unlayered custom properties); (3) the design's tokens, `:root {…}` and `:root[data-theme=\"dark\"] {…}`, and the \
                `.hx-scope` rules of `ui.scoped`; (4) `@layer hx-components { … }`, std.ui's reset, page look and components; \
                (5) the app's `style:`, as written and UNLAYERED. The second `<style>` is (6) `@layer hx-utilities { … }`, the \
                utilities the view uses, written as it renders. So a utility beats a component rule whatever the selector, and \
                the app's `style` beats both (only an `!important` inside a layer beats an unlayered rule). Inside the \
                utilities the order is Tailwind's, not the order of the classes: by property, then variants after the base \
                (`hover:` and the others, then the breakpoints from `sm:` up), so `p-2 md:p-4` works written either way. \
                STYLESHEET: `\"full\"` (the default) is all of std.ui's; `\"tokens\"` keeps its custom properties only — the \
                design's colours, radii, paddings, shadows, type, fonts, springs, and the light and dark `color-scheme` — and \
                draws nothing; `\"none\"` keeps only what the page's script needs: the springs and their transition values \
                (`--spring-*`, `--sp`, `--fx` and their `-fast`/`-slow`), the gesture rules (`touch-action` on what drags, no \
                text selection while a gesture holds, the dragged node above its siblings with no transition of its own), the \
                layer a shared-element morph draws its old node in, and reduced motion cutting every transition and \
                animation (by `!important`, so a stylesheet cannot turn it back on). Neither of the two has std.ui's reset \
                (`box-sizing: border-box`, unstyled lists and buttons): a design system brings its own. Anything else is \
                refused at `ui.app`. In every mode the utility generator runs, and a token utility still writes its token: \
                `bg-accent` is `background-color: var(--accent)` — the names are an interface the design system implements. \
                The ones utilities read: the colours `--bg --surface --surface-2 --surface-3 --fg --muted --line \
                --line-strong --accent --accent-fg --accent-soft --accent-text --danger --danger-soft --success --success-soft \
                --warning --warning-soft --focus --chart-1`…`--chart-6 --hover --press --scrim --card-bg --overlay-bg \
                --frame-bg --page`; radii `--r-card --r-ctl --r-field --r-chip --r-list --r-row --r-overlay --r-item --r-sheet \
                --r-window --r-in-card --r-in-sheet`; paddings `--pad-card --pad-list --pad-overlay --pad-sheet --inset`; \
                shadows `--e-1`…`--e-3`; type `--type-<style>` and `--track-<style>`; fonts `--font --mono`; and a plain \
                `border` is `--line`, a `ring` `--focus`, a ring's offset `--surface`. Under `\"none\"` one that no stylesheet \
                on the page defines is named once on stderr when a page first uses it (not by `helix check --lint`, which \
                sees one file, while a design system's tokens are in its own module). A LIBRARY ships its CSS as a string \
                the app passes as `style:` (`export CSS = \"\"\"…\"\"\"`; several join as `style: \"{lib.CSS}{MINE}\"`) — the \
                one way CSS reaches the page. Put its component rules inside `@layer hx-components { … }`, so the app's \
                utilities still beat them and the app's own unlayered rules beat both; a layer of its own declared there \
                would come after `hx-utilities`, and beat the utilities. Its tokens go unlayered on `:root` (and \
                `:root[data-theme=\"dark\"]`, which follows the app's `theme:`). VARIANTS AND STATES are data on the element: \
                `data: {variant: \"primary\", size: \"sm\"}` (markup: `data-variant=\"primary\"`) is `data-variant=\"primary\" \
                data-size=\"sm\"`, which a stylesheet matches (`[data-variant=\"primary\"]`, or the utility \
                `data-[variant=primary]:bg-accent`); a number or Bool is written as its text and `missing` leaves it out. A \
                name is lower-case letters, digits and `-` (`_` in a record), starting with a letter, and never one of the \
                runtime's own hooks (`data-click`, `data-key`, `data-drag`… are refused with the prop that sets them), so a \
                variant taken from data can never become an event wire. ARIA states are `aria:` (`aria: {checked: true, \
                current: \"page\"}` is `aria-checked=\"true\" aria-current=\"page\"`; `selected`, `pressed`, `expanded` the \
                same) and match `aria-checked:` utilities. MOTION: `ui.spring(response, damping)` is a design system's spring \
                as `{easing, ms, duration}` — `transition: transform {s.duration} {s.easing}`. \
                Keywords: css, stylesheet, cascade, layer, @layer, order, specificity, override, theme, design system, \
                library, tokens, variables, custom properties, reset, preflight, unstyled, headless, data attribute, data-*, \
                variant, state, aria, aria-checked, aria-selected, aria-current, aria-pressed.",
    },
    SyntaxDoc {
        name: "environment",
        form: "subscriptions: (m) => [ui.environment(\"env\")]",
        doc: "Where the app is shown, as an input: safe area, corners, light or dark, reduced motion and transparency, contrast, pointer and size.",
        example: "import std.ui\nprint(ui.environment(\"env\"))",
        example_out: "{environment: \"env\"}",
        notes: "`ui.environment(msg)` in `subscriptions` sends `{msg, value: {safe_area: {top, right, bottom, left}, \
                corner_radius, theme, reduced_motion, reduced_transparency, contrast, pointer, width, height}}` to `update` \
                once when the model first lists it and again whenever any field changes — never twice for the same record. \
                `theme` is the person's preference (\"light\" | \"dark\"; the app's own is `theme:`), `contrast` is \"more\" | \
                \"less\" | \"no-preference\" | \"custom\", `pointer` the primary one, \"coarse\" (a finger) | \"fine\" | \"none\", \
                and the lengths are CSS px. In a browser the page measures it: media queries, the window's size, and the \
                safe area by a CSS `env(safe-area-inset-*)` probe; a browser cannot know a screen's corner radius, so \
                `corner_radius` is `missing`. A NATIVE HOST (the in-process link, ADR 0069 D3) supplies the same record as an \
                event body: `{\"environment\": {\"safe_area\": {\"top\": 47, \"right\": 0, \"bottom\": 34, \"left\": 0}, \
                \"corner_radius\": 55, \"theme\": \"dark\", \"reduced_motion\": false, \"reduced_transparency\": false, \
                \"contrast\": \"no-preference\", \"pointer\": \"coarse\", \"width\": 393, \"height\": 852}}`, whole or in part. \
                PRIVACY: only these nine fields reach `update`, each of its kind — a field that is not one of them is dropped, \
                and one of the wrong kind (a negative length, an unknown word) is `missing` — so what an app can learn of its \
                surroundings is exactly this list; the page reports it only to its own app, and the app hears it only when it \
                listens. It arrives as an ordinary event, so a recorded session holds it like a click and `helix replay` plays \
                it back exactly. A model that first lists it after a timer's tick hears it at the next event or change. \
                THE FIRST FRAME (ADR 0075): a native host gives the environment it knows when it starts the app \
                (`Config::environment` in `helix::embed`), and a renderer may send it with its subscription (`/events?env=…`), so \
                `update` hears it before the first view and an app whose `theme:` follows the device starts in the \
                device's theme, with no second frame to correct it (the page script does not send it yet). \
                Keywords: environment, safe area, safe-area-inset, notch, cutout, corner, rounded corners, dark mode, \
                prefers-color-scheme, reduced motion, prefers-reduced-motion, reduced transparency, contrast, high contrast, \
                prefers-contrast, pointer, touch, coarse, viewport, window size, resize, media query, matchMedia.",
    },
    SyntaxDoc {
        name: "lifecycle",
        form: "subscriptions: (m) => (if m.running and m.shown then [ui.every(50, \"tick\")] else []).concat([ui.lifecycle(\"life\")])",
        doc: "Whether the app is shown, as an input: `ui.lifecycle(msg)` sends \"foreground\" or \"background\" when it changes.",
        example: "import std.ui\nprint(ui.lifecycle(\"life\"))",
        example_out: "{lifecycle: \"life\"}",
        notes: "ADR 0075. `ui.lifecycle(msg)` in `subscriptions` sends `{msg, value: \"foreground\" | \"background\"}` to \
                `update` once when the model first lists it (if the host has said which) and again whenever it \
                changes — never twice for the same state. \"background\" is NOT SHOWN at all: another app in front, the \
                screen off; a screen that shows the app is \"foreground\", focused \
                or not. Until it is told, an app is shown. THE RUNTIME PAUSES NOTHING BY ITSELF: a timer runs while the \
                model lists it, so list it only while shown — `\"life\" => {...m, shown: e.value == \"foreground\"}` and \
                `if m.running and m.shown then [ui.every(50, \"tick\")] else []` — and keep time from the clock, not from \
                counting ticks. WHO SAYS IT: a native host with `Event::lifecycle(Lifecycle::Background)` (Android's \
                `onStop`; `Foreground` at `onStart`), or any renderer with the report `{\"environment\": {\"lifecycle\": \"background\"}}`; \
                the browser page and the desktop window do not report it yet, so there an app stays shown. A host keeps the model when the app goes \
                to the background (`App::model`, after the report, so the kept model has heard it). A state that is not one \
                of the two is refused and never reaches `update`; an app that does not list it runs nothing and draws \
                nothing for it. An ordinary event: a recorded session holds it and `helix replay` plays it back; \
                `ui.simulate(spec, [{environment: {lifecycle: \"background\"}}])` tests it. Keywords: lifecycle, foreground, background, \
                pause, resume, onPause, onStop, onResume, visibility, visibilitychange, hidden, minimised, suspend, sleep, \
                app state, scene phase.",
    },
    SyntaxDoc {
        name: "requests",
        form: "requests: (m) => if m.sharing then [ui.request(\"shared\", \"share\", {text: m.note})] else []",
        doc: "Host requests: an app asks the device (share sheet, clipboard, notification, camera) by listing `ui.request(msg, kind, args, key)` as a function of its model; the answer is an event.",
        example: "import std.ui\nprint(ui.request(\"shared\", \"share\", {text: \"hi\"}))",
        example_out: "{args: {text: \"hi\"}, key: \"shared\", msg: \"shared\", request: \"share\"}",
        notes: "ADR 0071. `requests:` in `ui.app`'s spec, beside `subscriptions:`. After every round that changed \
                the model the runtime compares the list with the last one BY KEY (`key`, or `msg` when none is \
                given): a new key is sent to the host ONCE, a key that goes while in flight is cancelled, and one \
                that stays is left alone — re-rendering never sends it again, nor one that was answered while it \
                is still listed. A one-shot (a haptic, a copy) takes a fresh key each time: \
                `ui.request(\"buzzed\", \"haptic\", {style: \"light\"}, \"buzz-{m.n}\")`. THE ANSWER is the event \
                `{msg, value: {status, …}, key}`; `status` is `ok` (the result in `value`), `cancelled` (the person \
                backed out), `denied` (refused this time; `rationale: true` when the platform advises explaining \
                first), `blocked` (refused until the person changes it in the settings: offer \
                `ui.request(\"settings\", \"settings.open_app\")`), `refused` (the app is not granted the kind's \
                family; the host was never asked), `unsupported` (this host cannot) or `error` (`error` says why). \
                Helix never asks again by itself: asking is the app's decision, from a person's action. KINDS: \
                `share` {title, text, url}, `clipboard.read` → {text}, `clipboard.write` {text}, `haptic` {style}, \
                `open_url` {url}, `notify.local` {title, body, tag}, `notify.cancel` {tag}, `settings.open_app`, \
                `permission.status` {kind: a family} → \"granted\" | \"denied\" | \"blocked\" | \"undetermined\" \
                without prompting, `location.current` {high_accuracy, timeout_ms} → {latitude, longitude, \
                accuracy}; reserved for the shells: `camera.take` → {path}, `photos.pick` → {paths}, `biometric.verify`, `sign_in.browser` (secret: recorded without its value), \
                `push.token` (docs/frames.md, \"Requests\"). GRANTS: every kind but `settings.open_app` and \
                `permission.status` needs its device family — camera, photos, location, notifications, clipboard, \
                contacts, biometric, sign_in, share, haptics — granted when a capability gate is on: `camera = \
                \"on\"` in `[capabilities]`, `HELIX_ALLOW_CAMERA=on`, or `Grants::none().camera()` in a host; `helix \
                effects` lists the kinds each function requests and `helix build --app` grants them; under a \
                ceiling `helix check` warns of a request it would refuse. PURPOSE: why the app asks, per family, in \
                `[capabilities.purpose]` (`camera = \"To photograph a receipt\"`): the platform shows it, and \
                `helix build --app` refuses the camera, photos, location or contacts without it. NEVER LEFT \
                WAITING: a request whose every page closed before answering is answered `error` (never sent \
                again by itself). Arguments are \
                at most 16,384 characters of JSON and answers 65,536; a file comes back as a path. In a BROWSER \
                the page does share, the clipboard, haptic (where the device vibrates), open_url, local \
                notifications and permission.status, while the click that caused the request still counts as \
                the person's; the rest are `unsupported`. TESTS: `ui.simulate(spec, events, {requests: {shared: \
                {status: \"ok\"}}, grants: [\"share\"], in_flight: [\"photo\"]})` runs the loop with a fake host \
                on every engine and answers `{model, screens, sent, cancelled, dropped, events, in_flight}`; an \
                event `{request: key, result: {…}}` is the host answering. Keywords: request, requests, host, \
                device, native, camera, photo, share, share sheet, clipboard, copy, paste, notification, haptic, \
                vibrate, permission, open link, sign in, oauth, capability, simulate, fake, mock.",
    },
    SyntaxDoc {
        name: "test",
        form: "fn test_parses() = assert_eq(parse(\"a=1\").a, 1)",
        doc: "Tests: `*_test.helix` files and `## >>>` doc examples, run by `helix test` (add `--engines` to check all three).",
        example: "assert_eq(1 + 1, 2)\nprint(\"ok\")",
        example_out: "ok",
        notes: "A TEST FILE is any `*_test.helix`: its top level runs, `assert`, `assert_eq`, `assert_close` \
                and `assert_error` check things, and a file that asserts nothing fails. Each `fn test_…()` it \
                defines and does not call runs too, as a test of its own. To test an app's functions, mark them \
                `export fn` and `import app.{name, other}` in the test file. A DOC EXAMPLE is a `## >>>` line \
                above a function; the `##` lines after it, up to an empty `##` line, are what it must \
                print (so put a bare `##` line before more prose). A file with `fn main` is fine: its main does \
                not run for its doc examples. `helix test --json` gives one document of results. \
                Keywords: test, tests, unit test, testing, assert, doctest, doc test, doc example, pytest, spec, check.",
    },
    SyntaxDoc {
        name: "main",
        form: "fn main(seq: String, threads: Int = 1) = ...",
        doc: "If a program defines `fn main`, its parameters ARE the command line.",
        example: "print(1)",
        example_out: "1",
        notes: "Arguments bind by the ordinary call-site rule — positional, `--named value`, `--named=value`, \
                out of order — and a Bool parameter is a bare flag. Each argument is converted to the \
                parameter's type, and a value that does not parse is an error naming the flag; an \
                UNANNOTATED parameter takes the type of a literal Int, Float or Bool default \
                (`top = 10` binds `--top 3` as the Int 3) and is otherwise a String. A doc comment \
                above `main` becomes `--help`. \
                Keywords: command line, argv, cli, arguments, flags, options, parse args, entry point, script, tool.",
    },
];

/// The form named `name`, if it is one.
pub fn syntax_doc(name: &str) -> Option<&'static SyntaxDoc> {
    SYNTAX.iter().find(|s| s.name == name)
}
