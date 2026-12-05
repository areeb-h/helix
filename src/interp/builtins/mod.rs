//! The built-in function dispatch (`print`, math, `range`, `dna`, `tensor`,
//! `read_csv`/`read_parquet`/`read_fasta`, `write_parquet`, …) — an `impl Interp`
//! method, split out from the core evaluator. The numeric/shape helper free
//! functions it uses (`broadcast_unary`, `apply_float_fn`, `int_range`, …) stay in
//! the parent module and are reached via `use super::*`.

use super::*;

/// How many assertions this process has executed, counted at the one dispatch point the
/// tree-walker and the VM share. `helix test` reads it to fail a test file that ran to
/// completion without asserting anything — a file whose checks all sit inside `test_*`
/// functions nobody calls used to report `ok`, which is the worst possible answer from a
/// test runner. Not reset by `helix run`; `cli_test` resets it per file.
pub static ASSERTIONS_RUN: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

impl super::Interp {
    pub(crate) fn call_builtin(
        &mut self,
        name: &str,
        args: Vec<Value>,
        line: usize,
        col: usize,
    ) -> Result<Value, HelixError> {
        // The black box (ADR 0063 D2, `src/tape.rs`): while an app records, an impure builtin's
        // result goes on the tape; while it replays, the tape answers and the builtin does not
        // run at all — so a replay reads, writes and sends nothing, and needs no authority.
        if crate::tape::wants(name) {
            let taped = args.clone();
            let c = crate::tape::Call { label: name, recv: None, args: &taped };
            return crate::tape::through(c, line, col, || self.call_builtin_arm(name, args, line, col));
        }
        let out = self.call_builtin_arm(name, args, line, col)?;
        // The folding sandbox pays for what a builtin PRODUCES as well as what it is
        // handed (ADR 0050): `to_array(range(0, n))` costs `n`, so no attempt holds more
        // than its budget. A field read, nothing on an engine's path.
        if self.fold_mode && !crate::fold::charge(crate::fold::value_size(&out)) {
            return Err(crate::fold::abort_err(line, col));
        }
        Ok(out)
    }

    fn call_builtin_arm(
        &mut self,
        name: &str,
        args: Vec<Value>,
        line: usize,
        col: usize,
    ) -> Result<Value, HelixError> {
        // Capability gate (ADR 0021): authority-bearing builtins (fs/net) consult the
        // process authority first. A no-op under the default `Off` mode and for `pure`
        // builtins; logs (audit) or denies (enforce) an ungranted access otherwise.
        crate::capability::gate(name, &args, line, col)?;
        // The folding sandbox (ADR 0050): an impure builtin — output, time, sleep, any
        // reader or writer, an assertion — abandons the fold before it runs; a pure one
        // costs a unit, plus one per element of an array it is handed. `raise` is the one
        // impure-flagged builtin a fold runs: it is the program's own refusal, the thing a
        // fold exists to surface early.
        if self.fold_mode {
            // `source_path` answers from where its call is written in the file that is
            // running — context, not a value — so it is refused as well. A frame is never
            // built: it has no literal, and the frame engine's machinery (its thread pool)
            // is not for a load-time evaluation.
            if (crate::registry::is_impure_builtin(name) && name != "raise")
                || matches!(name, "source_path" | "dataframe" | "to_dataframe")
                || !crate::fold::charge(1)
            {
                return Err(crate::fold::abort_err(line, col));
            }
            for a in &args {
                if let Value::Array(x) = a
                    && !crate::fold::charge(x.len() as u64)
                {
                    return Err(crate::fold::abort_err(line, col));
                }
            }
        }
        // Counted before the arm runs, so a FAILING assertion counts too: the file fails
        // on the raise, and "asserted nothing" must not also be reported about it.
        if matches!(name, "assert" | "assert_eq" | "assert_close" | "assert_error") {
            ASSERTIONS_RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        // ONE routing decision, straight to the arm: this match is the
        // original one-file dispatch's decision structure — each arm is an
        // #[inline] function in its topical module, so the organized layout
        // costs nothing (dispatch benchmark: old-vs-new at parity).
        match name {
            "print" => return output::a_print(args, line, col),
            "emit" => return output::a_emit(name, args, line, col),
            "write" => return output::a_write(name, args, line, col),
            "elog" => return output::a_elog(name, args, line, col),
            "read_int" => return output::a_read_int(name, args, line, col),
            "sleep" => return output::a_sleep(name, args, line, col),
            "assert" => return output::a_assert(args, line, col),
            "raise" => return output::a_raise(args, line, col),
            "source_path" => return output::a_source_path(name, args, line, col),
            "assert_eq" => return output::a_assert_eq(name, args, line, col),
            "assert_close" => return output::a_assert_close(args, line, col),
            "assert_error" => return output::a_assert_error(name, args, line, col),
            "clock_monotonic" => return output::a_clock_monotonic(name, args, line, col),
            "now" => return output::a_now(name, args, line, col),
            "run" => return crate::subprocess::run(&args, line, col),
            "type_of" => return output::a_type_of(name, args, line, col),
            "has_feature" => return output::a_has_feature(name, args, line, col),
            "range" => return corefns::a_range(args, line, col),
            "chr" => return corefns::a_chr(name, args, line, col),
            "ord" => return corefns::a_ord(name, args, line, col),
            "to_float" => return corefns::a_to_float(name, args, line, col),
            "dict" => return corefns::a_dict(args, line, col),
            "to_int" => return corefns::a_to_int(name, args, line, col),
            "random" => return mathfns::a_random(args, line, col),
            "randn" => return mathfns::a_randn(args, line, col),
            "random_int" => return mathfns::a_random_int(args, line, col),
            "sqrt" | "cbrt" | "exp" | "ln" | "log10" | "log2" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" | "tanh" | "degrees" | "radians" | "erf" | "normal_cdf" | "normal_pdf" | "relu" | "sigmoid" => return mathfns::a_sqrt(name, args, line, col),
            "floor" | "ceil" | "trunc" => return mathfns::a_floor(name, args, line, col),
            "round" => return mathfns::a_round(args, line, col),
            "abs" => return mathfns::a_abs(name, args, line, col),
            "sign" => return mathfns::a_sign(name, args, line, col),
            "is_nan" => return mathfns::a_is_nan(name, args, line, col),
            "is_finite" => return mathfns::a_is_finite(name, args, line, col),
            "is_infinite" => return mathfns::a_is_infinite(name, args, line, col),
            "log" => return mathfns::a_log(name, args, line, col),
            "atan2" => return mathfns::a_atan2(name, args, line, col),
            "hypot" => return mathfns::a_hypot(name, args, line, col),
            "gcd" => return mathfns::a_gcd(name, args, line, col),
            "primes" => return mathfns::a_primes(name, args, line, col),
            "isqrt" => return mathfns::a_isqrt(name, args, line, col),
            "rational" => return mathfns::a_rational(name, args, line, col),
            "numerator" | "denominator" => return mathfns::a_numerator(name, args, line, col),
            "lll" => return mathfns::a_lll(args, line, col),
            "lll_exact" => return mathfns::a_lll_exact(args, line, col),
            "min" | "max" => return mathfns::a_min(name, args, line, col),
            "clamp" => return mathfns::a_clamp(name, args, line, col),
            "correlation" => return stats::a_correlation(name, args, line, col),
            "t_test" => return stats::a_t_test(name, args, line, col),
            "linear_regression" => return stats::a_linear_regression(name, args, line, col),
            "multiple_regression" => return stats::a_multiple_regression(name, args, line, col),
            "least_squares" => return stats::a_least_squares(name, args, line, col),
            "mse" | "rmse" | "mae" | "r2_score" => return stats::a_mse(name, args, line, col),
            "aic" | "bic" => return stats::a_aic(name, args, line, col),
            "accuracy" => return stats::a_accuracy(name, args, line, col),
            "precision" | "recall" | "f1_score" => return stats::a_precision(name, args, line, col),
            "confusion_matrix" => return stats::a_confusion_matrix(name, args, line, col),
            "variable" => return autodiff_fns::a_variable(name, args, line, col),
            "value_of" => return autodiff_fns::a_value_of(name, args, line, col),
            "gradient" => return autodiff_fns::a_gradient(name, args, line, col),
            "to_array" => return tensors::a_to_array(name, args, line, col),
            "to_tensor" => return tensors::a_to_tensor(name, args, line, col),
            "tensor" => return tensors::a_tensor(name, args, line, col),
            "zeros" | "ones" => return tensors::a_zeros(name, args, line, col),
            "eye" => return tensors::a_eye(name, args, line, col),
            "argmax" | "argmin" => return tensors::a_argmax(name, args, line, col),
            "linspace" => return tensors::a_linspace(name, args, line, col),
            "to_dataframe" => return frames::a_to_dataframe(name, args, line, col),
            "dataframe" => return frames::a_dataframe(name, args, line, col),
            "sha256" => return encoding::a_sha256(name, args, line, col),
            "hmac_sha256" => return encoding::a_hmac_sha256(name, args, line, col),
            "html_escape" => return encoding::a_html_escape(name, args, line, col),
            "view_html" | "view_diff" | "view_classes" | "utility_css" => return a_view(name, args, line, col),
            "dev_generation" => return crate::devwatch::dev_generation(&args, line, col),
            "open_window" => return crate::desktop::open_window(&args, line, col),
            "app_window" => return crate::desktop::app_window(&args, line, col),
            "session_tape" => return crate::tape::session_tape(&args, line, col),
            "built_app" => return crate::desktop::built_app(&args, line, col),
            "host_link" => return crate::localnet::host_link(&args, line, col),
            "url_encode" => return encoding::a_url_encode(args, line, col),
            "url_decode" => return encoding::a_url_decode(name, args, line, col),
            "url_decode_lenient" => return encoding::a_url_decode_lenient(name, args, line, col),
            "base64_encode" => return encoding::a_base64_encode(name, args, line, col),
            "base64_decode" => return encoding::a_base64_decode(name, args, line, col),
            "hex_encode" => return encoding::a_hex_encode(name, args, line, col),
            "hex_decode" => return encoding::a_hex_decode(name, args, line, col),
            "aes_keygen" => return encoding::a_aes_keygen(name, args, line, col),
            "aes_encrypt" => return encoding::a_aes_encrypt(name, args, line, col),
            "aes_decrypt" => return encoding::a_aes_decrypt(name, args, line, col),
            "ed25519_keygen" => return encoding::a_ed25519_keygen(name, args, line, col),
            "ed25519_sign" => return encoding::a_ed25519_sign(name, args, line, col),
            "ed25519_verify" => return encoding::a_ed25519_verify(name, args, line, col),
            "read_csv" => return io::a_read_csv(name, args, line, col),
            "read_text" => return io::a_read_text(name, args, line, col),
            "read_json" => return io::a_read_json(name, args, line, col),
            "file_exists" => return io::a_file_exists(name, args, line, col),
            "read_dir" => return io::a_read_dir(name, args, line, col),
            "remove_file" => return io::a_remove_file(name, args, line, col),
            "mkdir" => return io::a_mkdir(name, args, line, col),
            "rename" => return io::a_rename(name, args, line, col),
            "fsync" => return io::a_fsync(name, args, line, col),
            "sync_dir" => return io::a_sync_dir(name, args, line, col),
            "create_new" => return io::a_create_new(name, args, line, col),
            "file_size" => return io::a_file_size(name, args, line, col),
            "file_info" => return io::a_file_info(name, args, line, col),
            "read_at" => return io::a_read_at(name, args, line, col),
            "write_at" => return io::a_write_at(name, args, line, col),
            "truncate" => return io::a_truncate(name, args, line, col),
            "remove_dir" => return io::a_remove_dir(name, args, line, col),
            "lock_file" | "try_lock_file" => return io::a_lock_file(name, args, line, col),
            "read_bytes" => return io::a_read_bytes(name, args, line, col),
            "read_bytes_at" => return io::a_read_bytes_at(name, args, line, col),
            "from_hex" | "from_base64" => return io::a_from_hex(name, args, line, col),
            "read_parquet" => return io::a_read_parquet(name, args, line, col),
            "listen" => return net::a_listen(args, line, col),
            "http_get" => return net::a_http_get(name, args, line, col),
            "http_post" => return net::a_http_post(name, args, line, col),
            "http_request" => return net::a_http_request(name, args, line, col),
            "http_stream" => return net::a_http_stream(name, args, line, col),
            "cookie_jar" => return net::a_cookie_jar(name, args, line, col),
            "parse_cookies" => return net::a_parse_cookies(name, args, line, col),
            "parse_set_cookie" => return net::a_parse_set_cookie(name, args, line, col),
            "headers" => return net::a_headers(name, args, line, col),
            "dna" => return bio::a_dna(name, args, line, col),
            "read_vcf" => return bio::a_read_vcf(args, line, col),
            "sqlite_query" => {
                return crate::db::sqlite_query(&args, line, col)
                    .map(|df| Value::DataFrame(std::rc::Rc::new(df)));
            }
            "postgres_open" => return crate::pg::postgres_open(&args, line, col),
            "postgres_execute" => return crate::pg::postgres_execute(&args, line, col),
            "postgres_query" => {
                return crate::pg::postgres_query(&args, line, col)
                    .map(|df| Value::DataFrame(std::rc::Rc::new(df)));
            }
            "read_bcf" => return bio::a_read_bcf(name, args, line, col),
            "read_sam" => return bio::a_read_sam(name, args, line, col),
            "read_bam" => return bio::a_read_bam(args, line, col),
            "read_gff" => return bio::a_read_gff(name, args, line, col),
            "read_bed" => return bio::a_read_bed(name, args, line, col),
            "read_fasta" => return bio::a_read_fasta(name, args, line, col),
            "read_fastq" => return bio::a_read_fastq(name, args, line, col),
            "align" => return bio::a_align(args, line, col),
            "within" => return self.a_within(args, line, col),
            _ => {}
        }
        let _ = args;
        let err =
            HelixError::new(format!("`{}` is not a known function", name), line, col);
        Err(match crate::suggest::hint(name, crate::suggest::Site::Function, &[]) {
            Some(h) => err.hint(h),
            None => err,
        })
    }
}

impl super::Interp {
    /// `within(limits, f)` (ADR 0074): call `f` with a scope of limits of its own, and answer
    /// as `try` does. The limits are checked before the scope opens, so a bad record is the
    /// caller's error; everything `f` does, its own call included, is inside it.
    fn a_within(&mut self, args: Vec<Value>, line: usize, col: usize) -> Result<Value, HelixError> {
        // Never at load time: what a scope answers depends on the clock.
        if self.fold_mode {
            return Err(crate::fold::abort_err(line, col));
        }
        let [limits, f] = <[Value; 2]>::try_from(args).map_err(|a| crate::limits::within_arity(a.len(), line, col))?;
        let (steps, ms) = crate::limits::parse_within(&limits, line, col)?;
        let Value::Function(f) = f else {
            return Err(crate::limits::within_not_function(&f, line, col));
        };
        // The first `within` of a run with no limits of its own gives it a budget: steps
        // are counted from here, which is all a scope needs (its limits are relative).
        let b = match self.budget.clone() {
            Some(b) => b,
            None => {
                let b = crate::limits::budget_for_within();
                crate::limits::set_active(Some(b.clone()));
                self.set_budget(Some(b.clone()));
                b
            }
        };
        let scope = b.push_scope(steps, ms);
        let r = self.call_function("within", &f, Vec::new(), line, col);
        // A trip of an enclosing limit passes through: it is not this scope's to answer. Nor is
        // the runtime's wire.
        let outer = b.tripped_scope().is_some_and(|s| s < scope) || self.wire_tripped();
        b.truncate_scopes(scope);
        match r {
            Ok(v) => Ok(try_ok(v)),
            Err(e) if outer => Err(e),
            Err(e) => Ok(try_err(e.message, e.hint)),
        }
    }
}

mod output;
pub(crate) use output::{To, capture_begin, capture_take, out_text, set_sink};
mod corefns;
mod mathfns;
mod stats;
mod autodiff_fns;
mod tensors;
mod frames;
pub(crate) mod encoding;
mod io;
mod net;
mod bio;


/// Convert a Helix array (one column of a `dataframe({…})` call) into a
/// backend-agnostic [`ColData`]. The column type is inferred from the first
/// non-`missing` element; `missing` becomes a null (selecting the nullable
/// variant). Ints + Floats in one column promote to Float; a column may not mix
/// otherwise-incompatible types.
fn array_to_coldata(
    name: &str,
    v: &Value,
    line: usize,
    col: usize,
) -> Result<crate::backend::ColData, HelixError> {
    use crate::backend::ColData;
    let arr = match v {
        Value::Array(a) => a,
        other => {
            return Err(HelixError::new(
                format!("column `{}` must be an array, but got {}", name, crate::value::with_article(other.type_name())),
                line,
                col,
            )
            .hint("each DataFrame column is an array, e.g. `dataframe({age: [30, 41]})`."))
        }
    };
    let vals = arr.to_values();
    let mixed = |got: &Value| {
        HelixError::new(
            format!("column `{}` mixes types (found {})", name, crate::value::with_article(got.type_name())),
            line,
            col,
        )
        .hint("each DataFrame column must be all one type.")
    };
    let has_missing = vals.iter().any(|x| matches!(x, Value::Missing));
    let kind = match vals.iter().find(|x| !matches!(x, Value::Missing)) {
        Some(k) => k,
        None => {
            return Err(HelixError::new(
                format!("cannot infer the type of column `{}` (empty or all `missing`)", name),
                line,
                col,
            ))
        }
    };
    match kind {
        Value::Int(_) | Value::Float(_) => {
            let any_float = vals.iter().any(|x| matches!(x, Value::Float(_)));
            if any_float {
                let mut out = crate::error::try_with_capacity(vals.len(), "DataFrame column", line, col)?;
                for x in vals.iter() {
                    match x {
                        Value::Int(i) => out.push(Some(*i as f64)),
                        Value::Float(f) => out.push(Some(*f)),
                        Value::Missing => out.push(None),
                        o => return Err(mixed(o)),
                    }
                }
                Ok(ColData::Float(out))
            } else if has_missing {
                let mut out = crate::error::try_with_capacity(vals.len(), "DataFrame column", line, col)?;
                for x in vals.iter() {
                    match x {
                        Value::Int(i) => out.push(Some(*i)),
                        Value::Missing => out.push(None),
                        o => return Err(mixed(o)),
                    }
                }
                Ok(ColData::IntOpt(out))
            } else {
                let mut out = crate::error::try_with_capacity(vals.len(), "DataFrame column", line, col)?;
                for x in vals.iter() {
                    match x {
                        Value::Int(i) => out.push(*i),
                        o => return Err(mixed(o)),
                    }
                }
                Ok(ColData::Int(out))
            }
        }
        Value::Str(_) | Value::Dna(_) => {
            let pull = |x: &Value| match x {
                Value::Str(s) => Some((**s).clone()),
                Value::Dna(s) => Some((**s).clone()),
                _ => None,
            };
            if has_missing {
                let mut out = crate::error::try_with_capacity(vals.len(), "DataFrame column", line, col)?;
                for x in vals.iter() {
                    match x {
                        Value::Missing => out.push(None),
                        _ => match pull(x) {
                            Some(s) => out.push(Some(s)),
                            None => return Err(mixed(x)),
                        },
                    }
                }
                Ok(ColData::StrOpt(out))
            } else {
                let mut out = crate::error::try_with_capacity(vals.len(), "DataFrame column", line, col)?;
                for x in vals.iter() {
                    match pull(x) {
                        Some(s) => out.push(s),
                        None => return Err(mixed(x)),
                    }
                }
                Ok(ColData::Str(out))
            }
        }
        // A Bool column holds `missing` like the other three (§1.58): a nullable boolean is
        // one of the most ordinary columns a schema has, and the engine always stored one.
        Value::Bool(_) => {
            let mut out = crate::error::try_with_capacity(vals.len(), "DataFrame column", line, col)?;
            let mut valid = crate::error::try_with_capacity(if has_missing { vals.len() } else { 0 }, "DataFrame column", line, col)?;
            for x in vals.iter() {
                match x {
                    Value::Bool(b) => out.push(*b),
                    Value::Missing if has_missing => out.push(false),
                    o => return Err(mixed(o)),
                }
                if has_missing {
                    valid.push(!matches!(x, Value::Missing));
                }
            }
            Ok(if has_missing { ColData::BoolValid(out, valid) } else { ColData::Bool(out) })
        }
        other => Err(HelixError::new(
            format!("column `{}` has an unsupported element type ({})", name, other.type_name()),
            line,
            col,
        )
        .hint("DataFrame columns must be numbers, strings, DNA, or booleans.")),
    }
}

/// Extract a slice of numeric columns from an array-of-arrays argument (the predictor
/// matrix of `multiple_regression`). Returns `Ok(None)` if any element anywhere is
/// `missing`; errors if the outer value is not an array, or any inner value is not a
/// numeric array.
fn num_arrays(
    who: &str,
    v: &Value,
    line: usize,
    col: usize,
) -> Result<Option<Vec<Vec<f64>>>, HelixError> {
    let outer = match v {
        Value::Array(items) => items,
        other => return Err(type_err(who, "an array of predictor arrays", other, line, col)),
    };
    let mut cols = Vec::with_capacity(outer.len());
    for el in outer.to_values().iter() {
        match num_array(who, el, line, col)? {
            Some(c) => cols.push(c),
            None => return Ok(None),
        }
    }
    Ok(Some(cols))
}

/// Greatest common divisor of two i64 (Euclid). Sign-agnostic; gcd(n,0)=|n|.
/// Computed in i128 so `abs(i64::MIN)` doesn't overflow.
fn gcd_i64(a: i64, b: i64) -> i64 {
    let (mut a, mut b) = ((a as i128).unsigned_abs(), (b as i128).unsigned_abs());
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a as i64
}

/// All primes below `n` (empty for `n <= 2`) via a byte-array Sieve of Eratosthenes —
/// strikes start at `p*p` (no usize overflow: `p < n <= 1e8` keeps `p*p < 1e16`).
/// O(n log log n) time, O(n) bytes for the composite flags.
///
/// `None` when `looks` says to stop (ADR 0074): it is asked every 2^16 marks of one prime and
/// every 2^20 numbers.
fn sieve_primes(n: i64, looks: &crate::limits::Looks) -> Option<Vec<i64>> {
    if n <= 2 {
        return Some(Vec::new());
    }
    let n = n as usize;
    let mut composite = vec![false; n];
    let mut out = Vec::new();
    for p in 2..n {
        if p & 0xF_FFFF == 0 && !looks.go() {
            return None;
        }
        if !composite[p] {
            out.push(p as i64);
            let mut m = p * p;
            while m < n {
                let end = n.min(m.saturating_add(p.saturating_mul(1 << 16)));
                while m < end {
                    composite[m] = true;
                    m += p;
                }
                if m < n && !looks.go() {
                    return None;
                }
            }
        }
    }
    Some(out)
}

/// Integer square root: the largest `x >= 0` with `x*x <= n`. Caller guarantees `n >= 0`.
/// An f64 seed corrected in i128 — exact even near `i64::MAX`, where `sqrt() as i64` can be
/// off by one and the verification `x*x` would overflow i64.
fn isqrt_i64(n: i64) -> i64 {
    if n < 2 {
        return n;
    }
    let n = n as i128;
    let mut x = (n as f64).sqrt() as i128;
    while x * x > n {
        x -= 1;
    }
    while (x + 1) * (x + 1) <= n {
        x += 1;
    }
    x as i64
}

/// Parse an even-length hex string (`0-9a-fA-F`) into its bytes; `None` on odd length or a
/// non-hex digit. Shared by `hex_decode` and the AES key parser.
fn hex_to_bytes(s: &str) -> Option<Vec<u8>> {
    let hb = s.as_bytes();
    if !hb.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(hb.len() / 2);
    for pair in hb.chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
    }
    Some(out)
}

/// Parse a 32-byte (64-hex-char) AES-256 key, with a clear error otherwise.
fn aes_key_bytes(hex: &str, line: usize, col: usize) -> Result<Vec<u8>, HelixError> {
    match hex_to_bytes(hex) {
        Some(b) if b.len() == 32 => Ok(b),
        _ => Err(HelixError::new(
            "an AES key must be 64 hex characters (32 bytes) — generate one with `aes_keygen()`",
            line,
            col,
        )),
    }
}

/// Parse exactly 32 bytes from a 64-hex string into a fixed array (Ed25519 keys), with a
/// `what`-labelled error otherwise.
fn hex_to_array32(hex: &str, what: &str, line: usize, col: usize) -> Result<[u8; 32], HelixError> {
    match hex_to_bytes(hex).and_then(|b| <[u8; 32]>::try_from(b).ok()) {
        Some(a) => Ok(a),
        None => Err(HelixError::new(format!("{what} must be 64 hex characters (32 bytes)"), line, col)),
    }
}

/// Extract `(method, url, body, headers)` from an `http_request`/`http_stream` request record
/// (`{method, url, body?, headers?}`). `headers` may be a Record (identifier names), a Dict,
/// or an array of `[name, value]` pairs (the inline-friendly form for dash-named headers,
/// since Helix has no dict literal). Shared by both client verbs.
/// The parsed parts of an http request record: `(method, url, body, headers)`.
type HttpReqParts = (String, String, String, Vec<(String, String)>);

#[cfg_attr(not(feature = "http"), allow(dead_code))]
/// Refuse an unrecognized field in a request record, naming it and listing the
/// ones that are read. A typo'd `timeout_ms` (for `total_ms`) silently left a
/// request with NO total deadline, and `cookies:` (for `jar:`) a session with
/// no cookies and no error anywhere — the field report's §1.4. The rule is the
/// one `helix.toml` already applies: an unknown key is a hard error, because a
/// field that silently does nothing is a bug that ships. Non-record shapes fall
/// through — the field readers own those errors.
fn validate_request_fields(
    req: &Value,
    allowed: &[&str],
    who: &str,
    line: usize,
    col: usize,
) -> Result<(), HelixError> {
    let Value::Record(fields) = req else { return Ok(()) };
    for (k, _) in fields.iter() {
        let k = k.as_str();
        if !allowed.contains(&k) {
            let hint = match k {
                "cookies" => "the cookie-jar field is `jar:` (a jar from `cookie_jar()`).".to_string(),
                "timeout_ms" if who == "http_request" => {
                    "the deadline fields are `total_ms` (whole request), `connect_ms`, and `read_ms`."
                        .to_string()
                }
                _ => format!("fields read: {}.", allowed.join(", ")),
            };
            return Err(HelixError::new(
                format!("`{who}` does not read a field named `{k}`"),
                line,
                col,
            )
            .hint(hint));
        }
    }
    Ok(())
}

/// A numeric operand as a tensor for the broadcasting builtins: tensors pass
/// through, plain numbers become 0-D scalars, everything else answers None —
/// the caller's scalar path owns that error.
pub(super) fn tensor_operand(v: &Value) -> Option<crate::tensor::Tensor> {
    match v {
        Value::Tensor(t) => Some((**t).clone()),
        Value::Int(i) => Some(crate::tensor::scalar(*i as f64)),
        Value::Float(x) => Some(crate::tensor::scalar(*x)),
        _ => None,
    }
}

fn http_request_fields(req: &Value, line: usize, col: usize) -> Result<HttpReqParts, HelixError> {
    let Value::Record(fields) = req else {
        return Err(type_err("http_request", "a `{ method, url, … }` record", req, line, col));
    };
    let field = |k: &str| fields.iter().find(|(s, _)| s.as_str() == k).map(|(_, v)| v);
    let str_field = |v: &Value, what: &str| -> Result<String, HelixError> {
        match v {
            Value::Str(s) => Ok((**s).clone()),
            other => Err(type_err("http_request", what, other, line, col)),
        }
    };
    let method = match field("method") {
        Some(v) => str_field(v, "a string `method`")?.to_uppercase(),
        None => {
            return Err(HelixError::new("the request record needs a `method` field", line, col)
                .hint("e.g. `{method: \"PUT\", url: u, body: b}`"));
        }
    };
    let url = match field("url") {
        Some(v) => str_field(v, "a string `url`")?,
        None => return Err(HelixError::new("the request record needs a `url` field", line, col)),
    };
    let body = match field("body") {
        Some(v) => str_field(v, "a string `body`")?,
        None => String::new(),
    };
    let hval = |v: &Value| match v {
        Value::Str(s) => (**s).clone(),
        other => other.to_string(),
    };
    let mut hdrs: Vec<(String, String)> = Vec::new();
    match field("headers") {
        Some(Value::Record(hf)) => {
            for (k, v) in hf.iter() {
                hdrs.push((k.as_str().to_string(), hval(v)));
            }
        }
        Some(Value::Dict(map)) => {
            let map = map.map();
            for (k, v) in map.iter() {
                if let crate::value::DictKey::Str(s) = k {
                    hdrs.push(((**s).clone(), hval(v)));
                }
            }
        }
        // A Headers value round-trips: forwarding a response's headers into the
        // next request is the proxy shape, and it should not need a conversion.
        Some(Value::Headers(pairs)) => {
            for (k, v) in pairs.iter() {
                hdrs.push((k.clone(), v.clone()));
            }
        }
        Some(Value::Array(items)) => {
            for it in items.to_values().iter() {
                let two: Vec<Value> = match it {
                    Value::Array(a) => a.to_values().to_vec(),
                    Value::Tuple(t) => t.iter().cloned().collect(),
                    _ => continue,
                };
                if let [Value::Str(k), v] = two.as_slice() {
                    hdrs.push(((**k).clone(), hval(v)));
                }
            }
        }
        _ => {}
    }
    // Every request header, whatever shape it arrived in, before it can reach the wire.
    for (k, val) in &hdrs {
        crate::value::validate_header(k, val).map_err(|m| HelixError::new(m, line, col))?;
    }
    Ok((method, url, body, hdrs))
}

/// Read the optional `timeout_ms` field from an `http_stream` request record — a positive
/// integer per-chunk read deadline in milliseconds. Absent → `None` (no read timeout). A
/// non-integer or non-positive value is a clean error rather than a silently-ignored field.
#[cfg_attr(not(feature = "http"), allow(dead_code))]
/// The optional limit fields of an `http_request` record (ADR 0031 §3): `total_ms`,
/// `connect_ms`, `read_ms` (positive milliseconds) and `max_body` (positive bytes).
/// Absent fields keep the defaults the client has always used; a present field with a
/// non-positive or non-integer value is a clean error naming the field, not a
/// silently-ignored one.
/// The optional `jar:` field of a request record — a `cookie_jar()` handle.
/// A PRESENT `jar` holding anything else is a teaching error, exactly like the
/// limit fields: the old silent-ignore ran the request cookieless with zero
/// diagnostics (the sweep's find), while `max_body: "big"` refused loudly.
#[cfg(feature = "http")]
fn http_jar(
    req: &Value,
    line: usize,
    col: usize,
) -> Result<Option<Rc<crate::serve::NetHandle>>, HelixError> {
    let Value::Record(fields) = req else { return Ok(None) };
    match fields.iter().find(|(s, _)| s.as_str() == "jar").map(|(_, v)| v) {
        Some(Value::Net(h)) if matches!(&**h, crate::serve::NetHandle::CookieJar(_)) => {
            Ok(Some(h.clone()))
        }
        Some(other) => Err(HelixError::new(
            format!(
                "`jar` must be a cookie jar from `cookie_jar()`, got {}",
                crate::value::with_article(other.type_name())
            ),
            line,
            col,
        )),
        None => Ok(None),
    }
}

#[cfg(feature = "http")]
fn http_limits(req: &Value, line: usize, col: usize) -> Result<crate::http::Limits, HelixError> {
    let Value::Record(fields) = req else { return Ok(Default::default()) };
    let pos = |name: &str| -> Result<Option<u64>, HelixError> {
        match fields.iter().find(|(s, _)| s.as_str() == name).map(|(_, v)| v) {
            None | Some(Value::Missing) => Ok(None),
            Some(Value::Int(n)) if *n > 0 => Ok(Some(*n as u64)),
            Some(_) => Err(HelixError::new(
                format!("`{name}` must be a positive integer"),
                line,
                col,
            )
            .hint("timeouts are milliseconds, `max_body` is bytes — e.g. `total_ms: 5000`.")),
        }
    };
    Ok(crate::http::Limits {
        total_ms: pos("total_ms")?,
        connect_ms: pos("connect_ms")?,
        read_ms: pos("read_ms")?,
        max_body: pos("max_body")?.map(|n| n as usize),
    })
}

fn http_timeout_ms(req: &Value, line: usize, col: usize) -> Result<Option<u64>, HelixError> {
    let Value::Record(fields) = req else { return Ok(None) };
    match fields.iter().find(|(s, _)| s.as_str() == "timeout_ms").map(|(_, v)| v) {
        None | Some(Value::Missing) => Ok(None),
        Some(Value::Int(n)) if *n > 0 => Ok(Some(*n as u64)),
        Some(_) => Err(HelixError::new(
            "`timeout_ms` must be a positive integer (milliseconds)",
            line,
            col,
        )
        .hint("e.g. `http_stream({method: \"POST\", url: u, body: b, timeout_ms: 5000})`.")),
    }
}

/// Read a whole file to a `String`, capping at `MAX_STRING_LEN` so a huge file is a
/// clean error rather than an allocator abort. Shared by `read_text` and `read_json`.
fn read_text_file(path: &str, line: usize, col: usize) -> Result<String, HelixError> {
    let meta = std::fs::metadata(path).map_err(|e| {
        let hint = if e.kind() == std::io::ErrorKind::NotFound && std::path::Path::new(path).is_relative() {
            format!(
                "a relative path is read from the directory `helix` was started in, not the program's. \
                 For a file beside the program, write `source_path(\"{path}\")`."
            )
        } else {
            "check the path exists and is readable.".to_string()
        };
        HelixError::new(format!("could not read `{path}`: {e}"), line, col).hint(hint)
    })?;
    if meta.len() as usize > crate::interp::MAX_STRING_LEN {
        return Err(HelixError::new(
            format!("`{path}` is larger than the {}-byte text limit", crate::interp::MAX_STRING_LEN),
            line,
            col,
        )
        .hint("read very large tabular files with read_csv/read_parquet instead."));
    }
    std::fs::read_to_string(path)
        .map_err(|e| HelixError::new(format!("could not read `{path}`: {e}"), line, col))
}

/// Extract two equal-length, non-empty label arrays as raw `Value`s for the
/// classification metrics. Labels are compared by value equality — never coerced to
/// f64 — so integer (0/1), boolean, and string class labels all work uniformly.
fn label_pair(
    who: &str,
    yt: &Value,
    yp: &Value,
    line: usize,
    col: usize,
) -> Result<(Vec<Value>, Vec<Value>), HelixError> {
    let take = |v: &Value| -> Result<Vec<Value>, HelixError> {
        match v {
            Value::Array(items) => Ok(items.to_values().into_owned()),
            other => Err(type_err(who, "an array of labels", other, line, col)),
        }
    };
    let (a, b) = (take(yt)?, take(yp)?);
    if a.len() != b.len() {
        return Err(HelixError::new(
            format!("`{who}` needs two equal-length arrays, got {} and {}", a.len(), b.len()),
            line,
            col,
        ));
    }
    if a.is_empty() {
        return Err(HelixError::new(format!("cannot compute `{who}` of empty arrays"), line, col));
    }
    Ok((a, b))
}

/// Tally (tp, fp, fn, tn) of `pred` against `truth` for one positive class `pos`.
fn binary_counts(truth: &[Value], pred: &[Value], pos: &Value) -> (i64, i64, i64, i64) {
    let (mut tp, mut fp, mut fa_neg, mut tn) = (0i64, 0i64, 0i64, 0i64);
    for (yt, yp) in truth.iter().zip(pred) {
        match (values_equal(yt, pos), values_equal(yp, pos)) {
            (true, true) => tp += 1,
            (false, true) => fp += 1,
            (true, false) => fa_neg += 1,
            (false, false) => tn += 1,
        }
    }
    (tp, fp, fa_neg, tn)
}

/// Extract a numeric `Vec<f64>` from an array argument. Returns `Ok(None)` when any
/// element is `missing` *or* a `NaN` float (so the caller can propagate `missing`,
/// per ADR-0001 — a `NaN` would otherwise silently corrupt the bivariate result),
/// and errors if the value is not an array or holds a non-numeric element.
fn num_array(who: &str, v: &Value, line: usize, col: usize) -> Result<Option<Vec<f64>>, HelixError> {
    let items = match v {
        Value::Array(items) => items,
        other => return Err(type_err(who, "an array of numbers", other, line, col)),
    };
    let mut out = Vec::with_capacity(items.len());
    for el in items.to_values().iter() {
        match el {
            Value::Missing => return Ok(None),
            Value::Float(f) if f.is_nan() => return Ok(None),
            _ => match el.as_f64() {
                Some(x) => out.push(x),
                None => return Err(type_err(who, "an array of numbers", el, line, col)),
            },
        }
    }
    Ok(Some(out))
}

/// Parse a string to a float for `to_float(s)` and `String.to_float()`. Leading/trailing
/// whitespace is ignored; a non-numeric string is a clear error (not a silent NaN).
pub(crate) fn parse_str_float(s: &str, line: usize, col: usize) -> Result<Value, HelixError> {
    let t = s.trim();
    t.parse::<f64>().map(Value::Float).map_err(|_| {
        HelixError::new(format!("could not parse {t:?} as a number"), line, col)
            .hint("`to_float` expects a numeric string like \"3.14\" or \"-2\".")
    })
}

/// Parse a string to an integer for `to_int(s)` and `String.to_int()`. Strict: a decimal
/// string like "3.5" is rejected (use `to_float`), so an integer field never rounds silently.
/// `to_int(s, base)`: digits in `base` (2 to 36), letters for the digits past 9, a leading
/// sign allowed, no prefix — `to_int("ff", 16)` is 255 and `to_int("0xff", 16)` is refused,
/// so a string means one thing whatever base is named.
pub(crate) fn parse_str_int_radix(s: &str, base: i64, line: usize, col: usize) -> Result<Value, HelixError> {
    if !(2..=36).contains(&base) {
        return Err(HelixError::new(format!("`to_int` needs a base from 2 to 36, got {base}"), line, col)
            .hint("e.g. `to_int(\"ff\", 16)`, `to_int(\"1011\", 2)`."));
    }
    let t = s.trim();
    i64::from_str_radix(t, base as u32).map(Value::Int).map_err(|_| {
        HelixError::new(format!("could not parse {t:?} as an integer in base {base}"), line, col)
            .hint("digits 0-9 and letters a-z up to the base, with an optional leading `-`; no `0x` prefix.")
    })
}

pub(crate) fn parse_str_int(s: &str, line: usize, col: usize) -> Result<Value, HelixError> {
    let t = s.trim();
    t.parse::<i64>().map(Value::Int).map_err(|_| {
        HelixError::new(format!("could not parse {t:?} as an integer"), line, col)
            .hint("`to_int` expects an integer string like \"42\" or \"-7\"; for decimals use `to_float`.")
    })
}

/// An IEEE float predicate (`is_nan`/`is_finite`/`is_infinite`): `Float` → `Bool` via `f`;
/// an `Int`/`Rational` is exact so it yields `on_exact` (always finite, never NaN/inf);
/// `missing` propagates; an array maps elementwise to a `Bool` array; a tensor (f64-only,
/// so no `Bool` element type) yields a `1.0`/`0.0` mask tensor usable in arithmetic.
fn float_predicate(
    v: &Value,
    name: &str,
    f: fn(f64) -> bool,
    on_exact: bool,
    line: usize,
    col: usize,
) -> Result<Value, HelixError> {
    match v {
        Value::Array(items) => {
            let out: Result<Vec<Value>, HelixError> = items
                .to_values()
                .iter()
                // One result per distinct element, as `broadcast_unary` (`deep::mapped`).
                .map(|e| {
                    crate::deep::mapped(crate::deep::REL_PREDICATE, e, (f as usize) << 1 | on_exact as usize, || {
                        crate::deep::nested(|| float_predicate(e, name, f, on_exact, line, col))
                    })
                })
                .collect();
            Ok(Value::array(out?))
        }
        Value::Tensor(t) => {
            let data: Vec<f64> = t.iter().map(|&x| if f(x) { 1.0 } else { 0.0 }).collect();
            let out = ndarray::ArrayD::from_shape_vec(t.raw_dim(), data)
                .expect("same length as source tensor");
            Ok(Value::Tensor(Rc::new(out)))
        }
        Value::Missing => Ok(Value::Missing),
        Value::Float(x) => Ok(Value::Bool(f(*x))),
        Value::Int(_) | Value::Rational(_) => Ok(Value::Bool(on_exact)),
        other => Err(type_err(name, "a number or array of numbers", other, line, col)),
    }
}


/// `view_html(tree)` and `view_diff(old, new)` — an app's view, rendered and diffed in Rust
/// (ADR 0055 Phase 1; see `crate::view`).
fn a_view(name: &str, args: Vec<Value>, line: usize, col: usize) -> Result<Value, HelixError> {
    match (name, args.as_slice()) {
        ("view_html", [tree]) => crate::view::view_html(tree, line, col),
        ("view_diff", [old, new]) => crate::view::view_diff(old, new, line, col),
        ("view_classes", [tree]) => crate::view::view_classes(tree, line, col),
        ("utility_css", [classes]) => crate::view::utility_css(classes, line, col),
        ("view_html" | "view_classes" | "utility_css", _) => Err(HelixError::new(format!("`{name}` takes 1 argument, got {}", args.len()), line, col)),
        _ => Err(HelixError::new(format!("`view_diff` takes 2 arguments, got {}", args.len()), line, col)),
    }
}
