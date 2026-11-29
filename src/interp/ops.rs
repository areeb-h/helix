//! Binary-operator evaluation (`eval_binary`) and its scalar helpers
//! (`arith`/`compare`/`num_operand`/`values_equal`), shared by the tree-walker
//! and the VM's `binary()` fast path. Includes the array/tensor broadcasting and
//! `missing` propagation rules (ADR-0001).

use std::rc::Rc;

use crate::ast::BinOp;
use num_rational::BigRational;
use num_traits::{ToPrimitive, Zero};
use crate::error::HelixError;
use crate::tensor;
use crate::value::Value;

/// **The** total order Helix sorts floats by: every NaN last, sign-independently;
/// `-0.0` before `0.0`; `total_cmp` otherwise.
///
/// It replaces bare `f64::total_cmp`, which orders by SIGN BIT — a bit no Helix
/// operation can observe, and which produced
/// `[3.0, sqrt(-1.0), abs(sqrt(-1.0)), 1.0].sort()` = `[NaN, 1.0, 3.0, NaN]`: the same
/// printed value at BOTH ENDS of one sorted array, decided by something invisible.
/// NumPy, pandas, polars, Julia and Postgres all place NaN last (ADR 0036 policy 6).
///
/// Sorting is a TOTAL order, so it is deliberately not the comparison operators —
/// those raise on a NaN (policy 5) because a comparison has to answer a Bool and
/// there is no honest one. A sort has to put the value somewhere, and "last" is the
/// answer every neighbouring system gives.
pub(crate) fn float_order(a: f64, b: f64) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Equal,
        (true, false) => Greater,
        (false, true) => Less,
        // `total_cmp` for the rest, which is what keeps `-0.0 < 0.0` (ADR 0025).
        (false, false) => a.total_cmp(&b),
    }
}

/// The same order as a sortable `u64` key, for engines that sort by key rather than
/// by comparator. `float_order(a, b) == float_key(a).cmp(&float_key(b))`, which is
/// asserted over a boundary table in `float_order_is_one_order`.
#[cfg_attr(not(any(feature = "native-df", feature = "dataframes")), allow(dead_code))]
pub(crate) fn float_key(x: f64) -> u64 {
    if x.is_nan() {
        // Above every finite key AND above +inf (0xFFF0_0000_0000_0000), so all
        // NaNs land together at the end whatever their sign or payload.
        return u64::MAX;
    }
    let b = x.to_bits();
    if b >> 63 == 1 { !b } else { b | (1u64 << 63) }
}

/// The one "these do not order" error, message and advice together.
///
/// It existed in three variants: this one (with the advice), the native engine's
/// typed compare fast path (with NO advice at all), and the polars guard added in
/// v0.6.0 (with a shortened copy of it). The advice is the entire value of the
/// error — it names the guard, and after ADR 0036 policy 5 that guard finally works
/// on a column — so an engine that drops it is worse than one that never had it.
pub(crate) fn nan_compare_error(line: usize, col: usize) -> HelixError {
    HelixError::new("cannot compare these values (NaN?)", line, col)
        .hint("a NaN has no order — guard it first with `is_nan(x)` / `is_finite(x)`.")
}

/// How `**` raises a Float to a Float exponent: an integral exponent within `i32` is `powi`
/// (strength-reduced — `x ** 2` is x*x, far cheaper than the exp/log of `powf`, and what
/// numpy does), anything else `powf`.
///
/// THIS IS THE ONE RULE, on every engine. The walker's scalar and array paths, the VM (which
/// runs `eval_binary`) and the JIT's host call (`jit_host_pow`) all decide by it, so `x ** y`
/// is the same bits wherever it runs — the JIT used to carry a copy, which was also dead code
/// in a build without `jit`.
pub(crate) enum PowRule {
    Powi(i32),
    Powf(f64),
}

/// The rule for exponent `b`.
#[inline]
pub(crate) fn pow_rule(b: f64) -> PowRule {
    if b.fract() == 0.0 && b.abs() <= i32::MAX as f64 { PowRule::Powi(b as i32) } else { PowRule::Powf(b) }
}

/// `a ** b` on two floats, by [`pow_rule`].
#[inline]
pub(crate) fn float_pow(a: f64, b: f64) -> f64 {
    match pow_rule(b) {
        PowRule::Powi(n) => a.powi(n),
        PowRule::Powf(b) => a.powf(b),
    }
}

/// One element of an elementwise operation: `x op y`, one level down.
///
/// When an operand is a nested array the result is computed once per distinct pair of
/// operands (`deep::once`) and shared: `v + 1`, for a `v` that holds one sub-array many
/// times, is an array that shares in the same places. Built as a tree it would be as large
/// as the paths through `v` — 2^40 arrays for forty levels of `[x, x]` — and the process
/// died of it. Two scalars have nothing to share and go straight through.
fn broadcast_step(op: &BinOp, x: Value, y: Value, line: usize, col: usize) -> Result<Value, HelixError> {
    use crate::deep::{REL_BINARY, ident, nested, once};
    let nests = |v: &Value| matches!(v, Value::Array(_));
    if !(nests(&x) || nests(&y)) {
        return eval_binary(op, x, y, line, col);
    }
    let (Some(a), Some(b)) = (ident(&x), ident(&y)) else {
        return nested(|| eval_binary(op, x, y, line, col));
    };
    let key = (a.key, b.key, REL_BINARY | (*op as u32) << 8 | a.kind << 4 | b.kind);
    let (held_x, held_y) = (x.clone(), y.clone());
    once(key, true, &held_x, &held_y, |out| out.as_ref().ok().cloned(), Ok, || {
        nested(|| eval_binary(op, x, y, line, col))
    })
}

pub(crate) fn eval_binary(
    op: &BinOp,
    mut l: Value,
    mut r: Value,
    line: usize,
    col: usize,
) -> Result<Value, HelixError> {
    use BinOp::*;
    // Missing propagates through every arithmetic, comparison, and equality
    // operator — including `missing == missing` -> missing, so equality can
    // never be used to test for missingness. Use `.is_missing()` instead.
    if matches!(l, Value::Missing) || matches!(r, Value::Missing) {
        return Ok(Value::Missing);
    }

    // Autodiff: if either operand is a tracked value, build a graph node instead of
    // computing a plain result (so `gradient(...)` can backpropagate through it).
    if matches!(l, Value::Node(_)) || matches!(r, Value::Node(_)) {
        return crate::autodiff::binary(op, &l, &r, line, col);
    }

    // A Python operand forwards to Python's operator protocol (`a + b`, `a < b`, …).
    if matches!(l, Value::PyObject(_)) || matches!(r, Value::PyObject(_)) {
        return crate::python::binary(op, &l, &r, line, col);
    }

    // Elementwise broadcasting for arithmetic: array⊕scalar, scalar⊕array, and
    // array⊕array (same length). Comparison/equality deliberately do NOT
    // broadcast — `==` is whole-value, avoiding NumPy's "ambiguous truth value"
    // trap; use `.map`/`.where` for elementwise predicates.
    if matches!(op, Add | Sub | Mul | Div | FloorDiv | Mod | Pow) {
        // A lazy `range` operand must behave EXACTLY like the equivalent `Int` array — e.g.
        // `range(0,5) + 1` is the `Int` array `[1,2,3,4,5]`, NOT `[1.0,…]`. The typed fast paths
        // below match `ArrayData::Ints` specifically (an unmatched `Range` would fall to the f64
        // path and wrongly promote to `Float`), so materialize a range operand to `Ints` first.
        // Arithmetic consumes every element anyway, so laziness buys nothing here.
        densify_lazy(&mut l);
        densify_lazy(&mut r);
        // Memory fast path: when an array operand is a unique temporary (`Rc` count 1, as
        // every intermediate in a chain like `(a+b)*c` is), reuse its buffer in place
        // instead of allocating a new one. Falls through untouched (`l`/`r` intact) when
        // nothing is reusable.
        if let Some(v) = try_inplace_broadcast(op, &mut l, &mut r) {
            return Ok(v);
        }
        // Fast path: `Add`/`Sub`/`Mul` over packed numeric arrays run as a tight
        // loop on the `i64`/`f64` buffer (no per-element `Value` boxing or dispatch)
        // and keep the result packed. Other ops / `Values` arrays fall through.
        if let Some(v) = typed_broadcast(op, &l, &r) {
            return Ok(v);
        }
        match (&l, &r) {
            (Value::Array(a), Value::Array(b)) => {
                if a.len() != b.len() {
                    return Err(HelixError::new(
                        format!(
                            "cannot `{}` arrays of different lengths ({} and {})",
                            op.symbol(),
                            a.len(),
                            b.len()
                        ),
                        line,
                        col,
                    )
                    .hint("elementwise operations need matching lengths."));
                }
                let mut out = Vec::with_capacity(a.len());
                for (x, y) in a.iter_values().zip(b.iter_values()) {
                    out.push(broadcast_step(op, x, y, line, col)?);
                }
                return Ok(Value::array_sniff(out));
            }
            (Value::Array(a), scalar) => {
                let mut out = Vec::with_capacity(a.len());
                for x in a.iter_values() {
                    out.push(broadcast_step(op, x, scalar.clone(), line, col)?);
                }
                return Ok(Value::array_sniff(out));
            }
            (scalar, Value::Array(b)) => {
                let mut out = Vec::with_capacity(b.len());
                for y in b.iter_values() {
                    out.push(broadcast_step(op, scalar.clone(), y, line, col)?);
                }
                return Ok(Value::array_sniff(out));
            }
            // Tensor arithmetic: tensor⊕tensor (NumPy broadcasting), tensor⊕scalar.
            (Value::Tensor(a), Value::Tensor(b)) => {
                return Ok(Value::Tensor(Rc::new(tensor::elementwise(op, a, b, line, col)?)));
            }
            (Value::Tensor(a), s) if s.as_f64().is_some() => {
                return Ok(Value::Tensor(Rc::new(tensor::scalar_op(
                    op,
                    a,
                    s.as_f64().unwrap(),
                    true,
                ))));
            }
            (s, Value::Tensor(b)) if s.as_f64().is_some() => {
                return Ok(Value::Tensor(Rc::new(tensor::scalar_op(
                    op,
                    b,
                    s.as_f64().unwrap(),
                    false,
                ))));
            }
            _ => {}
        }
    }

    // Exact arbitrary-precision rational arithmetic/comparison when a Rational is
    // present (a scalar; rational *arrays* broadcast element-wise to here).
    if matches!(l, Value::Rational(_)) || matches!(r, Value::Rational(_)) {
        return rational_binary(op, &l, &r, line, col);
    }
    match op {
        Add | Sub | Mul => arith(op, &l, &r, line, col),
        // `/` is IEEE 754 division (ADR 0048): a zero divisor answers ±inf, `0 / 0` NaN —
        // never an error — on every carrier (scalar, array, tensor, column) and in native
        // code, where `fdiv` says the same. `//` and `%` keep raising on zero.
        Div => {
            let a = num_operand(op, &l, line, col)?;
            let b = num_operand(op, &r, line, col)?;
            Ok(Value::Float(a / b))
        }
        Mod => match (&l, &r) {
            (Value::Int(a), Value::Int(b)) => {
                if *b == 0 {
                    Err(HelixError::new("modulo by zero", line, col))
                } else {
                    // `wrapping_rem_euclid` (not `rem_euclid`) so `i64::MIN % -1`
                    // yields 0 instead of aborting the process: plain `%`/`rem_euclid`
                    // treat `MIN % -1` as an always-checked overflow and panic even in
                    // release. Matches the `wrapping_*` policy the `arith` path uses.
                    Ok(Value::Int(a.wrapping_rem_euclid(*b)))
                }
            }
            _ => {
                let a = num_operand(op, &l, line, col)?;
                let b = num_operand(op, &r, line, col)?;
                // Float `% 0` used to answer NaN, on scalars, arrays AND both frame
                // backends — no divergence, but ADR 0034 policy 1's own sentence
                // ("modulo by zero is an error") was simply false of Floats; it errors
                // since ADR 0036 policy 2. `/` went the other way in ADR 0048 — IEEE,
                // inf/NaN, never an error — so `%` and `//` are the raising operators
                // now, and the NaN comparison error (policy 5) is the guard that catches
                // a `0 / 0` the moment it would become a wrong answer.
                if b == 0.0 {
                    return Err(HelixError::new("modulo by zero", line, col));
                }
                Ok(Value::Float(a.rem_euclid(b)))
            }
        },
        FloorDiv => match (&l, &r) {
            (Value::Int(a), Value::Int(b)) => {
                if *b == 0 {
                    Err(HelixError::new("integer division by zero", line, col)
                        .hint("guard the divisor, e.g. `if d != 0`."))
                } else {
                    // `wrapping_div_euclid` (not `div_euclid`) so `i64::MIN // -1`
                    // wraps to `i64::MIN` instead of aborting the process: the true
                    // quotient 2^63 is unrepresentable, and plain `/`/`div_euclid`
                    // treat it as an always-checked overflow and panic even in release.
                    // Wrapping matches the `arith` path's overflow policy.
                    Ok(Value::Int(a.wrapping_div_euclid(*b)))
                }
            }
            _ => {
                let a = num_operand(op, &l, line, col)?;
                let b = num_operand(op, &r, line, col)?;
                if b == 0.0 {
                    return Err(HelixError::new("division by zero", line, col));
                }
                Ok(Value::Float(a.div_euclid(b)))
            }
        },
        Pow => match (&l, &r) {
            // Integer power stays Int when the exponent is a non-negative,
            // in-range integer and the result doesn't overflow.
            (Value::Int(a), Value::Int(b)) if *b >= 0 && *b <= u32::MAX as i64 => {
                match a.checked_pow(*b as u32) {
                    Some(v) => Ok(Value::Int(v)),
                    None => Ok(Value::Float((*a as f64).powf(*b as f64))),
                }
            }
            _ => {
                let a = num_operand(op, &l, line, col)?;
                let b = num_operand(op, &r, line, col)?;
                Ok(Value::Float(float_pow(a, b)))
            }
        },
        // `==`/`!=` are THREE-VALUED at any depth (ADR 0001): a `missing`
        // compared against anything — including inside an array/tuple/record/
        // dict — makes the answer unknown, so the whole comparison is
        // `missing` unless a definite structural difference decides it first
        // (`{a: 1, b: missing} == {a: 2, b: missing}` is `false`; swap the 1
        // for a 2 and it is `missing`). Set-like operations (`unique`,
        // `frequencies`, `contains`, `index_of`) use the total IDENTITY
        // equality `values_equal` instead, where `missing` matches `missing`.
        Eq => Ok(eq3(&l, &r).map(Value::Bool).unwrap_or(Value::Missing)),
        Ne => Ok(eq3(&l, &r).map(|b| Value::Bool(!b)).unwrap_or(Value::Missing)),
        Lt | Gt | Le | Ge => compare(op, &l, &r, line, col),
        BitAnd | BitOr | BitXor | Shl | Shr => bitwise(op, &l, &r, line, col),
        And | Or | Coalesce => unreachable!("handled with short-circuit in eval"),
    }
}

/// Integer bitwise operators. Both operands must be `Int`. Shift amounts are
/// restricted to `0..=63` (a wider or negative shift is undefined for `i64`, so it
/// is a clean error rather than a panic or silent wrap) — keeping the operator
/// total and the three engines in agreement.
pub(crate) fn bitwise(
    op: &BinOp,
    l: &Value,
    r: &Value,
    line: usize,
    col: usize,
) -> Result<Value, HelixError> {
    let (a, b) = match (l, r) {
        (Value::Int(a), Value::Int(b)) => (*a, *b),
        _ => {
            return Err(HelixError::new(
                format!("`{}` needs two integers", op.symbol()),
                line,
                col,
            )
            .hint("bitwise operators (`&` `|` `^` `<<` `>>`) work on integers only."));
        }
    };
    match op {
        BinOp::BitAnd => Ok(Value::Int(a & b)),
        BinOp::BitOr => Ok(Value::Int(a | b)),
        BinOp::BitXor => Ok(Value::Int(a ^ b)),
        BinOp::Shl | BinOp::Shr => {
            if !(0..=63).contains(&b) {
                return Err(HelixError::new(
                    format!("shift amount {b} is out of range"),
                    line,
                    col,
                )
                .hint("shift by 0..=63 bits (an i64 has 64 bits)."));
            }
            Ok(Value::Int(if matches!(op, BinOp::Shl) { a << b } else { a >> b }))
        }
        _ => unreachable!("non-bitwise op in bitwise()"),
    }
}

/// Vectorized `Add`/`Sub`/`Mul` over **typed** numeric arrays — a tight loop on the
/// packed `i64`/`f64` buffer producing a packed result, with **no** per-element
/// `Value` allocation or operator dispatch. Returns `None` (defer to the general,
/// element-by-element path) for other operators, a `Values` array, a non-numeric
/// scalar, or a length mismatch. Semantics match [`arith`] exactly: `Int`×`Int`
/// wraps (two's complement); any `Float` widens both sides to `f64`.
/// Packed-array elementwise math at or above this length runs in parallel (rayon).
/// Below it the small-array hot path stays sequential. The map is order-preserving,
/// so the output buffer is byte-identical to the sequential one.
const PAR_BCAST_THRESHOLD: usize = 1 << 15;

fn pz_f64(a: &[f64], b: &[f64], f: impl Fn(f64, f64) -> f64 + Sync) -> Vec<f64> {
    if a.len() >= PAR_BCAST_THRESHOLD {
        use rayon::prelude::*;
        a.par_iter().zip(b.par_iter()).map(|(&x, &y)| f(x, y)).collect()
    } else {
        a.iter().zip(b).map(|(&x, &y)| f(x, y)).collect()
    }
}
fn pm_f64(a: &[f64], f: impl Fn(f64) -> f64 + Sync) -> Vec<f64> {
    if a.len() >= PAR_BCAST_THRESHOLD {
        use rayon::prelude::*;
        a.par_iter().map(|&x| f(x)).collect()
    } else {
        a.iter().map(|&x| f(x)).collect()
    }
}
fn pz_i64(a: &[i64], b: &[i64], f: impl Fn(i64, i64) -> i64 + Sync) -> Vec<i64> {
    if a.len() >= PAR_BCAST_THRESHOLD {
        use rayon::prelude::*;
        a.par_iter().zip(b.par_iter()).map(|(&x, &y)| f(x, y)).collect()
    } else {
        a.iter().zip(b).map(|(&x, &y)| f(x, y)).collect()
    }
}
fn pm_i64(a: &[i64], f: impl Fn(i64) -> i64 + Sync) -> Vec<i64> {
    if a.len() >= PAR_BCAST_THRESHOLD {
        use rayon::prelude::*;
        a.par_iter().map(|&x| f(x)).collect()
    } else {
        a.iter().map(|&x| f(x)).collect()
    }
}

// `Add`/`Sub`/`Mul` over `i64`/`f64`, hoisted so the in-place and allocating broadcast
// paths share one definition (so they agree to the bit). Integer arithmetic wraps.
fn iop(op: &BinOp, x: i64, y: i64) -> i64 {
    match op {
        BinOp::Add => x.wrapping_add(y),
        BinOp::Sub => x.wrapping_sub(y),
        _ => x.wrapping_mul(y),
    }
}
fn fop(op: &BinOp, x: f64, y: f64) -> f64 {
    match op {
        BinOp::Add => x + y,
        BinOp::Sub => x - y,
        _ => x * y,
    }
}
fn scalar_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

// In-place maps/zips — write back into a uniquely-owned buffer instead of allocating a
// new one. Order-preserving and parallel past the same threshold, so the result is
// byte-identical to the allocating `pm_*`/`pz_*` path. `dst[i] = f(dst[i])` /
// `dst[i] = f(dst[i], other[i])`.
fn pm_f64_inplace(a: &mut [f64], f: impl Fn(f64) -> f64 + Sync + Send) {
    if a.len() >= PAR_BCAST_THRESHOLD {
        use rayon::prelude::*;
        a.par_iter_mut().for_each(|x| *x = f(*x));
    } else {
        a.iter_mut().for_each(|x| *x = f(*x));
    }
}
fn pm_i64_inplace(a: &mut [i64], f: impl Fn(i64) -> i64 + Sync + Send) {
    if a.len() >= PAR_BCAST_THRESHOLD {
        use rayon::prelude::*;
        a.par_iter_mut().for_each(|x| *x = f(*x));
    } else {
        a.iter_mut().for_each(|x| *x = f(*x));
    }
}
fn zip_f64_inplace(a: &mut [f64], b: &[f64], f: impl Fn(f64, f64) -> f64 + Sync + Send) {
    if a.len() >= PAR_BCAST_THRESHOLD {
        use rayon::prelude::*;
        a.par_iter_mut().zip(b.par_iter()).for_each(|(x, &y)| *x = f(*x, y));
    } else {
        a.iter_mut().zip(b).for_each(|(x, &y)| *x = f(*x, y));
    }
}
fn zip_i64_inplace(a: &mut [i64], b: &[i64], f: impl Fn(i64, i64) -> i64 + Sync + Send) {
    if a.len() >= PAR_BCAST_THRESHOLD {
        use rayon::prelude::*;
        a.par_iter_mut().zip(b.par_iter()).for_each(|(x, &y)| *x = f(*x, y));
    } else {
        a.iter_mut().zip(b).for_each(|(x, &y)| *x = f(*x, y));
    }
}

/// Reuse a uniquely-owned (`Rc` strong-count 1) array buffer for `Add`/`Sub`/`Mul`,
/// mutating it in place rather than allocating a fresh one — the key saving in
/// elementwise chains (`(a + b) * c`, `xs * 2 + 1`), where every intermediate is a unique
/// temporary. A bound variable has strong-count > 1 (the binding plus the evaluated copy),
/// so `Rc::get_mut` returns `None` and we never mutate shared data. Only type-preserving
/// cases reuse in place (Floats±num-scalar, Ints±int-scalar, Floats∘Floats, Ints∘Ints);
/// everything else returns `None` and falls through to the allocating path. Byte-identical
/// result, so both engines stay in lockstep.
fn try_inplace_broadcast(op: &BinOp, l: &mut Value, r: &mut Value) -> Option<Value> {
    use crate::value::ArrayData;
    if !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) {
        return None;
    }
    // array ⊕ scalar  → reuse the (unique) array.
    if let (Value::Array(a), Some(sf)) = (&mut *l, scalar_f64(r)) {
        let done = match Rc::get_mut(a) {
            Some(ArrayData::Floats(v)) => {
                pm_f64_inplace(v, |x| fop(op, x, sf));
                true
            }
            Some(ArrayData::Ints(v)) => {
                if let Value::Int(k) = *r {
                    pm_i64_inplace(v, |x| iop(op, x, k));
                    true
                } else {
                    false // Ints array ⊕ Float scalar → Floats; can't reuse the i64 buffer
                }
            }
            _ => false,
        };
        if done {
            return Some(std::mem::replace(l, Value::Unit));
        }
    }
    // scalar ⊕ array  → reuse the (unique) array, with the scalar as the left operand.
    if let (Some(sf), Value::Array(a)) = (scalar_f64(l), &mut *r) {
        let done = match Rc::get_mut(a) {
            Some(ArrayData::Floats(v)) => {
                pm_f64_inplace(v, |x| fop(op, sf, x));
                true
            }
            Some(ArrayData::Ints(v)) => {
                if let Value::Int(k) = *l {
                    pm_i64_inplace(v, |x| iop(op, k, x));
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if done {
            return Some(std::mem::replace(r, Value::Unit));
        }
    }
    // array ⊕ array (same length, same packed type) → reuse a unique buffer: prefer the
    // left, else the right (with the operands swapped in the closure to keep `Sub` order).
    let same_len = matches!((&*l, &*r), (Value::Array(a), Value::Array(b)) if a.len() == b.len());
    if same_len {
        if let (Value::Array(a), Value::Array(b)) = (&mut *l, &*r) {
            let done = match (Rc::get_mut(a), &**b) {
                (Some(ArrayData::Floats(va)), ArrayData::Floats(vb)) => {
                    zip_f64_inplace(va, vb, |x, y| fop(op, x, y));
                    true
                }
                (Some(ArrayData::Ints(va)), ArrayData::Ints(vb)) => {
                    zip_i64_inplace(va, vb, |x, y| iop(op, x, y));
                    true
                }
                _ => false,
            };
            if done {
                return Some(std::mem::replace(l, Value::Unit));
            }
        }
        if let (Value::Array(a), Value::Array(b)) = (&*l, &mut *r) {
            let done = match (&**a, Rc::get_mut(b)) {
                (ArrayData::Floats(va), Some(ArrayData::Floats(vb))) => {
                    zip_f64_inplace(vb, va, |y, x| fop(op, x, y)); // store into b; a is left
                    true
                }
                (ArrayData::Ints(va), Some(ArrayData::Ints(vb))) => {
                    zip_i64_inplace(vb, va, |y, x| iop(op, x, y));
                    true
                }
                _ => false,
            };
            if done {
                return Some(std::mem::replace(r, Value::Unit));
            }
        }
    }
    None
}

/// Materialize a lazy `range` value into its packed `Ints` array so it behaves IDENTICALLY to the
/// equivalent `Int` array in the typed arithmetic fast paths (which match `ArrayData::Ints`). A
/// no-op for every non-range value.
/// Materialize a LAZY array in place — `vm::densify_lazy_top`'s tree-walker twin, and the
/// other half of the one door. See that function for why both exist rather than a fallback
/// per consumer.
fn densify_lazy(v: &mut Value) {
    // A LAZY-APPEND array does not share the `Range -> Ints` shape below: it materializes
    // through `array_sniff`, so its dense twin may be any of the eager representations.
    if let Value::Array(a) = v
        && let Some(d) = a.densified()
    {
        *v = Value::Array(std::rc::Rc::new(d));
        return;
    }
    let ints = match v {
        Value::Array(a) if matches!(&**a, crate::value::ArrayData::Range { .. }) => {
            Some(a.to_ints().expect("Range → Ints").into_owned())
        }
        _ => None,
    };
    if let Some(ints) = ints {
        *v = Value::int_array(ints);
    }
}

fn typed_broadcast(op: &BinOp, l: &Value, r: &Value) -> Option<Value> {
    use crate::value::ArrayData;
    if !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Pow) {
        return None;
    }
    fn f64_view(ad: &ArrayData) -> Option<std::borrow::Cow<'_, [f64]>> {
        match ad {
            ArrayData::Floats(v) => Some(std::borrow::Cow::Borrowed(v)),
            ArrayData::Ints(v) => Some(std::borrow::Cow::Owned(v.iter().map(|&n| n as f64).collect())),
            // A range operand is densified to `Ints` before `typed_broadcast`, so it never reaches
            // here; decline (→ the accessor-based general path) rather than wrongly promote to Float.
            ArrayData::Range { .. } => None,
            // Tuple-yielding `enumerate` and `zip` are not float views either — the
            // accessor-based general path handles them.
            //
            // THIS IS THE ONE ARM WHERE A WRONG ANSWER IS SILENT. Every other Zip arm in the
            // tree either defers to a slower correct path or is checked by an error string.
            // If a tuple-yielding variant ever returned `Some` here, `xs.zip(ys) + 1` would
            // stop raising "operator `+` needs numbers, but got a Tuple" and start doing
            // arithmetic over reinterpreted memory. It is written first, and pinned by tests
            // that assert the error rather than the value.
            // A lazy-append array is densified by `densify_lazy` before `typed_broadcast`,
            // so it never reaches here; declining is the safe reading either way.
            ArrayData::Values(_)
            | ArrayData::Enumerate { .. }
            | ArrayData::Zip { .. }
            | ArrayData::Shared { .. } => None,
        }
    }
    // `/` is always float; a zero divisor must raise the *same* error as the scalar
    // path, so on any zero we bail to the general path (which produces that error).
    if matches!(op, BinOp::Div) {
        return match (l, r) {
            (Value::Array(a), Value::Array(b)) => {
                if a.len() != b.len() {
                    return None;
                }
                let (fa, fb) = (f64_view(a)?, f64_view(b)?);
                if fb.contains(&0.0) {
                    return None;
                }
                Some(Value::float_array(pz_f64(&fa, &fb, |x, y| x / y)))
            }
            (Value::Array(a), s) => {
                let (fa, sf) = (f64_view(a)?, scalar_f64(s)?);
                if sf == 0.0 {
                    return None;
                }
                Some(Value::float_array(pm_f64(&fa, |x| x / sf)))
            }
            (s, Value::Array(a)) => {
                let (fa, sf) = (f64_view(a)?, scalar_f64(s)?);
                if fa.contains(&0.0) {
                    return None;
                }
                Some(Value::float_array(pm_f64(&fa, |x| sf / x)))
            }
            _ => None,
        };
    }
    // `**` over a FLOAT-base array (e.g. `xs ** 2`). An `Int`-base power must stay
    // `Int` (and may overflow to Float per element), so it's left to the general path.
    if matches!(op, BinOp::Pow) {
        return match (l, r) {
            (Value::Array(a), s) => match &**a {
                ArrayData::Floats(fa) => {
                    let sf = scalar_f64(s)?;
                    // The scalar rule, decided once for the whole array, so array and
                    // scalar agree to the bit.
                    let out = match pow_rule(sf) {
                        PowRule::Powi(n) => pm_f64(fa, move |x| x.powi(n)),
                        PowRule::Powf(b) => pm_f64(fa, move |x| x.powf(b)),
                    };
                    Some(Value::float_array(out))
                }
                _ => None,
            },
            _ => None,
        };
    }
    match (l, r) {
        // array ⊕ array (same length)
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return None; // length-mismatch error belongs to the general path
            }
            if let (ArrayData::Ints(xa), ArrayData::Ints(xb)) = (&**a, &**b) {
                return Some(Value::int_array(pz_i64(xa, xb, |x, y| iop(op, x, y))));
            }
            let (fa, fb) = (f64_view(a)?, f64_view(b)?);
            Some(Value::float_array(pz_f64(&fa, &fb, |x, y| fop(op, x, y))))
        }
        // array ⊕ scalar  (`a[i] op s`)
        (Value::Array(a), s) => {
            if let (ArrayData::Ints(xa), Value::Int(k)) = (&**a, s) {
                let k = *k;
                return Some(Value::int_array(pm_i64(xa, |x| iop(op, x, k))));
            }
            let (fa, sf) = (f64_view(a)?, scalar_f64(s)?);
            Some(Value::float_array(pm_f64(&fa, |x| fop(op, x, sf))))
        }
        // scalar ⊕ array  (`s op a[i]`)
        (s, Value::Array(a)) => {
            if let (Value::Int(k), ArrayData::Ints(xa)) = (s, &**a) {
                let k = *k;
                return Some(Value::int_array(pm_i64(xa, |x| iop(op, k, x))));
            }
            let (fa, sf) = (f64_view(a)?, scalar_f64(s)?);
            Some(Value::float_array(pm_f64(&fa, |x| fop(op, sf, x))))
        }
        _ => None,
    }
}

fn arith(op: &BinOp, l: &Value, r: &Value, line: usize, col: usize) -> Result<Value, HelixError> {
    if let (Value::Int(a), Value::Int(b)) = (l, r) {
        // Integer overflow wraps (two's complement), matching the JIT and Rust
        // release / Go / Java semantics — never a debug-build panic. Values beyond
        // the i64 range should use floats.
        let v = match op {
            BinOp::Add => a.wrapping_add(*b),
            BinOp::Sub => a.wrapping_sub(*b),
            BinOp::Mul => a.wrapping_mul(*b),
            _ => unreachable!(),
        };
        return Ok(Value::Int(v));
    }
    let a = num_operand(op, l, line, col)?;
    let b = num_operand(op, r, line, col)?;
    let v = match op {
        BinOp::Add => a + b,
        BinOp::Sub => a - b,
        BinOp::Mul => a * b,
        _ => unreachable!(),
    };
    Ok(Value::Float(v))
}

/// EXACT Int-vs-Float comparison — the one remaining lossy numeric pair.
/// Compares through the float's integer part (exact for every finite f64;
/// f64 integers convert to i128 exactly), sign-decided beyond i128's range.
/// `None` = the float is NaN (no order, and not equal to anything).
pub(crate) fn int_float_cmp(a: i64, b: f64) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering::*;
    // Fast path: |a| ≤ 2^53 converts to f64 EXACTLY, so the widened compare IS
    // the exact answer whatever `b` is — NaN (None) and infinities included.
    // This keeps the hot mixed-compare loops at their old speed; only the
    // pathological >2^53 integers pay for the slow exactness below.
    const EXACT: i64 = 1 << 53;
    if (-EXACT..=EXACT).contains(&a) {
        return (a as f64).partial_cmp(&b);
    }
    if b.is_nan() {
        return None;
    }
    if b == f64::INFINITY {
        return Some(Less);
    }
    if b == f64::NEG_INFINITY {
        return Some(Greater);
    }
    let fl = b.floor();
    const I128_MAX_F: f64 = 1.7014118346046923e38;
    if fl >= I128_MAX_F {
        return Some(Less);
    }
    if fl <= -I128_MAX_F {
        return Some(Greater);
    }
    let bi = fl as i128;
    Some(match (a as i128).cmp(&bi) {
        Equal => {
            if b > fl {
                Less // a == floor(b) and b has a fraction: the int is smaller
            } else {
                Equal
            }
        }
        other => other,
    })
}

/// Turn an ordering into the boolean the comparison operator asks for.
fn finish_order(op: &BinOp, ord: std::cmp::Ordering) -> Result<Value, HelixError> {
    use std::cmp::Ordering::*;
    Ok(Value::Bool(match op {
        BinOp::Lt => ord == Less,
        BinOp::Gt => ord == Greater,
        BinOp::Le => ord != Greater,
        BinOp::Ge => ord != Less,
        // The caller dispatches only the four ordering operators here.
        _ => false,
    }))
}

fn num_operand(op: &BinOp, v: &Value, line: usize, col: usize) -> Result<f64, HelixError> {
    v.as_f64().ok_or_else(|| {
        let err = HelixError::new(
            format!(
                "operator `{}` needs numbers, but got {}",
                op.symbol(),
                crate::value::with_article(v.type_name())
            ),
            line,
            col,
        );
        // Same nudge as the type checker, for operands only known at runtime.
        if matches!(op, BinOp::Add) && matches!(v, Value::Str(_)) {
            err.hint("strings don't join with `+` — use interpolation `\"{a}{b}\"`, or `xs.join(sep)` for a list of strings.")
        } else {
            err
        }
    })
}

/// THREE-VALUED structural equality for the `==`/`!=` operators (ADR 0001):
/// `None` means "unknown because a `missing` was compared" — at any depth.
/// Kleene combination for containers: a definite structural difference
/// (length, key set, an unequal pair) decides `Some(false)` even when other
/// pairs are unknown; otherwise any unknown pair makes the whole answer
/// `None`; all-equal is `Some(true)`. Cross-type pairs stay definite `false`
/// (they can never be equal, missing or not).
pub(crate) fn eq3(l: &Value, r: &Value) -> Option<bool> {
    // Once per distinct pair of containers: a value that holds one sub-value many times is
    // compared in proportion to what it IS, not to the paths through it (`deep::pair`).
    crate::deep::pair(
        crate::deep::REL_EQ3,
        l,
        r,
        |out| Some(match out {
            Some(false) => 0,
            Some(true) => 1,
            None => 2,
        }),
        |code| match code {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
        || eq3_walk(l, r),
    )
}

fn eq3_walk(l: &Value, r: &Value) -> Option<bool> {
    match (l, r) {
        (Value::Missing, _) | (_, Value::Missing) => None,
        (Value::Array(a), Value::Array(b)) => {
            use crate::value::ArrayData::{Floats, Ints};
            match (&**a, &**b) {
                // Packed columns hold no `missing`, so the total fast path is exact.
                (Ints(xa), Ints(xb)) => Some(xa == xb),
                (Floats(fa), Floats(fb)) => Some(fa == fb),
                _ => {
                    if a.len() != b.len() {
                        return Some(false);
                    }
                    eq3_all(a.to_values().iter().zip(b.to_values().iter()).map(|(x, y)| crate::deep::nested(|| eq3(x, y))))
                }
            }
        }
        (Value::Tuple(a), Value::Tuple(b)) => {
            if a.len() != b.len() {
                return Some(false);
            }
            eq3_all(a.iter().zip(b.iter()).map(|(x, y)| crate::deep::nested(|| eq3(x, y))))
        }
        (Value::Record(a), Value::Record(b)) => {
            if a.len() != b.len() {
                return Some(false);
            }
            eq3_all(a.iter().map(|(k, v)| match b.iter().find(|(k2, _)| k == k2) {
                Some((_, v2)) => crate::deep::nested(|| eq3(v, v2)),
                None => Some(false),
            }))
        }
        (Value::Dict(a), Value::Dict(b)) => {
            // The merged views, never the logs: two dicts holding the same keys are
            // equal however each of them was built up.
            let (a, b) = (a.map(), b.map());
            if a.len() != b.len() {
                return Some(false);
            }
            eq3_all(a.iter().map(|(k, v)| match b.get(k) {
                Some(v2) => crate::deep::nested(|| eq3(v, v2)),
                None => Some(false),
            }))
        }
        // `==` IS IEEE FOR FLOATS: a NaN equals nothing, including itself.
        //
        // This arm is why the two relations must be spelled out separately here.
        // `values_equal` is the IDENTITY relation — all NaNs are one key (ADR 0036
        // policy 7) — and `eq3`'s scalar tail delegates to it, so making NaN
        // self-equal there silently made the `==` OPERATOR self-equal too, on the
        // tree-walker only. The VM and JIT have their own IEEE float fast path, so the
        // engines disagreed and the differential oracle caught it.
        //
        // Note what that means about the comment on `values_equal`, which claimed
        // "the `==` OPERATOR does not use this pair": it was FALSE for scalars, and
        // had been for as long as this tail existed. Nothing depended on the
        // difference until the two relations actually diverged.
        (Value::Float(a), Value::Float(b)) => Some(a == b),
        // Scalars (and cross-type pairs) are total — no `missing` can hide here. The
        // mixed Int/Float arm inside `values_equal` compares through `int_float_cmp`,
        // which answers `None` for a NaN and therefore "not equal" — already IEEE.
        _ => Some(values_equal(l, r)),
    }
}

/// Kleene "all equal": any definite `false` wins (short-circuit); else any
/// unknown poisons the result; else all pairs were definitely equal.
fn eq3_all(pairs: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let mut saw_unknown = false;
    for p in pairs {
        match p {
            Some(false) => return Some(false),
            None => saw_unknown = true,
            Some(true) => {}
        }
    }
    if saw_unknown {
        None
    } else {
        Some(true)
    }
}

pub(crate) fn values_equal(l: &Value, r: &Value) -> bool {
    // Once per distinct pair of containers, as `eq3` (`deep::pair`).
    crate::deep::pair(crate::deep::REL_SAME, l, r, |out| Some(*out as u8), |code| code == 1, || values_equal_walk(l, r))
}

fn values_equal_walk(l: &Value, r: &Value) -> bool {
    match (l, r) {
        // IDENTITY equality: `missing` matches `missing` and every NaN matches every
        // NaN, so the set-like operations built on this (`unique`, `frequencies`,
        // `contains`, `index_of`, alignment) see ONE identity for each — Julia's
        // `isequal` convention (ADR 0001, ADR 0036 policy 7). The `==` OPERATOR is
        // three-valued via `eq3` and stays IEEE, so `nan == nan` is `false`.
        //
        // CAREFUL: `eq3`'s scalar tail DELEGATES here, so this function is reached by
        // `==` after all — an earlier version of this comment said it was not, which
        // was false and cost a real regression. `eq3` now carries its own explicit
        // float arm so the two relations cannot leak into each other; if you add a
        // type whose identity differs from its equality, it needs an arm THERE too.
        //
        // Until v0.6.0 the NaN half was missing, and the comment here said so:
        // "`NaN != NaN` stays — floats keep IEEE semantics in both equalities". That
        // contradicted the very convention it cited (Julia's `isequal(NaN, NaN)` is
        // TRUE) and, worse, contradicted Helix: frame `unique` collapsed NaNs and a
        // native frame `join` matched them, while arrays did neither. A key domain
        // must be an equivalence relation or `unique` is not idempotent and a hash
        // join is unimplementable — which is why Postgres, polars, pandas, Julia and
        // numpy >= 1.21 all make NaN self-equal for KEYS while keeping `==` IEEE.
        //
        // `-0.0` and `0.0` remain ONE key (they are `==`), which is where this parts
        // company with Julia's `isequal` and agrees with the frame engines instead —
        // v0.5.1 made the native `KeyCell` canonicalise them for exactly that reason.
        (Value::Missing, Value::Missing) => true,
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b || (a.is_nan() && b.is_nan()),
        // EXACT, not widened: `i64 as f64` collapses distinct values above
        // 2^53, which made `[2^53+1, 2^53.0].min()` answer the strictly LARGER
        // number depending on order (the 0.5.1 sweep's find).
        (Value::Int(a), Value::Float(b)) | (Value::Float(b), Value::Int(a)) => {
            int_float_cmp(*a, *b) == Some(std::cmp::Ordering::Equal)
        }
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::Dna(a), Value::Dna(b)) => a == b,
        (Value::Bytes(a), Value::Bytes(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Rational(a), Value::Rational(b)) => a == b,
        (Value::Rational(a), Value::Int(b)) | (Value::Int(b), Value::Rational(a)) => {
            **a == BigRational::from_integer((*b).into())
        }
        (Value::Rational(a), Value::Float(b)) | (Value::Float(b), Value::Rational(a)) => {
            a.to_f64() == Some(*b)
        }
        // Structural, like every other container: same shape, elementwise
        // equal (IEEE per element, so a NaN cell makes the pair unequal).
        // The sweep found `t == t` silently false through the catch-all.
        (Value::Tensor(a), Value::Tensor(b)) => {
            a.shape() == b.shape() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
        }
        (Value::Array(a), Value::Array(b)) => {
            use crate::value::ArrayData::{Floats, Ints};
            match (&**a, &**b) {
                // Two packed columns of the same kind compare as native slices — no
                // per-element boxing (`Vec<i64>`/`Vec<f64>` `PartialEq`; `NaN != NaN`
                // preserved, matching the per-element rule).
                (Ints(xa), Ints(xb)) => xa == xb,
                (Floats(fa), Floats(fb)) => fa == fb,
                // Mixed (incl. whole-array Int-vs-Float) / `Values` keep the general
                // per-element path so cross-type collapse (`1 == 1.0`) stays exact.
                _ => {
                    a.len() == b.len()
                        && a.to_values()
                            .iter()
                            .zip(b.to_values().iter())
                            .all(|(x, y)| crate::deep::nested(|| values_equal(x, y)))
                }
            }
        }
        // Tuples compare structurally, element by element (`(a, b) == (a, b)`).
        (Value::Tuple(a), Value::Tuple(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| crate::deep::nested(|| values_equal(x, y)))
        }
        // Records compare by field → value, independent of field order (a record is its
        // mapping). No duplicate keys, so equal length + every field matching is exact.
        (Value::Record(a), Value::Record(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.iter().any(|(k2, v2)| k == k2 && crate::deep::nested(|| values_equal(v, v2))))
        }
        // A dict is its key→value mapping: equal iff same keys with structurally-equal
        // values. Keys compare exactly (`DictKey: Eq`); values recurse through `values_equal`.
        (Value::Dict(a), Value::Dict(b)) => {
            let (a, b) = (a.map(), b.map());
            a.len() == b.len()
                && a.iter().all(|(k, v)| b.get(k).is_some_and(|v2| crate::deep::nested(|| values_equal(v, v2))))
        }
        // A FUNCTION IS EQUAL TO ITSELF — and to any function of the same code whose
        // captured values are equal. That is the one definition both engines compute the
        // same way: the walker keeps the free names it captured by value, the VM keeps
        // them as upvalues, and a top-level `fn` captures nothing on either. Identity by
        // pointer alone was not available (the VM's non-capturing lambda is an inline
        // index, not an allocation), and "same code" alone would make two closures over
        // different values equal. Before these arms every function fell through to
        // `false`: `f == f` was false, `[w].contains(w)` was false, `[w, w].unique()`
        // had two elements, and `assert_eq(f, f)` failed — on all three engines.
        (Value::Function(a), Value::Function(b)) => {
            Rc::ptr_eq(a, b)
                || (std::sync::Arc::ptr_eq(&a.body, &b.body)
                    && a.captured.len() == b.captured.len()
                    && a.captured
                        .iter()
                        .zip(b.captured.iter())
                        .all(|((n, v), (m, w))| n == m && crate::deep::nested(|| values_equal(v, w))))
        }
        (Value::VmFunc { idx: a, .. }, Value::VmFunc { idx: b, .. }) => a == b,
        (Value::Closure(a), Value::Closure(b)) => {
            Rc::ptr_eq(a, b)
                || (a.idx == b.idx
                    && a.upvalues.len() == b.upvalues.len()
                    && a.upvalues.iter().zip(b.upvalues.iter()).all(|(v, w)| crate::deep::nested(|| values_equal(v, w))))
        }
        (Value::VmFunc { idx, .. }, Value::Closure(c))
        | (Value::Closure(c), Value::VmFunc { idx, .. }) => c.idx == *idx && c.upvalues.is_empty(),
        _ => false,
    }
}

/// How far [`tuple_order`] got: the pairs it walked were all equal, or one decided.
enum TupleOrder {
    Equal,
    Decided(Value),
}

/// Lexicographic tuple order, in ONE pass.
///
/// A pair of tuples is ordered by descending into it, not by first asking `eq3` whether the
/// pair is equal and then descending: that asked the same question twice per level, and on
/// tuples nested `d` deep it was O(d²) — `((…(a, 1)…), 1) < ((…(b, 1)…), 1)` a million deep
/// would not have finished. The answers are the same: a pair whose prefix is all equal and
/// whose lengths match is `Equal` (where `eq3` said `Some(true)`) and the walk moves on; the
/// first `missing` met before any difference makes the answer `missing` (where `eq3` said
/// `None` — Kleene: no definite difference anywhere, so none before it either); otherwise the
/// first differing pair decides, exactly as the recursion into it did.
fn tuple_order(op: &BinOp, a: &[Value], b: &[Value], line: usize, col: usize) -> Result<TupleOrder, HelixError> {
    for (x, y) in a.iter().zip(b.iter()) {
        if let (Value::Tuple(xa), Value::Tuple(ya)) = (x, y) {
            // An all-equal pair is remembered (`deep::pair`): tuples that share a part
            // are ordered in proportion to their distinct parts. A pair that decides, or
            // errors, ends the whole walk, so there is nothing to reuse there.
            let sub = crate::deep::pair(
                crate::deep::REL_ORDER,
                x,
                y,
                |out| matches!(out, Ok(TupleOrder::Equal)).then_some(0),
                |_| Ok(TupleOrder::Equal),
                || crate::deep::nested(|| tuple_order(op, xa, ya, line, col)),
            )?;
            match sub {
                TupleOrder::Equal => continue,
                decided => return Ok(decided),
            }
        }
        match eq3(x, y) {
            None => return Ok(TupleOrder::Decided(Value::Missing)),
            Some(true) => continue,
            // x != y definitely — this pair decides. Since they differ, `<=` ≡ `<` and
            // `>=` ≡ `>`, so the original op's result on the pair IS the tuple's result.
            Some(false) => return compare(op, x, y, line, col).map(TupleOrder::Decided),
        }
    }
    Ok(match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Equal => TupleOrder::Equal,
        ord => TupleOrder::Decided(finish_order(op, ord)?),
    })
}

fn compare(op: &BinOp, l: &Value, r: &Value, line: usize, col: usize) -> Result<Value, HelixError> {
    let ord = match (l, r) {
        (Value::Str(a), Value::Str(b)) => a.cmp(b),
        // DNA orders lexicographically like a string — enables canonical-k-mer /
        // sorting-by-sequence code (`dna(a) < dna(b)`).
        (Value::Dna(a), Value::Dna(b)) => a.cmp(b),
        // LEXICOGRAPHIC BY BYTE — the order a key index needs, and the same order
        // `to_hex()` produces, so the two never disagree about which key sorts first.
        (Value::Bytes(a), Value::Bytes(b)) => a.cmp(b),
        // Compare integers exactly as i64 — a prior `as f64` cast lost precision
        // above 2^53 and disagreed with the JIT. Now all engines agree.
        (Value::Int(a), Value::Int(b)) => a.cmp(b),
        // Tuples order LEXICOGRAPHICALLY, element by element (the Python/Rust
        // convention): the first unequal pair decides via this same comparison
        // (so an unorderable pair — Int vs Str, NaN — errors exactly like the
        // scalars would); an all-equal prefix falls to length. A `missing`
        // anywhere in the deciding prefix makes the answer unknown (ADR 0001).
        (Value::Tuple(a), Value::Tuple(b)) => {
            return match tuple_order(op, a, b, line, col)? {
                TupleOrder::Decided(v) => Ok(v),
                TupleOrder::Equal => finish_order(op, std::cmp::Ordering::Equal),
            };
        }
        _ => {
            // A mixed pair involving an orderable non-number gets a message
            // naming BOTH sides — the old "needs numbers" was wrong advice,
            // since `"a" < "b"` (and DNA vs DNA) is perfectly legal.
            if matches!(l, Value::Str(_) | Value::Dna(_))
                || matches!(r, Value::Str(_) | Value::Dna(_))
            {
                return Err(HelixError::new(
                    format!(
                        "cannot order {} and {} — `{}` compares two numbers, two strings, two DNA sequences, or two tuples of those",
                        crate::value::with_article(l.type_name()),
                        crate::value::with_article(r.type_name()),
                        op.symbol()
                    ),
                    line,
                    col,
                ));
            }
            // Mixed Int/Float compares EXACTLY (see `int_float_cmp`); a NaN
            // falls through to the NaN error below via the widen path.
            match (l, r) {
                (Value::Int(a), Value::Float(b)) => {
                    if let Some(ord) = int_float_cmp(*a, *b) {
                        return finish_order(op, ord);
                    }
                }
                (Value::Float(b), Value::Int(a)) => {
                    if let Some(ord) = int_float_cmp(*a, *b) {
                        return finish_order(op, ord.reverse());
                    }
                }
                _ => {}
            }
            // The unorderable tail. Name the failing SIDE and the truthful
            // list — "needs numbers" was wrong advice (`"a" < "b"` and tuple
            // ordering are legal), exactly what the checker's twin now says.
            let (a, b) = match (l.as_f64(), r.as_f64()) {
                (Some(a), Some(b)) => (a, b),
                (a, _) => {
                    let bad = if a.is_none() { l } else { r };
                    return Err(HelixError::new(
                        format!(
                            "`{}` cannot order {} — it compares two numbers, two strings, two DNA sequences, or two tuples of those",
                            op.symbol(),
                            crate::value::with_article(bad.type_name())
                        ),
                        line,
                        col,
                    ));
                }
            };
            a.partial_cmp(&b).ok_or_else(|| nan_compare_error(line, col))?
        }
    };
    use std::cmp::Ordering::*;
    let res = match op {
        BinOp::Lt => ord == Less,
        BinOp::Gt => ord == Greater,
        BinOp::Le => ord != Greater,
        BinOp::Ge => ord != Less,
        _ => unreachable!(),
    };
    Ok(Value::Bool(res))
}

/// An `Int` or `Rational` as a `BigRational`; `None` for anything else.
fn to_rational(v: &Value) -> Option<BigRational> {
    match v {
        Value::Int(i) => Some(BigRational::from_integer((*i).into())),
        Value::Rational(r) => Some((**r).clone()),
        _ => None,
    }
}

/// The f64 value of an `Int`/`Float`/`Rational` (for mixing rationals with floats).
fn to_f64_any(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        Value::Rational(r) => r.to_f64(),
        _ => None,
    }
}

/// `(a/b)^exp` exactly for an integer exponent. Caller guards `exp` magnitude and
/// the `0^negative` case.
fn ratio_pow(base: &BigRational, exp: i64) -> BigRational {
    let n = exp.unsigned_abs() as usize;
    let p = num_traits::pow(base.clone(), n);
    if exp < 0 {
        p.recip()
    } else {
        p
    }
}

/// f64 result of a binary op (used when a rational is mixed with a float).
fn float_binary_result(op: &BinOp, a: f64, b: f64, line: usize, col: usize) -> Result<Value, HelixError> {
    use BinOp::*;
    Ok(match op {
        Add => Value::Float(a + b),
        Sub => Value::Float(a - b),
        Mul => Value::Float(a * b),
        Div => Value::Float(a / b),
        FloorDiv => {
            if b == 0.0 {
                return Err(HelixError::new("division by zero", line, col));
            }
            Value::Float(a.div_euclid(b))
        }
        Mod => {
            // Same rule as `/` two arms up, and as `eval_binary`'s Float path.
            if b == 0.0 {
                return Err(HelixError::new("modulo by zero", line, col));
            }
            Value::Float(a.rem_euclid(b))
        }
        Pow => Value::Float(a.powf(b)),
        Eq => Value::Bool(a == b),
        Ne => Value::Bool(a != b),
        Lt => Value::Bool(a < b),
        Gt => Value::Bool(a > b),
        Le => Value::Bool(a <= b),
        Ge => Value::Bool(a >= b),
        BitAnd | BitOr | BitXor | Shl | Shr => {
            return Err(HelixError::new("bitwise operators need integers", line, col));
        }
        And | Or | Coalesce => unreachable!("short-circuit ops never reach here"),
    })
}

/// Exact rational arithmetic/comparison. With a float operand it drops to f64
/// (exactness already lost); two Int/Rational operands stay exact.
pub(crate) fn rational_binary(op: &BinOp, l: &Value, r: &Value, line: usize, col: usize) -> Result<Value, HelixError> {
    use BinOp::*;
    if matches!(l, Value::Float(_)) || matches!(r, Value::Float(_)) {
        match (to_f64_any(l), to_f64_any(r)) {
            (Some(a), Some(b)) => return float_binary_result(op, a, b, line, col),
            _ => {
                return Err(HelixError::new(
                    format!("`{}` needs numbers", op.symbol()),
                    line,
                    col,
                ))
            }
        }
    }
    let (a, b) = match (to_rational(l), to_rational(r)) {
        (Some(a), Some(b)) => (a, b),
        _ => {
            return Err(HelixError::new(
                format!("`{}` needs numbers", op.symbol()),
                line,
                col,
            ))
        }
    };
    Ok(match op {
        Add => Value::Rational(Rc::new(a + b)),
        Sub => Value::Rational(Rc::new(a - b)),
        Mul => Value::Rational(Rc::new(a * b)),
        Div => {
            if b.is_zero() {
                return Err(HelixError::new("division by zero", line, col));
            }
            Value::Rational(Rc::new(a / b))
        }
        FloorDiv => {
            if b.is_zero() {
                return Err(HelixError::new("integer division by zero", line, col));
            }
            Value::Rational(Rc::new((a / b).floor()))
        }
        Mod => {
            // Rational modulo is unusual; it's computed in f64 via rem_euclid. A rational
            // too large to represent in f64 would silently become NaN — error instead of
            // returning a lie.
            if b.is_zero() {
                return Err(HelixError::new("modulo by zero", line, col));
            }
            match (a.to_f64(), b.to_f64()) {
                (Some(af), Some(bf)) => Value::Float(af.rem_euclid(bf)),
                _ => {
                    return Err(HelixError::new(
                        "rational is too large to take a modulo (exceeds f64 range)",
                        line,
                        col,
                    ))
                }
            }
        }
        Pow => {
            if b.is_integer() {
                let exp = b.to_i64().filter(|e| e.unsigned_abs() <= 4096).ok_or_else(|| {
                    HelixError::new("rational exponent is out of range (max +/-4096)", line, col)
                })?;
                if exp < 0 && a.is_zero() {
                    return Err(HelixError::new("0 cannot be raised to a negative power", line, col));
                }
                Value::Rational(Rc::new(ratio_pow(&a, exp)))
            } else {
                match (a.to_f64(), b.to_f64()) {
                    (Some(af), Some(bf)) => Value::Float(af.powf(bf)),
                    _ => {
                        return Err(HelixError::new(
                            "rational is too large to raise to a fractional power (exceeds f64 range)",
                            line,
                            col,
                        ))
                    }
                }
            }
        }
        Eq => Value::Bool(a == b),
        Ne => Value::Bool(a != b),
        Lt => Value::Bool(a < b),
        Gt => Value::Bool(a > b),
        Le => Value::Bool(a <= b),
        Ge => Value::Bool(a >= b),
        BitAnd | BitOr | BitXor | Shl | Shr => {
            return Err(HelixError::new("bitwise operators need integers", line, col));
        }
        And | Or | Coalesce => unreachable!("short-circuit ops never reach here"),
    })
}

#[cfg(test)]
mod float_order_tests {
    use super::{float_key, float_order};
    use std::cmp::Ordering::*;

    /// The comparator and the sort KEY must agree, because four implementations rely
    /// on one or the other: array `sort`/`argsort` and native's boxed compare use
    /// `float_order`; native's packed column sort and the polars key expression use
    /// `float_key`. If they ever disagree, two engines sort the same column
    /// differently and nothing else would notice.
    #[test]
    fn float_order_is_one_order() {
        let vals = [
            f64::NEG_INFINITY,
            -1.5,
            -0.0,
            0.0,
            f64::MIN_POSITIVE,
            1.5,
            f64::MAX,
            f64::INFINITY,
            f64::NAN,
            -f64::NAN,
            f64::from_bits(0x7FF8_0000_0000_0001), // a NaN with a payload
        ];
        for &a in &vals {
            for &b in &vals {
                assert_eq!(
                    float_order(a, b),
                    float_key(a).cmp(&float_key(b)),
                    "comparator and key disagree on ({a:?}, {b:?})"
                );
            }
        }
    }

    /// The three rules, stated as tests rather than as prose.
    #[test]
    fn every_nan_sorts_last_regardless_of_sign() {
        for &n in &[f64::NAN, -f64::NAN, f64::from_bits(0x7FF8_0000_0000_0001)] {
            assert_eq!(float_order(n, f64::INFINITY), Greater, "NaN must follow +inf");
            assert_eq!(float_order(f64::INFINITY, n), Less);
            assert_eq!(float_order(n, f64::NEG_INFINITY), Greater);
        }
        // All NaNs are one class to the ORDER (they are still `!=` to each other under
        // `==`, which is IEEE and a different question -- ADR 0036 policy 5).
        assert_eq!(float_order(f64::NAN, -f64::NAN), Equal);
    }

    /// ADR 0025's signed-zero rule survives: it is the half of `total_cmp` worth
    /// keeping, and the polars backend had been canonicalising the two to equal.
    #[test]
    fn negative_zero_precedes_positive_zero() {
        assert_eq!(float_order(-0.0, 0.0), Less);
        assert_eq!(float_order(0.0, -0.0), Greater);
        assert!(float_key(-0.0) < float_key(0.0));
    }
}
