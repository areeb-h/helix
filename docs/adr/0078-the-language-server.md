# ADR 0078 — The language server: the editor asks the checker

- **Status:** Accepted — implemented (`src/lsp/`, `helix lsp`, `editors/vscode/`)
- **Date:** 2026-12-04
- **Deciders:** Areeb + Claude
- **Related:**
  - [ADR 0063](0063-the-app-platform.md) D6: "the editor knows what the binary knows" — no
    separate model of the language is written for the editor.
  - [ADR 0062](0062-made-for-agents.md): every question can be answered by the binary; an
    error names its fix. A language server is the same answers, at the cursor.
  - [ADR 0019](0019-module-system.md): imports, aliases, `export`.
  - [ADR 0069](0069-an-embeddable-runtime.md): process state is audited; the library reads no
    environment but through `launch`.
  - [ADR 0070](0070-std-compiled-in-parse.md): std's parse is compiled in.
  - [ADR 0072](0072-the-message-lint.md): lint findings are notes, never errors.
  - [road-to-1.0.md](../road-to-1.0.md), milestone 4, Editor support: "It answers in under
    50 ms on the gallery."

## Context

Everything an editor needs already exists as a command: `helix check --json` (errors with a
position and a `help:`), `helix check --lint` (notes), `helix doc` and `helix describe` (every
builtin and method, with a signature, a sentence and an example), `helix search`, and
`helix doc ui.button` (the app library, read from its own source). Each answers a question
about the whole program, after the fact. What a person (or an agent in an editor) wants is
the same answers *at the cursor, while typing*: the error as it is made, the type of the name
under the mouse, the methods of the value before the dot, the place a name was defined.

The constraints:

- **One model of the language.** ADR 0063 D6 rules out a second parser or a second type
  checker for the editor. Every answer comes from `lexer`, `parser`, `module`, `types`, the
  registry and the doc tables — so an editor and `helix check` cannot disagree.
- **No cost to a run.** `helix run` must not start slower or handle an event slower because a
  language server exists.
- **No big dependencies.** The protocol needed is a handful of JSON-RPC methods; `serde_json`
  is already in every build.
- **Types are coming.** Record types, tagged unions and exhaustive `match` are being designed
  in parallel (ADR 0080 onward). The server must not bake in today's structural records as
  the only shape a type can have.

## Decision

### D1 — `helix lsp`: LSP 3.17 over stdio, hand-written

`helix lsp` reads JSON-RPC 2.0 messages framed by `Content-Length` headers on stdin and writes
responses and notifications on stdout. A reader thread parses frames into a channel; the main
thread dispatches. No `tower-lsp`, no `tokio`: the subset below is ~10 methods, and a
dispatcher for them is smaller than either crate's glue.

The subset:

| Method | What it does |
|---|---|
| `initialize` / `initialized` / `shutdown` / `exit` | capabilities: full text sync, hover, completion (trigger `.`), definition |
| `textDocument/didOpen`, `didChange` (full, or a range), `didSave`, `didClose` | the document's text lives in the server; the file on disk is not read for an open document. A save re-analyses the other open documents, which may import the one saved |
| `textDocument/publishDiagnostics` | parse, load, check and fold errors (severity error; the `help:` line is the message's second line, as `helix check` prints it), and the lint and message-lint notes (warnings) |
| `textDocument/hover` | the type of the name or expression under the cursor; for a builtin, method, std function or user function, its `helix doc` text (signature, sentence, example, notes) |
| `textDocument/completion` | names in scope; methods of the receiver's type; a record's fields when its type is known; module members after `alias.`; a function's parameters as named arguments inside its call |
| `textDocument/definition` | local bindings, functions, imported module functions, std functions (in std's own source), nothing for a builtin |

Anything else that is a request is answered with `MethodNotFound`; notifications are ignored.
`$/cancelRequest` is accepted and ignored (every request finishes in milliseconds).

It is behind the `lsp` Cargo feature, in `default` and NOT in `mobile` or `appliance`: a phone
or a server never edits code.

### D2 — Positions: Helix counts characters, LSP counts UTF-16 units

The lexer's column is a count of Unicode scalar values from 1 (a tab is one column), and its
line endings are `\n`, `\r\n` and a lone `\r` — exactly the three LSP recognises. LSP positions
are 0-based lines and UTF-16 code units. `src/lsp/text.rs` holds the one mapping (a line
index over the document) and is unit-tested on tabs, CRLF, a lone CR, astral-plane emoji and
combining marks. Nothing else in the server does arithmetic on columns.

A Helix position is a START (line, col); the AST stores no end. The server takes a range's
end from the TOKEN that starts there (the lexer records byte spans on every token), so an
error under `relu(x)` underlines `relu`, not one character and not the whole line.

### D3 — How the checker is reused

The checker runs unchanged, plus a **probe**: an optional recorder on `types::Checker`
(`Option<Box<Probe>>`, absent from a build without the `lsp` feature) that, when present,
records:

- the type of every positioned expression it synthesizes (identifiers, field reads, calls,
  method calls, indexing…), keyed by the node's `(line, col)` — the last record at a position
  wins, so a desugared node (`zipmap` is `zip` then `map`, at one position) answers with the
  outermost expression, the one the person wrote;
- for a call, the type the callee had in the environment (a function's signature);
- the whole environment at one requested position (completion's "what is in scope here").

Recording is suppressed during call-site specialization, as the receiver map already is, so a
body's facts are its definition's. A build without `lsp` (`mobile`, `appliance`, every embedded
app) has no probe at all: the field, `Probe`, `Fact` and the recording path are
`#[cfg(feature = "lsp")]`, and `Checker::synth` is `synth_node` by another name
(`#[inline(always)]`), so the checker it compiles is the one before this ADR. A build with `lsp`
(the default `helix`) has no branch for it in a run either: there `Checker` takes a
`const PROBE: bool` (default `false`), a run's checker is `Checker<false>`, whose `synth` is
`synth_node`, and only the editor's `EditorBase` makes a `Checker<true>`, whose `synth` records.
A first version tested `probe.is_none()` on every synthesized node; it cost the default CLI
82K instructions on a run of the gallery, and the generic replaced it. Measured per commit in
"As implemented".

**Partial programs.** `types::check` stops at the first error. For the editor,
`types::check_for_editor` runs the same pre-passes and then each top-level statement in turn,
keeping every statement's error and binding a statement that failed as `Unknown` so one error
does not cascade into the next statement. Inside one function the first error still ends that
function's check — the same answer `helix check` gives, at more places.

**Parse recovery.** The parser stops at the first error too. The server re-parses with the
failing TOP-LEVEL ITEM blanked out (its lines replaced by empty lines, so every other position
is unchanged), up to 8 times, so a typo in one function leaves hover, completion and the
other functions' diagnostics working. A top-level item is found from the token stream: a line
that starts at column 1 with a token that can begin a statement. The item blanked is the one
the error is in — unless the item before it is unfinished (a bracket left open, or a last
token that asks for more: `.`, `,`, `=`, an operator), when the error is where that item ran
into the next one, and that item alone is blanked. The error itself is reported where the parser
found it, as `helix check` reports it.

**Completion on text that does not parse.** At `m.items.|` there is nothing after the dot.
The server checks a copy of the document in which the cursor holds a placeholder identifier
and the open brackets of the item before the cursor are closed. The checker then records the
receiver's type (and the scope) at the cursor before it reports the placeholder as unknown —
the error is discarded. When even that copy does not parse, completion falls back to the last
analysis that did: its top-level names, the builtins and the keywords.

**Modules.** Imports resolve exactly as `helix run` resolves them (`module::load_editor`: the
document's text from memory, its imports from disk, std from the binary). What it loads
also says which alias of the entry names which module (`EditorLoad::entry_imports`,
`entry_selected`): what `ui.` means in the file. Definitions inside std
land in std's own source: the server writes std's text, as compiled in, to
`<cache>/std-<sha>/std/<name>.helix` (`<cache>` is the cache directory `helix` already uses: `HELIX_CACHE`, or `~/.cache/helix/cache`)
the first time a definition needs it, and answers that file. The text is read through
`module::embedded_text` (ADR 0070's deflated std: inflated once per process, on first read), the
seam every reader of std's text outside the loader uses, `helix doc`'s `uidocs` included; a
hover, a completion or a diagnostic never inflates it, since the loader reads std's parse from
its image.

**What stays in the server between requests.** Each open document's text, its line index and
its last analysis (diagnostics, the probe's facts, the program's top-level names and their
places), so a hover or a definition on an unchanged document re-checks nothing. And, per open
file, the modules under it, loaded, rewritten and CHECKED once (`module::EditorModules`,
`types::EditorBase`): a loaded program is its modules in post-order with the entry last, and
no module names the entry's names, so checking the modules once and then the entry, again and
again from a copy of that checker, is checking the program. A keystroke re-reads, re-parses
and re-checks the one file being edited — not std.ui's 4,500 lines. The modules are kept while
their text is what it was (a file on disk is compared on every load; std compiled in cannot
change) and while the entry still reaches every one of them.

**Two depths of analysis.** A request on a changed document analyses it at once, WITHOUT the
fold (ADR 0050) and the lints: they are what only the diagnostics need, and the fold re-reads
the whole program. The diagnostics follow when a change has been quiet for 150 ms (debounce):
the same analysis, plus the message lint, the source lint, and the one check and fold of the
whole program a run makes. Completion checks its placeholder copy against the kept modules.

### D4 — Names, not positions, for what the AST does not position

Bindings inside a body — `let`/`do` names, lambda and `fn` parameters, pattern variables —
carry no position in the AST. Hover on a use of one answers from the probe (the use is a
positioned `Ident`). Go-to-definition of a local finds the binding token by name in the token
stream of the enclosing top-level item, nearest before the use; top-level names, imported
functions and std functions are found from the AST. This is the one place the server reads
structure from tokens rather than from the tree, and it is listed below as the gap to close
when the AST grows binder positions.

### D5 — Ready for declared types

The server never matches on `types::Type`'s variants to decide WHAT to offer. It asks three
questions of a type, each a function in `src/lsp/` with one match: its registry name (`Array`,
`String`, `Record`, …, for methods and docs), its fields (for a record), and its display. A
declared record type, a tagged union's variants or a user type's methods are new arms of those
three functions; completion and hover need no other change. Rename and find-references will
need every USE of a binding — the probe's facts are keyed by position already, so a resolved
name per fact is the addition they need.

## Deferred

- **Rename, find references, document symbols, workspace symbols.** Need a resolved binding
  per use (D5); not started.
- **Formatting.** `helix fmt` exists and takes no options; wiring it to
  `textDocument/formatting` is a small follow-up.
- **Semantic tokens.** The TextMate grammar in `editors/vscode/` colours the syntax; semantic
  tokens would colour names by what they are, from the probe.
- **Signature help, code actions** (the `help:` lines as quick fixes), inlay hints.
- **Incremental sync.** Full sync is fine at this size: the gallery is 20 KB.
- **Markup** (ADR 0061): `<ui.Button …>` is one token to the lexer, so hover and completion do
  not look inside a tag yet.
- **Publishing the VS Code extension.**

## Rejected alternatives

- **`tower-lsp` / `lsp-server` + `tokio`.** Hundreds of KB and an async runtime for ten
  methods, in a synchronous language.
- **A separate "IDE analysis" (a second resolver and typer, as rust-analyzer is to rustc).**
  It is the right design for a big language with a slow compiler; for Helix it would be a
  second model of the language — the thing ADR 0063 D6 rules out — and the checker answers a
  4,900-line program (the gallery with std.ui) in milliseconds.
- **Error recovery inside the parser.** The right end state, but a change to the parser every
  engine depends on. Blanking failed items gets most of the value with no change to it.
- **Adding positions to every binder in the AST now.** Touches every pass of three engines;
  D4 is enough until rename needs it.

## Consequences

- An editor shows exactly `helix check`'s errors, `helix doc`'s text and the registry's
  methods. A gap in any of those is a gap in the editor, which is the point: building the
  server surfaced them (below), and they are fixed where they live.
- The checker carries a recorder it never uses in a run. It must stay a recorder: the probe
  may not change a type, an error or the receiver map.

## As implemented

`src/lsp/` (`mod.rs` the loop and the documents, `rpc.rs` the framing, `text.rs` the positions,
`analysis.rs` loading, checking and recovery, `features.rs` hover, completion and definition);
in the checker, the probe and `EditorBase`; in the loader, `EditorModules` and `load_editor`;
`tests/lsp.rs` drives the real binary over pipes (the gallery, a file with errors in UTF-16
columns, a file importing another, the protocol's edges); `editors/vscode/`.

**Latency on the gallery** (`examples/apps/gallery.helix`, 300 lines importing std.ui's 4,500;
gate profile; wall time, median of 15 on a shared 4-core machine, through the pipes):

| Request | Median | Max |
|---|---|---|
| hover, unchanged document | 0.0 ms | 0.1 ms |
| definition (into std's source) | 0.6 ms | 0.9 ms |
| completion after `ui.` | 0.4 ms | 0.9 ms |
| completion after `x.` (an `Array<Float>`) | 10.7 ms | 28.2 ms |
| completion of a name | 11.6 ms | 12.9 ms |
| hover right after an edit (the file re-checked first) | 11.8 ms | 15.9 ms |
| completion right after an edit | 12.1 ms | 18.9 ms |
| diagnostics, after the 150 ms debounce (whole program checked and folded) | 43 ms | 45 ms |
| opening the gallery (std loaded and checked for the first time) | 160 ms | |

In instructions (callgrind): a completion is ~76M, nearly all of it checking the gallery's
own 300 lines (std is not re-checked: that is the kept `EditorBase`); a hover on an unchanged
document ~50K. Before the kept modules a completion was ~140M, and the first answers were
37–64 ms.

**Cost to a run: none measured.** `bench/embed/run.py startup` and `events` (callgrind, the
`mobile` build) on main, on main plus the memo fix below, and on this branch:

| App: start → first frame | main | + memo key | this branch |
|---|---|---|---|
| stopwatch | 156,570,908 | 152,037,132 | 151,856,619 |
| gallery | 456,321,238 | 435,666,698 | 435,728,265 |
| clock | 150,999,250 | 147,042,002 | 146,884,199 |

The probe and the rest of the branch move start-up by −0.12% to +0.01% (code layout); every
event's `send → on_frame` moves by under 0.3% (the gallery's tab switch: 33,022,388 →
33,098,357). The whole difference from main is the memo fix, a 3–4.5% saving.

**Size:** the stripped gate-profile `helix` is 24,184,408 bytes with `lsp` and 23,814,424
without: +370 KB (1.6%), for the server, `serde_json`'s generic code over its messages, and the
`url` conversions. The `mobile` build has no `lsp`: its `helix` (the embed benchmark's profile) is 5 KB smaller than main's.

**What building it found** in the interfaces it reads:

Fixed, each its own commit:

1. `helix check` reported the first of a duplicate `fn` at a line of the flattened program
   ("first at line 4469") in any file that imports a module: only a run published which file a
   line is in before checking. `check` publishes it too, and so does the server.
2. The specialization memo was keyed by the `Debug` text of the argument types, made on every
   lookup; on the gallery two thirds of the check was formatting. Keyed by the types now.
3. The source lint returned rendered strings with the file name inside; `cli::lint_notes` returns
   `(line, note)` and `lint_source` renders them.
4. A loaded program did not say which alias of the entry names which module; the editor's load
   does (`EditorLoad::entry_imports`, `entry_selected`).

Open:

5. **The AST positions starts only.** No node has an end; bindings (`let`/`do` names, lambda and
   `fn` parameters, pattern variables), record keys and literals have no position at all; a
   field read or a method call is positioned at its `.`, not its name; and every expression in an
   interpolation hole is relocated to the string's start, so nothing inside `"{m.count}"` can be
   hovered. D4 works round the first two from tokens; the last is a gap.
6. **The checker stops at the first error** (`types::check`); the editor's driver checks every
   top-level statement, but inside one function the first error still ends it.
7. **Only receiver types were recorded** (the `TypeMap`, by node address, for the compiler). An
   expression's type, a call's callee type and the scope at a point needed the probe.
8. **Registry types the checker cannot name:** `Bytes`, `Net`, `Connection`, `Cursor` and
   `Headers` have method tables but no `Type`, so a value of one is `Unknown` and completion
   offers none of its methods.
9. **Unannotated parameters are `Unknown`**, so `m.` inside `fn view(m)` offers no fields (the
   server falls back to the names this file reads off `m`); declared types (ADR 0080 onward)
   close this.
10. **Lints know lines, not columns** (`lint_notes`, `msglint::Finding`): a note underlines a
    whole line.
11. **A qualified call is rewritten before the checker sees it** (`ui.button(…)` becomes a call
    of `m0$button` with its defaults filled in): the alias and the member are positions in the
    token stream, not nodes.
12. **The checker copies types deeply.** `Type` holds records by value, and every name lookup
    clones its type: on the gallery most of a re-check is cloning and dropping the model's
    record type. An `Rc` inside `Type` would make a re-check several times cheaper (and a run's
    check with it).
13. **Two readers of std's text.** `uidocs` read std.ui's text from `EMBEDDED` directly, beside
    the server's own seam. Resolved when this branch was rebased onto ADR 0070's deflated std
    (a1b2e7c), which made `module::embedded_text` the one reader of a compiled-in text and moved
    `uidocs` onto it: the server's seam was dropped for that function, and nothing reads
    `EMBEDDED`'s text any other way.
14. A few load errors (an import cycle) have no position (`module::Diag::err` is `None`); the
    server shows them on the first `import` line.
15. `cli::render_type` and `Type`'s `Display` both print a function as `Function`, with no
    parameters; the server has its own `show_type` (D5) that prints `Function(Int) -> String`.

**Inputs to milestone 3** (ADR 0087's language core; not built here). Three of the open findings
are about the checker the typed language replaces, and are cheapest to settle as it is built:

- **12, types shared, not copied.** An `Rc` (or an interned id) inside `Type` for records,
  functions and unions, so a lookup clones a pointer. Declared types make records named and
  reused, which makes the copying worse if it stays; a run's check gets the same saving as the
  editor's re-check.
- **5, end positions and positions for every binder.** The new parser and AST for declared types
  should give every node a span (start and end) and every binder, record key and interpolated
  expression its own; D4's token work-arounds then go, and hover inside `"{…}"` works.
- **6, more than one error per function.** A checker that records an error and goes on (binding
  the failed expression as an error type that unifies with anything) rather than returning at
  the first; exhaustive `match` (ADR 0081) reports every missing case in one pass already, and
  should not be the only place that does.
