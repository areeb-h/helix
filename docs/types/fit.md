# Worked example: a scientific result

In the syntax of [ADR 0080](../adr/0080-declared-types.md), [0081](../adr/0081-exhaustive-match.md),
[0085](../adr/0085-checked-failures.md) and [0087](../adr/0087-breaking-now.md), not built yet, so not run. A decay curve fitted by Gauss–Newton. The result is the kind of value a scientific
program returns today as a record with an `ok` flag and fields that are there or not: here it is a
union, so a caller cannot read a half-life off a fit that diverged, and a reason for failing is
one of three, not any string.

Units are a field (`{value, unit}`), checked as a literal type where a quantity is built and
matched. Units *of measure* — `5.0<s>`, with `s / s` cancelling — are S13 in
[the syntax proposals](../syntax-proposals.md) and a later milestone; nothing here stands in the
way of it.

```helix

## Fitting a decay curve, N(t) = A·exp(-k·t), by Gauss–Newton (ADR 0080-0081, syntax not yet built).
## A fit either converges, with its parameters in units, or diverges, saying why.

type Unit = "s" | "1/s" | "counts"
type Quantity = {value: Float, unit: Unit}
type Sample = {t: Quantity, n: Quantity}

type Why = "too_many_steps" | "singular" | "not_a_number"
type Fit = Converged(amplitude: Quantity, rate: Quantity, half_life: Quantity, rss: Float, iterations: Int)
         | Diverged(reason: Why, iterations: Int, last: (Float, Float))

MAX_STEPS = 50
TOLERANCE = 1e-9

fn rss(data: Array[Sample], a: Float, k: Float) -> Float =
  data.reduce(0.0, (sum, s) => sum + (s.n.value - a * exp(-k * s.t.value)) ** 2)

## One Gauss-Newton step from (a, k); missing where the normal equations are singular.
fn step(data: Array[Sample], a: Float, k: Float) -> (Float, Float)? = do {
  rows = data.map((s) => do {
    e = exp(-k * s.t.value)
    {da: e, dk: -a * s.t.value * e, r: s.n.value - a * e}
  })
  sum = (f) => rows.reduce(0.0, (x, row) => x + f(row))
  saa = sum((r) => r.da * r.da)
  sak = sum((r) => r.da * r.dk)
  skk = sum((r) => r.dk * r.dk)
  sar = sum((r) => r.da * r.r)
  skr = sum((r) => r.dk * r.r)
  det = saa * skk - sak * sak
  if abs(det) < 1e-300 then missing
  else (a + (skk * sar - sak * skr) / det, k + (saa * skr - sak * sar) / det)
}

fn fit(data: Array[Sample], a: Float, k: Float, i: Int = 0) -> Fit =
  if i >= MAX_STEPS then Diverged(reason: "too_many_steps", iterations: i, last: (a, k))
  else match step(data, a, k) {
    missing => Diverged(reason: "singular", iterations: i, last: (a, k)),
    (a2, k2) if is_nan(a2) or is_nan(k2) => Diverged(reason: "not_a_number", iterations: i + 1, last: (a, k)),
    (a2, k2) if abs(k2 - k) <= TOLERANCE * abs(k) => Converged(
      amplitude: {value: a2, unit: "counts"},
      rate: {value: k2, unit: "1/s"},
      half_life: {value: ln(2.0) / k2, unit: "s"},
      rss: rss(data, a2, k2),
      iterations: i + 1),
    (a2, k2) => fit(data, a2, k2, i + 1),
  }

fn report(f: Fit) -> String = match f {
  Converged(half_life: h, iterations: n) => "half-life {h.value:.1f} {h.unit}, after {n} steps",
  Diverged(reason: "singular", iterations: n) => "the data cannot tell A from k (step {n})",
  Diverged(reason: "too_many_steps") => "no fit after {MAX_STEPS} steps: try another starting rate",
  Diverged(reason: "not_a_number", last: (a, k)) => "the fit blew up from A = {a:.3f}, k = {k:.3f}",
}

## Every fit says how hard it worked: `iterations` is on both variants, so no match is needed.
fn total_steps(fits: Array[Fit]) -> Int = fits.reduce(0, (n, f) => n + f.iterations)

fn half_lives(fits: Array[Fit]) -> Array[Quantity] = fits.flat_map((f) => match f {
  Converged(half_life: h) => [h],
  Diverged(..) => [],
})

fn main(fs: Fs) = do {                                     # its files come from the grants
  data: Array[Sample] = decode(fs.read_json("decay.json")?)?
  fits = [fit(data, 1000.0, 0.01), fit(data, 1000.0, 50.0)]
  fits.map(report).map((line) => print(line))
  fs.write("fits.json", fits.to_json())?
  again: Array[Fit] = decode(fs.read_json("fits.json")?)?  # a saved fit reads back as a Fit
  assert_eq(again, fits)
}
```

What the declarations buy:

- `fit` must return a `Fit`, so every exit says which kind and fills every field: the checker
  refuses a `Converged` without `rss` ("`Converged` is missing its `rss`").
- `report` is checked exhaustively *into* the payload: the literal union `Why` is matched inside
  `Diverged`, so a fourth reason added to `Why` makes `report` fail checking.
- `f.iterations` needs no `match`: both variants declare it as an `Int` (ADR 0081 §4).
- `fits.json` is the records the values are — `{"msg": "Converged", "amplitude": {"value": …,
  "unit": "counts"}, …}` — and reads back through `decode` as `Fit`s, so a saved result is checked
  when it is loaded, not when a field is first missed.

## The mistakes it catches

### A reason with no arm: the `"not_a_number"` arm of `report` deleted (line 53)

```text
error: this `match` does not handle every Fit: `Diverged(reason: "not_a_number")` has no arm
  --> fit.helix:49:31
   |
49 | fn report(f: Fit) -> String = match f {
   |                               ^^^^^^^
help: add `Diverged(reason: "not_a_number") => …`, or `Diverged(..) => …` for every reason left
```

### A unit that does not exist: `unit: "sec"` (line 43)

```text
error: `"sec"` is not a Unit
  --> fit.helix:43:46
   |
43 |       half_life: {value: ln(2.0) / k2, unit: "sec"},
   |                                              ^^^^^
help: did you mean `"s"`? Unit is "s" | "1/s" | "counts" (line 4)
```

### A misspelt variant in a pattern: `Converge(half_life: h, …)` (line 50)

```text
error: `Converge` is not a variant of Fit
  --> fit.helix:50:3
   |
50 |   Converge(half_life: h, iterations: n) => "half-life {h.value:.1f} {h.unit}, after {n} steps",
   |   ^^^^^^^^
help: did you mean `Converged`? Fit's variants: Converged, Diverged. (A binding starts lower-case.)
```

### A reason misspelt: `reason: "singlar"` (line 38)

```text
error: `"singlar"` is not a Why
  --> fit.helix:38:33
   |
38 |     missing => Diverged(reason: "singlar", iterations: i, last: (a, k)),
   |                                 ^^^^^^^^^
help: did you mean `"singular"`? Why is "too_many_steps" | "singular" | "not_a_number" (line 8)
```

### Reading a field only one variant has: `fits.map((f) => f.half_life)` (line 59)

```text
error: `half_life` is only on Converged, and `f` may be Diverged
  --> fit.helix:59:72
   |
59 | fn half_lives(fits: Array[Fit]) -> Array[Quantity] = fits.map((f) => f.half_life)
   |                                                                        ^^^^^^^^^
help: match on `f` first, or read `f.get("half_life")`, which gives Quantity?
```

Where it reads `f.half_life` today, a diverged fit gives `missing`, the `.1f` format raises on
it, and the run stops at the first bad fit, inside `report`, far from the cause.

### A saved result from another version: `decode` on `fits.json`

```text
error: main failed with Invalid: fits.json does not fit Array[Fit]: [1].msg is "Diverge", not a
       variant of Fit (Converged, Diverged)
help: `decode` checks data from outside against its declared type; `catch` the failure to keep
      a damaged file instead of stopping
```

## What types do not catch

- A rate in `1/s` added to a half-life in `s`: the unit is a label on the value, checked where
  it is written, not carried through arithmetic. That is units of measure (S13).
- A fit that converges to the wrong minimum. `assert_eq` on known data, or `std.model`-style
  property checks, still do that work.
