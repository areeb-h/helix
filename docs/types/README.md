# Declared types: worked examples

Four programs written in the syntax that [ADR 0080](../adr/0080-declared-types.md),
[ADR 0081](../adr/0081-exhaustive-match.md) and [ADR 0082](../adr/0082-typed-messages-and-components.md)
decide, as revised by [ADR 0087](../adr/0087-breaking-now.md) (strict everywhere, effects out of
`update`, capabilities as values, `catch` for failures), each followed by the mistakes it catches, the exact error for each, and, where the
mistake was planted in today's code, what today's Helix says about it. None of them runs yet.

They are Markdown, not `.helix` files, on purpose: `scripts/checkall.sh` type-checks every tracked
`.helix` file, and these use syntax the checker does not have yet. Line numbers in the errors are
those of the listing on the same page, counting its first line as 1.

| Example | What it shows |
|---|---|
| [The rust-mobile starter](starter.md) | An app's model, items and messages declared; `update(m, e: Msg)` with no catch-all; constructors in the view (`rm.button("Keep", Keep)`, `Draft` filled by a text field); `decode` and `catch` on a saved file; the file kept in step with the model by a request, so `update` is pure; the file reached through an `Fs`; a typed `SESSION`. Nine mistakes: four pass every check today, one is found only by a hand-written `assert_eq`, two only at run time, and two are today's code. |
| [A scientific result](fit.md) | A fit that `Converged` (parameters with units in a field) or `Diverged` (one of three reasons); matching into a payload's literal union; a field common to both variants; results saved and read back through `decode`. |
| [A server's requests and responses](server.md) | A raw HTTP request read once into a `Request` union, a body checked with `decode`, every `Request` answered and every `Response` given a status; `Tried[T]` matched on `ok`; another service's webhook told apart by `type`, not `msg`. |
| [A policy state machine](lockout.md) | mobile-os's PIN lockout with its states declared: `tick(s: Waiting) -> Ready \| Waiting`, `check(s: Ready, …)`. Checking a PIN on a waiting lock is a type error, and so is a transition to a state the function may not reach. |

The same facilities do all four: records, unions, literal types, exhaustive `match` and `decode`.
Nothing in them is specific to UI messages.
