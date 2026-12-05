//! Stack-machine virtual machine that executes [`crate::bytecode`] programs.
//!
//! The hot loop is flat: fetch an [`Op`], advance the instruction pointer, act.
//! Compared with the tree-walker it removes two structural costs — repeated AST
//! traversal and per-variable `String` hashing — by working over pre-resolved
//! slot indices and a contiguous operand stack.
//!
//! Crucially, **recursion lives on the heap, not the native stack**: a call
//! pushes a [`Frame`] onto a `Vec`, so recursion is bounded only by memory (with
//! a high guard that turns a runaway into a clean error). This is the proper
//! fix to the depth limit the tree-walker needs a 2 GiB thread to paper over.
//!
//! Semantics are inherited wholesale from the interpreter: arithmetic, unary
//! ops, boolean three-valued logic, and builtins all route through the very same
//! functions the tree-walker uses, so the VM is observationally identical.

use rustc_hash::FxHashMap;
use std::sync::atomic::Ordering::Relaxed;

use crate::ast::BinOp;
use crate::bytecode::{Op, Program};
use crate::error::HelixError;
use crate::interp::{as_bool, eval_binary, tri, Interp};
use crate::value::Value;

/// Scalar fast path for binary operators — the overwhelmingly common case in
/// hot loops. Skips `eval_binary`'s `missing` test and array/tensor broadcasting
/// dispatch for plain `Int`/`Float` operands, falling back to the full
/// implementation for everything else. Each fast case is byte-for-byte identical
/// to what `arith` / `compare` / `values_equal` produce (verified by the parity
/// tests), including release-mode integer wrap and the `f64`-based integer
/// ordering the tree-walker already uses.
#[inline(always)]
fn binary(op: &BinOp, a: Value, b: Value, line: usize, col: usize) -> Result<Value, HelixError> {
    use BinOp::*;
    match (&a, &b) {
        (Value::Int(x), Value::Int(y)) => {
            let (x, y) = (*x, *y);
            match op {
                // wrapping + exact i64 ordering — identical to `arith`/`compare`
                // and to the JIT (the f64-cast ordering was lossy above 2^53).
                Add => return Ok(Value::Int(x.wrapping_add(y))),
                Sub => return Ok(Value::Int(x.wrapping_sub(y))),
                Mul => return Ok(Value::Int(x.wrapping_mul(y))),
                Lt => return Ok(Value::Bool(x < y)),
                Gt => return Ok(Value::Bool(x > y)),
                Le => return Ok(Value::Bool(x <= y)),
                Ge => return Ok(Value::Bool(x >= y)),
                Eq => return Ok(Value::Bool(x == y)),
                Ne => return Ok(Value::Bool(x != y)),
                // Mod/Div with a nonzero divisor match `arith`/`eval_binary`
                // exactly (Int `%` stays Int; `/` is always Float); a zero divisor
                // falls through to the error-raising full path. `wrapping_*_euclid`
                // (not `*_euclid`) so `i64::MIN % -1` / `i64::MIN // -1` wrap (to 0 /
                // i64::MIN) instead of the always-checked overflow panic — matching
                // the tree-walker (ops.rs) so the differential oracle stays green.
                Mod if y != 0 => return Ok(Value::Int(x.wrapping_rem_euclid(y))),
                FloorDiv if y != 0 => return Ok(Value::Int(x.wrapping_div_euclid(y))),
                Div => return Ok(Value::Float(x as f64 / y as f64)),
                // Integer bitwise — identical to `bitwise()` in ops.rs. Shifts only
                // shortcut for an in-range amount; an out-of-range shift falls to the
                // full path, which raises (never a panic/UB).
                BitAnd => return Ok(Value::Int(x & y)),
                BitOr => return Ok(Value::Int(x | y)),
                BitXor => return Ok(Value::Int(x ^ y)),
                Shl if (0..=63).contains(&y) => return Ok(Value::Int(x << y)),
                Shr if (0..=63).contains(&y) => return Ok(Value::Int(x >> y)),
                _ => {} // Mod/FloorDiv by zero, Pow, out-of-range shift → full path
            }
        }
        (Value::Float(x), Value::Float(y)) => {
            let (x, y) = (*x, *y);
            match op {
                Add => return Ok(Value::Float(x + y)),
                Sub => return Ok(Value::Float(x - y)),
                Mul => return Ok(Value::Float(x * y)),
                Eq => return Ok(Value::Bool(x == y)),
                Ne => return Ok(Value::Bool(x != y)),
                // `%` and `//` by zero fall through to the full path, which raises (ADR
                // 0036 policy 2). Until v0.6.0 the `%` arm returned NaN and its comment
                // said that matched `eval_binary`; when the tree-walker started erroring,
                // this line was what made the VM and JIT disagree with it. The
                // differential fuzzer never generated `x % 0.0`, so nothing caught it.
                // `/` is IEEE (ADR 0048): a zero divisor is inf/NaN here as everywhere.
                Mod if y != 0.0 => return Ok(Value::Float(x.rem_euclid(y))),
                FloorDiv if y != 0.0 => return Ok(Value::Float(x.div_euclid(y))),
                Div => return Ok(Value::Float(x / y)),
                // Float ordering can hit NaN, which the full path turns into an
                // error — so don't shortcut comparisons here.
                _ => {}
            }
        }
        _ => {}
    }
    eval_binary(op, a, b, line, col)
}


/// Upper bound on the memoization table, so a pathological program can't grow it
/// without limit; beyond this we simply stop caching (results stay correct, just
/// uncached). Memoizable functions have few distinct calls by design, so this is
/// only a safety backstop.
const MEMO_MAX_ENTRIES: usize = 5_000_000;

/// Longest string that may take part in a memo key.
///
/// A key is hashed on EVERY call and retained for the life of the table, so it has to be
/// cheap at both. A tag, mode or label — what actually threads through a recursion — is a
/// handful of bytes; a document is not a cache key. Past the cap the call is simply not
/// memoized, exactly as a Record is not: the result stays correct, it is only uncached.
/// Never a truncated key, which would let two different strings collide and hand back a
/// wrong answer.
const MEMO_MAX_KEY_BYTES: usize = 64;

/// One argument as a memo key. Floats are keyed by their **bit pattern** (`to_bits`),
/// which is exactly correct: bit-identical floats are the same value (so the cached
/// result is valid), distinct bits are distinct keys (so `+0.0` vs `-0.0` are simply
/// computed separately), and a NaN keys consistently against itself. This makes pure
/// float recursion (e.g. `fibf`) memoizable too.
///
/// `Str` is admitted under [`MEMO_MAX_KEY_BYTES`] because threading a tag through a
/// recursion is an ordinary shape that used to fall off the cache invisibly — measured,
/// `fib(30)` cost 0.230s with a `Str` second argument against 0.006s without one. It is
/// no new retention hazard: the table already holds an arbitrary `Value` on the RESULT
/// side of every entry, so a length-capped key is strictly more conservative than what
/// it keeps already.
#[derive(Hash, PartialEq, Eq, Clone)]
enum MemoArg {
    Int(i64),
    Float(u64),
    Bool(bool),
    Str(std::rc::Rc<String>),
}

/// Key into the memo table: a function index plus its scalar arguments. The 1- and
/// 2-argument cases (the overwhelming majority — `fib(n)`, `ackermann(m,n)`, …) are
/// stored **inline** so a memoizable call needs no heap allocation for its key; only
/// 3+ args fall back to a `Vec`.
#[derive(Hash, PartialEq, Eq, Clone)]
enum MemoKey {
    A1(usize, MemoArg),
    A2(usize, MemoArg, MemoArg),
    An(usize, Vec<MemoArg>),
}

/// The clean, catchable error for a collection that will not fit (ADR 0024: a limit is
/// an error, never a signal — never a dead process).
///
/// Shared by the VM's `map`/`filter` push sites and the tree-walker's, so all three
/// engines refuse the same program with the same words.
pub(crate) fn materialize_refused(
    lim: crate::value::MaterializeLimit,
    line: usize,
    col: usize,
) -> HelixError {
    use crate::value::MaterializeLimit;
    const LAZY: &str = "or stay lazy — a `map`/`filter` that feeds straight into \
                        `count`/`sum`/`first` does not materialize at all.";
    match lim {
        MaterializeLimit::Budget(bytes) => HelixError::new(
            format!(
                "this collection would hold more than {} MB of elements, which is too large",
                crate::value::MATERIALIZE_BUDGET / (1 << 20)
            ),
            line,
            col,
        )
        .hint(format!(
            "it had already reached ~{} MB. Keep the result under the limit, {}",
            bytes / (1 << 20),
            LAZY
        )),
        MaterializeLimit::Alloc(bytes) => HelixError::new(
            "there is not enough memory to hold this collection".to_string(),
            line,
            col,
        )
        .hint(format!(
            "it asked for {} MB in one block and the system refused. Build it in smaller \
             pieces, {}",
            bytes / (1 << 20),
            LAZY
        )),
    }
}

/// The interpolation cap error, word-for-word `Op::Interp`'s (and the walker's at
/// `interp.rs`) — shared so `Op::AppendStrIntoLocal` cannot drift from it.
fn interp_too_long(line: usize, col: usize) -> HelixError {
    HelixError::new(
        format!("interpolated string exceeds {} bytes", crate::interp::MAX_STRING_LEN),
        line,
        col,
    )
    .hint("build large text incrementally or write it to a file instead.")
}

/// Project an argument into a hashable memo key component, or `None` if it cannot be one.
///
/// **This is the single definition of what may key the cache.** Eligibility used to be a
/// separate list at the call site (`all(matches!(v, Int | Float))`) with this function
/// carrying an unreachable `_ => MemoArg::Int(0)` for anything else. The two agreed, so
/// nothing was wrong — but nothing held them together either, and the failure that drift
/// produces is the worst kind available: every ineligible value would key as the SAME
/// `Int(0)`, so unrelated calls collide and return each other's results, with no error
/// and all three engines agreeing. Eligibility is now *defined* as "every argument
/// projects", so there is no second list left to disagree with.
fn memo_arg(v: &Value) -> Option<MemoArg> {
    match v {
        Value::Int(n) => Some(MemoArg::Int(*n)),
        Value::Float(f) => Some(MemoArg::Float(f.to_bits())),
        Value::Bool(b) => Some(MemoArg::Bool(*b)),
        Value::Str(s) if s.len() <= MEMO_MAX_KEY_BYTES => Some(MemoArg::Str(s.clone())),
        _ => None,
    }
}

/// The whole key, or `None` if any argument cannot key. Bails on the first ineligible
/// argument, so a memoizable function called with a frame pays one match, not a walk.
fn memo_key_for(idx: usize, args: &[Value]) -> Option<MemoKey> {
    Some(match args {
        [a] => MemoKey::A1(idx, memo_arg(a)?),
        [a, b] => MemoKey::A2(idx, memo_arg(a)?, memo_arg(b)?),
        _ => {
            let mut v = Vec::with_capacity(args.len());
            for a in args {
                v.push(memo_arg(a)?);
            }
            MemoKey::An(idx, v)
        }
    })
}

/// What a comprehension iterates: a materialized array, or — for a fused
/// `range(...)` — a lazy integer counter (no array allocated at all).
enum CompSource {
    /// `lim`: the end of the current chunk of [`STAGE_CHUNK`] elements (ADR 0074).
    Array { arr: std::rc::Rc<crate::value::ArrayData>, idx: usize, lim: usize },
    Range { cur: i64, end: i64, lim: i64 },
}

/// How many elements a comprehension stage runs between two looks at the runtime's wire.
const STAGE_CHUNK: usize = 4096;

/// A stage past its chunk with elements left (ADR 0074): look at the wire, then start the next
/// chunk with the next element. Out of the loop: it runs once per `STAGE_CHUNK` elements.
#[cold]
#[inline(never)]
fn next_chunk_array(
    arr: &crate::value::ArrayData,
    idx: &mut usize,
    lim: &mut usize,
    ceiling: &std::sync::atomic::AtomicUsize,
    line: usize,
    col: usize,
) -> Result<Option<Value>, HelixError> {
    if ceiling.load(Relaxed) == 0 {
        return Err(crate::limits::past_ceiling(line, col));
    }
    *lim = arr.len().min(*idx + STAGE_CHUNK);
    let el = arr.get(*idx);
    *idx += 1;
    Ok(Some(el))
}

/// [`next_chunk_array`] for a range.
#[cold]
#[inline(never)]
fn next_chunk_range(
    cur: &mut i64,
    end: i64,
    lim: &mut i64,
    ceiling: &std::sync::atomic::AtomicUsize,
    line: usize,
    col: usize,
) -> Result<Option<Value>, HelixError> {
    if ceiling.load(Relaxed) == 0 {
        return Err(crate::limits::past_ceiling(line, col));
    }
    *lim = end.min(cur.saturating_add(STAGE_CHUNK as i64));
    let el = Value::Int(*cur);
    *cur += 1;
    Ok(Some(el))
}

/// Materialize a lazy `range` value (`ArrayData::Range`) on the top of the stack into a packed
/// `Ints` array. The JIT map/filter/fused kernels read `Ints`/`Floats` BUFFERS (via `as_ptr`), so
/// a lazy range must be densified before they can engage — this restores JIT execution on a range
/// value exactly as before ranges were lazy (the range's own O(1) methods — `first`/`count`/… —
/// never reach these ops, so they stay lazy). No-op unless the top is a `Range`; the resulting
/// `Ints` array is bit-identical to the elements the range represents, so both the native and the
/// bytecode fall-through paths see the same values.
/// Materialize a LAZY array on the top of the stack into a packed one, so a consumer
/// that needs a real buffer (a JIT kernel's pointer, a typed fast path) sees the dense
/// twin instead of declining.
///
/// **This is the one door.** Every lazy `ArrayData` variant that a packed consumer cannot
/// read directly is materialized here and at `interp::ops::densify_lazy`, rather than each
/// consumer growing its own arm — which is how `Range` and `Enumerate` ended up with
/// different fallbacks the first time. A new lazy variant joins the `matches!` below and
/// inherits every call site at once.
fn densify_lazy_top(stack: &mut [Value]) {
    use crate::value::ArrayData;
    // A LAZY-APPEND array does not share the `Range -> Ints` shape below: it materializes
    // through `array_sniff`, so its dense twin may be any of the eager representations.
    // This is the VM half of the one door — `interp::ops::densify_lazy` is the other, and a
    // variant that joined only one of them is how `Range` and `Enumerate` ended up with
    // different fallbacks the first time.
    if let Some(Value::Array(a)) = stack.last()
        && let Some(d) = a.densified()
    {
        // CANNOT PANIC: the `if let Some(..) = stack.last()` above proves a top exists,
        // and nothing between the two touches the stack.
        *stack.last_mut().expect("stack top present") = Value::Array(std::rc::Rc::new(d));
        return;
    }
    let ints = match stack.last() {
        Some(Value::Array(a)) if matches!(&**a, ArrayData::Range { .. }) => {
            Some(a.to_ints().expect("Range materializes to Ints").into_owned())
        }
        _ => None,
    };
    if let Some(ints) = ints {
        // `last_mut()` is `Some` — the match above already matched a top-of-stack array.
        *stack.last_mut().expect("stack top present") = Value::int_array(ints);
    }
}

/// Discharge an indexed `map` kernel's bounds obligations and marshal its `caps` slice
/// (array caps as base pointers, scalars as values), or `None` to fall back to the checked
/// bytecode loop — which raises the exact error, or wraps the exact way, that the native
/// kernel's UNCHECKED loads cannot. `src_range` is the receiver's range shape as read
/// BEFORE materialization; `None` means the source is an ordinary buffer.
///
/// `float_arrays` selects which SPECIALIZATION is being marshaled for: `false` = the i64
/// kernel (array caps must be `Ints`, elements load as I64), `true` = the mixed kernel
/// (array caps must be `Floats`, elements load as F64). This match-on-representation IS
/// the type guard — the one new hazard the f64 variant adds over the i64 one is an `Ints`
/// buffer reaching an F64 load, whose 8 bytes would reinterpret as a (usually tiny,
/// plausible-looking) float and corrupt results SILENTLY rather than crash. Declining
/// here, before any pointer is formed, is what makes that impossible; the dispatch tries
/// the other specialization or falls back to the bytecode loop.
///
/// The caller keeps `cap_vals` alive across the kernel call, which is what keeps the base
/// pointers valid.
fn map_index_caps(
    k: &crate::bytecode::ArrayKernel,
    cap_vals: &[Value],
    src_range: Option<(i64, i64, usize)>,
    float_arrays: bool,
) -> Option<Vec<i64>> {
    use crate::bytecode::{CaptureKind, IndexBound};
    use crate::value::ArrayData;
    let mut caps: Vec<i64> = Vec::with_capacity(cap_vals.len());
    let mut lens: Vec<i64> = Vec::with_capacity(cap_vals.len()); // array len; 0 for scalars
    for (cap, val) in k.captures.iter().zip(cap_vals.iter()) {
        match (cap.kind, val) {
            (CaptureKind::ArrayI64, Value::Array(a)) => match (&**a, float_arrays) {
                (ArrayData::Ints(v), false) => {
                    caps.push(v.as_ptr() as i64);
                    lens.push(v.len() as i64);
                }
                (ArrayData::Floats(v), true) => {
                    caps.push(v.as_ptr() as i64);
                    lens.push(v.len() as i64);
                }
                // The wrong representation for this specialization — decline; the
                // dispatch tries the other kernel or the checked loop.
                _ => return None,
            },
            // An INDEX scalar — always `i64` (an index is an integer). A `Value::Float` here
            // means the whole index arithmetic isn't `i64`; decline.
            (CaptureKind::Scalar, Value::Int(i)) => {
                caps.push(*i);
                lens.push(0);
            }
            // A VALUE scalar (SAXPY's coefficient). In the i64 kernel it must be `Int` and
            // rides as its value; in the mixed kernel it rides as `f64` BITS — a `Value::Int`
            // promoted to `f64` (matching the interpreter's `Int * Float` promotion) or a
            // `Value::Float` passed through. Reinterpreting those 8 bits as `f64` in the kernel
            // is exactly what the codegen's F64 load expects.
            (CaptureKind::ScalarValue, Value::Int(i)) => {
                if float_arrays {
                    caps.push((*i as f64).to_bits() as i64);
                } else {
                    caps.push(*i);
                }
                lens.push(0);
            }
            (CaptureKind::ScalarValue, Value::Float(f)) if float_arrays => {
                caps.push(f.to_bits() as i64);
                lens.push(0);
            }
            // A `Value::Float` value scalar for the i64 kernel (which has no f64 slot for it),
            // a non-`Int`/`Float` scalar, or an array cap bound to a non-array value → fall
            // back rather than guess.
            _ => return None,
        }
    }
    for bnd in &k.index_bounds {
        match *bnd {
            // `a[it]`. The binder is an ELEMENT of the source, not a counter, so this is
            // dischargeable ONLY over a lazy range — there the elements are exactly
            // `start + step*j` for `j in [0, len)`, which is monotone in `j`, so the two
            // ENDPOINTS bound the whole access set. That is the same proof
            // `IndexBound::Counter` uses on the reduce side, with `step` generalizing its
            // unit stride. Computed in `i128` so the CHECK itself cannot overflow.
            IndexBound::Counter { array } => {
                let (start, step, len) = src_range?;
                if len > 0 {
                    let first = start as i128;
                    let last = first + (step as i128) * (len as i128 - 1);
                    let (lo, hi) = if first <= last { (first, last) } else { (last, first) };
                    // `lo < 0` also rejects the NEGATIVE indices the interpreter Python-WRAPS:
                    // wrapping is legal Helix, and the kernel would read off the front instead.
                    if lo < 0 || hi >= lens[array as usize] as i128 {
                        return None;
                    }
                }
                // An empty range accesses nothing: vacuously in bounds.
            }
            // `a[i]` for a loop-invariant scalar `i` — a point check that says nothing about
            // the binder, so unlike `Counter` it holds over ANY source shape.
            IndexBound::Scalar { array, scalar } => {
                let iv = caps[scalar as usize];
                if iv < 0 || iv >= lens[array as usize] {
                    return None;
                }
            }
            // `a[base + coef*elem]` where `elem` ranges over the lazy source's
            // `start + step*j`, `j ∈ [0, len)`. Affine composed with affine is affine in
            // `j`, so the two ENDPOINT indices bound the whole access set — the `Counter`
            // proof with the step generalizing its unit stride and `base`/`coef` riding as
            // pre-evaluated Scalar caps. Computed in CHECKED i128: unlike the reduce's
            // affine (counter ≤ 2^63, so products fit ≤ 2^126), the composed magnitude
            // `coef*(start + step*j)` can exceed even i128 — and a value that large is
            // outside `[0, len)` by definition, so overflow DECLINES, identically to
            // out-of-range. The kernel then evaluates the original index expression in
            // wrapping i64 over the materialized (possibly wrapped) element; mod-2^64 is a
            // ring homomorphism, so wrap(base + coef*wrap(start + step*j)) equals the TRUE
            // i128 value whenever that value lies in [0, len) ⊂ [0, 2^63) — which is
            // exactly what was just checked, and the interpreter's own wrapping arith
            // agrees on every declined case via the fallback loop.
            IndexBound::Affine { array, base, coef } => {
                let (start, step, len) = src_range?;
                if len > 0 {
                    let b0 = caps[base as usize] as i128;
                    let c0 = caps[coef as usize] as i128;
                    let idx_at = |j: i128| -> Option<i128> {
                        let elem = (step as i128).checked_mul(j)?.checked_add(start as i128)?;
                        c0.checked_mul(elem)?.checked_add(b0)
                    };
                    let (Some(first), Some(last)) = (idx_at(0), idx_at(len as i128 - 1)) else {
                        return None;
                    };
                    let (lo, hi) = if first <= last { (first, last) } else { (last, first) };
                    if lo < 0 || hi >= lens[array as usize] as i128 {
                        return None;
                    }
                }
            }
        }
    }
    Some(caps)
}

/// Marshal an UNINDEXED kernel's captures as `i64`: every one must be a `Value::Int` at run
/// time, or the whole map declines. That runtime proof is precisely what lets the mixed
/// analysis type a free scalar as `i64` (see [`crate::jit::mixed_map_eligible`]) — a `Float`
/// in the slot would promote earlier in the kernel than in the interpreter, so declining is
/// the correctness rule, not a missed optimization. An empty list marshals to an empty vec,
/// which is how the capture-free mixed kernels that predate captures keep working unchanged.
fn int_scalar_caps(cap_vals: &[Value]) -> Option<Vec<i64>> {
    cap_vals.iter().map(|v| if let Value::Int(i) = v { Some(*i) } else { None }).collect()
}

/// Marshal captures as `f64` BITS for the value-scalar mixed kernel ("mapmv"): an `Int` is
/// promoted (the interpreter performs the same promotion at the use site — the `MixT`
/// analysis admitted each capture only where a genuine float forces it), a `Float` passes
/// its bits through, anything else declines. The exact `ScalarValue` marshalling
/// `map_index_caps` already uses, extracted for the unindexed variant.
fn value_scalar_caps(cap_vals: &[Value]) -> Option<Vec<i64>> {
    cap_vals
        .iter()
        .map(|v| match v {
            Value::Int(i) => Some((*i as f64).to_bits() as i64),
            Value::Float(f) => Some(f.to_bits() as i64),
            _ => None,
        })
        .collect()
}

/// Marshal captures for a FLOAT-PROVEN kernel: every one must be a `Value::Float` (its bits
/// pass through); an `Int` — or anything else — declines. The proof `float_caps_map_eligible`
/// typed the body under: a capture that IS a Float promotes where the walker promotes it.
fn float_scalar_caps(cap_vals: &[Value]) -> Option<Vec<i64>> {
    cap_vals
        .iter()
        .map(|v| match v {
            Value::Float(f) => Some(f.to_bits() as i64),
            _ => None,
        })
        .collect()
}

/// The lazy-range `map` fast path: run the kernel over counter values GENERATED per chunk instead
/// of over a materialized buffer. `None` means no specialization matched, and the caller falls
/// back to the ordinary route (which materializes, exactly as before).
///
/// This exists because materializing a range purely to be read once left that buffer live
/// alongside the output, so a single `(0..n).map(f)` peaked at TWICE its result — measured 328 MB
/// for 160 MB of payload, and the k1 dot product's documented ~400 MB overhead over C was exactly
/// one such transient. A range's elements are `start + step*j`, so there is nothing to store.
///
/// `cap_vals` is borrowed, not cloned, so the `Rc`s behind any array base pointers stay alive for
/// the duration of the native call — the same lifetime rule the materializing path relies on.
fn try_map_range(
    jit: Option<&crate::jit::Jit>,
    k: &crate::bytecode::ArrayKernel,
    kidx: usize,
    cap_vals: &[Value],
    rng: (i64, i64, usize),
) -> Option<Value> {
    let j = jit?;
    let (start, step, len) = rng;
    // i64 specialization first, mirroring the materializing dispatch's order exactly.
    if let Some(p) = j.map_kernel(kidx) {
        let caps: Option<Vec<i64>> = if k.index_bounds.is_empty() {
            int_scalar_caps(cap_vals)
        } else {
            map_index_caps(k, cap_vals, Some(rng), false)
        };
        if let Some(c) = caps {
            // SAFETY: `p` is `j.map_kernel(kidx)`, the finalized PLAIN i64 map kernel built from
            // `k`: `fn(*const i64, *mut i64, i64, *const i64)` with no poison slot (codegen adds
            // one only for a mixed root), which is what `run_map_kernel_range` calls. `c` has
            // exactly one slot per `k.captures` entry (both marshals map `cap_vals`, which the
            // caller split off by that count, or decline), and any array base in it was
            // bounds-checked over this range by `map_index_caps`. `cap_vals` is borrowed, so the
            // `Rc`s behind those bases outlive the call, and `j` borrows the `Jit` that owns the
            // code.
            let out = unsafe { crate::jit::run_map_kernel_range(p, start, step, len, &c) };
            return Some(Value::int_array(out));
        }
    }
    // then the mixed specialization (i64 elements -> f64 output).
    if let Some(p) = j.map_kernel_mixed(kidx) {
        if k.index_bounds.is_empty()
            && let Some(c) = int_scalar_caps(cap_vals)
        {
            // A RAISING body (rounder inside) takes the poison range wrapper; `None` means
            // some element left i64 range, and returning None here falls through to the
            // materializing path, whose poison wrapper declines again into the bytecode
            // loop — which re-runs and raises the exact interpreter error.
            if k.raises {
                // SAFETY: `p` is the mixed (Float-root) build of kernel `kidx`, and codegen gives a
                // mixed build the `*mut i64` poison param exactly when `k.raises`, so here it is
                // `fn(*const i64, *mut f64, i64, *const i64, *mut i64)`, the poison range runner's
                // signature. `c` is `int_scalar_caps(cap_vals)`: one `i64` per capture, scalars
                // only (unindexed).
                let out = unsafe {
                    crate::jit::run_map_kernel_range_mixed_poison(p, start, step, len, &c)
                };
                return out.map(Value::float_array);
            }
            // SAFETY: as above with `k.raises` false: the mixed build has no poison slot, so it is
            // `fn(*const i64, *mut f64, i64, *const i64)`; `c` holds one scalar per capture.
            let out = unsafe { crate::jit::run_map_kernel_mixed_range(p, start, step, len, &c) };
            return Some(Value::float_array(out));
        }
        if !k.index_bounds.is_empty()
            && let Some(c) = map_index_caps(k, cap_vals, Some(rng), true)
        {
            // An indexed body can now RAISE too (division since Stage 3x): same poison
            // routing as the unindexed arm.
            if k.raises {
                // SAFETY: the mixed build of kernel `kidx` with `k.raises` set, so it takes the
                // poison param, as above. `c` comes from `map_index_caps(.., Some(rng), true)`: one
                // slot per capture, `f64`-array bases only for `Floats` arrays, and every
                // `index_bounds` obligation discharged for this range's elements; `cap_vals`
                // (borrowed) keeps those arrays alive.
                let out = unsafe {
                    crate::jit::run_map_kernel_range_mixed_poison(p, start, step, len, &c)
                };
                return out.map(Value::float_array);
            }
            // SAFETY: as above without `k.raises`: the 4-param mixed signature, with the same
            // bounds-checked `f64`-array caps kept alive by the borrowed `cap_vals`.
            let out = unsafe { crate::jit::run_map_kernel_mixed_range(p, start, step, len, &c) };
            return Some(Value::float_array(out));
        }
    }
    // The VALUE-SCALAR variant: reached when the Int-proven marshal above declined because
    // some capture is a runtime `Float`. Same ABI as the mixed kernel; captures ride as f64
    // bits via `value_scalar_caps`.
    if let Some(p) = j.map_kernel_mixed_value(kidx)
        && k.index_bounds.is_empty()
        && let Some(c) = value_scalar_caps(cap_vals)
    {
        if k.raises {
            // SAFETY: `p` is the value-scalar mixed build ("mapmv"), the mixed ABI, built with the
            // poison param because `k.raises` (re-derived and matched in codegen); `c` is
            // `value_scalar_caps`: one f64-bit slot per capture, scalars only (unindexed).
            let out =
                unsafe { crate::jit::run_map_kernel_range_mixed_poison(p, start, step, len, &c) };
            return out.map(Value::float_array);
        }
        // SAFETY: as above, `k.raises` false, so the 4-param mixed ABI; one f64-bit scalar slot per
        // capture.
        let out = unsafe { crate::jit::run_map_kernel_mixed_range(p, start, step, len, &c) };
        return Some(Value::float_array(out));
    }
    // The Int-ROOTED mixed specialization (i64 out through Float intermediates). Its ABI is
    // the plain i64 kernel's, so the i64 range runner produces the `Ints` result directly —
    // unless the body RAISES, in which case the poison signature and wrapper apply.
    if let Some(p) = j.map_kernel_mixed_int(kidx)
        && k.index_bounds.is_empty()
        && let Some(c) = int_scalar_caps(cap_vals)
    {
        if k.raises {
            // SAFETY: `p` is the Int-rooted mixed build ("mapmi"), the i64 ABI plus the poison
            // param because `k.raises` (mixed root), matching `run_map_kernel_range_int_poison`;
            // `c` is `int_scalar_caps`: one `i64` per capture, scalars only.
            let out =
                unsafe { crate::jit::run_map_kernel_range_int_poison(p, start, step, len, &c) };
            return out.map(Value::int_array);
        }
        // SAFETY: as above, `k.raises` false: `fn(*const i64, *mut i64, i64, *const i64)`, the
        // plain i64 range runner's signature; one scalar slot per capture.
        let out = unsafe { crate::jit::run_map_kernel_range(p, start, step, len, &c) };
        return Some(Value::int_array(out));
    }
    // Its VALUE-SCALAR twin ("mapmiv"): an `i64` result with a runtime Float capture.
    if let Some(p) = j.map_kernel_mixed_int_value(kidx)
        && k.index_bounds.is_empty()
        && let Some(c) = value_scalar_caps(cap_vals)
    {
        if k.raises {
            // SAFETY: `p` is the Int-rooted value-scalar build ("mapmiv"): the i64 ABI with the
            // poison param since `k.raises`; `c` is one f64-bit scalar slot per capture.
            let out =
                unsafe { crate::jit::run_map_kernel_range_int_poison(p, start, step, len, &c) };
            return out.map(Value::int_array);
        }
        // SAFETY: as above, `k.raises` false: the 4-param i64 ABI; one f64-bit scalar slot per
        // capture.
        let out = unsafe { crate::jit::run_map_kernel_range(p, start, step, len, &c) };
        return Some(Value::int_array(out));
    }
    // FLOAT-PROVEN captures, the third marshal: every capture a runtime Float, either root
    // (`range.map(it * s)`). A Float root rides the mixed range runners, an Int root the i64
    // ones — the same ABIs as the builds above, so nothing new crosses the FFI.
    if let Some((p, root)) = j.map_kernel_mixed_fcaps(kidx)
        && k.index_bounds.is_empty()
        && let Some(c) = float_scalar_caps(cap_vals)
    {
        use crate::jit::NumKind;
        return match (root, k.raises) {
            (NumKind::Float, true) => {
                // SAFETY: `p` is the Float-root float-caps build ("mapmF"), the mixed ABI with the
                // poison param since `k.raises`; `c` is `float_scalar_caps`: one f64-bit slot per
                // capture, scalars only (unindexed).
                let out = unsafe {
                    crate::jit::run_map_kernel_range_mixed_poison(p, start, step, len, &c)
                };
                out.map(Value::float_array)
            }
            // SAFETY: as above, `k.raises` false: the 4-param mixed ABI.
            (NumKind::Float, false) => Some(Value::float_array(unsafe {
                crate::jit::run_map_kernel_mixed_range(p, start, step, len, &c)
            })),
            (NumKind::Int, true) => {
                // SAFETY: `p` is the Int-root float-caps build ("mapmFi"), the i64 ABI with the
                // poison param since `k.raises`; `c` holds one f64-bit scalar slot per capture.
                let out = unsafe {
                    crate::jit::run_map_kernel_range_int_poison(p, start, step, len, &c)
                };
                out.map(Value::int_array)
            }
            // SAFETY: as above, `k.raises` false: the 4-param i64 ABI.
            (NumKind::Int, false) => Some(Value::int_array(unsafe {
                crate::jit::run_map_kernel_range(p, start, step, len, &c)
            })),
        };
    }
    None
}

/// Active comprehension iterator state (a stack, so comprehensions nest).
/// `cur_val` is the element just yielded (used by `filter`); `builder` collects
/// results for `map`/`filter` and is ignored by `reduce`.
struct CompIter {
    source: CompSource,
    cur_val: Value,
    builder: crate::value::ColumnBuilder,
}

/// One active function invocation.
struct Frame {
    /// Index into [`Program::funcs`] of the code being run.
    func: usize,
    /// Instruction pointer within that function's `code`.
    ip: usize,
    /// Start of this frame's locals within the shared `locals` stack.
    base: usize,
    /// If set, this call is a memoization miss: store its return value under this
    /// key when the frame returns.
    ///
    /// BOXED, because every call pays for this field and almost none uses it. Measured:
    /// `Option<MemoKey>` is 40 bytes against a 72-byte `Frame`, so inlining it made the
    /// memo cache's key the majority of every call's frame — including the calls that can
    /// never memoize. `Option<Box<_>>` is 8 bytes by niche optimisation, which takes the
    /// frame to 40. The memoized minority pays one allocation it can afford: it is already
    /// doing a hash insert on the same path, and a memoizable function has few distinct
    /// calls by design. Same argument as `Op`'s size assertion — box the offending variant.
    memo_key: Option<Box<MemoKey>>,
    /// The captured environment of the closure being run (empty for a plain
    /// function). `GetUpvalue` reads these; `MakeClosure` may copy from them.
    upvalues: std::rc::Rc<Vec<Value>>,
}

#[cfg(test)]
mod frame_size {
    //! EVERY CALL PUSHES A FRAME, so the frame's size is a per-call cost and belongs under
    //! a budget — the same discipline `Op` already keeps for itself.
    //!
    //! It was 72 bytes, of which `Option<MemoKey>` was 40: the memo cache's key, inlined
    //! into every call including the ones that can never memoize. Boxing it took the frame
    //! to 40 and made a call taking a record 6.5% cheaper (min-of-15 interleaved, load
    //! 0.92), with `scripts/perf-verify.sh` reporting no wall or RSS regression across
    //! B1..B7.
    //!
    //! A call is FREE when its arguments are all numeric — the JIT specializes it — so this
    //! budget is what a String- or Record-threading program actually pays.
    #[test]
    fn a_call_frame_stays_within_its_budget() {
        use std::mem::size_of;
        assert!(
            size_of::<super::Frame>() <= 40,
            "a call frame grew to {} bytes (budget 40). Every call pushes one, so this is a \
             per-call cost. Box the offending field — that is what `memo_key` did, taking \
             the frame from 72 to 40. Sizes now: Option<MemoKey> {}, MemoKey {}, MemoArg \
             {}, Value {}.",
            size_of::<super::Frame>(),
            size_of::<Option<Box<super::MemoKey>>>(),
            size_of::<super::MemoKey>(),
            size_of::<super::MemoArg>(),
            size_of::<crate::value::Value>(),
        );
    }
}

/// An active `try` error handler (from `Op::TryBegin`). Records the exact depths of
/// every VM stack at the point the `try` was entered, so an error anywhere inside —
/// however deeply nested the call chain — unwinds back to here and resumes at
/// `catch_ip`. A `Vec` of these is a LIFO stack, so the innermost `try` catches first.
struct Handler {
    stack_len: usize,
    frame_depth: usize,
    locals_len: usize,
    iters_len: usize,
    catch_ip: usize,
}

/// Read a tuple/record accumulator's N `i64` slots into a buffer (field/element order),
/// or `None` if it isn't an N-element Tuple/Record of all `Int`s — the marshalling for the
/// native multi-slot fold kernel (tuple and record accumulators share the kernel).
fn acc_to_slots(v: &Value, n: usize) -> Option<Vec<i64>> {
    let items: &[Value] = match v {
        Value::Tuple(t) if t.len() == n => t,
        Value::Record(r) if r.len() == n => {
            let mut buf = Vec::with_capacity(n);
            for (_, el) in r.iter() {
                match el {
                    Value::Int(i) => buf.push(*i),
                    _ => return None,
                }
            }
            return Some(buf);
        }
        _ => return None,
    };
    let mut buf = Vec::with_capacity(n);
    for el in items.iter() {
        match el {
            Value::Int(i) => buf.push(*i),
            _ => return None,
        }
    }
    Some(buf)
}

/// Rebuild an accumulator value from the folded slots, matching `template`'s shape: a
/// Record reuses its field symbols (in order), anything else becomes a Tuple.
fn rebuild_acc(template: &Value, buf: Vec<i64>) -> Value {
    match template {
        Value::Record(r) => {
            let fields: Vec<(crate::symbol::Symbol, Value)> =
                r.iter().zip(buf).map(|((sym, _), i)| (*sym, Value::Int(i))).collect();
            Value::record(fields)
        }
        _ => Value::tuple(buf.into_iter().map(Value::Int).collect()),
    }
}

/// Like [`acc_to_slots`], but for an **all-`Float`** accumulator: each slot's f64 bit pattern
/// is packed into the `i64` buffer (the f64-tuple kernel reads/writes these 8-byte slots as
/// `f64` at the same addresses). A non-`Float` slot falls back. Keeping the buffer `Vec<i64>`
/// reuses the existing tuple-reduce runner ABI (`*mut i64`) unchanged.
fn acc_to_slots_f64(v: &Value, n: usize) -> Option<Vec<i64>> {
    let items: &[Value] = match v {
        Value::Tuple(t) if t.len() == n => t,
        Value::Record(r) if r.len() == n => {
            let mut buf = Vec::with_capacity(n);
            for (_, el) in r.iter() {
                match el {
                    Value::Float(f) => buf.push(f.to_bits() as i64),
                    _ => return None,
                }
            }
            return Some(buf);
        }
        _ => return None,
    };
    let mut buf = Vec::with_capacity(n);
    for el in items.iter() {
        match el {
            Value::Float(f) => buf.push(f.to_bits() as i64),
            _ => return None,
        }
    }
    Some(buf)
}

/// Rebuild an **all-`Float`** accumulator from the folded slot bit patterns (`f64::from_bits`),
/// matching `template`'s shape (Record reuses its field symbols, else Tuple).
fn rebuild_acc_f64(template: &Value, buf: Vec<i64>) -> Value {
    let f = |i: i64| Value::Float(f64::from_bits(i as u64));
    match template {
        Value::Record(r) => {
            let fields: Vec<(crate::symbol::Symbol, Value)> =
                r.iter().zip(buf).map(|((sym, _), i)| (*sym, f(i))).collect();
            Value::record(fields)
        }
        _ => Value::tuple(buf.into_iter().map(f).collect()),
    }
}

/// Execute a compiled program, printing output and returning the first runtime
/// error (if any) for the caller to render. `jit`, when present, supplies native
/// code for eligible integer functions.
pub fn run(
    program: &Program,
    jit: Option<&crate::jit::Jit>,
    budget: Option<&crate::limits::Budget>,
) -> Result<(), HelixError> {
    // Two instances of the loop (ADR 0074): a run with limits takes its steps in its own, and
    // a run with none runs the loop it always ran, with no step, no check and no branch.
    //
    // A third for native code compiled to stop at the runtime's wire (`--timeout`, no budget):
    // it returns early with what it has, so the loop looks at the wire after each native call.
    // Without native code that can, the unlimited loop needs no such look (an embedding has no
    // JIT, and a run with nothing asked compiles none).
    match (budget, jit.is_some_and(|j| j.stops_on_wire())) {
        (Some(_), _) => exec_in::<true, false>(program, jit, budget),
        (None, true) => exec_in::<false, true>(program, jit, None),
        (None, false) => exec_in::<false, false>(program, jit, None),
    }
    .map(|_| ())
}

/// The execution core without limits. Returns the final operand stack so tests can inspect
/// the last computed value; [`run`] discards it.
#[cfg(test)]
fn exec(program: &Program, jit: Option<&crate::jit::Jit>) -> Result<Vec<Value>, HelixError> {
    exec_in::<false, false>(program, jit, None)
}

/// The execution core. `L` is whether the run counts steps (ADR 0074): every step point,
/// check and scope below is `if L`, so the `false` instance is the unlimited loop exactly.
/// `N` is whether native code may stop early at the runtime's wire.
fn exec_in<const L: bool, const N: bool>(
    program: &Program,
    jit: Option<&crate::jit::Jit>,
    budget: Option<&crate::limits::Budget>,
) -> Result<Vec<Value>, HelixError> {
    // Resolve each user function index to its native entry points once (if
    // JIT'd), so the hot `CallFn` path is a single array lookup.
    let jit_for_idx: Vec<Option<crate::jit::NativeFn>> = program
        .func_names
        .iter()
        .map(|n| jit.and_then(|j| j.lookup(n)))
        .collect();
    // Tail loops compiled with the globals they read as trailing parameters. The capture
    // NAMES are resolved to global slots once, here, so the hot path is an index — and a
    // name that is not a global disables the specialization rather than guessing at it.
    let cap_for_idx: Vec<Option<(*const u8, Vec<usize>, usize)>> = program
        .func_names
        .iter()
        .map(|n| {
            let j = jit?;
            let (ptr, caps, arity) = j.capture_loop(n)?;
            let slots: Option<Vec<usize>> = caps
                .iter()
                .map(|c| program.global_names.iter().position(|g| g == c))
                .collect();
            Some((ptr, slots?, arity))
        })
        .collect();
    // A throwaway interpreter purely as the host for builtin dispatch (`print`,
    // math fns, `read_csv`, …) — builtins are pure functions of their args.
    let mut host = Interp::new();
    // The runtime's trip wire (ADR 0074). Its ceiling is the depth limit every frame push
    // compares with — `MAX_CALL_DEPTH` until a stop or a deadline drops it to 0, when the push
    // fails the comparison it always made and `past_ceiling` says why.
    let wire = host.wire();
    let ceiling: &std::sync::atomic::AtomicUsize = wire.ceiling();

    let mut globals: Vec<Value> = program.global_init.clone();
    let mut stack: Vec<Value> = Vec::with_capacity(256);
    let mut locals: Vec<Value> = Vec::with_capacity(256);
    let mut frames: Vec<Frame> = Vec::with_capacity(64);
    // Automatic memoization of pure, overlapping-recursive functions — the
    // "under the hood" cache. Safe because memoizable functions (per the
    // bytecode analysis) are pure functions of their integer arguments.
    let mut memo: FxHashMap<MemoKey, Value> = FxHashMap::default();
    let mut iters: Vec<CompIter> = Vec::new();
    // Active `try` handlers (LIFO). Empty in the overwhelmingly common case; an
    // error only consults it, so non-`try` programs pay nothing.
    let mut handlers: Vec<Handler> = Vec::new();
    // Shared empty upvalue list for every non-closure frame — cloning is a refcount
    // bump, so a plain call allocates nothing for upvalues.
    let no_upvalues: std::rc::Rc<Vec<Value>> = std::rc::Rc::new(Vec::new());

    // ADR 0074, limited runs only. The recorded cost of each memoised result (a hit charges
    // what computing it took, so the count is the tree-walker's, which has no memo), and where
    // each memoised call began: `(frame depth, steps used)`, popped by its `Return` (a frame a
    // tail call reused, or an unwind discarded, leaves an entry deeper than any live one,
    // dropped by the next `Return` above it). Open `within` scopes: `(handler index, scope)`.
    let mut memo_cost: FxHashMap<MemoKey, u64> = FxHashMap::default();
    let mut memo_marks: Vec<(usize, u64)> = Vec::new();
    let mut withins: Vec<(usize, usize)> = Vec::new();
    // A limited run is always handed its budget. Said once, here, so that no step point tests
    // for it again (the limited instance knows it is there), and the unlimited instance knows
    // it is not.
    let budget = match (L, budget) {
        (true, Some(b)) => Some(b),
        (true, None) => return Err(HelixError::new("internal: a limited run was not given its limits", 0, 0)),
        (false, _) => None,
    };

    let main = &program.funcs[0];
    locals.resize(main.n_locals as usize, Value::Unit);
    frames.push(Frame { func: 0, ip: 0, base: 0, memo_key: None, upvalues: no_upvalues.clone() });

    loop {
        // Run ops inside a closure so an error can be CAUGHT (routed to the nearest `try`
        // handler) instead of propagating straight out of `exec`: a `return Err(..)` or a
        // `?` in any arm ends the closure with the error, and the handler code below it
        // decides whether a `try` takes it.
        //
        // THE CLOSURE HOLDS THE DISPATCH LOOP, NOT ONE OP. It used to be entered once per
        // instruction, on the assumption that LLVM inlines a closure with a single call
        // site. It does not inline this one — the body is every opcode — so each
        // instruction paid for a real call: the eighteen captured references written to the
        // stack to build the closure's environment, then the callee's register saves and
        // restores. Measured with callgrind on a record-building loop, that was 65 of the
        // ~200 instructions an average op cost, a third of everything a general program
        // executed (`bench/general/RESULTS.md`). Entering once and looping inside costs that
        // once per program — or once more per caught error, since a `try` re-enters here
        // after its unwind. An arm that is done with its op says `continue 'ops`; the end
        // of the program is the closure's `Ok`.
        let step: Result<(), HelixError> = (|| {
        // One step (ADR 0074): a call's entry, a tail call's hop, a comprehension's element.
        // Nothing at all in the unlimited instance.
        macro_rules! take_step {
            () => {
                if L && let Some(b) = budget {
                    b.step()?;
                }
            };
        }
        // After native code: it stops at a tripped limit and returns what it had, which is
        // never used — the limit is raised here, before anything sees it.
        // Without a budget, native code compiled to stop at the wire (`N`) stops when it trips,
        // the same way: the wire is looked at here.
        macro_rules! native_done {
            () => {
                if L {
                    if let Some(b) = budget
                        && b.tripped()
                    {
                        return Err(b.trip_error());
                    }
                } else if N && ceiling.load(Relaxed) == 0 {
                    // A dropped ceiling is always a tripped wire: its error has no position.
                    return Err(crate::limits::past_ceiling(0, 0));
                }
            };
        }
        // THE RUNNING FRAME'S STATE LIVES IN LOCALS, reloaded only when the frame changes.
        // `ip`, the code and position tables and the locals base used to be read back out
        // of `frames` for every instruction — index the frame, bounds-check the function,
        // bounds-check the instruction pointer twice, store the advanced pointer — when
        // between a call and a return none of them but `ip` changes, and `ip` changes by
        // one. So: `'frame` loads them, `'ops` runs instructions against them, and an arm
        // that pushes, pops or re-points a frame says `continue 'frame`. The one duty that
        // comes with it: `frames[fi].ip` is stale while `'ops` runs, so an arm that PUSHES a
        // frame writes `ip` back first — that is the address its `Return` resumes at. (A
        // caught error needs no write-back: the handler sets the catching frame's `ip`
        // itself and discards every frame above it.) The locals base is `frame_base`, a name
        // no arm reuses: several arms have a `base` of their own (a stack depth), and an
        // arm that wants the frame's binds `base` from it where it always did.
        'frame: loop {
        let fi = frames.len() - 1;
        let chunk = &program.funcs[frames[fi].func];
        let code: &[Op] = &chunk.code;
        let frame_base = frames[fi].base;
        let mut ip = frames[fi].ip;
        'ops: loop {
        // Borrow the instruction rather than cloning it — this loop runs once
        // per executed op (tens of millions of times in a hot recursion), so a
        // per-dispatch clone is pure waste.
        let Some(op) = code.get(ip) else {
            // Only `main` runs off the end (functions terminate with `Return`).
            return Ok(());
        };
        let (line, col) = {
            let (l, c) = chunk.pos[ip];
            (l as usize, c as usize)
        };
        ip += 1; // default advance; control-flow ops overwrite it

        // ONE ENTRY FOR A CALL TO A DECLARED FUNCTION, shared by `Op::CallFn` and the
        // receiver-decided UFCS route in `Op::Method`. A macro rather than a function
        // because the entry IS the loop's state — stack, locals, frames, memo, the JIT
        // tables — and a function would have to be handed all of it. Every
        // specialization (memo, i64/f64/mixed JIT, captured-Int) is therefore reached from
        // a method-position call exactly as from a direct one, which is what keeps
        // `x.f(y)` at the cost of `f(x, y)`: the parser's rewrite used to guarantee that
        // by construction, and it no longer exists (ADR 0045 — the receiver decides).
        //
        // `$name` is what an arity error calls the function: its declared name for a
        // direct call, the SOURCE spelling for a method-position call (`where`, never
        // `m0$where`). Every branch ends the op: the ones that finish the call `continue 'ops`,
        // the ones that push a frame `continue 'frame`.
        macro_rules! enter_call {
            ($idx:expr, $nargs:expr, $name:expr) => {{
                let idx: usize = $idx;
                let nargs: usize = {
                    let nargs: usize = $nargs;
                    let callee = &program.funcs[idx];
                    if nargs == callee.n_params as usize {
                        nargs
                    } else {
                        settle_short(&mut stack, callee.n_params as usize, &callee.defaults, nargs, || &*$name, line, col)?
                    }
                };
                let start = stack.len() - nargs;
                // The call's step is taken where the call is decided: before a memo lookup
                // (a hit then charges what the body cost), or as the frame is pushed. A
                // native specialization counts its own entry, so it is not stepped here.

                // Memoization fast path (preferred over the JIT for the pure,
                // overlapping-recursive functions the analysis flagged): a cache
                // hit returns instantly; a miss runs the bytecode body so its
                // recursive calls also hit this path, then stores the result on
                // return. This turns exponential recursion (e.g. `fib`) linear —
                // for integer *and* float arguments.
                if program.memoizable[idx]
                    && let Some(key) = memo_key_for(idx, &stack[start..])
                {
                    take_step!();
                    if let Some(cached) = memo.get(&key)
                        // Under limits a hit costs what the call cost when it ran, and a hit
                        // the budget cannot afford runs for real, to trip where it would.
                        && (!L
                            || budget.is_none_or(|b| {
                                memo_cost.get(&key).is_some_and(|k| b.try_charge(*k))
                            }))
                    {
                        let cached = cached.clone();
                        stack.truncate(start);
                        stack.push(cached);
                        continue 'ops;
                    }
                    let callee = &program.funcs[idx];
                    if frames.len() > ceiling.load(Relaxed) {
                        return Err(crate::limits::past_ceiling(line, col));
                    }
                    if L && let Some(b) = budget {
                        memo_marks.push((frames.len() + 1, b.used()));
                    }
                    let base = locals.len();
                    locals.extend(stack.drain(start..));
                    locals.resize(base + callee.n_locals as usize, Value::Unit);
                    frames[fi].ip = ip;
                    frames.push(Frame {
                        func: idx,
                        ip: 0,
                        base,
                        memo_key: Some(Box::new(key)),
                        upvalues: no_upvalues.clone(),
                    });
                    continue 'frame;
                }

                // Native fast path: dispatch to the specialization matching the
                // argument types. All-Int + an i64 version → native i64 (Int
                // result). Otherwise all-numeric + an f64 version → native f64
                // (Float result; the float-only or mixed/float case). All of the
                // function's internal recursion then stays native.
                if let Some(nf) = jit_for_idx[idx]
                    && nargs == nf.arity
                {
                    let tail = &stack[start..];
                    // The f64 specialization always returns Float, so it is only
                    // valid when EVERY argument is Float (then every op, and
                    // returning a param, yields Float — matching the interpreter).
                    // For MIXED Int/Float args the result type depends on what the
                    // function does (e.g. `f(a,b)=b` keeps an Int `b`), so those
                    // fall through to the VM, which handles type-mixing correctly.
                    // These scans live here (not at the top of CallFn) so the
                    // common non-JIT / memoized call pays nothing for them.
                    let all_int = tail.iter().all(|v| matches!(v, Value::Int(_)));
                    let all_float = tail.iter().all(|v| matches!(v, Value::Float(_)));
                    if all_int && let Some(ptr) = nf.i64_ptr {
                        let iargs: Vec<i64> = tail
                            .iter()
                            .map(|v| if let Value::Int(n) = v { *n } else { 0 })
                            .collect();
                        stack.truncate(start);
                        // SAFETY: `ptr` is `nf.i64_ptr`, this function's finalized `extern "C"
                        // fn(i64 x arity) -> i64` specialization (from the `Jit` that `jit` borrows
                        // for the whole run, so the code stays mapped), and `iargs` holds exactly
                        // `nargs == nf.arity` values, checked above.
                        let r = unsafe { crate::jit::call_i64(ptr, &iargs) };
                        native_done!();
                        stack.push(Value::Int(r));
                        continue 'ops;
                    }
                    if all_float && let Some(ptr) = nf.f64_ptr {
                        let fargs: Vec<f64> = tail.iter().map(|v| v.as_f64().unwrap()).collect();
                        stack.truncate(start);
                        // SAFETY: `ptr` is `nf.f64_ptr`, the `extern "C" fn(f64 x arity) -> f64`
                        // specialization, and `fargs` holds exactly `nargs == nf.arity` values.
                        let r = unsafe { crate::jit::call_f64(ptr, &fargs) };
                        native_done!();
                        stack.push(Value::Float(r));
                        continue 'ops;
                    }
                    // MIXED per-parameter specialization (annotation-typed tail-loop
                    // fns): taken only when every argument's RUNTIME type matches the
                    // compiled pattern — Float params cross the FFI as raw f64 bits in
                    // i64 slots, and a Float result comes back as bits (pure bit moves,
                    // bit-exact). Any other type pattern falls through to the VM, which
                    // handles dynamic mixing (and ignores annotations) as always. The
                    // trailing slot is the NaN-poison out-param (see `MixedFn`): the
                    // native code bails there on an unordered float compare, in which
                    // case the result is DISCARDED (stack untouched) and the ordinary
                    // bytecode call below re-runs and raises the interpreter's exact
                    // "cannot compare these values (NaN?)" error.
                    if let Some(m) = nf.mixed_for(tail) {
                        let mut iargs: Vec<i64> = tail
                            .iter()
                            .map(|v| match v {
                                Value::Int(n) => *n,
                                Value::Float(x) => x.to_bits() as i64,
                                _ => unreachable!("pattern checked above"),
                            })
                            .collect();
                        let mut poison: i8 = 0;
                        iargs.push(&raw mut poison as i64);
                        let mark = if L && let Some(b) = budget { b.mark() } else { 0 };
                        // SAFETY: `m.ptr` is the mixed specialization: `arity` `i64` slots (each
                        // argument's runtime type matched `float_mask` above, Floats passed as
                        // bits) plus the trailing `*mut i8` poison slot (`MixedFn`), so `iargs` has
                        // `arity + 1` entries; the last is the address of the local `poison`, live
                        // and writable for the whole call.
                        let r = unsafe { crate::jit::call_i64(m.ptr, &iargs) };
                        // A poisoned run is discarded and the bytecode below runs the same
                        // calls again: what the native code counted is taken back first.
                        if L && let Some(b) = budget
                            && poison != 0
                        {
                            b.rewind(mark);
                        }
                        if poison == 0 {
                            native_done!();
                            stack.truncate(start);
                            stack.push(if m.ret_float {
                                Value::Float(f64::from_bits(r as u64))
                            } else {
                                Value::Int(r)
                            });
                            continue 'ops;
                        }
                    }
                }
                // A tail loop that reads globals. Tried after the capture-free
                // specializations, so a function that compiled without captures keeps its
                // cheaper entry point. Every argument must be `Int` (same rule as the i64
                // path) AND every captured global must be `Int` right now — a global that
                // is missing, a Float, or not yet initialized declines to the VM, which
                // handles it correctly as always. Reading the globals HERE is what makes
                // this sound: nothing else runs during the native call, so a capture is
                // loop-invariant for the whole loop.
                if let Some((ptr, slots, arity)) = &cap_for_idx[idx]
                    && nargs == *arity
                {
                    let tail = &stack[start..];
                    if tail.iter().all(|v| matches!(v, Value::Int(_))) {
                        let mut iargs: Vec<i64> = Vec::with_capacity(nargs + slots.len());
                        for v in tail {
                            if let Value::Int(n) = v {
                                iargs.push(*n);
                            }
                        }
                        let all_int_caps = slots.iter().all(|s| {
                            if let Some(Value::Int(n)) = globals.get(*s) {
                                iargs.push(*n);
                                true
                            } else {
                                false
                            }
                        });
                        if all_int_caps {
                            stack.truncate(start);
                            // SAFETY: `ptr` is the capture-taking tail loop for this function,
                            // compiled with its `arity` params followed by one `i64` per captured
                            // global in `capture_loop`'s order; `iargs` holds the `nargs == arity`
                            // Int arguments then one Int per slot in that same order (any non-Int
                            // global set `all_int_caps` false and skipped the call).
                            let r = unsafe { crate::jit::call_i64(*ptr, &iargs) };
                            native_done!();
                            stack.push(Value::Int(r));
                            continue 'ops;
                        }
                    }
                }
                take_step!();
                let callee = &program.funcs[idx];
                if frames.len() > ceiling.load(Relaxed) {
                        return Err(crate::limits::past_ceiling(line, col));
                    }
                let base = locals.len();
                // `drain` moves the args straight into the callee's locals with
                // no intermediate allocation (vs `split_off`'s fresh `Vec`).
                locals.extend(stack.drain(start..));
                locals.resize(base + callee.n_locals as usize, Value::Unit);
                frames[fi].ip = ip;
                frames.push(Frame { func: idx, ip: 0, base, memo_key: None, upvalues: no_upvalues.clone() });
                continue 'frame;
            }};
        }
        match op {
            Op::Const(k) => stack.push(chunk.consts[*k as usize].clone()),
            Op::LoadLocal(slot) => {
                let base = frame_base;
                stack.push(locals[base + *slot as usize].clone());
            }
            Op::ConcatIntoLocal(slot) => {
                // Cannot panic: `emit_reduce_body_and_store` compiles the argument
                // expression immediately before emitting this op, so exactly one value is on
                // the stack for it — the same compiler-maintained stack-shape invariant every
                // other op in this loop relies on for its own `pop`.
                let arg = stack.pop().unwrap();
                let base = frame_base;
                let at = base + *slot as usize;
                // VALIDATE BEFORE TAKING. Both error paths must read the accumulator while
                // it is still in its slot, so a failing `concat` leaves the frame exactly as
                // the ordinary lowering would have — and word-for-word the same, because a
                // divergence here would be an error-text divergence, which the oracle counts.
                let Value::Array(add) = &arg else {
                    return Err(HelixError::new(
                        format!(
                            "`concat` expects arrays, but argument 1 is {}",
                            crate::value::with_article(arg.type_name())
                        ),
                        line,
                        col,
                    ));
                };
                let Value::Array(held) = &locals[at] else {
                    return Err(HelixError::new(
                        format!(
                            "{} has no method `concat`",
                            crate::value::with_article(locals[at].type_name())
                        ),
                        line,
                        col,
                    ));
                };
                // The size guard every `concat` passes (the walker's twin calls the same).
                crate::interp::growth::concat_one_guard(held, add, line, col)?;
                let add = add.clone();
                // Now the take: the slot's `Rc` loses its second owner, so an accumulator
                // nothing else aliases becomes unique and can be extended in place.
                let Value::Array(cur) = std::mem::replace(&mut locals[at], Value::Unit) else {
                    unreachable!("accumulator type checked immediately above")
                };
                locals[at] = Value::concat_in_place(cur, &add)
                    .map_err(|lim| materialize_refused(lim, line, col))?;
            }
            Op::InsertIntoLocal(slot) => {
                // Pushed key-then-value, so the value pops first. Both pops are guaranteed
                // by the compiler, exactly as in `ConcatIntoLocal`.
                let v = stack.pop().unwrap();
                let kv = stack.pop().unwrap();
                let base = frame_base;
                let at = base + *slot as usize;
                // Validated before the take, so a bad key or a non-Dict accumulator leaves
                // the slot untouched and reports what the ordinary lowering reports.
                if !matches!(locals[at], Value::Dict(_)) {
                    return Err(HelixError::new(
                        format!(
                            "{} has no method `insert`",
                            crate::value::with_article(locals[at].type_name())
                        ),
                        line,
                        col,
                    ));
                }
                let k = crate::value::DictKey::from_value(&kv)
                    .map_err(|m| HelixError::new(m, line, col))?;
                let Value::Dict(cur) = std::mem::replace(&mut locals[at], Value::Unit) else {
                    unreachable!("accumulator type checked immediately above")
                };
                locals[at] = Value::insert_in_place(cur, k, v);
            }
            Op::AppendStrIntoLocal(slot, parts) => {
                // Only the TAIL's holes (parts[1..]) were compiled, so only those are
                // on the stack; parts[0] is the accumulator hole by construction.
                let mut holes = 0usize;
                let mut cap = 0usize;
                for p in parts.iter().skip(1) {
                    match p {
                        crate::ast::InterpPart::Lit(t) => cap += t.len(),
                        crate::ast::InterpPart::Expr(..) => holes += 1,
                    }
                }
                let base = stack.len() - holes;
                // 1. ALL fallible rendering first, into a scratch tail, per-hole errors
                //    at each hole's own position exactly as `Op::Interp` reports them —
                //    so any failure leaves the slot untouched for the catch continuation.
                let mut tail = String::with_capacity(cap + holes * 4);
                let mut vi = base;
                for part in parts.iter().skip(1) {
                    match part {
                        crate::ast::InterpPart::Lit(t) => tail.push_str(t),
                        crate::ast::InterpPart::Expr(e, spec) => {
                            let (el, ec) = e.position();
                            match spec {
                                Some(fs) => tail.push_str(
                                    &fs.apply(&stack[vi]).map_err(|m| HelixError::new(m, el, ec))?,
                                ),
                                None => crate::value::write_value(&mut tail, &stack[vi], el, ec)?,
                            }
                            vi += 1;
                        }
                    }
                }
                let at = frame_base + *slot as usize;
                if let Value::Str(peek) = &locals[at] {
                    // 2. The cap, BEFORE the take — `push_str` only grows, so checking
                    //    the crossing once is monotone-equivalent to `Op::Interp`'s
                    //    per-part check, with the byte-identical wording.
                    if peek.len() + tail.len() > crate::interp::MAX_STRING_LEN {
                        return Err(interp_too_long(line, col));
                    }
                    // 3. The take. A unique `Rc` extends in place with FALLIBLE growth
                    //    — a refused reservation restores the slot and reports (ADR
                    //    0024), never aborts. A shared one (a kept init, a captured
                    //    accumulator) pays one content copy, bit-identical to the
                    //    ordinary lowering.
                    let Value::Str(cur) = std::mem::replace(&mut locals[at], Value::Unit)
                    else {
                        unreachable!("accumulator type checked immediately above")
                    };
                    let new = match std::rc::Rc::try_unwrap(cur) {
                        Ok(mut s) => {
                            if s.try_reserve(tail.len()).is_err() {
                                let bytes = s.len() + tail.len();
                                locals[at] = Value::Str(std::rc::Rc::new(s));
                                return Err(materialize_refused(
                                    crate::value::MaterializeLimit::Alloc(bytes),
                                    line,
                                    col,
                                ));
                            }
                            s.push_str(&tail);
                            s
                        }
                        Err(shared) => {
                            let mut s = String::with_capacity(shared.len() + tail.len());
                            s.push_str(&shared);
                            s.push_str(&tail);
                            s
                        }
                    };
                    stack.truncate(base);
                    locals[at] = Value::Str(std::rc::Rc::new(new));
                } else {
                    // 2b. A non-`Str` accumulator (a `0` init on iteration one): the
                    //     general path FORMATS it — build fresh, never error. The next
                    //     iteration's accumulator is a `Str` and the fast path engages.
                    let mut s = String::with_capacity(tail.len() + 16);
                    let (el, ec) = match parts.first() {
                        Some(crate::ast::InterpPart::Expr(e, _)) => e.position(),
                        _ => (line, col),
                    };
                    crate::value::write_value(&mut s, &locals[at], el, ec)?;
                    s.push_str(&tail);
                    if s.len() > crate::interp::MAX_STRING_LEN {
                        return Err(interp_too_long(line, col));
                    }
                    stack.truncate(base);
                    locals[at] = Value::Str(std::rc::Rc::new(s));
                }
            }
            Op::CheckLocalField(slot, field) => {
                // `GetField`'s error, nothing pushed — the dropped clone is a refcount bump
                // and back, so a uniquely held record is still unique for the take after it.
                let at = frame_base + *slot as usize;
                drop(crate::interp::eval_field(&locals[at], *field, line, col)?);
            }
            Op::AppendStrFromLocalField(d) => {
                let parts = &d.parts;
                let holes = parts
                    .iter()
                    .skip(1)
                    .filter(|p| matches!(p, crate::ast::InterpPart::Expr(..)))
                    .count();
                let base = stack.len() - holes;
                let at = frame_base + d.slot as usize;
                let (hl, hc) = match parts.first() {
                    Some(crate::ast::InterpPart::Expr(e, _)) => e.position(),
                    _ => (line, col),
                };
                // 1. The head, as `Op::Interp` would render it: a `Str` field is its own
                //    text, measured in place; anything else is formatted now. Then the cap
                //    after the head, exactly where `Op::Interp` checks it.
                let field_str_len = match &locals[at] {
                    Value::Record(r) => r.iter().find(|(k, _)| *k == d.field).and_then(|(_, v)| match v {
                        Value::Str(s) => Some(s.len()),
                        _ => None,
                    }),
                    _ => None,
                };
                let rendered_head = match field_str_len {
                    Some(_) => None,
                    None => {
                        let v = crate::interp::eval_field(&locals[at], d.field, hl, hc)?;
                        let mut h = String::new();
                        crate::value::write_value(&mut h, &v, hl, hc)?;
                        Some(h)
                    }
                };
                let head_len = field_str_len.or(rendered_head.as_ref().map(String::len)).unwrap_or(0);
                if head_len > crate::interp::MAX_STRING_LEN {
                    return Err(interp_too_long(line, col));
                }
                // 2. The tail, part by part, with the cap after each — `Op::Interp`'s order of
                //    errors, so a hole that fails after the crossing reports the crossing.
                let mut tail = String::new();
                let mut vi = base;
                for part in parts.iter().skip(1) {
                    match part {
                        crate::ast::InterpPart::Lit(t) => tail.push_str(t),
                        crate::ast::InterpPart::Expr(e, spec) => {
                            let (el, ec) = e.position();
                            match spec {
                                Some(fs) => tail.push_str(
                                    &fs.apply(&stack[vi]).map_err(|m| HelixError::new(m, el, ec))?,
                                ),
                                None => crate::value::write_value(&mut tail, &stack[vi], el, ec)?,
                            }
                            vi += 1;
                        }
                    }
                    if head_len + tail.len() > crate::interp::MAX_STRING_LEN {
                        return Err(interp_too_long(line, col));
                    }
                }
                // 3. Everything fallible is done. Take the string out of a uniquely held
                //    record and extend it in place; otherwise build fresh. The field left
                //    behind is `Unit`, which nothing can read: this was its last read.
                let built = if let Some(h) = rendered_head {
                    let mut s = h;
                    s.push_str(&tail);
                    s
                } else {
                    let taken = match &mut locals[at] {
                        Value::Record(rc) => std::rc::Rc::get_mut(rc).and_then(|fields| {
                            fields.iter_mut().find(|(k, _)| *k == d.field).map(|(_, v)| {
                                std::mem::replace(v, Value::Unit)
                            })
                        }),
                        _ => None,
                    };
                    match taken {
                        Some(Value::Str(cur)) => match std::rc::Rc::try_unwrap(cur) {
                            Ok(mut s) => {
                                if s.try_reserve(tail.len()).is_err() {
                                    let bytes = s.len() + tail.len();
                                    return Err(materialize_refused(
                                        crate::value::MaterializeLimit::Alloc(bytes),
                                        line,
                                        col,
                                    ));
                                }
                                s.push_str(&tail);
                                s
                            }
                            Err(shared) => {
                                let mut s = String::with_capacity(shared.len() + tail.len());
                                s.push_str(&shared);
                                s.push_str(&tail);
                                s
                            }
                        },
                        _ => {
                            // A shared record: read the field the way `GetField` does.
                            let v = crate::interp::eval_field(&locals[at], d.field, hl, hc)?;
                            let mut s = String::with_capacity(head_len + tail.len());
                            crate::value::write_value(&mut s, &v, hl, hc)?;
                            s.push_str(&tail);
                            s
                        }
                    }
                };
                stack.truncate(base);
                stack.push(Value::Str(std::rc::Rc::new(built)));
            }
            Op::StoreLocal(slot) => {
                let base = frame_base;
                locals[base + *slot as usize] = stack.pop().unwrap();
            }
            Op::LoadGlobal(i) => stack.push(globals[*i as usize].clone()),
            Op::StoreGlobal(i) => globals[*i as usize] = stack.pop().unwrap(),
            Op::Unary(o) => {
                let v = stack.pop().unwrap();
                stack.push(host.eval_unary(o, v, line, col)?);
            }
            // The compiler emits the argument's expression immediately before this op, so
            // the stack holds it — the same argument every unary op above makes.
            Op::TypeOf => {
                let v = stack.pop().unwrap();
                stack.push(v.type_value());
            }
            Op::Binary(o) => {
                let b = stack.pop().unwrap();
                let a = stack.pop().unwrap();
                stack.push(binary(o, a, b, line, col)?);
            }
            Op::LoadLocalBinary(a, c, o) => {
                let base = frame_base;
                let av = locals[base + *a as usize].clone();
                let cv = locals[base + *c as usize].clone();
                stack.push(binary(o, av, cv, line, col)?);
            }
            Op::LoadLocalConstBinary(a, k, o) => {
                let base = frame_base;
                let av = locals[base + *a as usize].clone();
                let cv = chunk.consts[*k as usize].clone();
                stack.push(binary(o, av, cv, line, col)?);
            }
            Op::ConstBinary(k, o) => {
                let v = stack.pop().unwrap();
                let cv = chunk.consts[*k as usize].clone();
                stack.push(binary(o, v, cv, line, col)?);
            }
            Op::Jump(t) => ip = *t as usize,
            Op::MatchArm(pat) => {
                // Reuse the tree-walker's matcher so the engines agree exactly. On a
                // match, push the bound values then `true`; else push `false`.
                let v = stack.pop().unwrap();
                match crate::interp::pattern_match(pat, &v) {
                    Some(binds) => {
                        for (_, val) in binds {
                            stack.push(val);
                        }
                        stack.push(Value::Bool(true));
                    }
                    None => stack.push(Value::Bool(false)),
                }
            }
            Op::JumpIfFalse(t) => {
                let c = stack.pop().unwrap();
                if matches!(c, Value::Missing) {
                    return Err(HelixError::new(
                        "`if` condition is `missing` — cannot choose a branch",
                        line,
                        col,
                    )
                    .hint("a comparison with a value that is `missing` is `missing` too (`m.plan == \"pro\"` while `plan` is missing): give it a default first, `(m.plan ?? \"\") == \"pro\"`, or test `x.is_missing()`."));
                }
                let taken = as_bool(&c, line, col).map_err(|e| {
                    e.hint("an `if` condition must be a boolean, e.g. `if x > 0 then ... else ...`.")
                })?;
                if !taken {
                    ip = *t as usize;
                }
            }
            // `JumpIfFalse` for a `match` guard: same control flow, but the
            // guard-specific error wording, shared with the walker.
            Op::GuardCheck(t) => {
                let c = stack.pop().unwrap();
                if !crate::interp::guard_bool(&c, line, col)? {
                    ip = *t as usize;
                }
            }
            // Three-valued `and`: short-circuit on a determined `false`.
            Op::AndCheck(end) => {
                let ta = tri(stack.last().unwrap(), line, col)?;
                if ta == Some(false) {
                    // CANNOT PANIC: `stack.last().unwrap()` on the line above already
                    // succeeded, and `tri` does not pop.
                    *stack.last_mut().unwrap() = Value::Bool(false);
                    ip = *end as usize;
                }
            }
            Op::AndCombine => {
                let rb = stack.pop().unwrap();
                let ra = stack.pop().unwrap();
                let tb = tri(&rb, line, col)?;
                let ta = tri(&ra, line, col)?;
                stack.push(match (ta, tb) {
                    (_, Some(false)) => Value::Bool(false),
                    (Some(true), Some(true)) => Value::Bool(true),
                    _ => Value::Missing,
                });
            }
            // Three-valued `or`: short-circuit on a determined `true`.
            Op::OrCheck(end) => {
                let ta = tri(stack.last().unwrap(), line, col)?;
                if ta == Some(true) {
                    *stack.last_mut().unwrap() = Value::Bool(true);
                    ip = *end as usize;
                }
            }
            Op::OrCombine => {
                let rb = stack.pop().unwrap();
                let ra = stack.pop().unwrap();
                let tb = tri(&rb, line, col)?;
                let ta = tri(&ra, line, col)?;
                stack.push(match (ta, tb) {
                    (_, Some(true)) => Value::Bool(true),
                    (Some(false), Some(false)) => Value::Bool(false),
                    _ => Value::Missing,
                });
            }
            // `a ?? b`: keep `a` unless it's missing, in which case evaluate `b`.
            Op::CoalesceCheck(end) => {
                if matches!(stack.last().unwrap(), Value::Missing) {
                    stack.pop(); // drop the missing; fall through to `b`
                } else {
                    ip = *end as usize; // keep `a`, skip `b`
                }
            }
            Op::CallBuiltin { idx, nargs } => {
                let split = stack.len() - *nargs as usize;
                let args = stack.split_off(split);
                let name = &program.builtins[*idx as usize];
                let v = host.call_builtin(name, args, line, col)?;
                stack.push(v);
            }
            Op::CallFn { idx, nargs } => {
                enter_call!(*idx as usize, *nargs as usize, program.func_names[*idx as usize]);
            }
            Op::TailCallFn { idx, nargs } => {
                let idx = *idx as usize;
                let callee = &program.funcs[idx];
                let nargs = *nargs as usize;
                let nargs = if nargs == callee.n_params as usize {
                    nargs
                } else {
                    settle_short(&mut stack, callee.n_params as usize, &callee.defaults, nargs, || &*program.func_names[idx], line, col)?
                };
                // Native fast path — the same specialization dispatch as `CallFn`.
                // Without it, a tail call INTO a JIT-compiled function (`fn escape(..) =
                // step(..)`, the natural wrapper idiom) silently ran the callee on the
                // interpreter. The current frame is dead (tail position), so a native
                // result is delivered exactly as `Op::Return` would deliver it: pop the
                // frame, truncate its locals, push the value — the caller resumes at its
                // already-advanced ip. (`TailCallFn` can never appear in `main`: the
                // peephole requires a `Return` successor and `main` has none, so the pop
                // always leaves the caller frame.) Like the frame-reuse path below, the
                // dead frame's `memo_key` obligation is dropped — memoization is a
                // pure-function cache, unobservable in values.
                if let Some(nf) = jit_for_idx[idx]
                    && nargs == nf.arity
                {
                    let start = stack.len() - nargs;
                    let tail = &stack[start..];
                    let all_int = tail.iter().all(|v| matches!(v, Value::Int(_)));
                    let all_float = tail.iter().all(|v| matches!(v, Value::Float(_)));
                    let native: Option<Value> = if all_int && let Some(ptr) = nf.i64_ptr {
                        let iargs: Vec<i64> = tail
                            .iter()
                            .map(|v| if let Value::Int(n) = v { *n } else { 0 })
                            .collect();
                        // SAFETY: as in `CallFn`: `ptr` is the `i64 x arity` specialization and
                        // `iargs` has `nargs == nf.arity` values.
                        Some(Value::Int(unsafe { crate::jit::call_i64(ptr, &iargs) }))
                    } else if all_float && let Some(ptr) = nf.f64_ptr {
                        let fargs: Vec<f64> = tail.iter().map(|v| v.as_f64().unwrap()).collect();
                        // SAFETY: as in `CallFn`: `ptr` is the `f64 x arity` specialization and
                        // `fargs` has `nargs == nf.arity` values.
                        Some(Value::Float(unsafe { crate::jit::call_f64(ptr, &fargs) }))
                    } else if let Some(m) = nf.mixed_for(tail) {
                        let mut iargs: Vec<i64> = tail
                            .iter()
                            .map(|v| match v {
                                Value::Int(n) => *n,
                                Value::Float(x) => x.to_bits() as i64,
                                _ => unreachable!("pattern checked above"),
                            })
                            .collect();
                        // NaN-poison slot (see `MixedFn`): a poisoned result is
                        // discarded (`None`) so the frame-reuse path below re-runs the
                        // call on bytecode and raises the interpreter's exact error.
                        let mut poison: i8 = 0;
                        iargs.push(&raw mut poison as i64);
                        let mark = if L && let Some(b) = budget { b.mark() } else { 0 };
                        // SAFETY: as in `CallFn`: `m.ptr` is the mixed specialization, `iargs` its
                        // `arity` bit-pattern slots (types matched to `float_mask` above) plus the
                        // address of the live local `poison`.
                        let r = unsafe { crate::jit::call_i64(m.ptr, &iargs) };
                        if L && let Some(b) = budget
                            && poison != 0
                        {
                            b.rewind(mark);
                        }
                        if poison == 0 {
                            Some(if m.ret_float {
                                Value::Float(f64::from_bits(r as u64))
                            } else {
                                Value::Int(r)
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(ret) = native {
                        native_done!();
                        stack.truncate(start);
                        let frame = frames.pop().unwrap();
                        locals.truncate(frame.base);
                        stack.push(ret);
                        continue 'frame;
                    }
                }
                // Reuse the CURRENT frame (`fi`) rather than pushing a new one — the call is
                // in tail position, so this frame is dead. Discard its locals, move the
                // already-evaluated args into the callee's parameter slots, and re-point the
                // frame at the callee from ip 0. `frames`/`locals` never grow, so tail
                // recursion (an accept loop, a state machine) is constant-space and can't hit
                // the depth limit. `ip = 0` overrides the loop's default `ip + 1` advance.
                // A hop enters no new depth, so it compares the frame it reuses with the
                // ceiling: never above it (a push past it is refused), so this is true only
                // once the wire has dropped it to 0 (ADR 0074). Never `main`'s frame (`fi` 0):
                // the peephole puts no `TailCallFn` there.
                if fi > ceiling.load(Relaxed) {
                    return Err(crate::limits::past_ceiling(line, col));
                }
                // The hop's step is taken here: a native callee counted its own.
                take_step!();
                let start = stack.len() - nargs;
                let base = frame_base;
                locals.truncate(base);
                locals.extend(stack.drain(start..));
                locals.resize(base + callee.n_locals as usize, Value::Unit);
                let frame = &mut frames[fi];
                frame.func = idx;
                frame.ip = 0;
                frame.memo_key = None;
                frame.upvalues = no_upvalues.clone();
                continue 'frame;
            }
            Op::MakeFunc { idx, arity } => {
                stack.push(Value::VmFunc { idx: *idx, arity: *arity });
            }
            Op::MakeClosure(d) => {
                // Capture each upvalue's value from the current frame: an enclosing
                // local (`base + slot`) or one of this frame's own upvalues.
                let frame = frames.last().unwrap();
                let captured: Vec<Value> = d
                    .captures
                    .iter()
                    .map(|src| match src {
                        crate::bytecode::CaptureSrc::Local(slot) => {
                            locals[frame.base + *slot as usize].clone()
                        }
                        crate::bytecode::CaptureSrc::Upvalue(i) => {
                            frame.upvalues[*i as usize].clone()
                        }
                    })
                    .collect();
                stack.push(Value::Closure(std::rc::Rc::new(crate::value::ClosureData {
                    idx: d.idx,
                    arity: d.arity,
                    upvalues: std::rc::Rc::new(captured),
                })));
            }
            Op::GetUpvalue(i) => {
                let v = frames.last().unwrap().upvalues[*i as usize].clone();
                stack.push(v);
            }
            Op::CallValue(d) => {
                let name = &d.name;
                let nargs = d.nargs as usize;
                let fpos = stack.len() - nargs - 1;
                // The function value sits just below the args (loaded first). A
                // plain `VmFunc` has no upvalues; a `Closure` carries its captured
                // environment, which becomes the new frame's upvalues.
                let (idx, frame_upvalues) = match &stack[fpos] {
                    Value::VmFunc { idx, .. } => (*idx as usize, no_upvalues.clone()),
                    Value::Closure(c) => (c.idx as usize, c.upvalues.clone()),
                    other => {
                        return Err(HelixError::new(
                            format!("`{}` is {}, not a function", name, crate::value::with_article(other.type_name())),
                            line,
                            col,
                        )
                        .hint("only functions and the built-ins `print`/`dna`/`range` can be called."));
                    }
                };
                let callee = &program.funcs[idx];
                let nargs = if nargs == callee.n_params as usize {
                    nargs
                } else {
                    settle_short(&mut stack, callee.n_params as usize, &callee.defaults, nargs, || &**name, line, col)?
                };
                let start = stack.len() - nargs;
                take_step!();
                if frames.len() > ceiling.load(Relaxed) {
                        return Err(crate::limits::past_ceiling(line, col));
                    }
                let base = locals.len();
                locals.extend(stack.drain(start..)); // args → callee locals
                stack.pop(); // discard the function value (now on top)
                locals.resize(base + callee.n_locals as usize, Value::Unit);
                frames[fi].ip = ip;
                frames.push(Frame { func: idx, ip: 0, base, memo_key: None, upvalues: frame_upvalues });
                continue 'frame;
            }
            Op::Return => {
                let ret = stack.pop().unwrap();
                let frame = frames.pop().unwrap();
                locals.truncate(frame.base);
                // A memoization miss: record the result so future calls with the same
                // arguments return instantly. Bounded for safety — but on overflow, CLEAR and
                // start fresh rather than freezing: a frozen cache would pin 5M values in RAM
                // forever *and* stop memoizing, so a long-running process would lose the
                // speedup. A periodic reset keeps both memory and memoization healthy.
                if let Some(key) = frame.memo_key.map(|k| *k) {
                    if memo.len() >= MEMO_MAX_ENTRIES {
                        memo.clear();
                        if L {
                            memo_cost.clear();
                        }
                    }
                    if L && let Some(b) = budget {
                        let depth = frames.len() + 1;
                        while memo_marks.last().is_some_and(|m| m.0 > depth) {
                            memo_marks.pop();
                        }
                        if let Some((_, at)) = memo_marks.pop_if(|m| m.0 == depth) {
                            memo_cost.insert(key.clone(), b.used() - at);
                        }
                    }
                    memo.insert(key, ret.clone());
                }
                stack.push(ret);
                continue 'frame;
            }
            Op::MakeArray(n) => {
                let start = stack.len() - *n as usize;
                let items: Vec<Value> = stack.split_off(start);
                stack.push(Value::array_sniff(items));
            }
            Op::Index => {
                let idx = stack.pop().unwrap();
                let recv = stack.pop().unwrap();
                stack.push(crate::interp::eval_index(&recv, &idx, line, col)?);
            }
            Op::Interp(parts) => {
                // The hole values are READ IN PLACE off the stack and dropped in one
                // `truncate` at the end. `split_off` minted a fresh `Vec<Value>` for
                // every string built — one malloc/free per element of a 5M `map`, for
                // a buffer that never outlives the op. Leaving the operands on the
                // stack through the fallible middle is safe: `Handler` records the
                // stack depth at `try` entry and the catch truncates back to it, so an
                // error here unwinds exactly as it did before.
                let mut holes = 0usize;
                let mut cap = 0usize;
                for p in parts.iter() {
                    match p {
                        crate::ast::InterpPart::Lit(t) => cap += t.len(),
                        crate::ast::InterpPart::Expr(..) => holes += 1,
                    }
                }
                let base = stack.len() - holes;
                // One sized allocation instead of growing from empty. The per-hole
                // estimate is FOUR, not sixteen: `Value::Str` is an `Rc<String>`, so
                // whatever capacity this asks for is retained for the life of the
                // string, and asking 16 per hole put `"w{n}"` — five bytes — in a
                // 32-byte size class instead of an 8-byte one. Measured at 5M strings:
                // peak RSS 517 MB -> 411 MB, and a ~105-byte-per-string program went
                // 0.99s -> 0.77s of child CPU. Under-reserving is cheap (push_str grows
                // amortized); over-reserving is charged to every string that survives.
                let mut s = String::with_capacity(cap + holes * 4);
                let mut vi = base;
                for part in parts.iter() {
                    match part {
                        crate::ast::InterpPart::Lit(t) => s.push_str(t),
                        crate::ast::InterpPart::Expr(e, spec) => {
                            // Report at the hole expression's position, exactly like
                            // the walker (the parser relocates hole positions to the
                            // interpolated string's real source coordinates).
                            let (el, ec) = e.position();
                            match spec {
                                Some(fs) => s.push_str(
                                    &fs.apply(&stack[vi]).map_err(|m| HelixError::new(m, el, ec))?,
                                ),
                                // Hot path: format scalars straight into `s`, no throwaway String.
                                None => crate::value::write_value(&mut s, &stack[vi], el, ec)?,
                            }
                            vi += 1;
                        }
                    }
                    // Mirror the tree-walker's cap so a doubling loop errors cleanly
                    // and identically on both engines (parity) instead of aborting.
                    if s.len() > crate::interp::MAX_STRING_LEN {
                        return Err(HelixError::new(
                            format!(
                                "interpolated string exceeds {} bytes",
                                crate::interp::MAX_STRING_LEN
                            ),
                            line,
                            col,
                        )
                        .hint("build large text incrementally or write it to a file instead."));
                    }
                }
                stack.truncate(base);
                stack.push(Value::Str(std::rc::Rc::new(s)));
            }
            Op::MakeTuple(n) => {
                let start = stack.len() - *n as usize;
                let items: Vec<Value> = stack.split_off(start);
                stack.push(Value::tuple(items));
            }
            Op::MakeRecord(names) => {
                let start = stack.len() - names.len();
                // The values move STRAIGHT from the stack into the record's fields.
                // `split_off` first minted a `Vec<Value>` that lived only until the next
                // line zipped it away — an allocation and a free per record built.
                // `names.iter().copied()` copies the interned `Symbol`s (a `u32` each) — no
                // per-record key allocation.
                let fields: Vec<(crate::symbol::Symbol, Value)> =
                    names.iter().copied().zip(stack.drain(start..)).collect();
                stack.push(Value::record(fields));
            }
            Op::UpdateRecord(names) => {
                // Stack: the base, then one value per name. The base is READ where it sits
                // and the values are moved out from above it, so nothing is copied into a
                // temporary first; a refused spread leaves them all on the stack, which the
                // unwind truncates (the same argument as `Op::Interp`'s operands).
                let base_at = stack.len() - names.len() - 1;
                // The walker's own fold: the base's fields (a record's, or a dict's), then
                // each named field set (override) or appended, in order.
                let mut out: Vec<(crate::symbol::Symbol, Value)> = Vec::new();
                crate::interp::spread_into(&mut out, &stack[base_at], line, col)?;
                for (name, val) in names.iter().copied().zip(stack.drain(base_at + 1..)) {
                    crate::interp::set_field(&mut out, name, val);
                }
                stack[base_at] = Value::record(out);
            }
            Op::SpreadRecord => {
                let (Some(extra), Some(acc)) = (stack.pop(), stack.pop()) else {
                    return Err(HelixError::new("internal: `...spread` found no record", line, col));
                };
                let mut out: Vec<(crate::symbol::Symbol, Value)> = Vec::new();
                crate::interp::spread_into(&mut out, &acc, line, col)?;
                crate::interp::spread_into(&mut out, &extra, line, col)?;
                stack.push(Value::record(out));
            }
            Op::GetField(name) => {
                let recv = stack.pop().unwrap();
                stack.push(crate::interp::eval_field(&recv, *name, line, col)?);
            }
            Op::LoadLocalField(slot, name) => {
                let v = crate::interp::eval_field(&locals[frame_base + *slot as usize], *name, line, col)?;
                stack.push(v);
            }
            Op::GetFieldOrMissing(name) => {
                // Cannot panic: the compiler emits the receiver immediately before this
                // op — the stack-shape invariant `GetField` relies on. Counted in the
                // panic budget (`no_new_panicking_calls_on_user_reachable_paths`).
                let recv = stack.pop().unwrap();
                stack.push(crate::interp::eval_field_or_missing(&recv, *name, line, col)?);
            }
            Op::Slice(mask) => {
                // Bounds were pushed after the receiver in start/stop/step order;
                // pop the raw values back off in reverse, then resolve them in
                // forward order so error reporting matches the tree-walker exactly.
                let step_v = if mask & 4 != 0 { stack.pop() } else { None };
                let stop_v = if mask & 2 != 0 { stack.pop() } else { None };
                let start_v = if mask & 1 != 0 { stack.pop() } else { None };
                let recv = stack.pop().unwrap();
                let start = match &start_v {
                    Some(v) => crate::interp::slice_bound(v, line, col)?,
                    None => None,
                };
                let stop = match &stop_v {
                    Some(v) => crate::interp::slice_bound(v, line, col)?,
                    None => None,
                };
                let step = match &step_v {
                    Some(v) => crate::interp::slice_bound(v, line, col)?.unwrap_or(1),
                    None => 1,
                };
                if step == 0 {
                    return Err(HelixError::new("slice step cannot be zero", line, col));
                }
                stack.push(crate::interp::eval_slice(&recv, start, stop, step, line, col)?);
            }
            Op::Part { index, names, rest } => {
                // Cannot panic: the compiler emits the receiver immediately before this
                // op — the stack-shape invariant `GetField` relies on. Counted in the
                // panic budget (`no_new_panicking_calls_on_user_reachable_paths`).
                let recv = stack.pop().unwrap();
                stack.push(crate::interp::part_of(&recv, *index as usize, *names as usize, *rest, line, col)?);
            }
            Op::DestructureBind(slots) => {
                // A comprehension multi-binder pattern: split the current element
                // into the named param locals (same helper the tree-walker uses).
                let v = stack.pop().unwrap();
                let parts = crate::interp::pattern_parts(&v, slots.len(), line, col)?;
                let base = frame_base;
                for (slot, val) in slots.iter().zip(parts) {
                    locals[base + *slot as usize] = val;
                }
            }
            Op::Method(d) => {
                let (name, nargs) = (&d.name, &d.nargs);
                let split = stack.len() - *nargs as usize;
                // `split_off` mints a `Vec` here and `call_method` only borrows it, which
                // looks like the allocation `Op::Interp` removed six arms above. IT IS
                // NOT WORTH REMOVING, and that is measured rather than assumed: reading
                // the operands in place instead was A/B'd on this box against a rebuilt
                // baseline (settled load, min of 7) at 83.0 ns vs 84.9 ns per element and
                // 21.65 ms vs 21.59 ms on the frame path — nothing, because glibc's
                // tcache serves a 16-byte alloc/free in ~2 ns. `Op::Interp`'s win was
                // real for a different reason: it allocated per STRING BUILT in a 5M map,
                // with a capacity proportional to the output.
                //
                // The per-element cost that does matter is the comprehension floor
                // itself: `xs.map(0)` — no method call at all — is ~39 ns/element.
                // THE RECEIVER DECIDES, AND DECIDES BEFORE DISPATCH, BY PEEKING. When this
                // site names a declared fn (a compile-time fact, so every other method call
                // pays nothing here) and the receiver does not keep its own method, the
                // stack is ALREADY in a direct call layout - receiver, then arguments - so
                // the declared fn enters through the same entry a direct call takes with no
                // values popped or pushed. Only the rare field branch, whose callee does not
                // take the receiver, materializes the arguments. The pop-then-push version
                // of this measured 24 ns slower on a Record receiver than the direct call
                // the parser used to emit; this is what closes that.
                if let Some(fidx) = d.ufcs_fn
                    && let Some(owners) = &d.ufcs_owners
                    && let recv = &stack[split - 1]
                    && !matches!(recv, Value::PyObject(_) | Value::DataFrame(_) | Value::GroupBy(_))
                    && !owners.iter().any(|t| *t == recv.type_name())
                {
                    // A function-valued FIELD first: its chunk index and upvalues, taken
                    // while the receiver is only borrowed, so the stack can then be edited.
                    let field_fn = if let Value::Record(fields) = recv
                        && let Some((_, held)) = fields.iter().find(|(s, _)| *s == d.name_sym)
                    {
                        match held {
                            Value::VmFunc { idx, .. } => Some((*idx as usize, no_upvalues.clone())),
                            Value::Closure(c) => Some((c.idx as usize, c.upvalues.clone())),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some((idx, ups)) = field_fn {
                        let args: Vec<Value> = stack.split_off(split);
                        stack.pop();
                        let callee = &program.funcs[idx];
                        let args = crate::interp::settle_args(name, callee.n_params as usize, &callee.defaults, args, line, col)?;
                        take_step!();
                        if frames.len() > ceiling.load(Relaxed) {
                        return Err(crate::limits::past_ceiling(line, col));
                    }
                        let base = locals.len();
                        locals.extend(args);
                        locals.resize(base + callee.n_locals as usize, Value::Unit);
                        frames[fi].ip = ip;
                        frames.push(Frame { func: idx, ip: 0, base, memo_key: None, upvalues: ups });
                        continue 'frame;
                    }
                    enter_call!(fidx as usize, *nargs as usize + 1, name);
                }
                let args: Vec<Value> = stack.split_off(split);
                let recv = stack.pop().unwrap();
                // `is_missing` is universal; DataFrame/GroupBy receivers bypass the
                // universal handler in `call_method`, so intercept it here (a
                // frame/group is never `missing` → `false`), matching the tree-walker.
                let result = if name.as_str() == "is_missing"
                    && matches!(recv, Value::DataFrame(_) | Value::GroupBy(_))
                {
                    crate::interp::df_is_missing(args.is_empty(), line, col)
                } else {
                    match &recv {
                        // Dispatch by receiver type, exactly as the tree-walker does.
                        Value::DataFrame(lf) => {
                            crate::interp::df_value_method(lf, name, args, line, col)
                        }
                        // The walker's own constructor, not a second spelling of it.
                        Value::GroupBy(_) => {
                            Err(crate::interp::no_such_aggregation(name, line, col))
                        }
                        // Dispatch, then — on failure, for a type that does not own the
                        // name — the walker's fallback, step for step: a function-valued
                        // FIELD (no declared fn to compete with; that case took the route
                        // above), then a builtin of the name, then the method error with
                        // its did-you-mean intact. Same predicate, same order, same hosts,
                        // so the engines cannot disagree about what a fallback produced.
                        _ => match crate::interp::call_method(&recv, name, &args, line, col) {
                            Ok(v) => Ok(v),
                            Err(e) if crate::interp::ufcs_fallback_applies(&recv, name) => {
                                // A FUNCTION-VALUED FIELD IS CALLABLE AS `rec.f(args)` —
                                // the walker's arm, step for step, so the engines cannot
                                // disagree about what a fallback produced. After the real
                                // Record methods, before UFCS. The body is `Op::CallValue`
                                // minus the function value on the stack: extract the chunk
                                // index and upvalues from a `VmFunc` or a `Closure`, check
                                // arity with the callee's own sentence, guard depth, push
                                // the frame. The receiver is not an argument.
                                if let Value::Record(fields) = &recv
                                    && let Some((_, held)) = fields.iter().find(|(s, _)| *s == d.name_sym)
                                    && let Some((idx, ups)) = match held {
                                        Value::VmFunc { idx, .. } => {
                                            Some((*idx as usize, no_upvalues.clone()))
                                        }
                                        Value::Closure(c) => {
                                            Some((c.idx as usize, c.upvalues.clone()))
                                        }
                                        _ => None,
                                    }
                                {
                                    let callee = &program.funcs[idx];
                                    let args = crate::interp::settle_args(name, callee.n_params as usize, &callee.defaults, args, line, col)?;
                                    take_step!();
                                    if frames.len() > ceiling.load(Relaxed) {
                        return Err(crate::limits::past_ceiling(line, col));
                    }
                                    let base = locals.len();
                                    locals.extend(args);
                                    locals.resize(base + callee.n_locals as usize, Value::Unit);
                                    frames[fi].ip = ip;
                                    frames.push(Frame {
                                        func: idx,
                                        ip: 0,
                                        base,
                                        memo_key: None,
                                        upvalues: ups,
                                    });
                                    // The callee's `Return` pushes where this method's
                                    // result would have gone.
                                    continue 'frame;
                                }
                                if *d
                                    .ufcs_name
                                    .get_or_init(|| crate::registry::is_builtin_name(name) && name.as_str() != "within")
                                {
                                    let mut bargs = Vec::with_capacity(args.len() + 1);
                                    bargs.push(recv);
                                    bargs.extend(args);
                                    host.call_builtin(name, bargs, line, col)
                                } else if name.as_str() == "within" {
                                    Err(crate::limits::within_not_method(line, col))
                                } else {
                                    Err(e)
                                }
                            }
                            Err(e) => Err(e),
                        },
                    }
                }?;
                stack.push(result);
            }
            Op::DfColumnVerb(d) => {
                let (name, args, lbind, ubind) = (&d.name, &d.args, &d.locals, &d.upvals);
                // A DataFrame column-verb (the type checker proved the receiver is a
                // DataFrame). `resolve_var` resolves a bare predicate name that
                // isn't a column to a local (via the captured slot map) or a global
                // — the same env the tree-walker uses.
                let recv = stack.pop().unwrap();
                let lf = match &recv {
                    Value::DataFrame(lf) => lf.clone(),
                    // NOT a frame after all. The compiler routed this call by type
                    // because the checker could not pin the receiver down; the walker
                    // dispatches on the value and reports the ordinary method error, so
                    // this must report the SAME one — it used to say "expected a
                    // DataFrame, got Record" where the walker said "a Record has no
                    // method `select`", which is one program with two answers.
                    //
                    // Which sentence depends on how the walker would have arrived:
                    // `where`/`filter` go through the comprehension route, every other
                    // column verb through value-method dispatch. Both constructors are
                    // the walker's own, called rather than restated.
                    other => {
                        return Err(if matches!(name.as_str(), "where" | "filter") {
                            crate::interp::not_an_array(other, name, line, col)
                        } else {
                            crate::interp::no_such_method(other, name, line, col)
                        })
                    }
                };
                let base = frame_base;
                let resolve = |nm: &str| -> Option<Value> {
                    for (lname, slot) in lbind.iter().rev() {
                        if lname == nm {
                            return Some(locals[base + *slot as usize].clone());
                        }
                    }
                    // THEN THE CAPTURES. A lambda's upvalue is neither a local of its
                    // frame nor a global, and skipping it is what made
                    // `fn f(d, lo) = ((x) => x.where(@ts > lo))(d)` answer on the
                    // tree-walker and raise here. After the locals, because a parameter
                    // shadows a capture — which is the order the walker gets by
                    // installing captures underneath the parameters.
                    for (uname, idx) in ubind.iter().rev() {
                        if uname == nm {
                            return frames[fi].upvalues.get(*idx as usize).cloned();
                        }
                    }
                    program
                        .global_names
                        .iter()
                        .position(|g| g == nm)
                        .map(|i| globals[i].clone())
                };
                let result =
                    crate::interp::df_column_verb(&lf, name.as_str(), args.as_slice(), &resolve, line, col)?;
                stack.push(result);
            }
            Op::DfJoin(dj) => {
                let (spec, lbind, ubind) = (&dj.spec, &dj.locals, &dj.upvals);
                // Stack order: left receiver pushed first, then the right operand.
                let right = stack.pop().unwrap();
                let left = stack.pop().unwrap();
                let result = match &left {
                    // DataFrame join: the right operand is another frame; keys are by-name.
                    Value::DataFrame(lf) => {
                        let rf = match &right {
                            Value::DataFrame(rf) => rf.clone(),
                            other => {
                                // The walker's own constructor, not a second spelling of it.
                                return Err(crate::interp::join_operand_err(other, line, col))
                            }
                        };
                        let base = frame_base;
                        let resolve = |nm: &str| -> Option<Value> {
                            for (lname, slot) in lbind.iter().rev() {
                                if lname == nm {
                                    return Some(locals[base + *slot as usize].clone());
                                }
                            }
                            for (uname, idx) in ubind.iter().rev() {
                                if uname == nm {
                                    return frames[fi].upvalues.get(*idx as usize).cloned();
                                }
                            }
                            program
                                .global_names
                                .iter()
                                .position(|g| g == nm)
                                .map(|i| globals[i].clone())
                        };
                        let (keys, how) =
                            crate::interp::parse_join_spec(spec.as_slice(), &resolve, line, col)?;
                        Value::dataframe(lf.join(&rf, &keys, &how, line, col)?)
                    }
                    // The receiver's static type was `Unknown` and turned out NOT to be a
                    // DataFrame — this is the value `xs.join(sep)` (an array of strings).
                    // Dispatch by runtime type exactly as the tree-walker does. `spec`
                    // (extra by-name key args) can't ride the value form: the walker
                    // evaluates every argument and hits `join`'s 1-arg arity check, so
                    // raise that same error instead of silently dropping the extras.
                    _ => {
                        if !spec.is_empty() {
                            return Err(HelixError::new(
                                format!("`join` takes 1 argument, got {}", 1 + spec.len()),
                                line,
                                col,
                            ));
                        }
                        crate::interp::call_method(&left, "join", &[right], line, col)?
                    }
                };
                stack.push(result);
            }
            Op::GroupByAgg(d) => {
                let (name, args, lbind, ubind) = (&d.name, &d.args, &d.locals, &d.upvals);
                let recv = stack.pop().unwrap();
                let (handle, keys) = match &recv {
                    Value::GroupBy(g) => (g.handle.clone(), g.keys.clone()),
                    other => {
                        return Err(HelixError::new(
                            format!("expected a GroupBy, got {}", other.type_name()),
                            line,
                            col,
                        ))
                    }
                };
                let base = frame_base;
                let resolve = |nm: &str| -> Option<Value> {
                    for (lname, slot) in lbind.iter().rev() {
                        if lname == nm {
                            return Some(locals[base + *slot as usize].clone());
                        }
                    }
                    // THEN THE CAPTURES. A lambda's upvalue is neither a local of its
                    // frame nor a global, and skipping it is what made
                    // `fn f(d, lo) = ((x) => x.where(@ts > lo))(d)` answer on the
                    // tree-walker and raise here. After the locals, because a parameter
                    // shadows a capture — which is the order the walker gets by
                    // installing captures underneath the parameters.
                    for (uname, idx) in ubind.iter().rev() {
                        if uname == nm {
                            return frames[fi].upvalues.get(*idx as usize).cloned();
                        }
                    }
                    program
                        .global_names
                        .iter()
                        .position(|g| g == nm)
                        .map(|i| globals[i].clone())
                };
                let result = crate::interp::groupby_agg(
                    &handle,
                    &keys,
                    name.as_str(),
                    args.as_slice(),
                    &resolve,
                    line,
                    col,
                )?;
                stack.push(result);
            }
            Op::ReceiverIs(class) => {
                // Total rather than budgeted: the compiler emits this immediately after
                // the receiver, so the stack cannot be empty — and spelling that as an
                // `unwrap` would spend an ADR-0024 budget slot to say so. An empty stack
                // answers `false`, which is the safe reading of "this is not the class".
                let ok = stack.pop().is_some_and(|v| class.holds(&v));
                stack.push(Value::Bool(ok));
            }
            Op::CompInit(kind, missing_target) => {
                let v = stack.pop().unwrap();
                match v {
                    Value::Array(a) => {
                        iters.push(CompIter {
                            source: CompSource::Array { lim: a.len().min(STAGE_CHUNK), arr: a, idx: 0 },
                            cur_val: Value::Unit,
                            builder: crate::value::ColumnBuilder::default(),
                        });
                    }
                    // `missing.map(...)` etc. propagate (ADR-0001).
                    Value::Missing => ip = *missing_target as usize,
                    // A FRAME OR A GROUP gets the tree-walker's own sentence. It
                    // dispatches on the value and reaches its DataFrame arm, which reports
                    // "a DataFrame has no method `map`"; this used to report "type
                    // DataFrame has no method `map`" — the same outcome in a different
                    // sentence, which is still two engines disagreeing about one program.
                    // The frame's own verbs (`where`, `filter`) never reach here: the
                    // compiler emits a receiver test for those.
                    other @ (Value::DataFrame(_) | Value::GroupBy(_)) => {
                        return Err(crate::interp::no_such_method(
                            &other,
                            kind.method_name(),
                            line,
                            col,
                        ))
                    }
                    other => return Err(crate::interp::not_an_array(&other, kind.method_name(), line, col)),
                }
            }
            Op::TryJitReduce { loop_idx, acc_slot, after } => {
                // ADR 0074: native code counts its own steps; a kernel that falls through to the
                // bytecode below (declined or poisoned) has them taken back, and one that finished
                // is checked for a limit it stopped at.
                let jit_mark = if L && let Some(b) = budget { b.mark() } else { 0 };
                {
                    // Stack top: [.., start, end]; `acc_slot` already holds `init`.
                    // Take the native loop only when start/end/init are all `Int` and
                    // the range is within the materialization cap; anything else falls
                    // through to the identical `CompInitRange` bytecode loop below — so
                    // float accumulators, over-cap ranges (which must error exactly as
                    // `CompInitRange` does), and no-JIT builds all take the same path
                    // the tree-walker oracle matches.
                    // A scalar accumulator has 1 body; a tuple accumulator N (the slot then
                    // holds a `Tuple` of N `Int`s). A scalar body may carry `captures` — their
                    // values sit above `[start, end]`; split them off (taken or not) so the
                    // fall-through `CompInitRange` sees only `[start, end]`.
                    let n_acc = program.reduce_loops[*loop_idx as usize].bodies.len();
                    let n_caps = program.reduce_loops[*loop_idx as usize].captures.len();
                    let cap_vals =
                        if n_caps > 0 { stack.split_off(stack.len() - n_caps) } else { Vec::new() };
                    let base = frame_base;
                    let len = stack.len();
                    let slot = base + *acc_slot as usize;
                    let bounds = match (jit, &stack[len - 2], &stack[len - 1]) {
                        (Some(j), Value::Int(s), Value::Int(e))
                            if ((*e as i128) - (*s as i128)) <= 100_000_000 =>
                        {
                            j.reduce_loop(*loop_idx as usize).map(|ptr| (ptr, *s, *e))
                        }
                        _ => None,
                    };
                    let took_native = if let Some((ptr, s, e)) = bounds {
                        if n_acc == 1 && program.reduce_loops[*loop_idx as usize].float {
                            // A scalar f64 fold over the i64 counter: a `Float` init confirms the
                            // f64 ABI; anything else falls back to the VM loop. With captures it is
                            // the float dot-product — every cap is an `ArrayF64` base pointer, taken
                            // only after the same bounds pre-check as the i64 path (out-of-range or
                            // a non-`Floats` array falls back to the exact-erroring bytecode loop).
                            if let Value::Float(init) = locals[slot] {
                                if n_caps == 0 {
                                    // A body that may POISON — a NaN meeting an ordering comparison,
                                    // a raising callee, a rounder leaving the i64 range (`body_raises`)
                                    // — carries a poison out-param; a set flag means fall back to the
                                    // exact-erroring bytecode loop, while an unset flag guarantees the
                                    // fold is bit-exact to the interpreter. A dividing body no longer
                                    // counts: `/` is IEEE on every engine (ADR 0048), and native
                                    // `fdiv` answers exactly what the walker does, so it takes the
                                    // plain, poison-free kernel.
                                    // The SAME field `define_reduce_loop` built the signature
                                    // from — not a second derivation that has to agree with it.
                                    if program.reduce_loops[*loop_idx as usize].raises {
                                        let mut poison: i8 = 0;
                                        // SAFETY: `ptr` is `j.reduce_loop(loop_idx)`, built by
                                        // `define_reduce_loop` from this same loop: a float scalar
                                        // (`n_acc == 1`, `float`), no captures and `raises` set, which
                                        // is exactly when it adds the poison param, so it is `fn(i64,
                                        // i64, f64, *mut i8) -> f64`. `&mut poison` points to a live
                                        // local `i8`.
                                        let r = unsafe {
                                            crate::jit::call_reduce_f64_div(ptr, s, e, init, &mut poison)
                                        };
                                        if poison != 0 {
                                            false
                                        } else {
                                            locals[slot] = Value::Float(r);
                                            true
                                        }
                                    } else {
                                        // SAFETY: as above, but `raises` is unset, so
                                        // `define_reduce_loop` built `fn(i64, i64, f64) -> f64` with no
                                        // poison param.
                                        let r = unsafe { crate::jit::call_reduce_f64(ptr, s, e, init) };
                                        locals[slot] = Value::Float(r);
                                        true
                                    }
                                } else {
                                    use crate::bytecode::{CaptureKind, IndexBound};
                                    use crate::value::ArrayData;
                                    let rl = &program.reduce_loops[*loop_idx as usize];
                                    let caps_meta = &rl.captures;
                                    let mut caps: Vec<i64> = Vec::with_capacity(n_caps);
                                    let mut lens: Vec<i64> = Vec::with_capacity(n_caps); // array len, 0 for scalars
                                    let mut _keepalive: Vec<Value> = Vec::new();
                                    let mut ok = true;
                                    for (cap, val) in caps_meta.iter().zip(cap_vals.iter()) {
                                        match (cap.kind, val) {
                                            (CaptureKind::ArrayF64, Value::Array(a)) => {
                                                if let ArrayData::Floats(v) = &**a {
                                                    caps.push(v.as_ptr() as i64);
                                                    lens.push(v.len() as i64);
                                                    _keepalive.push(val.clone());
                                                } else {
                                                    ok = false;
                                                    break;
                                                }
                                            }
                                            // A loop-invariant `i64` an affine index reads (or its
                                            // pre-computed base/coef). A non-`Int` value means the
                                            // body's index arithmetic wouldn't be i64 at all → fall
                                            // back to the bytecode loop rather than guess.
                                            (CaptureKind::Scalar, Value::Int(i)) => {
                                                caps.push(*i);
                                                lens.push(0);
                                            }
                                            // A VALUE scalar (the coefficient `c` in `s + c*a[i]`).
                                            // This kernel is monomorphically `f64`, so the slot rides
                                            // as `f64` BITS: an `Int` promoted (matching the
                                            // interpreter's `Int * Float` promotion, which
                                            // `infer_f64_indexed` only admitted where a genuine float
                                            // forces it) or a `Float` passed through.
                                            (CaptureKind::ScalarValue, Value::Int(i)) => {
                                                caps.push((*i as f64).to_bits() as i64);
                                                lens.push(0);
                                            }
                                            (CaptureKind::ScalarValue, Value::Float(f)) => {
                                                caps.push(f.to_bits() as i64);
                                                lens.push(0);
                                            }
                                            _ => {
                                                ok = false;
                                                break;
                                            }
                                        }
                                    }
                                    // Prove every `arr[…]` access is in bounds BEFORE the kernel's
                                    // unchecked loads — the f64 twin of the i64 path's obligations.
                                    if ok {
                                        for bnd in &rl.index_bounds {
                                            match *bnd {
                                                IndexBound::Counter { array } => {
                                                    if s < 0 || e > lens[array as usize] {
                                                        ok = false;
                                                        break;
                                                    }
                                                }
                                                IndexBound::Scalar { array, scalar } => {
                                                    let iv = caps[scalar as usize];
                                                    if iv < 0 || iv >= lens[array as usize] {
                                                        ok = false;
                                                        break;
                                                    }
                                                }
                                                // `arr[base + coef*k]` for k in [s,e): the index is
                                                // monotone in k, so the two ENDPOINTS bracket every
                                                // access. Evaluated in i128 so the check cannot itself
                                                // overflow; an empty range accesses nothing.
                                                IndexBound::Affine { array, base, coef } => {
                                                    if s >= e {
                                                        continue;
                                                    }
                                                    let bv = caps[base as usize] as i128;
                                                    let cv = caps[coef as usize] as i128;
                                                    let first = bv + cv * (s as i128);
                                                    let last = bv + cv * ((e - 1) as i128);
                                                    let (lo, hi) =
                                                        if first <= last { (first, last) } else { (last, first) };
                                                    if lo < 0 || hi >= lens[array as usize] as i128 {
                                                        ok = false;
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if ok {
                                        // SAFETY: a float scalar loop WITH captures:
                                        // `define_reduce_loop` built `fn(i64, i64, f64, *const i64) ->
                                        // f64` (a caps body never takes the poison param). `caps` has
                                        // one slot per `rl.captures` entry (the loop above pushed one
                                        // per capture or set `ok` false, and `cap_vals` was split off
                                        // by that count), and every `index_bounds` obligation was just
                                        // checked against `[s, e)`, so the kernel's unchecked `f64`
                                        // loads stay in bounds. `_keepalive` and `cap_vals` hold the
                                        // arrays' `Rc`s alive across the call.
                                        let r = unsafe {
                                            crate::jit::call_reduce_f64_caps(ptr, s, e, init, caps.as_ptr())
                                        };
                                        locals[slot] = Value::Float(r);
                                        true
                                    } else {
                                        false
                                    }
                                }
                            } else {
                                false
                            }
                        } else if n_acc == 1 {
                            if let Value::Int(init) = locals[slot] {
                                if n_caps == 0 {
                                    // SAFETY: an integer scalar loop without captures:
                                    // `define_reduce_loop` built `fn(i64, i64, i64) -> i64` (the poison
                                    // param is for float scalars only); no memory is passed.
                                    let r = unsafe { crate::jit::call_reduce(ptr, s, e, init) };
                                    locals[slot] = Value::Int(r);
                                    true
                                } else {
                                    // Marshal captures by kind — the ordered `captures` list drives
                                    // both this fill and the codegen's per-slot read, so neither
                                    // ever infers a kind independently. A `Scalar` cap rides as its
                                    // `i64` value; an `ArrayI64` cap rides as its packed base
                                    // pointer, but ONLY after a bounds pre-check proves the whole
                                    // counter range `[s, e)` is within `[0, len)` — the kernel does
                                    // unchecked loads, so an out-of-range access, a negative start
                                    // (which the interpreter would Python-wrap), or a non-`Int` /
                                    // unpacked array must all fall back to the bytecode loop, which
                                    // re-evaluates `arr[j]` via `Op::Index` and raises the exact OOB
                                    // error. `_keepalive` holds the array `Rc`s alive across the FFI
                                    // call (the base pointers alias into their buffers).
                                    use crate::bytecode::{CaptureKind, IndexBound};
                                    use crate::value::ArrayData;
                                    let rl = &program.reduce_loops[*loop_idx as usize];
                                    let mut caps: Vec<i64> = Vec::with_capacity(n_caps);
                                    let mut lens: Vec<i64> = Vec::with_capacity(n_caps); // array len, 0 for scalars
                                    let mut _keepalive: Vec<Value> = Vec::new();
                                    let mut ok = true;
                                    for (cap, val) in rl.captures.iter().zip(cap_vals.iter()) {
                                        match (cap.kind, val) {
                                            (CaptureKind::Scalar, Value::Int(i)) => {
                                                caps.push(*i);
                                                lens.push(0);
                                            }
                                            (CaptureKind::ArrayI64, Value::Array(a)) => {
                                                if let ArrayData::Ints(v) = &**a {
                                                    caps.push(v.as_ptr() as i64);
                                                    lens.push(v.len() as i64);
                                                    _keepalive.push(val.clone());
                                                } else {
                                                    ok = false;
                                                    break;
                                                }
                                            }
                                            _ => {
                                                ok = false;
                                                break;
                                            }
                                        }
                                    }
                                    // Verify every array-index access is in bounds BEFORE the kernel's
                                    // unchecked loads: a counter-indexed array needs the whole range
                                    // `[s,e) ⊆ [0,len)`; a scalar-indexed array needs `0 <= i < len`.
                                    // A negative counter/scalar (which the interpreter Python-wraps) or
                                    // any over-range access → fall through to the exact-erroring loop.
                                    if ok {
                                        for bnd in &rl.index_bounds {
                                            match *bnd {
                                                IndexBound::Counter { array } => {
                                                    if s < 0 || e > lens[array as usize] {
                                                        ok = false;
                                                        break;
                                                    }
                                                }
                                                IndexBound::Scalar { array, scalar } => {
                                                    let iv = caps[scalar as usize];
                                                    if iv < 0 || iv >= lens[array as usize] {
                                                        ok = false;
                                                        break;
                                                    }
                                                }
                                                // The i64 collector (`value_eligible_cap_indexed`) only
                                                // admits `arr[counter]` / `arr[scalar]`, so it never
                                                // emits an affine obligation. Decline rather than run
                                                // unchecked loads if that ever changes.
                                                IndexBound::Affine { .. } => {
                                                    ok = false;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    if ok {
                                        // SAFETY: an integer scalar loop with captures: `fn(i64, i64,
                                        // i64, *const i64) -> i64`. `caps` has one slot per
                                        // `rl.captures` entry, every `Counter`/`Scalar` bound was
                                        // checked above (and an `Affine` one declines), so the kernel's
                                        // unchecked `i64` loads stay in bounds; `_keepalive` and
                                        // `cap_vals` keep the arrays alive across the call.
                                        let r = unsafe {
                                            crate::jit::call_reduce_caps(ptr, s, e, init, caps.as_ptr())
                                        };
                                        locals[slot] = Value::Int(r);
                                        true
                                    } else {
                                        false
                                    }
                                }
                            } else {
                                false
                            }
                        } else {
                            // Marshal the N-slot tuple/record into a buffer, fold natively, rebuild
                            // the same-shaped accumulator. An f64 accumulator packs each slot's
                            // bit pattern (the kernel reads/writes them as f64 — same `*mut i64`
                            // runner); the i64 path takes Int slots. A wrong-typed slot falls back.
                            // (`tmpl` clone is an Rc bump, freeing the locals borrow.)
                            let tmpl = locals[slot].clone();
                            let is_float = program.reduce_loops[*loop_idx as usize].float;
                            let slots =
                                if is_float { acc_to_slots_f64(&tmpl, n_acc) } else { acc_to_slots(&tmpl, n_acc) };
                            match slots {
                                Some(mut buf) => {
                                    // SAFETY: `n_acc > 1`, so `define_reduce_loop` built the tuple form
                                    // `fn(i64, i64, *mut i64)`, which reads and writes `n_acc` 8-byte
                                    // slots; `buf` comes from `acc_to_slots`/`acc_to_slots_f64`, which
                                    // return exactly `n_acc` slots or `None`.
                                    unsafe { crate::jit::call_tuple_reduce(ptr, s, e, buf.as_mut_ptr()) };
                                    locals[slot] =
                                        if is_float { rebuild_acc_f64(&tmpl, buf) } else { rebuild_acc(&tmpl, buf) };
                                    true
                                }
                                None => false,
                            }
                        }
                    } else {
                        false
                    };
                    if took_native {
                        stack.pop(); // end
                        stack.pop(); // start
                        ip = *after as usize;
                    }
                    // else: fall through (ip already advanced) to CompInitRange.
                }
                if L && let Some(b) = budget {
                    if ip == *after as usize {
                        native_done!();
                    } else {
                        b.rewind(jit_mark);
                    }
                } else {
                    native_done!();
                }
            }
            Op::TryJitMap { kernel_idx, after } => {
                // ADR 0074: native code counts its own steps; a kernel that falls through to the
                // bytecode below (declined or poisoned) has them taken back, and one that finished
                // is checked for a limit it stopped at.
                let jit_mark = if L && let Some(b) = budget { b.mark() } else { 0 };
                {
                    // The captured values (if any) sit on top of the receiver array. Pop them
                    // off (taken or not) so the bytecode fall-through sees only the array, then
                    // dispatch by element type: an `Int` array → the `i64` kernel with `i64`
                    // captures (a non-`Int` capture falls through); a `Float` array → the `f64`
                    // kernel with `f64` captures (Int/Float coerce). Anything else falls
                    // through to the identical `CompInit` bytecode loop (the oracle path).
                    use crate::value::ArrayData;
                    let kidx = *kernel_idx as usize;
                    let n_caps = program.map_kernels[kidx].captures.len();
                    let split = stack.len() - n_caps;
                    let cap_vals = stack.split_off(split);
                    // Read the receiver's range shape BEFORE materializing it. An indexed body's
                    // `Counter` bound is discharged by the range's endpoints, and densifying erases
                    // exactly that: afterwards a range is indistinguishable from any other `Ints`
                    // buffer, and the elements-are-the-counter fact the proof rests on is gone. See
                    // `ArrayKernel::index_bounds`.
                    let src_range: Option<(i64, i64, usize)> = match stack.last() {
                        Some(Value::Array(a)) => match &**a {
                            ArrayData::Range { start, step, len } => Some((*start, *step, *len)),
                            _ => None,
                        },
                        _ => None,
                    };
                    // FAST PATH: a lazy range needs no buffer at all — the kernel's inputs are
                    // `start + step*j`, generated a chunk at a time. Tried BEFORE
                    // `densify_range_top`, since that call is precisely what allocates the second
                    // full-size buffer this avoids.
                    let range_out = src_range
                        .and_then(|r| try_map_range(jit, &program.map_kernels[kidx], kidx, &cap_vals, r));
                    if let Some(v) = range_out {
                        stack.pop(); // the lazy range receiver
                        stack.push(v);
                        ip = *after as usize;
                    } else {
                        // A lazy `range` source has no buffer for the native map kernel; materialize it so
                        // the JIT engages (as before ranges were lazy). The receiver is now the stack top.
                        densify_lazy_top(&mut stack);
                        enum Pick {
                            /// An i64-ABI build. The flag says whether it is a MIXED build: codegen
                            /// gives a mixed build of a raising kernel a trailing poison pointer
                            /// (`raising = mixed && k.raises`), and the plain build never has one.
                            I64(*const u8, Vec<i64>, bool),
                            F64(*const u8, Vec<f64>),
                            Mixed(*const u8, Vec<i64>),
                            /// A Floats-source TYPED kernel: `f64` in, and out by the root it
                            /// carries (`Float` → an `f64` buffer, `Int` → an `i64` one).
                            Fsrc(*const u8, Vec<i64>, crate::jit::NumKind),
                            No,
                        }
                        let pick = match (jit, stack.last()) {
                            (Some(j), Some(Value::Array(a))) => match &**a {
                                ArrayData::Ints(_) => {
                                    // The SAME stored kernel may carry TWO specializations: an i64
                                    // build (array caps marshaled from `Ints`) and a mixed build
                                    // (array caps from `Floats`, f64 result). Try i64 first; for an
                                    // indexed body the marshal's representation check routes to
                                    // whichever matches the runtime captures, and a mismatch with
                                    // BOTH declines to the bytecode loop.
                                    let k = &program.map_kernels[kidx];
                                    let i64_pick = j.map_kernel(kidx).and_then(|p| {
                                        let caps: Option<Vec<i64>> = if k.index_bounds.is_empty() {
                                            // plain i64 kernel: every capture must be an `Int`
                                            int_scalar_caps(&cap_vals)
                                        } else {
                                            // A body reading a captured array: every `a[…]` becomes an
                                            // UNCHECKED native load, so prove them all in bounds first
                                            // or decline.
                                            map_index_caps(k, &cap_vals, src_range, false)
                                        };
                                        caps.map(|c| Pick::I64(p, c, false))
                                    });
                                    // The fallbacks once the Int-proven marshal declines (some
                                    // capture is a runtime `Float`): the VALUE-SCALAR builds —
                                    // Float root (the mixed ABI), then Int root ("mapmiv", the
                                    // i64 ABI, so `Pick::I64` with its dead-buffer reuse) — the
                                    // Int-ROOTED Int-proven build, then the FLOAT-PROVEN builds
                                    // (every capture a runtime Float, either root). Reached from
                                    // BOTH places that marshal can decline: with no Float-root
                                    // build at all, and — the case that used to answer `No`
                                    // outright — with one whose captures turned out Float,
                                    // `(it * s) / 2.0` with a Float `s`.
                                    let value_fallbacks = |j: &crate::jit::Jit| -> Pick {
                                        let vs = j
                                            .map_kernel_mixed_value(kidx)
                                            .zip(value_scalar_caps(&cap_vals));
                                        let mi = j
                                            .map_kernel_mixed_int(kidx)
                                            .zip(int_scalar_caps(&cap_vals));
                                        let miv = j
                                            .map_kernel_mixed_int_value(kidx)
                                            .zip(value_scalar_caps(&cap_vals));
                                        match (vs, mi, miv) {
                                            (Some((p, c)), _, _) => Pick::Mixed(p, c),
                                            (None, Some((p, c)), _) => Pick::I64(p, c, true),
                                            (None, None, Some((p, c))) => Pick::I64(p, c, true),
                                            (None, None, None) => match j
                                                .map_kernel_mixed_fcaps(kidx)
                                                .zip(float_scalar_caps(&cap_vals))
                                            {
                                                Some(((p, crate::jit::NumKind::Float), c)) => Pick::Mixed(p, c),
                                                Some(((p, crate::jit::NumKind::Int), c)) => Pick::I64(p, c, true),
                                                None => Pick::No,
                                            },
                                        }
                                    };
                                    match (i64_pick, j.map_kernel_mixed(kidx)) {
                                        (Some(pk), _) => pk,
                                        // unindexed mixed (`range.map(j => j*0.001)`), with or
                                        // without `Int` scalar captures (`range.map(j => c*j*0.5)`).
                                        (None, Some(p)) if k.index_bounds.is_empty() => {
                                            match int_scalar_caps(&cap_vals) {
                                                Some(c) => Pick::Mixed(p, c),
                                                None => value_fallbacks(j),
                                            }
                                        }
                                        // indexed mixed: f64-array caps, the same bounds discharge.
                                        (None, Some(p)) if !k.index_bounds.is_empty() => {
                                            match map_index_caps(k, &cap_vals, src_range, true) {
                                                Some(c) => Pick::Mixed(p, c),
                                                None => Pick::No,
                                            }
                                        }
                                        _ if !k.index_bounds.is_empty() => Pick::No,
                                        _ => value_fallbacks(j),
                                    }
                                }
                                ArrayData::Floats(_) => {
                                    let caps: Option<Vec<f64>> = cap_vals.iter().map(|v| v.as_f64()).collect();
                                    match (caps, j.map_kernel_f64(kidx)) {
                                        (Some(c), Some(p)) => Pick::F64(p, c),
                                        // No monomorphic `f64` build (the body is outside `+ - *`):
                                        // the TYPED Floats-source kernels — Int-proven captures
                                        // first (every capture a `Value::Int`, the mixed family's
                                        // proof), then the value-scalar build (captures as f64
                                        // bits) — else the bytecode loop.
                                        _ => match (j.map_kernel_fsrc(kidx), int_scalar_caps(&cap_vals)) {
                                            (Some((p, root)), Some(c)) => Pick::Fsrc(p, c, root),
                                            _ => match (
                                                j.map_kernel_fsrc_value(kidx),
                                                value_scalar_caps(&cap_vals),
                                            ) {
                                                (Some((p, root)), Some(c)) => Pick::Fsrc(p, c, root),
                                                // Float-proven captures, the third marshal.
                                                _ => match j
                                                    .map_kernel_fsrc_fcaps(kidx)
                                                    .zip(float_scalar_caps(&cap_vals))
                                                {
                                                    Some(((p, root), c)) => Pick::Fsrc(p, c, root),
                                                    None => Pick::No,
                                                },
                                            },
                                        },
                                    }
                                }
                                _ => Pick::No,
                            },
                            _ => Pick::No,
                        };
                        match pick {
                            // `Rc::get_mut` succeeds only when this handle is the ONLY one, i.e. the
                            // receiver is a dead temporary (`xs.map(f).map(g)`'s intermediate). Then
                            // the kernel writes back into it instead of allocating and zeroing a
                            // second full-size buffer — see `run_map_kernel_inplace` for why
                            // aliasing src and dst is sound for a map. A named source keeps a second
                            // `Rc` alive, so it takes the allocating path and is never mutated under
                            // the program's feet. `index_bounds` must be empty: a body reading a
                            // captured array is the one shape where an iteration could touch an
                            // index another iteration writes. (Such bodies are already range-only,
                            // so this cannot trigger today — but the guard is local, and the
                            // alternative is a safety argument that lives in another function.)
                            Pick::I64(ptr, caps, mixed) => {
                                let mut arr = stack.pop().unwrap();
                                let unindexed = program.map_kernels[kidx].index_bounds.is_empty();
                                // A RAISING kernel (rounder body, poison signature) must never
                                // take the in-place branch: on poison the fall-back re-runs the
                                // body over the SOURCE, which in-place reuse would have already
                                // overwritten. It calls the poison wrapper instead, whose `None`
                                // (some element left i64 range) falls through to the bytecode
                                // loop for the exact interpreter error.
                                let raises = program.map_kernels[kidx].raises;
                                // Only a mixed build of a raising kernel has the poison slot. The
                                // plain build of a kernel `body_raises` flags (it counts any ordering
                                // comparison, untyped) is a 4-argument function: calling it through the
                                // 5-argument poison type was undefined behaviour.
                                let poison = mixed && raises;
                                let ran = if unindexed
                                    && !raises
                                    && let Value::Array(a) = &mut arr
                                    && let Some(ArrayData::Ints(v)) = std::rc::Rc::get_mut(a)
                                {
                                    // SAFETY: `ptr` came with `Pick::I64`, an i64-ABI build of kernel
                                    // `kidx` (plain, Int-rooted mixed, or their value-scalar/float-caps
                                    // twins); `!raises` means none of them has a poison slot, so it is
                                    // `fn(*const i64, *mut i64, i64, *const i64)`. `caps` has one slot
                                    // per capture (marshalled from `cap_vals`, alive until this arm
                                    // ends) and, the body being unindexed, holds only scalars, so
                                    // nothing in it points into `v`. `Rc::get_mut` proved `v` is the
                                    // array's only handle; a map reads `src[i]` before writing
                                    // `dst[i]`, so the in-place aliasing is sound (see
                                    // `run_map_inplace`).
                                    unsafe { crate::jit::run_map_kernel_inplace(ptr, v, &caps) };
                                    true
                                } else if let Value::Array(a) = &arr
                                    && let ArrayData::Ints(v) = &**a
                                {
                                    if poison {
                                        // SAFETY: `poison` means this is an Int-rooted MIXED build
                                        // (`map_kernel_mixed_int`, `_int_value`, or the Int-root
                                        // float-caps build) of a raising kernel, and codegen gives exactly
                                        // those the trailing `*mut i64` poison param (`raising = mixed &&
                                        // k.raises`), so this names their real signature. `caps` has one
                                        // slot per capture and `v` borrows `arr`, alive across the call.
                                        match unsafe {
                                            crate::jit::run_map_kernel_int_poison(ptr, v, &caps)
                                        } {
                                            Some(out) => {
                                                arr = Value::int_array(out);
                                                true
                                            }
                                            None => false,
                                        }
                                    } else {
                                        // SAFETY: `!poison`: either the PLAIN build (never a poison
                                        // slot) or a mixed build of a kernel that does not raise, so the
                                        // function is `fn(*const i64, *mut i64, i64, *const i64)`. `caps` has one slot per capture and `v` borrows
                                        // the receiver `arr`, alive across the call.
                                        let out =
                                            unsafe { crate::jit::run_map_kernel(ptr, v, &caps) };
                                        arr = Value::int_array(out);
                                        true
                                    }
                                } else {
                                    false
                                };
                                stack.push(arr);
                                if ran {
                                    ip = *after as usize;
                                }
                            }
                            Pick::F64(ptr, caps) => {
                                let mut arr = stack.pop().unwrap();
                                let unindexed = program.map_kernels[kidx].index_bounds.is_empty();
                                let ran = if unindexed
                                    && let Value::Array(a) = &mut arr
                                    && let Some(ArrayData::Floats(v)) = std::rc::Rc::get_mut(a)
                                {
                                    // SAFETY: `ptr` is `j.map_kernel_f64(kidx)`, the plain f64 build
                                    // `fn(*const f64, *mut f64, i64, *const f64)` (no poison slot: not
                                    // a mixed root). `caps` holds `as_f64` of each capture, one per
                                    // capture, scalars only (the f64 build declines indexed bodies).
                                    // `Rc::get_mut` proved `v` unique, and the map shape makes in-place
                                    // sound.
                                    unsafe { crate::jit::run_map_kernel_f64_inplace(ptr, v, &caps) };
                                    true
                                } else if let Value::Array(a) = &arr
                                    && let ArrayData::Floats(v) = &**a
                                {
                                    // SAFETY: as above, over the shared buffer `v` (borrowed from
                                    // `arr`) into a fresh output.
                                    let out = unsafe { crate::jit::run_map_kernel_f64(ptr, v, &caps) };
                                    arr = Value::float_array(out);
                                    true
                                } else {
                                    false
                                };
                                stack.push(arr);
                                if ran {
                                    ip = *after as usize;
                                }
                            }
                            Pick::Mixed(ptr, caps) => {
                                let arr = stack.pop().unwrap();
                                if let Value::Array(a) = &arr
                                    && let ArrayData::Ints(v) = &**a
                                {
                                    // `cap_vals` (holding the Rcs behind any base pointers in `caps`)
                                    // is still in scope — dropped only when this arm ends.
                                    // A RAISING body takes the poison wrapper; its `None` (a
                                    // rounder left i64 range) falls through to the bytecode loop.
                                    if program.map_kernels[kidx].raises {
                                        // SAFETY: `Pick::Mixed` carries a Float-root mixed build
                                        // (plain, indexed, value-scalar or float-caps), each given the
                                        // poison param exactly when `k.raises`, so with `raises` set it
                                        // is `fn(*const i64, *mut f64, i64, *const i64, *mut i64)`.
                                        // `caps` has one slot per capture; an indexed body's array
                                        // bases were bounds-checked by `map_index_caps` and are kept
                                        // alive by `cap_vals`, still in scope.
                                        match unsafe {
                                            crate::jit::run_map_kernel_mixed_poison(ptr, v, &caps)
                                        } {
                                            Some(out) => {
                                                stack.push(Value::float_array(out));
                                                ip = *after as usize;
                                            }
                                            None => stack.push(arr),
                                        }
                                    } else {
                                        // SAFETY: as above with `raises` unset: the 4-param mixed ABI,
                                        // same caps.
                                        let out =
                                            unsafe { crate::jit::run_map_kernel_mixed(ptr, v, &caps) };
                                        stack.push(Value::float_array(out));
                                        ip = *after as usize;
                                    }
                                } else {
                                    stack.push(arr);
                                }
                            }
                            Pick::Fsrc(ptr, caps, root) => {
                                use crate::jit::NumKind;
                                // The receiver was matched on the stack top to pick this arm, so
                                // the pop cannot fail; ADR 0024 still forbids a host abort on any
                                // path a program reaches, so an impossible empty stack is an error.
                                let Some(mut arr) = stack.pop() else {
                                    return Err(HelixError::new(
                                        "internal: the map receiver left the stack before its kernel ran",
                                        line,
                                        col,
                                    ));
                                };
                                let raises = program.map_kernels[kidx].raises;
                                // A dead temporary with a Float root and a non-raising body is
                                // written back in place, exactly as `Pick::F64` does; a raising
                                // body never is (the fall-back needs the source intact).
                                let ran = if root == NumKind::Float
                                    && !raises
                                    && let Value::Array(a) = &mut arr
                                    && let Some(ArrayData::Floats(v)) = std::rc::Rc::get_mut(a)
                                {
                                    // SAFETY: `Pick::Fsrc` carries a Floats-source typed build
                                    // (unindexed), whose ABI is `fn(*const f64, *mut D, i64, *const
                                    // i64)` with `D` set by `root` and a poison param exactly when
                                    // `k.raises`. Here `root` is Float and `!raises`, so `D = f64` with
                                    // no poison: the in-place runner's `fn(*const f64, *mut f64, i64,
                                    // *const i64)`. `caps` holds one scalar slot per capture,
                                    // `Rc::get_mut` proved `v` unique, and the map shape makes in-place
                                    // sound.
                                    unsafe { crate::jit::run_map_kernel_fsrc_inplace(ptr, v, &caps) };
                                    true
                                } else if let Value::Array(a) = &arr
                                    && let ArrayData::Floats(v) = &**a
                                {
                                    match (root, raises) {
                                        (NumKind::Float, false) => {
                                            // SAFETY: Float root, no poison: `fn(*const f64, *mut f64,
                                            // i64, *const i64)`; `v` borrows `arr` and `caps` has one
                                            // scalar slot per capture.
                                            let out =
                                                unsafe { crate::jit::run_map_kernel_fsrc_f64(ptr, v, &caps) };
                                            arr = Value::float_array(out);
                                            true
                                        }
                                        // SAFETY: Float root with `raises`: the poison param is
                                        // present, so `fn(*const f64, *mut f64, i64, *const i64, *mut
                                        // i64)`; same caps.
                                        (NumKind::Float, true) => match unsafe {
                                            crate::jit::run_map_kernel_fsrc_f64_poison(ptr, v, &caps)
                                        } {
                                            Some(out) => {
                                                arr = Value::float_array(out);
                                                true
                                            }
                                            None => false,
                                        },
                                        (NumKind::Int, false) => {
                                            // SAFETY: Int root, no poison: `fn(*const f64, *mut i64, i64,
                                            // *const i64)`; same caps.
                                            let out =
                                                unsafe { crate::jit::run_map_kernel_fsrc_int(ptr, v, &caps) };
                                            arr = Value::int_array(out);
                                            true
                                        }
                                        // SAFETY: Int root with `raises`: `fn(*const f64, *mut i64,
                                        // i64, *const i64, *mut i64)`; same caps.
                                        (NumKind::Int, true) => match unsafe {
                                            crate::jit::run_map_kernel_fsrc_int_poison(ptr, v, &caps)
                                        } {
                                            Some(out) => {
                                                arr = Value::int_array(out);
                                                true
                                            }
                                            None => false,
                                        },
                                    }
                                } else {
                                    false
                                };
                                stack.push(arr);
                                if ran {
                                    ip = *after as usize;
                                }
                            }
                            Pick::No => {} // fall through to the bytecode loop
                        }
                    }
                }
                if L && let Some(b) = budget {
                    if ip == *after as usize {
                        native_done!();
                    } else {
                        b.rewind(jit_mark);
                    }
                } else {
                    native_done!();
                }
            }
            Op::TryJitSearch { kernel_idx, want, after } => {
                // ADR 0074: native code counts its own steps; a kernel that falls through to the
                // bytecode below (declined or poisoned) has them taken back, and one that finished
                // is checked for a limit it stopped at.
                let jit_mark = if L && let Some(b) = budget { b.mark() } else { 0 };
                {
                    // `any`/`all` as a native SEARCH: the first element whose predicate equals
                    // `want` decides (`any` wants a true, `all` a false); none found is `len`. The
                    // same predicate shapes, capture proofs and f64 poison protocol as
                    // `TryJitFilter`, with the receiver consumed and a Bool pushed. Every other
                    // case — a Value array (which may hold `missing`), a non-Int capture, a NaN
                    // meeting an ordering comparison — falls through to the bytecode loop below,
                    // the oracle-matched three-valued path.
                    let skidx = *kernel_idx as usize;
                    let n_caps = program.search_kernels[skidx].captures.len();
                    let split = stack.len() - n_caps;
                    let cap_vals = stack.split_off(split);
                    let icaps = int_scalar_caps(&cap_vals);
                    // `Some(Some(hit))`: the kernel answered; `Some(None)`: it poisoned; `None`:
                    // nothing native for this receiver.
                    let found: Option<Option<bool>> = match (jit, stack.last()) {
                        (Some(j), Some(Value::Array(a))) => match &**a {
                            crate::value::ArrayData::Range { start, step, len } => {
                                match (j.search_kernel(skidx), icaps.as_deref()) {
                                    // SAFETY: `p` is `j.search_kernel(skidx)`, `fn(*const i64, i64,
                                    // *const i64, i64) -> i64` (search builds never take a poison
                                    // param); `c` is `int_scalar_caps` of the `cap_vals` split off by
                                    // `search_kernels[skidx].captures.len()`, so one slot per capture.
                                    // The runner generates each chunk into its own scratch and passes
                                    // that chunk's length.
                                    (Some(p), Some(c)) => Some(Some(unsafe {
                                        crate::jit::run_search_kernel_range(p, *start, *step, *len, c, *want)
                                    })),
                                    _ => None,
                                }
                            }
                            crate::value::ArrayData::Ints(v) => match (j.search_kernel(skidx), icaps.as_deref()) {
                                (Some(p), Some(c)) => {
                                    // SAFETY: as above, over the `Ints` buffer `v`, borrowed from the
                                    // receiver still on the stack, with its own length.
                                    Some(Some(unsafe { crate::jit::run_search_kernel(p, v, c, *want) }))
                                }
                                _ => None,
                            },
                            crate::value::ArrayData::Floats(v) => match (
                                j.search_kernel_f64(skidx),
                                cap_vals.iter().map(|x| x.as_f64()).collect::<Option<Vec<f64>>>(),
                            ) {
                                (Some(p), Some(fc)) => {
                                    // SAFETY: `p` is `j.search_kernel_f64(skidx)`, `fn(*const f64, i64,
                                    // *const f64, i64) -> i64`; `fc` holds `as_f64` of each capture
                                    // (one per capture) and `v` is borrowed from the receiver on the
                                    // stack.
                                    Some(unsafe { crate::jit::run_search_kernel_f64(p, v, &fc, *want) })
                                }
                                _ => None,
                            },
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(Some(hit)) = found {
                        stack.pop(); // the receiver
                        stack.push(Value::Bool(if *want { hit } else { !hit }));
                        ip = *after as usize;
                    }
                }
                if L && let Some(b) = budget {
                    if ip == *after as usize {
                        native_done!();
                    } else {
                        b.rewind(jit_mark);
                    }
                } else {
                    native_done!();
                }
            }
            Op::TryJitFilter { kernel_idx, after } => {
                // ADR 0074: native code counts its own steps; a kernel that falls through to the
                // bytecode below (declined or poisoned) has them taken back, and one that finished
                // is checked for a limit it stopped at.
                let jit_mark = if L && let Some(b) = budget { b.mark() } else { 0 };
                {
                    // Same fast path as `TryJitMap`: a lazy range's elements are `start + step*j`, so
                    // the kernel can be fed generated values instead of a materialized buffer that
                    // would sit live beside the output. Tried BEFORE `densify_range_top`, which is
                    // what allocates it.
                    // A capturing predicate (`it % k == 0`) pushed its captures above the receiver;
                    // pop them whether or not the kernel is taken, so the bytecode fall-through
                    // sees only the array. Each must be an `Int` at run time — the same proof the
                    // map path uses, and what lets the predicate read them as `i64`.
                    let fkidx = *kernel_idx as usize;
                    let n_fcaps = program.filter_kernels[fkidx].captures.len();
                    let fsplit = stack.len() - n_fcaps;
                    let fcap_vals = stack.split_off(fsplit);
                    let fcaps = int_scalar_caps(&fcap_vals);
                    let filt_range: Option<(i64, i64, usize)> = match stack.last() {
                        Some(Value::Array(a)) => match &**a {
                            crate::value::ArrayData::Range { start, step, len } => {
                                Some((*start, *step, *len))
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    let range_taken = if let (Some(j), Some((rs, rstep, rlen))) = (jit, filt_range)
                        && let Some(p) = j.filter_kernel(fkidx)
                        && let Some(c) = fcaps.as_deref()
                    {
                        // SAFETY: `p` is `j.filter_kernel(fkidx)`, `fn(*const i64, *mut i64, i64,
                        // *const i64) -> i64` (filter builds never take a poison param); `c` is
                        // `int_scalar_caps` of the `fcap_vals` split off by the kernel's capture count,
                        // one slot per capture.
                        let out =
                            unsafe { crate::jit::run_filter_kernel_range(p, rs, rstep, rlen, c) };
                        stack.pop(); // the lazy range receiver
                        stack.push(Value::int_array(out));
                        ip = *after as usize;
                        true
                    } else {
                        false
                    };
                    if !range_taken {
                        densify_lazy_top(&mut stack); // materialize so the native filter engages
                        let ptr = match (jit, stack.last(), fcaps.as_deref()) {
                            (Some(j), Some(Value::Array(a)), Some(_))
                                if matches!(&**a, crate::value::ArrayData::Ints(_)) =>
                            {
                                j.filter_kernel(fkidx)
                            }
                            _ => None,
                        };
                        if let Some(ptr) = ptr {
                            let c = fcaps.as_deref().unwrap_or(&[]);
                            let arr = stack.pop().unwrap();
                            if let Value::Array(a) = &arr
                                && let crate::value::ArrayData::Ints(v) = &**a
                            {
                                // SAFETY: as above, over the `Ints` buffer `v` borrowed from `arr`;
                                // `ptr` is only `Some` when `fcaps` was, so `c` is the real caps, never
                                // the `&[]` default.
                                let out = unsafe { crate::jit::run_filter_kernel(ptr, v, c) };
                                stack.push(Value::int_array(out));
                                ip = *after as usize;
                            } else {
                                stack.push(arr);
                            }
                        }
                        // A `Floats` source dispatches the f64 specialization. Captures
                        // marshal through `as_f64`: an `Int` capture is promoted with exactly
                        // the conversion the interpreter performs where the (F64Proof-checked)
                        // predicate uses it, a `Float` passes through, anything else declines
                        // to the bytecode loop. `None` from the runner means the kernel
                        // POISONED — an ordering comparison met a NaN — and the bytecode
                        // fall-through raises the interpreter's exact error at the exact
                        // element.
                        if let (Some(j), Some(Value::Array(a))) = (jit, stack.last())
                            && matches!(&**a, crate::value::ArrayData::Floats(_))
                            && let Some(fptr) = j.filter_kernel_f64(fkidx)
                            && let Some(fc) =
                                fcap_vals.iter().map(|v| v.as_f64()).collect::<Option<Vec<f64>>>()
                        {
                            // Cannot fail: the `stack.last()` pattern two lines up proved the
                            // top exists — the same argument as the Ints arm's pop above.
                            let arr = stack.pop().unwrap();
                            if let Value::Array(a) = &arr
                                && let crate::value::ArrayData::Floats(v) = &**a
                            {
                                // SAFETY: `fptr` is `j.filter_kernel_f64(fkidx)`, `fn(*const f64, *mut
                                // f64, i64, *const f64) -> i64`; `fc` holds `as_f64` of each capture
                                // (one per capture) and `v` is borrowed from `arr`.
                                match unsafe { crate::jit::run_filter_kernel_f64(fptr, v, &fc) } {
                                    Some(out) => {
                                        stack.push(Value::float_array(out));
                                        ip = *after as usize;
                                    }
                                    None => stack.push(arr),
                                }
                            } else {
                                stack.push(arr);
                            }
                        }
                    }
                }
                if L && let Some(b) = budget {
                    if ip == *after as usize {
                        native_done!();
                    } else {
                        b.rewind(jit_mark);
                    }
                } else {
                    native_done!();
                }
            }
            Op::TryJitScan { loop_idx, after } => {
                // ADR 0074: native code counts its own steps; a kernel that falls through to the
                // bytecode below (declined or poisoned) has them taken back, and one that finished
                // is checked for a limit it stopped at.
                let jit_mark = if L && let Some(b) = budget { b.mark() } else { 0 };
                {
                    // Operands `[start, end, init]` plus any capture values sit on the stack, and
                    // are consumed WHETHER OR NOT the native path is taken (`TryJitFused`'s
                    // protocol — the fall-through is a fresh recompile of the whole scan, which
                    // re-evaluates everything itself). Native requires: a kernel compiled, all of
                    // start/end/init `Int`, every capture an `Int` (the same runtime proof every
                    // capturing kernel uses), and the length within the same cap as the reduce
                    // guard — an over-cap scan must take the bytecode path so it errors (or
                    // builds) exactly as `CompInit` does.
                    let rl = &program.scan_loops[*loop_idx as usize];
                    let n_caps = rl.captures.len();
                    let cap_vals =
                        if n_caps > 0 { stack.split_off(stack.len() - n_caps) } else { Vec::new() };
                    // These three cannot fail: `TryJitScan` is emitted at exactly one site
                    // (`compile_scan`'s guard), which pushes `[start, end, init]` immediately
                    // before it — and the capture split above only removed what the same site
                    // pushed above them. Counted in the ADR-0024 budget on that argument.
                    let init_v = stack.pop().unwrap();
                    let end_v = stack.pop().unwrap();
                    let start_v = stack.pop().unwrap();
                    let native: Option<Vec<i64>> = (|| {
                        let ptr = jit?.scan_loop(*loop_idx as usize)?;
                        let (Value::Int(s), Value::Int(e), Value::Int(init)) =
                            (&start_v, &end_v, &init_v)
                        else {
                            return None;
                        };
                        if (*e as i128) - (*s as i128) > 100_000_000 {
                            return None;
                        }
                        let caps = int_scalar_caps(&cap_vals)?;
                        // SAFETY: `ptr` is `j.scan_loop(loop_idx)`, built by `define_scan_loop` as
                        // `fn(i64, i64, i64, *mut i64, *const i64)`; the runner allocates exactly the
                        // `end - start` slots it writes (the span was capped at 100M above), and `caps`
                        // is `int_scalar_caps` of the `cap_vals` split off by `rl.captures.len()`, one
                        // slot per capture.
                        Some(unsafe { crate::jit::run_scan_kernel_range(ptr, *s, *e, *init, &caps) })
                    })();
                    if let Some(out) = native {
                        stack.push(Value::int_array(out));
                        ip = *after as usize;
                    }
                }
                if L && let Some(b) = budget {
                    if ip == *after as usize {
                        native_done!();
                    } else {
                        b.rewind(jit_mark);
                    }
                } else {
                    native_done!();
                }
            }
            Op::TryJitFused { kernel_idx, after } => {
                // ADR 0074: native code counts its own steps; a kernel that falls through to the
                // bytecode below (declined or poisoned) has them taken back, and one that finished
                // is checked for a limit it stopped at.
                let jit_mark = if L && let Some(b) = budget { b.mark() } else { 0 };
                {
                    use crate::bytecode::FusionSink;
                    // The pipeline's source operands sit on the stack (array, or [start,end];
                    // plus init for a Reduce sink). Run the single native loop when they are
                    // all `Int` (range within the 100M cap) and a kernel compiled; otherwise
                    // consume the same operands and fall through to the per-stage chain.
                    let kern = &program.fused_kernels[*kernel_idx as usize];
                    let n = kern.n_operands();
                    let len = stack.len();
                    // Read a tuple-accumulator init (`want` `Int` slots) into a buffer.
                    let result: Option<Value> = jit
                        .and_then(|j| j.fused_kernel(*kernel_idx as usize))
                        .and_then(|ptr| {
                            let ops = &stack[len - n..];
                            if kern.source_is_range {
                                // ops = [start, end] (+ init for Reduce). Cap-check the span.
                                let (Value::Int(s), Value::Int(e)) = (&ops[0], &ops[1]) else {
                                    return None;
                                };
                                if (*e as i128 - *s as i128) > 100_000_000 {
                                    return None;
                                }
                                match &kern.sink {
                                    FusionSink::Reduce { bodies, float: false, .. } if bodies.len() == 1 => {
                                        match &ops[2] {
                                            // SAFETY: `ptr` is `j.fused_kernel(kernel_idx)`; for a range
                                            // source with a scalar non-float `Reduce` sink,
                                            // `define_fused_kernel` builds `fn(i64 start, i64 end, i64
                                            // init) -> i64`, the reduce-loop ABI `call_reduce` names. Only
                                            // integers are passed.
                                            Value::Int(init) => Some(Value::Int(unsafe {
                                                crate::jit::call_reduce(ptr, *s, *e, *init)
                                            })),
                                            _ => None,
                                        }
                                    }
                                    // tuple/record accumulator: ops[2] is its N-Int value.
                                    FusionSink::Reduce { bodies, .. } => {
                                        acc_to_slots(&ops[2], bodies.len()).map(|mut buf| {
                                            // SAFETY: a range source with a tuple `Reduce` sink:
                                            // `define_fused_kernel` builds `fn(i64, i64, *mut i64)`,
                                            // reading and writing `bodies.len()` 8-byte slots, and
                                            // `acc_to_slots` returns exactly that many or `None`.
                                            unsafe {
                                                crate::jit::call_tuple_reduce(ptr, *s, *e, buf.as_mut_ptr())
                                            };
                                            rebuild_acc(&ops[2], buf)
                                        })
                                    }
                                    // count: the kernel ignores the third arg.
                                    // SAFETY: a range source with a `Count` sink: `fn(i64, i64, i64) ->
                                    // i64`, the third argument ignored. Only integers are passed.
                                    FusionSink::Count => Some(Value::Int(unsafe {
                                        crate::jit::call_reduce(ptr, *s, *e, 0)
                                    })),
                                    FusionSink::Collect => None,
                                }
                            } else if let Value::Array(a) = &ops[0]
                                && let crate::value::ArrayData::Ints(v) = &**a
                            {
                                match &kern.sink {
                                    // SAFETY: an array source with a `Collect` sink:
                                    // `define_fused_kernel` builds `fn(*const i64 src, *mut i64 dst,
                                    // i64 len) -> i64`; the runner sizes `dst` to `v.len()`, the most a
                                    // pipeline can keep, and `v` is borrowed from the operand still on
                                    // the stack.
                                    FusionSink::Collect => Some(Value::int_array(unsafe {
                                        crate::jit::run_fused_collect(ptr, v)
                                    })),
                                    // SAFETY: an array source with a `Count` sink: `fn(*const i64, i64,
                                    // i64) -> i64`, given `v` (borrowed from the stack operand) and its
                                    // own length.
                                    FusionSink::Count => Some(Value::Int(unsafe {
                                        crate::jit::run_fused_count(ptr, v)
                                    })),
                                    FusionSink::Reduce { bodies, float: false, .. } if bodies.len() == 1 => {
                                        match &ops[1] {
                                            // SAFETY: an array source with a scalar non-float `Reduce`
                                            // sink: `fn(*const i64, i64, i64) -> i64`, given `v` and its
                                            // own length.
                                            Value::Int(init) => Some(Value::Int(unsafe {
                                                crate::jit::run_fused_reduce(ptr, v, *init)
                                            })),
                                            _ => None,
                                        }
                                    }
                                    // A FLOAT accumulator over an Int array — `xs.reduce(0.0, (acc,
                                    // x) => acc + x)`, the natural spelling of a running sum — ran
                                    // the bytecode loop at 1.0x while every other fold fused (field
                                    // build, 1.46d): the f64 kernel reads f64 elements. Its
                                    // Int-source twin reads i64 and promotes where the body does.
                                    FusionSink::Reduce { bodies, float: true, .. } if bodies.len() == 1 => {
                                        match (&ops[1], jit.and_then(|j| j.fused_kernel_int_src(*kernel_idx as usize))) {
                                            // SAFETY: `p` is `j.fused_kernel_int_src(kernel_idx)`, the
                                            // Int-source twin of a float scalar fold, `fn(*const i64, i64,
                                            // f64) -> f64`; `v` is an `Ints` buffer with its own length.
                                            (Value::Float(init), Some(p)) => Some(Value::Float(unsafe {
                                                crate::jit::run_fused_reduce_f64_from_ints(p, v, *init)
                                            })),
                                            _ => None,
                                        }
                                    }
                                    // tuple/record accumulator: ops[1] is its N-Int value.
                                    FusionSink::Reduce { bodies, .. } => {
                                        acc_to_slots(&ops[1], bodies.len()).map(|mut buf| {
                                            // SAFETY: an array source with a tuple `Reduce` sink:
                                            // `fn(*const i64, i64, *mut i64)` over `bodies.len()` slots,
                                            // which `acc_to_slots` returns exactly (a float-flagged sink
                                            // has an all-`Float` literal init, which `acc_to_slots`
                                            // declines, so this is the i64 build).
                                            unsafe {
                                                crate::jit::run_fused_tuple_reduce(ptr, v, buf.as_mut_ptr())
                                            };
                                            rebuild_acc(&ops[1], buf)
                                        })
                                    }
                                }
                            } else if let Value::Array(a) = &ops[0]
                                && let crate::value::ArrayData::Floats(v) = &**a
                            {
                                // An `f64` reduce over a `Float` array: scalar (1 body, `Float`
                                // init → `run_fused_reduce_f64`) or tuple (N bodies, all-`Float`
                                // accumulator marshalled as bit patterns → `run_fused_tuple_reduce`,
                                // the same `*mut i64` runner the kernel reads/writes as f64).
                                match &kern.sink {
                                    FusionSink::Reduce { bodies, float: true, .. } if bodies.len() == 1 => {
                                        match &ops[1] {
                                            // SAFETY: a `Floats` source with a scalar float `Reduce` sink:
                                            // `define_fused_kernel` built `fn(*const f64, i64, f64) ->
                                            // f64`; `v` is borrowed with its own length.
                                            Value::Float(init) => Some(Value::Float(unsafe {
                                                crate::jit::run_fused_reduce_f64(ptr, v, *init)
                                            })),
                                            _ => None,
                                        }
                                    }
                                    FusionSink::Reduce { bodies, float: true, .. } => {
                                        acc_to_slots_f64(&ops[1], bodies.len()).map(|mut buf| {
                                            // SAFETY: a `Floats` source with a float tuple sink:
                                            // `fn(*const f64, i64, *mut i64)` over `bodies.len()` `f64`
                                            // slots (stored as bits), which `acc_to_slots_f64` returns
                                            // exactly.
                                            unsafe {
                                                crate::jit::run_fused_tuple_reduce_f64(ptr, v, buf.as_mut_ptr())
                                            };
                                            rebuild_acc_f64(&ops[1], buf)
                                        })
                                    }
                                    _ => None,
                                }
                            } else {
                                None
                            }
                        });
                    stack.truncate(len - n);
                    if let Some(v) = result {
                        stack.push(v);
                        ip = *after as usize;
                    }
                }
                if L && let Some(b) = budget {
                    if ip == *after as usize {
                        native_done!();
                    } else {
                        b.rewind(jit_mark);
                    }
                } else {
                    native_done!();
                }
            }
            Op::TryJitNestedReduce { inner_loop_idx, after } => {
                // ADR 0074: native code counts its own steps; a kernel that falls through to the
                // bytecode below (declined or poisoned) has them taken back, and one that finished
                // is checked for a limit it stopped at.
                let jit_mark = if L && let Some(b) = budget { b.mark() } else { 0 };
                {
                    // Stack top: [os, oe, is, ie, init]; BELOW them sit the `K` loop-invariant array
                    // bases `[arr_1 .. arr_K]` the inner reduce indexes (pushed in `captures` order —
                    // empty for the scalar-only shape). Run the outer range in PARALLEL over the native
                    // inner captured-reduce kernel (one call per `i`, order-preserving collect —
                    // deterministic and identical to the serial outer map) when a kernel exists, the
                    // five range/init operands are `Int`, both spans are within the 100M cap, the inner
                    // is the single-body i64 shape (exactly one Scalar cap = the outer binder `i`, plus
                    // zero or more ArrayI64 bases), every array cap is a packed `Ints`, and the HOISTED
                    // bounds pre-check passes. Otherwise pop everything and fall through to the ordinary
                    // map-of-reduce (the oracle path), which raises any exact OOB error.
                    use crate::bytecode::{CaptureKind, IndexBound};
                    use crate::value::ArrayData;
                    let inner = &program.reduce_loops[*inner_loop_idx as usize];
                    let n_scalar =
                        inner.captures.iter().filter(|c| c.kind == CaptureKind::Scalar).count();
                    let n_arrays =
                        inner.captures.iter().filter(|c| c.kind == CaptureKind::ArrayI64).count();
                    let scalar_pos = inner.captures.iter().position(|c| c.kind == CaptureKind::Scalar);
                    // Only Scalar + ArrayI64 caps (no ArrayF64 / other): the counts must exhaust the
                    // list. A single Scalar (the outer `i`) drives `scalar_pos`.
                    let ok_shape = !inner.float
                        && inner.bodies.len() == 1
                        && n_scalar == 1
                        && n_scalar + n_arrays == inner.captures.len()
                        && scalar_pos.is_some();
                    let len = stack.len();
                    let result: Option<Value> = if ok_shape && len >= 5 + n_arrays {
                        jit.and_then(|j| j.reduce_loop(*inner_loop_idx as usize)).and_then(|ptr| {
                            let ops = &stack[len - 5..];
                            let (
                                Value::Int(os),
                                Value::Int(oe),
                                Value::Int(is),
                                Value::Int(ie),
                                Value::Int(init),
                            ) = (&ops[0], &ops[1], &ops[2], &ops[3], &ops[4])
                            else {
                                return None;
                            };
                            let (os, oe, is, ie, init) = (*os, *oe, *is, *ie, *init);
                            // The inner bounds are AFFINE in the outer index: `start(i) = sc*i + is`,
                            // `end(i) = ec*i + ie`, where the `is`/`ie` operands are the BASES. Both
                            // coeffs `0` ⇒ the rectangular case ⇒ the bounds are `is`/`ie` for every
                            // `i`, exactly as before. Affine ⇒ MONOTONE in `i`, so the extremes over
                            // the iterated `i` sit at the two endpoints — which is what keeps these
                            // obligations checkable ONCE, here, instead of per worker.
                            let (sc, ec) = (inner.inner_start_coeff, inner.inner_end_coeff);
                            // Match the fallback's cap: an over-cap outer range ERRORs in the
                            // fallback, so declining here keeps the two paths identical.
                            if (oe as i128 - os as i128) > 100_000_000 {
                                return None;
                            }
                            // Union `[inner_lo, inner_hi)` of every per-`i` inner range.
                            let (mut inner_lo, mut inner_hi) = (0i128, 0i128);
                            if oe > os {
                                let (i_lo, i_hi) = (os as i128, oe as i128 - 1);
                                let start_at = |i: i128| (sc as i128) * i + (is as i128);
                                let end_at = |i: i128| (ec as i128) * i + (ie as i128);
                                let (sa, sb) = (start_at(i_lo), start_at(i_hi));
                                let (ea, eb) = (end_at(i_lo), end_at(i_hi));
                                // Every per-`i` bound must fit `i64`: the workers compute them in i64,
                                // where an overflow would WRAP (diverging from the fallback, which
                                // evaluates `i + 1` on the bytecode loop). Declining keeps them equal.
                                let fits = |v: i128| v >= i64::MIN as i128 && v <= i64::MAX as i128;
                                if !fits(sa) || !fits(sb) || !fits(ea) || !fits(eb) {
                                    return None;
                                }
                                // The per-`i` SPAN is affine in `i` as well, so its maximum is at an
                                // endpoint. Every span must be within the 100M cap — an over-cap span
                                // at ANY `i` would ERROR in the fallback at that `i`.
                                if (ea - sa).max(eb - sb) > 100_000_000 {
                                    return None;
                                }
                                inner_lo = sa.min(sb);
                                inner_hi = ea.max(eb);
                            }
                            // Resolve the `K` array bases (below the five scalars, in `captures` order)
                            // into the caps `template`; the scalar slot stays a placeholder each worker
                            // overwrites with its own `i`. `keepalive` holds the array `Rc`s alive
                            // across the parallel region (the base pointers alias into their buffers).
                            let arr_vals = &stack[len - 5 - n_arrays..len - 5];
                            let scalar_pos = scalar_pos.unwrap();
                            let n_caps = inner.captures.len();
                            let mut template = vec![0i64; n_caps];
                            let mut lens = vec![0i64; n_caps]; // array len per slot, 0 for the scalar
                            let mut keepalive: Vec<Value> = Vec::new();
                            let mut arr_iter = arr_vals.iter();
                            for (pos, cap) in inner.captures.iter().enumerate() {
                                match cap.kind {
                                    CaptureKind::Scalar => {} // filled per-worker with `i`
                                    CaptureKind::ArrayI64 => {
                                        let val = arr_iter.next()?;
                                        let Value::Array(a) = val else { return None };
                                        let ArrayData::Ints(v) = &**a else { return None };
                                        template[pos] = v.as_ptr() as i64;
                                        lens[pos] = v.len() as i64;
                                        keepalive.push(val.clone());
                                    }
                                    // `ScalarValue` is map-only and `ArrayF64` is the f64 reduce
                                    // variant this parallel path doesn't build — neither can appear on
                                    // an eligible inner reduce; decline rather than assume.
                                    CaptureKind::ArrayF64 | CaptureKind::ScalarValue => return None,
                                }
                            }
                            // Bounds pre-check (ONCE, before the parallel region): a counter-indexed
                            // array must cover the whole inner range of EVERY worker. The per-`i`
                            // ranges now differ (the triangular case), so the obligation is on their
                            // UNION: `[min_i start(i), max_i end(i)) ⊆ [0, len)`. That union is a
                            // conservative superset — it ignores that an EMPTY per-`i` range loads
                            // nothing — so it can only ever decline a safe shape to the serial path,
                            // never admit an out-of-bounds load. The triangular `range(i+1, n)` over
                            // `i in [0,n)` gives `[1, n) ⊆ [0, n)`: it passes. A scalar(`i`)-indexed
                            // array needs EVERY outer `i` valid, i.e. `[os,oe) ⊆ [0,len)` — exactly
                            // the serial per-`i` check `0 <= i < len` taken over all i in `[os,oe)`.
                            // Any negative or over-range → decline (fall back to the exact-erroring
                            // serial map-of-reduce, which Python-wraps a negative index or raises the
                            // precise OOB error).
                            for bnd in &inner.index_bounds {
                                match *bnd {
                                    IndexBound::Counter { array } => {
                                        if oe > os
                                            && (inner_lo < 0 || inner_hi > lens[array as usize] as i128)
                                        {
                                            return None;
                                        }
                                    }
                                    IndexBound::Scalar { array, .. } => {
                                        if os < 0 || oe > lens[array as usize] {
                                            return None;
                                        }
                                    }
                                    // #31's parallel nested reduce is driven by the i64 collector, which
                                    // never emits an affine obligation; and its outer binder sweeps the
                                    // scalar cap, so an affine bound's endpoints would have to be
                                    // re-proved per outer index. Decline until that is designed.
                                    IndexBound::Affine { .. } => return None,
                                }
                            }
                            // SAFETY: `ok_shape` (non-float, one body, exactly one `Scalar` cap plus
                            // `ArrayI64` caps) means `define_reduce_loop` built the captured i64 scalar
                            // kernel `fn(i64, i64, i64, *const i64) -> i64` with no poison param.
                            // `template` has one slot per capture, `scalar_pos` is the `Scalar` cap's
                            // index within it, and `keepalive` (plus the arrays still on the stack)
                            // keeps every base pointer valid. The checks above prove every per-`i`
                            // bound fits `i64`, the union of the inner ranges lies inside each
                            // counter-indexed array, `[os, oe)` lies inside each scalar-indexed one,
                            // and decline any `Affine` bound.
                            let results = unsafe {
                                crate::jit::run_nested_reduce_arrays(
                                    ptr, os, oe, is, ie, sc, ec, init, &template, scalar_pos,
                                )
                            };
                            drop(keepalive); // arrays no longer aliased (results is owned) — release
                            Some(Value::int_array(results))
                        })
                    } else {
                        None
                    };
                    stack.truncate(len - 5 - n_arrays);
                    if let Some(v) = result {
                        stack.push(v);
                        ip = *after as usize;
                    }
                }
                if L && let Some(b) = budget {
                    if ip == *after as usize {
                        native_done!();
                    } else {
                        b.rewind(jit_mark);
                    }
                } else {
                    native_done!();
                }
            }
            Op::CompInitRange => {
                // Pop [start, end], validate as integers (matching `range`), and
                // iterate lazily — no array. Validate start first (arg order).
                let end_v = stack.pop().unwrap();
                let start_v = stack.pop().unwrap();
                let start = crate::interp::as_int(&start_v, "range", line, col)?;
                let end = crate::interp::as_int(&end_v, "range", line, col)?;
                let len = (end as i128) - (start as i128);
                if len > 100_000_000 {
                    return Err(HelixError::new(
                        format!("`range` would build {} elements, which is too large", len.max(0)),
                        line,
                        col,
                    )
                    .hint("ranges are materialized eagerly — keep them under 100 million elements."));
                }
                iters.push(CompIter {
                    source: CompSource::Range { cur: start, end, lim: end.min(start.saturating_add(STAGE_CHUNK as i64)) },
                    cur_val: Value::Unit,
                    builder: crate::value::ColumnBuilder::default(),
                });
            }
            Op::CompNext(binder, end_target, keep_cur) => {
                let li = iters.len() - 1;
                // The element test is against `lim`, the end of the stage's current chunk of
                // `STAGE_CHUNK` elements. Past it — at each chunk's end and at the stage's —
                // the stage looks at the wire (ADR 0074): a stage runs its body without
                // entering a function, so no call would see it, and a stage nested in another
                // ends often enough that its end is where a short one looks.
                let next = match &mut iters[li].source {
                    CompSource::Array { arr, idx, lim } => {
                        if *idx < *lim {
                            let el = arr.get(*idx);
                            *idx += 1;
                            Some(el)
                        } else if *idx < arr.len() {
                            next_chunk_array(arr, idx, lim, ceiling, line, col)?
                        } else {
                            if ceiling.load(Relaxed) == 0 {
                                return Err(crate::limits::past_ceiling(line, col));
                            }
                            None
                        }
                    }
                    CompSource::Range { cur, end, lim } => {
                        if *cur < *lim {
                            let el = Value::Int(*cur);
                            *cur += 1;
                            Some(el)
                        } else if *cur < *end {
                            next_chunk_range(cur, *end, lim, ceiling, line, col)?
                        } else {
                            if ceiling.load(Relaxed) == 0 {
                                return Err(crate::limits::past_ceiling(line, col));
                            }
                            None
                        }
                    }
                };
                match next {
                    Some(el) => {
                        take_step!();
                        // `cur_val` is read only by `CompFilterPush`, so only filter/where
                        // (`keep_cur`) pay the clone; map/reduce/scan/any/all skip it.
                        if *keep_cur {
                            iters[li].cur_val = el.clone();
                        }
                        let base = frame_base;
                        locals[base + *binder as usize] = el;
                    }
                    None => ip = *end_target as usize,
                }
            }
            Op::CompMapPush => {
                let v = stack.pop().unwrap();
                if let Err(lim) = iters.last_mut().unwrap().builder.push(v) {
                    return Err(materialize_refused(lim, line, col));
                }
            }
            Op::CompFilterPush(kind) => {
                let keep = stack.pop().unwrap();
                let it = iters.last_mut().unwrap();
                match keep {
                    Value::Bool(true) => {
                        // `cur_val` is dead after this (the next `CompNext` overwrites it),
                        // so move it out — no refcount bump — leaving the `Unit` placeholder.
                        let el = std::mem::replace(&mut it.cur_val, Value::Unit);
                        if let Err(lim) = it.builder.push(el) {
                            return Err(materialize_refused(lim, line, col));
                        }
                    }
                    Value::Bool(false) => {}
                    other => {
                        return Err(HelixError::new(
                            format!(
                                "`{}` expects a yes/no test, but the expression produced {}",
                                kind.method_name(),
                                crate::value::with_article(other.type_name())
                            ),
                            line,
                            col,
                        )
                        .hint("write a comparison, e.g. `xs.filter(it > 50)`."))
                    }
                }
            }
            Op::CompEnd => {
                let it = iters.pop().unwrap();
                stack.push(it.builder.finish());
            }
            Op::CompEndDiscard => {
                iters.pop();
            }
            Op::MapValuesInit(with_keys) => {
                let Some(recv) = stack.pop() else {
                    return Err(HelixError::new("internal: `map_values` found no receiver", line, col));
                };
                match crate::interp::map_values_elements(&recv, *with_keys) {
                    Some(elements) => stack.push(Value::array(elements)),
                    None if matches!(recv, Value::Missing) => stack.push(Value::Missing),
                    None => return Err(crate::interp::not_an_array(&recv, "map_values", line, col)),
                }
            }
            Op::MapValuesFinish => {
                let (Some(recv), Some(mapped)) = (stack.pop(), stack.pop()) else {
                    return Err(HelixError::new("internal: `map_values` found no result", line, col));
                };
                stack.push(match mapped {
                    Value::Array(a) => {
                        crate::interp::map_values_rebuild(&recv, a.to_values().into_owned())
                    }
                    // `missing`, propagated by the loop's own landing.
                    other => other,
                });
            }
            Op::CompFindTest { want, idx_slot, short_target } => {
                // ADR 0024: this `unwrap` cannot fire. `CompFindTest` is emitted at
                // exactly one site — `compile_position`, immediately after
                // `compile_expr(body)` — and compiling an expression always leaves
                // exactly one value on the stack. Identical to `CompBoolTest` below,
                // which is emitted the same way for the same reason.
                let v = stack.pop().unwrap();
                let base = frame_base;
                // The index BEFORE the bump is the one that matched.
                let i = match &locals[base + *idx_slot as usize] {
                    Value::Int(n) => *n,
                    // Unreachable: the slot is initialized to `Int(0)` and only ever
                    // written here. Treated as "no match yet" rather than panicking.
                    _ => 0,
                };
                if matches!(v, Value::Bool(b) if b == *want) {
                    ip = *short_target as usize;
                } else {
                    locals[base + *idx_slot as usize] = Value::Int(i + 1);
                }
            }
            Op::CompBoolTest(is_all, sm_slot, short_target) => {
                let v = stack.pop().unwrap();
                match v {
                    Value::Bool(bv) => {
                        // `all` short-circuits on false; `any` on true.
                        if (*is_all && !bv) || (!*is_all && bv) {
                            ip = *short_target as usize;
                        }
                    }
                    Value::Missing => {
                        let base = frame_base;
                        locals[base + *sm_slot as usize] = Value::Bool(true);
                    }
                    other => {
                        return Err(HelixError::new(
                            format!(
                                "`{}` expects a yes/no test, but the expression produced {}",
                                if *is_all { "all" } else { "any" },
                                crate::value::with_article(other.type_name())
                            ),
                            line,
                            col,
                        )
                        .hint("write a comparison, e.g. `xs.any(it > 0)`."))
                    }
                }
            }
            Op::Raise(d) => {
                return Err(HelixError::new((*d.msg).clone(), line, col).hint((*d.hint).clone()));
            }
            Op::TryBegin(catch_ip) => {
                handlers.push(Handler {
                    stack_len: stack.len(),
                    frame_depth: frames.len(),
                    locals_len: locals.len(),
                    iters_len: iters.len(),
                    catch_ip: *catch_ip as usize,
                });
            }
            Op::TryOk(end_ip) => {
                // Body finished normally: drop the handler, wrap the value in the
                // ok-record, and jump past the catch.
                handlers.pop();
                let v = stack.pop().unwrap();
                stack.push(crate::interp::try_ok(v));
                ip = *end_ip as usize;
            }
            Op::TryErr => {
                // Reached via an unwind, which pushed the error message: wrap it in
                // the err-record. (The handler was already popped during the unwind.)
                // The unwind pushed the message, then the help (or `missing`).
                let help = match stack.pop() {
                    Some(Value::Str(s)) => Some((*s).clone()),
                    _ => None,
                };
                let msg = match stack.pop().unwrap() {
                    Value::Str(s) => (*s).clone(),
                    other => other.to_string(),
                };
                stack.push(crate::interp::try_err(msg, help));
            }
            Op::WithinBegin(catch_ip) => {
                // The compiler emits `WithinBegin` only after pushing the limits and then the
                // function (the `"within"` arm in `bytecode.rs`), and `WithinOk` only after the
                // call's value: the pops below cannot find the stack empty.
                let f = stack.pop().unwrap();
                let limits = stack.pop().unwrap();
                let (steps, ms) = crate::limits::parse_within(&limits, line, col)?;
                if !matches!(f, Value::VmFunc { .. } | Value::Closure(_)) {
                    return Err(crate::limits::within_not_function(&f, line, col));
                }
                // A program that names `within` is compiled to count (`run`): only a caller
                // that runs bytecode some other way reaches an uncounted loop here.
                let Some(b) = budget.filter(|_| L) else {
                    return Err(crate::limits::within_unmetered(line, col));
                };
                let scope = b.push_scope(steps, ms);
                withins.push((handlers.len(), scope));
                handlers.push(Handler {
                    stack_len: stack.len(),
                    frame_depth: frames.len(),
                    locals_len: locals.len(),
                    iters_len: iters.len(),
                    catch_ip: *catch_ip as usize,
                });
                stack.push(f);
            }
            Op::WithinOk(end_ip) => {
                handlers.pop();
                if let Some((_, scope)) = withins.pop()
                    && let Some(b) = budget
                {
                    b.truncate_scopes(scope);
                }
                let v = stack.pop().unwrap();
                stack.push(crate::interp::try_ok(v));
                ip = *end_ip as usize;
            }
            Op::Pop => {
                stack.pop();
            }
        }
        }
        }
        })();
        // ADR 0074: a tripped limit is caught by nothing but the `within` whose limit it is
        // (none, for the run's own): every `try` and every other `within` it passes is
        // unwound, as an uncaught error unwinds them. An error raised while the limit stood
        // (native code's result, never used) is the limit's.
        // A tripped wire is caught by nothing at all: the run is over, whatever the error that
        // noticed it.
        if step.is_err()
            && let Some(e) = wire.error()
        {
            return Err(e);
        }
        let step = match (L, budget, step) {
            (true, Some(b), r) if b.tripped() => {
                let _ = r;
                let scope = b.tripped_scope().unwrap_or(0);
                let Some(k) = withins.iter().rposition(|w| w.1 == scope) else {
                    return Err(b.trip_error());
                };
                let e = b.trip_error();
                // Its handler on top, for the pop below.
                handlers.truncate(withins[k].0 + 1);
                withins.truncate(k + 1);
                Err(e)
            }
            (_, _, r) => r,
        };
        // An error caught by a `within`'s handler closes that scope (and with it any trip of
        // it: that is the `within`'s to answer, which it does at `TryErr`).
        if L
            && step.is_err()
            && let Some(b) = budget
            && let Some(&(h, scope)) = withins.last()
            && h + 1 == handlers.len()
        {
            withins.pop();
            b.truncate_scopes(scope);
        }
        match step {
            // The program ran off the end of `main`.
            Ok(()) => break,
            Err(e) => match handlers.pop() {
                // Caught by the nearest active `try`: unwind every VM stack to the
                // depths recorded at `TryBegin`, resume at its catch handler with the
                // error message on the operand stack (consumed by `Op::TryErr`).
                Some(h) => {
                    stack.truncate(h.stack_len);
                    frames.truncate(h.frame_depth);
                    locals.truncate(h.locals_len);
                    iters.truncate(h.iters_len);
                    let tf = frames.len() - 1;
                    frames[tf].ip = h.catch_ip;
                    stack.push(Value::Str(std::rc::Rc::new(e.message)));
                    stack.push(match e.hint {
                        Some(h) => Value::Str(std::rc::Rc::new(h)),
                        None => Value::Missing,
                    });
                }
                // No active `try`: propagate out of the VM as a real error.
                None => return Err(e),
            },
        }
    }

    Ok(stack)
}


#[cfg(test)]
mod tests;

/// A call short of its parameters, or over them: pad from the callee's trailing defaults —
/// on the stack, where the arguments already sit — or refuse. COLD on purpose: the
/// equal-count case is decided by the one comparison at each call site, exactly as before
/// defaults existed, so the hot path carries no `Result`, no call and no borrow. Measured:
/// routing the equal case through a `Result`-returning helper cost a tail-call loop 5-9%
/// (184 -> 193-201 ms over 3M calls, HELIX_NOJIT=1); this shape costs it nothing. The
/// name is a closure because it is an indexed load the refusal needs and the call does not.
#[cold]
#[inline(never)]
fn settle_short<'a>(
    stack: &mut Vec<Value>,
    n_params: usize,
    defaults: &[Value],
    nargs: usize,
    name: impl FnOnce() -> &'a str,
    line: usize,
    col: usize,
) -> Result<usize, HelixError> {
    let min = n_params - defaults.len();
    if nargs < n_params && nargs >= min {
        stack.extend(defaults[nargs - min..].iter().cloned());
        return Ok(n_params);
    }
    Err(crate::interp::arity_err(name(), min, n_params, nargs, line, col))
}
