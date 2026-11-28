# ADR 0034 — Native frame semantics: frames follow the language

- **Status:** **Accepted & Implemented 2026-08-23** — the policy contract ADR 0033's Stage 1
  implements. Written BEFORE the engine so the differential campaign against the
  polars oracle has decided answers, not ad-hoc ones.
- **Date:** 2026-08-23
- **Deciders:** Areeb + Claude
- **Related:** [ADR 0033](0033-native-dataframe-engine.md) (the staged replacement
  this governs), [ADR 0001] (missing propagation), [ADR 0025](0025-ordering.md)
  (ordering doctrine), [ADR 0024](0024-total-runtime-no-host-panics.md) (errors, never aborts).

## The principle

**A column expression means exactly what the same expression means on scalars.**
`df.where(x % 2 == 1)` and `x % 2 == 1` are one semantics, not two dialects — the
native engine evaluates cells through `interp::ops::eval_binary`/`eval_unary`, the
interpreter's OWN scalar kernel, so drift between frame-land and scalar-land is
structurally impossible, not merely tested against. (A typed fast path may replace
the kernel per column later — behind the same differential tests, Stage 3.)

## Decided policies

1. **Arithmetic follows scalars.** **SUPERSEDED by [ADR 0036](0036-one-semantics.md)
   as of v0.6.0** — and the way it was superseded is the lesson. This policy recorded
   three deltas against the polars backend and deferred closing them to the Stage-4
   flip. Deferring turned a decision into a standing licence: the v0.5.1 sweep found
   **twelve** divergences, five of which (`//` refused in a query, NaN sort placement,
   NaN in a predicate, string `+` concatenating, signed zero under `Sub`) were recorded
   in no ADR at all, because a policy that says "some deltas are expected" cannot be
   used to detect an unexpected one. ADR 0036 closes all of them and replaces the delta
   list with a rule: a divergence is a bug in whichever side disagrees with the
   language.
2. **Missing propagates per ADR 0001**, elementwise. A `where` predicate that
   evaluates to `missing` keeps the row out — the same observable outcome the
   polars backend has today.
3. **Aggregations keep the armor's hard-won doctrine** (it was Helix policy forced
   onto polars; now it is just code): `count` counts rows INCLUDING missing;
   `mean`/`sum`/`min`/`max`/`std` (sample, ddof 1) **propagate missing** — an
   all-missing group is unknown, not zero. Group output order is first-seen.
   Float `sum`/`mean` are left-to-right in row order for Stage 1 — bit-matching
   the oracle's sequential kernel — and upgrade to Neumaier compensated summation
   AT THE FLIP (more accurate and still deterministic; deferred only so the
   differential campaign stays byte-exact; release-noted at the flip).
4. **Sort**: stable, multi-key, ascending, missing first. **unique()**: whole-row
   distinct keeps the FIRST occurrence; `unique(keys…)` keeps the LAST (upsert —
   newest wins) — both are today's tested behavior, preserved.
5. **Join**: `inner` (default) / `left` / `right` / `outer`; key columns coalesce
   into one; colliding non-key right columns get `_right`; output order is
   left-then-right read order; missing keys never match.
6. **vstack** requires identical column names AND order (today's rule) — and the
   native engine also checks DTYPES eagerly at the call, a strict improvement over
   the polars backend's late materialization error (delta, recorded).
7. **with** replaces an existing column in place or appends a new one; a scalar
   expression broadcasts. **select** projects in the asked order. **head** clamps.
   **cache** is the identity (eager engines are their own cache).
8. **CSV**: header row required (today's rule); dtype inference over the first 100
   records per column — Int ⊂ Float ⊂ Str lattice, `true`/`false` make Bool, an
   empty field is missing, no date parsing (dates stay strings, today's rule);
   RFC 4180 quoting both directions; `write_csv` emits comma-separated, minimal
   quoting, missing as an empty field. Corner cases (leading zeros, `1e5`, `NaN`,
   whitespace, a post-window contradiction) are settled by running the ORACLE and
   pinning the answer as a test — never by guessing.

## What the differential campaign compares

Every policy above is exercised by dual-backend tests (both engines in one dev
binary) plus the corpus against polars-frozen `.expected` files. A divergence is a
bug in **whichever engine disagrees with the language** — not, as this sentence said
until v0.6.0, "a bug in the native engine". That asymmetry is exactly what let five
divergences go unrecorded for a release: it framed the polars backend as the
reference, so when polars was the one disagreeing with scalar Helix, the sentence had
nothing to say. See [ADR 0036](0036-one-semantics.md).

The tests are also only as good as the programs they run. `scripts/dfdiff.sh` now runs
every tracked `.helix` under both engines, because at the v0.5.1 tag the entire
arithmetic surface of the frame language was exercised by one line of one example.

## Addendum (v0.5.1) — the cross-backend sweep

The 0.5.1 release sweep ran the two engines head-to-head on adversarial inputs.
Four divergences were BUGS and are fixed on both sides with pinned tests
(`backend::native::tests`, "v0.5.1 sweep pins"):

- **CSV empty string vs missing** — RFC 4180: `"" ` is an empty STRING, a bare
  empty field is MISSING. The native reader conflated them and the writer wrote
  a valid `""` as a bare field; both directions now round-trip.
- **Integer-looking CSV fields too big for i64** stay `Str` (they silently
  rounded through f64 — 20 digits became `1e20`).
- **Signed-zero float keys**: `-0.0 == 0.0` as a scalar, so unique/group/join
  keys collapse them (raw `to_bits` keys did not).
- **Join key dtype mismatch refuses** (`join key `id` is Int on the left and
  Float on the right`) — it was a silent 0-row inner join. String columns also
  answer lexical `min`/`max` in `group` now, matching scalar string ordering.

Known REMAINING deltas, decided and deliberate (each follows the doctrine that
the native engine refuses what polars guesses; tightening the polars side is a
behavior change deferred to 0.6.0):

- `sum` on a Bool column: native refuses; polars counts `true`s.
- CSV `True`/`FALSE` (mixed case): polars infers Bool; native keeps Str
  (`true`/`false` exactly, per policy 8).
- Ragged CSV rows: native refuses naming the row; polars pads/truncates
  silently.
- Duplicate CSV headers: native refuses (`duplicate column`); polars renames
  with an internal `_duplicated_N` suffix.
- Error WORDING for the same refusal can differ across backends (same class,
  different sentence). The `.alias(...)` polars hint on duplicate `select` was
  the worst of these and is now intercepted; the rest are cosmetic.
