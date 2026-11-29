//! The DataFrame **backend seam** (ADR 0012). Helix's DataFrame verbs are defined
//! against a small typed column-expression IR (`ColExpr`) and an object-safe
//! `DataHandle` trait — **not** against any one engine. The shipped backend is the
//! native columnar engine (`backend::native`); Polars (`backend::polars`) remains
//! behind the `dataframes` feature as the DIFFERENTIAL ORACLE, not as a default.
//!
//! Why a seam: Polars' Rust API is officially unstable (0.x, breaking every few
//! months, no upgrade guides). Pinning the *language* to it was the real risk —
//! and the seam is what made the swap possible: confining every `polars::` type to
//! `backend/polars.rs` meant changing engines touched the feature list and this
//! file's routing, never the interpreter, VM, type checker, or `Value`.
//!
//! Polars stays in the tree deliberately. An engine cannot be its own evidence,
//! and `scripts/dfdiff.sh` running every tracked program under BOTH engines is
//! what says the replacement means the same thing — so the oracle outlives the
//! default it replaced.
//!
//! The front half of the verb→engine lowering (`ast_to_colexpr`) and the shared,
//! engine-agnostic diagnostics (`validate_join_keys`) live here so every backend
//! produces identical Helix error messages. The back half (`ColExpr` → engine
//! expression) is each backend's own business.

#[cfg(feature = "native-df")]
pub mod native;
pub mod strbuild;
pub mod timefmt;
#[cfg(feature = "dataframes")]
pub mod polars;

use std::rc::Rc;

use crate::ast::{BinOp, Expr as Ast, UnOp};
use crate::error::HelixError;
use crate::value::Value;

/// A backend-agnostic, reference-counted DataFrame handle. Cloning is O(1) (an
/// `Rc` bump); the concrete engine lives behind the trait object.
pub type Df = Rc<dyn DataHandle>;

/// Backend-agnostic column data for **constructing** a frame from native readers
/// (VCF/GFF/BED). A reader emits `Vec<(String, ColData)>` and never touches an
/// engine type; [`build_frame`] turns it into a [`Df`]. This keeps the
/// "polars types live in one file" seam intact for the construction path too.
#[cfg_attr(not(any(feature = "native-df", feature = "dataframes")), allow(dead_code))]
pub enum ColData {
    /// A non-null string column.
    Str(Vec<String>),
    /// A nullable string column (`None` → null).
    StrOpt(Vec<Option<String>>),
    /// A non-null 64-bit integer column.
    Int(Vec<i64>),
    /// A nullable integer column.
    IntOpt(Vec<Option<i64>>),
    /// A nullable float column.
    Float(Vec<Option<f64>>),
    /// A boolean column (no nulls — e.g. a VCF Flag: present → true).
    Bool(Vec<bool>),
    /// A boolean column THAT CAN HOLD `missing`: values with their validity alongside, an
    /// invalid slot holding `false`. What SQL means by a nullable boolean — `is_active`,
    /// `confirmed`, every tri-state flag — and what both engines could always store (`read_csv`
    /// builds one from an empty cell) but no PROGRAM could build, because this seam could not
    /// say it: `dataframe()` refused `[true, missing]`, and a nullable `boolean` from a database
    /// arrived as text (field build §1.58; ADR 0044's first honest cost).
    BoolValid(Vec<bool>, Vec<bool>),
    /// A nullable integer column as VALUES WITH THEIR VALIDITY ALONGSIDE — what the native
    /// engine stores. A reader that meets its cells one at a time fills both as they arrive
    /// and hands them over as they are, where `IntOpt` costs the engine another pass to pull
    /// the two apart. An invalid slot holds `0`.
    ///
    /// (These three shapes have TWO producers so far, PostgreSQL's reader and the Python
    /// bridge, so a build with neither feature constructs none — which is what the narrowed
    /// `allow`s say. Every engine reads them in every build.)
    #[cfg_attr(not(any(feature = "postgres", feature = "python")), allow(dead_code))]
    IntValid(Vec<i64>, Vec<bool>),
    /// The same for floats; an invalid slot holds `0.0`.
    #[cfg_attr(not(any(feature = "postgres", feature = "python")), allow(dead_code))]
    FloatValid(Vec<f64>, Vec<bool>),
    /// Text interned as it arrived (see [`strbuild`]): one allocation per DISTINCT value, where
    /// `StrOpt` is one per cell that the engine then hashes and mostly throws away.
    #[cfg_attr(not(any(feature = "postgres", feature = "python")), allow(dead_code))]
    StrBuilt(strbuild::StrBuilder),
    /// A column with NO value in it, of this many rows: the native engine's `Null` column and
    /// polars' `Null` dtype — a column whose type nothing determined (every cell `missing`).
    /// Only the Python bridge, which carries a frame between the two engines, builds one; a
    /// reader always knows its column's type.
    #[cfg_attr(not(feature = "python"), allow(dead_code))]
    Null(usize),
}

/// Build an eager DataFrame from backend-agnostic [`ColData`] columns, routing any
/// engine error (mismatched lengths, a duplicate column name) through the seam as a
/// clean Helix error rather than leaking a raw engine message. Delegates to the
/// active backend's constructor.
pub fn build_frame(
    columns: Vec<(String, ColData)>,
    line: usize,
    col: usize,
) -> Result<Df, HelixError> {
    // Engine routing (ADR 0033): the NATIVE engine is the default everywhere,
    // including in a dual build, so a dev binary answers exactly as a shipped one
    // does. Polars is opt-in via `HELIX_DF_ENGINE=polars`, which is how the
    // differential harness drives the oracle side.
    #[cfg(all(feature = "dataframes", feature = "native-df"))]
    {
        if polars_selected() {
            return polars::build_frame(columns, line, col);
        }
        native::build_frame(columns, line, col)
    }
    #[cfg(all(feature = "dataframes", not(feature = "native-df")))]
    {
        polars::build_frame(columns, line, col)
    }
    #[cfg(all(not(feature = "dataframes"), feature = "native-df"))]
    {
        native::build_frame(columns, line, col)
    }
    #[cfg(all(not(feature = "dataframes"), not(feature = "native-df")))]
    {
        let _ = columns;
        Err(no_dataframes(line, col))
    }
}

/// Dual-engine dev builds only: `HELIX_DF_ENGINE=polars` opts a run into the
/// ORACLE engine so the differential harness can drive both from one binary.
/// Single-engine builds never consult the environment (reproducibility).
///
/// The sense of this test is deliberate. It asks whether polars was REQUESTED,
/// not whether native was, so that the fallthrough — every run that says nothing
/// — lands on the engine Helix actually ships.
#[cfg(all(feature = "dataframes", feature = "native-df"))]
pub(crate) fn polars_selected() -> bool {
    std::env::var("HELIX_DF_ENGINE").map(|v| v == "polars").unwrap_or(false)
}

/// The DataFrame engines this binary was actually built with, in the order a
/// diagnostic should list them.
pub fn available_engines() -> &'static [&'static str] {
    match (cfg!(feature = "dataframes"), cfg!(feature = "native-df")) {
        (true, true) => &["native", "polars"],
        (true, false) => &["polars"],
        (false, true) => &["native"],
        (false, false) => &[],
    }
}

/// Validate `HELIX_DF_ENGINE` against what this build contains, once, at startup.
///
/// It used to be read only by the engine-selection helper, which exists **only** in the
/// dual-engine configuration — so on every shipped binary (whose default features
/// then omitted `native-df`) `HELIX_DF_ENGINE=native` was read by nothing at all. A user
/// asking for the native engine silently got polars, with no diagnostic and a
/// different answer: `41 / 10` is `4` on one engine and `4.1` on the other. That is
/// exactly the silent-wrong class this language refuses everywhere else — an
/// unknown request field is a hard error, a wrong `jar:` value teaches — and an
/// unknown *engine* was the one request dropped on the floor.
///
/// Returns the diagnostic to print, or `None` when the setting is honourable.
pub fn check_engine_selection() -> Option<String> {
    let Ok(raw) = std::env::var("HELIX_DF_ENGINE") else { return None };
    let want = raw.trim();
    if want.is_empty() {
        return None; // unset-by-emptiness, the shell idiom for "no preference"
    }
    let have = available_engines();
    if have.contains(&want) {
        return None;
    }
    let known = ["polars", "native"];
    Some(if known.contains(&want) {
        // Name the feature that supplies the MISSING engine. This hint was hardcoded
        // to `native-df` from when polars was the default; once native became the
        // default it told the reader to rebuild with the engine their binary already
        // had — a hint that sends you in a circle is worse than no hint at all.
        let feature = if want == "polars" { "dataframes" } else { "native-df" };
        format!(
            "HELIX_DF_ENGINE=`{want}` — this build has no `{want}` DataFrame engine\n\
             help: this binary was built with: {}. Rebuild with `--features {feature}` \
                 for a dual-engine build, or unset HELIX_DF_ENGINE to use the default.",
            if have.is_empty() { "no DataFrame engine".to_string() } else { have.join(", ") }
        )
    } else {
        format!(
            "HELIX_DF_ENGINE=`{want}` is not a DataFrame engine\n\
             help: this binary was built with: {}.",
            if have.is_empty() { "no DataFrame engine".to_string() } else { have.join(", ") }
        )
    })
}

/// The error every DataFrame constructor answers with in a build without the
/// engine — same shape as the http feature's: name the capability, say how to
/// get it. The verbs stay in the registry/checker/describe in every build.
#[cfg(all(not(feature = "dataframes"), not(feature = "native-df")))]
pub fn no_dataframes(line: usize, col: usize) -> HelixError {
    HelixError::new("this build has no DataFrame support", line, col)
        .hint("build without `--no-default-features`, or with `--features native-df` (the \
               native engine every default build carries).")
}

/// A column expression in a DataFrame query (`age > 40`, `weight / height`),
/// already **resolved**: bare names that match a column are `Col`; other names
/// were resolved against Helix variables to a `Lit`. Backend-agnostic — each
/// backend lowers it to its own expression type (a Polars `Expr`, or a fused
/// compute kernel).
#[derive(Debug, Clone)]
#[cfg_attr(not(any(feature = "native-df", feature = "dataframes")), allow(dead_code))]
pub enum ColExpr {
    Col(String),
    Lit(Value),
    Unary(UnOp, Box<ColExpr>),
    Binary(BinOp, Box<ColExpr>, Box<ColExpr>),
    /// `expr.is_missing()` — the EXPLICIT null test, and the only sanctioned way to
    /// select missing rows. `@v == missing` is not it and never will be: under ADR 0001
    /// `missing == missing` is `missing`, so that predicate selects nothing — on arrays
    /// and in queries alike, deliberately kept in agreement.
    IsMissing(Box<ColExpr>),
    /// `@name.starts_with("a")`, `@gene.re_match("^BRCA")` — a String method applied
    /// down a column.
    ///
    /// Admitted for the third time on the argument that already admitted `IsMissing` and
    /// `FloatPred`: **the language already spells this, and a query that could not was
    /// refusing what the rest of Helix does.** A field report reached it the direct way —
    /// it had just been given a linear-time regex, typed the first thing anyone would type
    /// on a frame of genes, and got "this expression isn't supported inside a DataFrame
    /// query yet". A string filter on a frame WAS reachable (`to_json` → `parse_json` →
    /// filter → `to_dataframe`), so this was never a capability gap; on 200k rows that
    /// route cost 2,174 ms against 57 ms for the same regex over one column, because the
    /// 2,117 ms is a whole frame serialized to JSON text and rebuilt.
    ///
    /// The arguments are `Value`s, not `ColExpr`s, and that is load-bearing: a pattern
    /// that could vary per row would have to be recompiled per row. `ast_to_colexpr`
    /// resolves them first, so a Helix variable still works (ADR 0028) — it just has to
    /// hold still for the length of the query.
    StrMethod(StrFn, Box<ColExpr>, Vec<Value>),
    /// `is_nan(expr)` / `expr.is_nan()`, and the same for `is_finite`.
    ///
    /// Admitted inside queries for the same reason `is_missing` was: without them
    /// the runtime's own advice was unfollowable. Comparing a NaN raises (ADR 0036
    /// policy 5) and the error says "guard it first with `is_nan(x)`" — which was a
    /// parse-time refusal on a column until v0.6.0, so the hint named a spelling the
    /// language did not have.
    FloatPred(FloatPredKind, Box<ColExpr>),
}

/// One grouped aggregation (field build, 1.37). `count` counts rows, `missing` included; every
/// other kind propagates a `missing` and a NaN, exactly as the single-column verbs do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggKind {
    Count,
    Mean,
    Sum,
    Min,
    Max,
    Std,
    /// The middle value as a Float (the mean of the two middles on an even count) — the
    /// Array `median()` rule.
    Median,
    /// The first row's value, verbatim (a `missing` first row answers `missing`; a later
    /// one does not make it so — the first value is knowable).
    First,
    /// The number of distinct present values; `missing` when any value is missing (an
    /// unknown value could be any of them, or a new one).
    Nunique,
}

impl AggKind {
    pub fn parse(name: &str) -> Option<AggKind> {
        Some(match name {
            "count" => AggKind::Count,
            "mean" => AggKind::Mean,
            "sum" => AggKind::Sum,
            "min" => AggKind::Min,
            "max" => AggKind::Max,
            "std" => AggKind::Std,
            "median" => AggKind::Median,
            "first" => AggKind::First,
            "nunique" => AggKind::Nunique,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            AggKind::Count => "count",
            AggKind::Mean => "mean",
            AggKind::Sum => "sum",
            AggKind::Min => "min",
            AggKind::Max => "max",
            AggKind::Std => "std",
            AggKind::Median => "median",
            AggKind::First => "first",
            AggKind::Nunique => "nunique",
        }
    }

    /// Every name `agg` accepts, for the error that lists them.
    pub const NAMES: &'static str = "count, mean, sum, min, max, std, median, first, nunique";
}

/// One output column of a grouped `agg`: its name, the aggregate, and the column expression it
/// folds (`None` only for `count`, which counts rows). Read by an engine; a build with none
/// (`--no-default-features`) builds the spec and nothing folds it.
#[derive(Debug, Clone)]
#[cfg_attr(not(any(feature = "native-df", feature = "dataframes")), allow(dead_code))]
pub struct AggSpec {
    pub name: String,
    pub kind: AggKind,
    pub expr: Option<ColExpr>,
}

/// The float predicates a query may ask. Deliberately a closed set: these are
/// *classification* questions about a float, which is why they are the only unary
/// float functions that do not need a NaN guard of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatPredKind {
    IsNan,
    IsFinite,
}

impl FloatPredKind {
    pub fn spelling(self) -> &'static str {
        match self {
            FloatPredKind::IsNan => "is_nan",
            FloatPredKind::IsFinite => "is_finite",
        }
    }
}

/// The String methods a query may ask of a column. **Closed, and Bool-only.**
///
/// Closed for the reason `FloatPredKind` is: three separate functions over `ColExpr` have
/// to answer for every variant, and an open name set makes all three lie. `may_be_float`
/// would have to answer "maybe" and install a NaN guard on text; `non_numeric_operand`
/// would have to answer "don't know", which is exactly how `@s.re_find("x") + 1` would
/// reach polars' `+` and CONCATENATE — the sixteenth divergence of ADR 0036, re-entering
/// through a new door. An open set would also admit `.split(",")`, whose Array result one
/// backend can store and the other cannot.
///
/// Bool-only is a smaller claim than it looks: it is the whole of `where`/`filter` and it
/// is what `with` needs for a flag column. The String-returning half (`re_find`,
/// `re_replace`, `upper`) is a strictly larger change — it is the first time
/// `validate_predicate` would have to say "this is a String, not a condition", and the
/// first time `non_numeric_operand` has to answer something other than `Bool` — so it
/// gets its own increment rather than riding along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrFn {
    StartsWith,
    EndsWith,
    Contains,
    ReMatch,
}

impl StrFn {
    /// The Helix spelling — deliberately the SAME name the method carries on a scalar
    /// String (ADR 0003). No `str_contains`, no frame-only alias: one concept, one name,
    /// and `@s.contains("x")` means inside a query exactly what `s.contains("x")` means
    /// outside one, including that it is LITERAL text while `re_match` is a pattern.
    pub fn spelling(self) -> &'static str {
        match self {
            StrFn::StartsWith => "starts_with",
            StrFn::EndsWith => "ends_with",
            StrFn::Contains => "contains",
            StrFn::ReMatch => "re_match",
        }
    }
}

/// Map a method name to the string function it asks, if it is one.
pub(crate) fn str_fn(name: &str) -> Option<StrFn> {
    match name {
        "starts_with" => Some(StrFn::StartsWith),
        "ends_with" => Some(StrFn::EndsWith),
        "contains" => Some(StrFn::Contains),
        "re_match" => Some(StrFn::ReMatch),
        _ => None,
    }
}

/// Ask the SCALAR KERNEL whether this call is legal, standing `probe` in for the column.
///
/// **One call, four error classes, both backends.** With an empty String as the probe it
/// answers for arity (`` `starts_with` expects 1 argument, got 2 ``), argument type
/// (`` `starts_with` needs a string ``), an invalid pattern (`invalid regular expression:
/// …`, with the backreference hint), and a build with no `regex` feature (ADR 0032's
/// gate-the-body twin, which the `appliance` profile is). With a non-String probe it
/// answers the receiver question instead: `` an Int has no method `starts_with` ``.
///
/// Both backends call THIS, before touching a row, so none of those five sentences can
/// drift between them — and none of them carries a row number, because a type error is
/// not a cell error (the distinction `refuse_non_numeric` records on the native side).
pub fn probe_str_call(
    probe: &Value,
    f: StrFn,
    args: &[Value],
    line: usize,
    col: usize,
) -> Result<(), HelixError> {
    crate::interp::call_method(probe, f.spelling(), args, line, col).map(|_| ())
}

/// Map a function name to the float predicate it asks, if it is one.
pub(crate) fn float_pred_kind(name: &str) -> Option<FloatPredKind> {
    match name {
        "is_nan" => Some(FloatPredKind::IsNan),
        "is_finite" => Some(FloatPredKind::IsFinite),
        _ => None,
    }
}

/// The engine-facing DataFrame interface. One `impl` per backend; all engine
/// types stay inside that impl's module. Methods thread `line`/`col` so engine
/// errors surface at the Helix source position, matching the rest of the runtime.
pub trait DataHandle {
    /// For downcasting to a concrete backend — e.g. `join` needs both operands to
    /// be the same engine. Each impl returns `self`.
    #[cfg_attr(not(any(feature = "native-df", feature = "dataframes")), allow(dead_code))]
    fn as_any(&self) -> &dyn std::any::Any;

    fn column_names(&self, line: usize, col: usize) -> Result<Vec<String>, HelixError>;
    /// Each column's name and its Helix type name — `Int`, `Float`, `Bool`, `String`, or
    /// `Missing` for a column with no present value — the answer `df.schema()` gives. Both
    /// backends name the types the way `type_of` does, so a script can branch on them.
    fn column_kinds(&self, line: usize, col: usize) -> Result<Vec<(String, String)>, HelixError>;
    fn filter(&self, pred: &ColExpr, line: usize, col: usize) -> Result<Df, HelixError>;
    fn select(&self, names: &[String], line: usize, col: usize) -> Result<Df, HelixError>;

    /// `df.rename(old, new)` -- the same column under a different name, in the same place.
    ///
    /// **Provided, not implemented per backend.** A rename is exactly "copy the column
    /// under the new name, then project in the original order", and every backend already
    /// implements both halves with dfdiff covering them -- so the engines agree here by
    /// construction rather than by two implementations that happen to match. The cost is
    /// two column-set rebuilds where a native relabel would need one; overriding it is
    /// worth doing when a measurement asks, and none has.
    ///
    /// Both arguments are ordinary evaluated strings, like `unique`'s and `column`'s, so a
    /// library passes its own parameters straight through -- which is the point. Aligning a
    /// child's foreign key to a parent's key is a rename, and until now a frame had no way
    /// to say one: the `with`-value route cannot, because in an EXPRESSION position ADR
    /// 0028 makes a binding its value, so `f.with({to: from})` inserts the literal text.
    /// A rename is two NAME positions, so it needs no new syntax at all.
    fn rename(&self, old: &str, new: &str, line: usize, col: usize) -> Result<Df, HelixError> {
        let names = self.column_names(line, col)?;
        if !names.iter().any(|n| n == old) {
            return Err(HelixError::new(
                format!("no column `{old}` in the DataFrame"),
                line,
                col,
            )
            .hint(format!("columns: {}", names.join(", "))));
        }
        // RENAMING ONTO AN OCCUPIED NAME WOULD DISCARD THAT COLUMN -- a wrong answer
        // wearing the shape of a successful call, and the caller would find out later or
        // never. Refuse it, and say what it would have cost.
        if old != new && names.iter().any(|n| n == new) {
            return Err(HelixError::new(
                format!(
                    "cannot rename `{old}` to `{new}`: the DataFrame already has a column `{new}`"
                ),
                line,
                col,
            )
            .hint(
                "rename or drop the existing column first -- renaming onto it would discard its data.",
            ));
        }
        let widened =
            self.with_columns(&[(new.to_string(), ColExpr::Col(old.to_string()))], line, col)?;
        // The ORIGINAL order with one name swapped, so the column stays where it was
        // rather than moving to the end -- `with_columns` appends, `select` puts it back.
        let ordered: Vec<String> =
            names.iter().map(|n| if n == old { new.to_string() } else { n.clone() }).collect();
        widened.select(&ordered, line, col)
    }

    fn with_columns(
        &self,
        cols: &[(String, ColExpr)],
        line: usize,
        col: usize,
    ) -> Result<Df, HelixError>;
    /// Rows sorted by `names`, stably; `desc[i]` reverses key `i` wholly (missing last).
    fn sort(&self, names: &[String], desc: &[bool], line: usize, col: usize) -> Result<Df, HelixError>;
    fn join(
        &self,
        right: &Df,
        keys: &[String],
        how: &str,
        line: usize,
        col: usize,
    ) -> Result<Df, HelixError>;
    fn head(&self, n: usize) -> Df;
    /// The last `n` rows. NOT expressible as `slice` without knowing the row count, which
    /// a lazy frame does not cheaply have — so it is its own verb rather than sugar.
    fn tail(&self, n: usize) -> Df;
    /// `len` rows starting at `offset`, clamped: an offset past the end is an EMPTY frame
    /// and a length past the end is short, both of which are how a final partial chunk
    /// reads. Neither is an error, for the same reason `read_at` returns a short slice.
    fn slice(&self, offset: usize, len: usize) -> Df;
    /// Vertically concatenate `bottom`'s rows under `self` (row append). Both frames
    /// must have the same columns (names and order); a schema mismatch is a clean
    /// error, never a silent null-fill.
    fn vstack(&self, bottom: &Df, line: usize, col: usize) -> Result<Df, HelixError>;
    /// Drop duplicate rows. With an empty `subset`, distinct *whole* rows keeping
    /// the first occurrence; with key columns, one row per key combination keeping
    /// the LAST occurrence (upsert — a re-appended key supersedes the older row).
    /// Stable, so the result is deterministic and the two engines never diverge.
    fn unique_by(&self, subset: &[String], line: usize, col: usize) -> Result<Df, HelixError>;
    fn group_agg(
        &self,
        keys: &[String],
        agg: &str,
        value_col: &str,
        line: usize,
        col: usize,
    ) -> Result<Df, HelixError>;
    /// Several aggregates in ONE grouping pass (`group(@k).agg({n: count(), m: mean(@v)})`):
    /// a frame of the keys followed by one column per spec, in the order written. The
    /// single-column `median`/`first`/`nunique` verbs are one-spec calls of this.
    fn group_agg_many(
        &self,
        keys: &[String],
        aggs: &[AggSpec],
        line: usize,
        col: usize,
    ) -> Result<Df, HelixError>;
    fn row_count(&self, line: usize, col: usize) -> Result<usize, HelixError>;
    fn column_values(&self, name: &str, line: usize, col: usize) -> Result<Vec<Value>, HelixError>;
    fn cache(&self, line: usize, col: usize) -> Result<Df, HelixError>;
    fn write_parquet(&self, path: &str, line: usize, col: usize) -> Result<(), HelixError>;
    /// Write the frame as delimited text (CSV when `sep` is `b','`, TSV for `b'\t'`).
    fn write_csv(&self, path: &str, sep: u8, line: usize, col: usize) -> Result<(), HelixError>;
}

/// Translate a Helix AST expression into the backend-agnostic [`ColExpr`],
/// resolving bare names against the frame's `columns` first, then Helix variables
/// (for predicates like `where(age > threshold)`). This is the verb→engine seam's
/// front half — it owns the friendly "no column or variable" diagnostic, so every
/// backend reports identical errors.
/// The value of `a.b.c` when `a` is a bound record (not a column): what a query reads a field
/// of an app's model as.
pub(crate) fn field_value(e: &Ast, resolve_var: &dyn Fn(&str) -> Option<Value>) -> Option<Value> {
    match e {
        Ast::Ident { name, .. } => resolve_var(name),
        Ast::Field { recv, name, .. } => match field_value(recv, resolve_var)? {
            Value::Record(r) => r.iter().find(|(k, _)| k.as_str() == name).map(|(_, v)| v.clone()),
            _ => None,
        },
        _ => None,
    }
}

pub fn ast_to_colexpr(
    e: &Ast,
    columns: &[String],
    resolve_var: &dyn Fn(&str) -> Option<Value>,
) -> Result<ColExpr, HelixError> {
    match e {
        Ast::Int(i) => Ok(ColExpr::Lit(Value::Int(*i))),
        Ast::Float(f) => Ok(ColExpr::Lit(Value::Float(*f))),
        Ast::Str(s) => Ok(ColExpr::Lit(Value::Str(Rc::new(s.clone())))),
        Ast::Bool(b) => Ok(ColExpr::Lit(Value::Bool(*b))),
        Ast::Missing => Ok(ColExpr::Lit(Value::Missing)),
        // A bare bound name the parser read as a function for the ARRAY reading —
        // `df.where(strong)` is `(it) => strong(it)` there — is the column, or the
        // variable, it names here: the frame reading takes the path the wrapper came from.
        // This is the one place both engines resolve a column expression, which is what
        // let the parser stop holding `filter`/`where` out of that reading.
        Ast::Lambda { bound: Some(origin), .. } => ast_to_colexpr(origin, columns, resolve_var),
        // `@name` is *always* a column — never falls back to a variable, so a column
        // and a same-named local can never be confused (the point of the sigil).
        Ast::Column { name, line, col } => {
            if columns.iter().any(|c| c == name) {
                Ok(ColExpr::Col(name.clone()))
            } else {
                Err(HelixError::new(
                    format!("no column named `{}`", name),
                    *line,
                    *col,
                )
                .hint(format!("available columns: {}", columns.join(", "))))
            }
        }
        // A BINDING IN SCOPE WINS OVER A COLUMN OF THE SAME NAME (ADR 0028). It used to be
        // the other way round, which made a library's parameter names reserved words in data
        // it has never seen:
        //
        //     fn above(frame, cutoff) = frame.where(@value > cutoff).count()
        //
        // returned 2 on columns {value, other} and 3 on {value, cutoff} — `cutoff` bound to
        // the caller's COLUMN, so the predicate became column-vs-column. Same function, same
        // argument, different answer, exit 0, and all three engines agree because all three
        // are equally wrong.
        //
        // The hazard does not disappear, it MOVES — and that is the whole argument. A query
        // author whose local shadows a column can see both names in one scope; a library
        // author cannot see the caller's schema at all. Trading an invisible, undefendable
        // capture for a local, visible one is the trade. `@name` still pins the column side
        // explicitly, which is what an author who writes `@value > cutoff` already means.
        Ast::Ident { name, line, col } => {
            if let Some(v) = resolve_var(name) {
                // A name bound to a PREDICATE VALUE — `p = @age > 30` — is the expression it
                // describes (ADR 0052): a frame verb accepts a condition built anywhere.
                if crate::predicate::is_predicate(&v) {
                    return crate::predicate::from_value(&v, columns, *line, *col);
                }
                // Any other variable used in a query must be a scalar — reject e.g. an
                // Array up front, with the same message the engine would give.
                validate_scalar(&v, *line, *col)?;
                Ok(ColExpr::Lit(v))
            } else if columns.iter().any(|c| c == name) {
                Ok(ColExpr::Col(name.clone()))
            } else {
                Err(HelixError::new(
                    format!("no column or variable named `{}`", name),
                    *line,
                    *col,
                )
                .hint(format!("available columns: {}", columns.join(", "))))
            }
        }
        // `expr.is_missing()` — the universal method, admitted inside queries so intent
        // about missing data is EXPRESSIBLE without bending `==`: `where(@v == missing)`
        // silently selects nothing (correctly — `missing == missing` is `missing`, and
        // queries agree with arrays on that), which left no honest spelling at all. Now
        // `where(@v.is_missing())` and `where(not @v.is_missing())` are the spellings,
        // matching what `[..].map(it.is_missing())` already means on arrays.
        Ast::Method { recv, name, args, .. } if name == "is_missing" && args.is_empty() => {
            let inner = ast_to_colexpr(recv, columns, resolve_var)?;
            Ok(ColExpr::IsMissing(Box::new(inner)))
        }
        // `@v.is_nan()` and `is_nan(@v)` are the same question, and both spellings
        // already work outside a query — so both are admitted here. (`is_finite`
        // likewise.) See `ColExpr::FloatPred`.
        Ast::Method { recv, name, args, .. }
            if args.is_empty() && float_pred_kind(name).is_some() =>
        {
            let inner = ast_to_colexpr(recv, columns, resolve_var)?;
            Ok(ColExpr::FloatPred(float_pred_kind(name).unwrap(), Box::new(inner)))
        }
        Ast::Call { name, args, line, col } if float_pred_kind(name).is_some() => {
            let kind = float_pred_kind(name).unwrap();
            // A name the query DOES know, called wrongly, deserves better than the
            // catch-all "this expression isn't supported inside a DataFrame query
            // yet" — which would be actively misleading here, since it is supported.
            if args.len() != 1 {
                return Err(HelixError::new(
                    format!("`{}` takes exactly 1 argument, got {}", kind.spelling(), args.len()),
                    *line,
                    *col,
                )
                .hint(format!("e.g. `.where({}(@value))`.", kind.spelling())));
            }
            let inner = ast_to_colexpr(&args[0], columns, resolve_var)?;
            Ok(ColExpr::FloatPred(kind, Box::new(inner)))
        }
        Ast::Unary { op, expr, .. } => {
            let inner = ast_to_colexpr(expr, columns, resolve_var)?;
            Ok(ColExpr::Unary(*op, Box::new(inner)))
        }
        Ast::Binary {
            op, left, right, ..
        } => {
            let l = ast_to_colexpr(left, columns, resolve_var)?;
            let r = ast_to_colexpr(right, columns, resolve_var)?;
            Ok(ColExpr::Binary(*op, Box::new(l), Box::new(r)))
        }
        // A STRING METHOD on a column. See `ColExpr::StrMethod`.
        Ast::Method { recv, name, args, line, col, .. } if str_fn(name).is_some() => {
            let f = str_fn(name).expect("guarded by the arm");
            let inner = ast_to_colexpr(recv, columns, resolve_var)?;
            // Every argument must resolve to a CONSTANT. A Helix variable does (ADR 0028
            // resolves it to a literal above), a column does not — and refusing a column
            // argument is what keeps "the pattern is compiled once per query" a property
            // of the shape rather than a promise in a comment.
            let mut vals: Vec<Value> = Vec::with_capacity(args.len());
            for a in args {
                match ast_to_colexpr(a, columns, resolve_var)? {
                    ColExpr::Lit(v) => vals.push(v),
                    _ => {
                        let (l, c) = a.position();
                        return Err(HelixError::new(
                            format!(
                                "`{}` inside a DataFrame query needs a fixed argument, not one that varies by row",
                                f.spelling()
                            ),
                            if l == 0 { *line } else { l },
                            if l == 0 { *col } else { c },
                        )
                        .hint(
                            "pass a literal or a variable — comparing two columns of text is not supported yet."
                                .to_string(),
                        ));
                    }
                }
            }
            // Arity, argument types and the pattern are settled HERE — once, before a row
            // is read, at the source position, and identically for both backends.
            probe_str_call(&Value::Str(Rc::new(String::new())), f, &vals, *line, *col)?;
            Ok(ColExpr::StrMethod(f, Box::new(inner), vals))
        }
        // THE POSITION IS THE NODE'S OWN. It was hardcoded `0, 0`, alone among the arms
        // here, so the one error a reader is most likely to meet in a query underlined
        // line 1 of their program — pointing at nothing, in the exact place they need to
        // be told WHERE. `lower` on the polars side carries a comment about having fixed
        // the same bug on its own errors; this is the front half of it.
        // A FIELD OF A BOUND RECORD is a value, as the record's variable is: `where(@region ==
        // m.region)` in an app's view, or `cfg.limits.max`. It used to pass `helix check` and
        // fail when it ran, with the advice to bind it to a variable first.
        Ast::Field { line, col, .. } if field_value(e, resolve_var).is_some() => {
            let v = field_value(e, resolve_var).unwrap_or(Value::Missing);
            validate_scalar(&v, *line, *col)?;
            Ok(ColExpr::Lit(v))
        }
        // A METHOD that computes a new value down a column (`@date.take(7)`, `@name.upper()`)
        // is not a query form yet. Say which one, and the route that works today: map the
        // rows and rebuild the frame.
        Ast::Method { recv, name, line, col, .. } if matches!(**recv, Ast::Column { .. }) => {
            let c = match &**recv {
                Ast::Column { name, .. } => name.as_str(),
                _ => "column",
            };
            Err(HelixError::new(
                format!("`@{c}.{name}(…)` isn't supported inside a DataFrame query yet"),
                *line,
                *col,
            )
            .hint(format!(
                "compute it row by row and rebuild the frame: \
                 `df.records().map((r) => {{...r, new: r.{c}.{name}(…)}}).to_dataframe()`. A query takes \
                 column names, literals, arithmetic, comparisons, `.is_missing()` and the \
                 String tests `starts_with`, `ends_with`, `contains` and `re_match`."
            )))
        }
        other => {
            let (line, col) = other.position();
            Err(HelixError::new(
                "this expression isn't supported inside a DataFrame query yet",
                line,
                col,
            )
            .hint(
                "DataFrame queries support column names, literals, arithmetic, comparisons, \
                 and the String tests `starts_with`, `ends_with`, `contains` and `re_match`.",
            ))
        }
    }
}

/// Reject a non-scalar value used as a literal inside a DataFrame query.
pub(crate) fn validate_scalar(v: &Value, line: usize, col: usize) -> Result<(), HelixError> {
    match v {
        Value::Int(_) | Value::Float(_) | Value::Str(_) | Value::Bool(_) | Value::Missing => Ok(()),
        other => Err(HelixError::new(
            format!(
                "cannot use a value of type {} inside a DataFrame query",
                other.type_name()
            ),
            line,
            col,
        )),
    }
}

/// Validate that every named column exists in `handle`'s schema (shared by every
/// backend), with the same friendly "no column …" diagnostic the `column` verb
/// gives — so `select`/`sort`/`group`/aggregations report a clean error eagerly
/// rather than leaking an engine's lazy-plan dump at collect time.
pub fn validate_columns_exist(
    handle: &Df,
    names: &[String],
    line: usize,
    col: usize,
) -> Result<(), HelixError> {
    let cols = handle.column_names(line, col)?;
    for n in names {
        if !cols.iter().any(|c| c == n) {
            return Err(
                HelixError::new(format!("no column `{}` in the DataFrame", n), line, col)
                    .hint(format!("columns: {}", cols.join(", "))),
            );
        }
    }
    Ok(())
}

/// Validate that a `where`/`filter` predicate is a CONDITION, before any backend sees it.
///
/// THIS EXISTS BECAUSE `read_csv(f).where(1)` ABORTED THE PROCESS. Not errored — aborted:
/// exit 134, `Aborted (core dumped)`, on all three engines, uncatchable by `try` (the build
/// is `panic = "abort"`, so `catch_unwind` is a no-op), after `helix check` printed `ok`. It
/// also spilled an absolute cargo-registry path and a `polars-stream-0.54.4` source line into
/// the user's terminal. That is a direct falsification of ADR-0024's never-abort promise,
/// reachable from a one-character typo on the flagship data path.
///
/// WHY NOTHING CAUGHT IT. Two blind spots lined up. The unwrap-budget ratchet counts
/// panicking calls under `src/` only, so a panic inside a dependency is invisible to it. And
/// every DataFrame fixture in `tests/corpus/` builds its frame with `dataframe({…})` — the
/// EAGER half of the dispatch, which returns a clean error for the very same predicate. The
/// abort lives only on the lazy CSV-scan path, where Polars pushes the predicate into a scan
/// node that panics on a non-boolean. A regression test written the way all five existing
/// fixtures are written passes while the bug remains, so the fixture must call `read_csv`.
///
/// WHY HERE AND NOT IN `backend/polars.rs`. ADR-0012 puts Helix's totality at the seam, and
/// this check needs nothing engine-specific: a filter predicate that is provably not a
/// condition is wrong for every backend, so validating it beside [`validate_columns_exist`]
/// means no future backend can forget. It also has the side effect of making the two
/// dispatch halves agree — the eager path's message was Polars' own
/// ``filter predicate must be of type `Boolean`, got `i32` ``, which names a dtype no Helix
/// program can spell.
///
/// WHAT IT PROVES, AND WHAT IT DOES NOT. `Col` is deliberately UNKNOWN: `df.where(@flag)` on
/// a boolean column is legitimate, and a bare column's type needs the schema. Everything a
/// bare column reaches is therefore left to the backend, which errors cleanly on it today
/// (verified: `where(@a)` on an Int column exits 1, `where(@a + 1)` exits 1). What is
/// rejected here is the family that has no schema question at all — a literal, arithmetic, a
/// negation of one — which is exactly the family that aborted: `1`, `0`, `-1`, `1 + 1`,
/// `not 1`, `1 and true`.
pub fn validate_predicate(pred: &ColExpr, line: usize, col: usize) -> Result<(), HelixError> {
    /// `Some(true)` = provably a condition, `Some(false)` = provably not one, `None` =
    /// depends on the frame's schema, so it is the backend's business.
    fn shape(e: &ColExpr) -> Option<bool> {
        match e {
            // A bare column may be a Boolean column; only the schema knows.
            ColExpr::Col(_) => None,
            ColExpr::Lit(Value::Bool(_)) => Some(true),
            ColExpr::Lit(_) => Some(false),
            // Comparisons always yield a condition, whatever their operands are.
            ColExpr::Binary(
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge,
                ..
            ) => Some(true),
            // `and`/`or` are conditions only if both sides are. `1 and true` is the shape
            // that aborted, and it is caught here rather than by the literal arm.
            ColExpr::Binary(BinOp::And | BinOp::Or, l, r) => match (shape(l), shape(r)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            // Arithmetic, bitwise and the rest are values, never conditions.
            ColExpr::Binary(..) => Some(false),
            // `not` preserves its operand's verdict: `not 1` is as wrong as `1`.
            ColExpr::Unary(UnOp::Not, inner) => shape(inner),
            ColExpr::Unary(..) => Some(false),
            // A null test is a condition whatever its operand holds — and so is a
            // float classification, and so is every string test in `StrFn` (the set is
            // Bool-only, which is what lets this stay a `Some(true)` rather than a
            // per-function question).
            ColExpr::IsMissing(_) | ColExpr::FloatPred(..) | ColExpr::StrMethod(..) => Some(true),
        }
    }
    if shape(pred) != Some(false) {
        return Ok(());
    }
    // Name what the user actually wrote, in Helix's vocabulary — never the engine's.
    // `a value of type X` rather than `a X` on purpose: it matches the phrasing already used
    // elsewhere ("a value of type Missing cannot be indexed") and sidesteps the article bug
    // that "a Int" would be.
    let what = match pred {
        ColExpr::Lit(v) => format!("a value of type {}", v.type_name()),
        ColExpr::Unary(UnOp::Not, _) => "`not` applied to a value, not to a condition".to_string(),
        ColExpr::Unary(..) => "an arithmetic expression".to_string(),
        ColExpr::Binary(BinOp::And | BinOp::Or, ..) => {
            "an `and`/`or` over something that is not a condition".to_string()
        }
        ColExpr::Binary(..) => "an arithmetic expression".to_string(),
        ColExpr::Col(_) => unreachable!("a bare column is never provably non-boolean"),
        ColExpr::IsMissing(_) | ColExpr::FloatPred(..) | ColExpr::StrMethod(..) => {
            unreachable!("a null test, a float predicate and a string test are always conditions")
        }
    };
    Err(
        HelixError::new(format!("a filter predicate must be a condition, but this is {what}"), line, col)
            .hint("compare a column, e.g. `.where(@age > 40)`, or name a boolean column, e.g. `.where(@is_adult)`."),
    )
}

/// Validate join keys against both frames' schemas (shared by every backend) so a
/// typo reads as a clean Helix error rather than an engine's lazy-plan dump.
///
/// "Shared by every backend" is now true. It was aspirational: only the polars
/// backend called this, and the dead-code allow below was gated on `dataframes`
/// alone — so a native-only build silently compiled an unused validator while the
/// native join produced its own, worse message.
#[cfg_attr(
    not(any(feature = "dataframes", feature = "native-df")),
    allow(dead_code)
)]
pub fn validate_join_keys(
    left_cols: &[String],
    right_cols: &[String],
    keys: &[String],
    line: usize,
    col: usize,
) -> Result<(), HelixError> {
    for k in keys {
        if !left_cols.iter().any(|c| c == k) {
            return Err(
                HelixError::new(format!("no column `{}` in the left frame", k), line, col)
                    .hint(format!("left columns: {}", left_cols.join(", "))),
            );
        }
        if !right_cols.iter().any(|c| c == k) {
            return Err(
                HelixError::new(format!("no column `{}` in the right frame", k), line, col)
                    .hint(format!("right columns: {}", right_cols.join(", "))),
            );
        }
    }
    Ok(())
}
