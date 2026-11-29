//! Abstract syntax tree.
//!
//! Nodes that can fail at runtime carry a (line, col) so the interpreter can
//! point errors back at the source.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

/// A writable type annotation on a function signature (the surface grammar).
/// Kept separate from the checker's richer internal `Type` (which also has
/// `Num`/`Unknown`/`Missing`/`Function`/`GroupBy`, which users can't write).
#[derive(Debug, Clone, PartialEq)]
pub enum TypeAnn {
    Int,
    Float,
    Num,
    String,
    Bool,
    Array,
    Tensor,
    DataFrame,
    Dna,
    /// The open kinds (field build, 1.45a): a wrong KIND of argument is refused at the
    /// call, and the value stays open inside the body — its fields, elements and methods
    /// answer `Unknown`, as an unannotated parameter's do. Every interesting parameter of a
    /// library is one of these, and they were the ones that could not be declared.
    Record,
    Dict,
    Tuple,
    Function,
    /// Explicitly anything — the checker's permissive top, written down.
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    /// `//` — euclidean (floor for positive divisors) integer division. Pairs with
    /// `%` (`rem_euclid`): `a == b*(a//b) + (a%b)`. `Int//Int` stays `Int`.
    FloorDiv,
    Mod,
    Pow,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    And,
    Or,
    /// `a ?? b` — `b` when `a` is `missing`, else `a`.
    Coalesce,
    /// Integer bitwise operators (both operands must be `Int`). They bind tighter
    /// than comparison and looser than `+`/`-` (Rust's ordering), so `a & 1 == 0`
    /// is `(a & 1) == 0` — no Python-style footgun.
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    pub fn symbol(&self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::FloorDiv => "//",
            BinOp::Mod => "%",
            BinOp::Pow => "**",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Gt => ">",
            BinOp::Le => "<=",
            BinOp::Ge => ">=",
            BinOp::And => "and",
            BinOp::Or => "or",
            BinOp::Coalesce => "??",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        }
    }
}

/// One piece of an interpolated string.
#[derive(Debug, Clone)]
pub enum InterpPart {
    Lit(String),
    /// An interpolation hole: the expression, plus an optional format spec parsed
    /// from the `:spec` suffix (`{x:.2f}`). With `None`, the value uses its default
    /// display; with `Some`, it is rendered through [`crate::strfmt::FormatSpec`].
    Expr(Box<Expr>, Option<crate::strfmt::FormatSpec>),
}

/// A `match`-arm pattern (v1: refutable literals, an irrefutable binding, and the
/// wildcard). A `Bind` or `Wildcard` matches anything (so it must come last); a
/// literal matches only an equal value.
#[derive(Debug, Clone)]
pub enum Pattern {
    /// `_` — matches anything, binds nothing.
    Wildcard,
    /// `name` — matches anything, binds the value to `name`.
    Bind(String),
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    /// `missing` — matches only an absent value.
    Missing,
    /// `(p, q)` — matches a tuple of the same arity, element-wise.
    Tuple(Vec<Pattern>),
    /// `{key: p, ...}` — matches a record that has each listed field, with each
    /// field's sub-pattern matching. Only the listed fields are checked (a partial
    /// match); the killer case is destructuring a `try` result: `{ok: true, value: v}`.
    Record(Vec<(String, Pattern)>),
    /// `a | b | c` — matches if any alternative matches. Alternatives must not bind
    /// variables (v1), so the arm's bindings are unambiguous.
    Or(Vec<Pattern>),
    /// `lo..hi` — matches a NUMBER in the half-open interval `[lo, hi)`: the same
    /// convention `range(lo, hi)` and `xs[lo:hi]` use, so adjacent bands tile exactly
    /// (`200..300` then `300..400` leaves no value in both and none in neither).
    ///
    /// Unlike the literal patterns, which test identity within one representation
    /// (`Pattern::Int` does not match a `Float`), this asks about MAGNITUDE and so
    /// matches any number in the interval however it is written. Bounds are held as
    /// `f64`; the parser refuses an integer bound too large to be exact.
    Range { lo: f64, hi: f64 },
}

/// One arm of a `match`: a pattern, an optional `if` guard (evaluated with the
/// pattern's bindings in scope — the arm is taken only if the guard holds), and the
/// result body.
#[derive(Debug, Clone)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
}

/// One part of a record update, in written order: a `...spread`, or a named field.
#[derive(Debug, Clone)]
pub enum RecordPart {
    Spread(Expr),
    Field(String, Expr),
}

impl RecordPart {
    /// The expression a part evaluates: the spread's, or the field's value.
    pub fn expr(&self) -> &Expr {
        match self {
            RecordPart::Spread(e) | RecordPart::Field(_, e) => e,
        }
    }

    pub fn expr_mut(&mut self) -> &mut Expr {
        match self {
            RecordPart::Spread(e) | RecordPart::Field(_, e) => e,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Expr {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    /// An interpolated string: literal chunks interleaved with `{expr}` parts.
    Interp(Vec<InterpPart>),
    /// The `missing` literal — absent data.
    Missing,
    Ident {
        name: String,
        line: usize,
        col: usize,
    },
    /// A DataFrame column reference written with the `@` sigil: `@age`. Unlike a
    /// bare `Ident`, this is *unambiguously* a column (never a variable), so it
    /// kills the column/variable shadowing class of bugs and lets tooling resolve
    /// columns directly. Only meaningful inside a DataFrame verb argument
    /// (`where`/`select`/`group`/`sort`/`with`/aggregations); evaluating it as an
    /// ordinary expression is an error.
    Column {
        name: String,
        line: usize,
        col: usize,
    },
    Array(Vec<Expr>),
    /// A tuple literal: `(a, b)`, `(x,)`. Fixed-size, heterogeneous.
    Tuple(Vec<Expr>),
    /// A record literal: `{name: "Ada", age: 41}` (ordered, identifier keys).
    Record(Vec<(String, Expr)>),
    /// A record update: `{ ...base, status: 500, ...more }` — its PARTS in written order, the
    /// first a spread. Each spread contributes a record's (or a dict's) fields, each named
    /// field one value, and a later part wins over an earlier one for the same name (field
    /// build, 1.49: two reusable query fragments merge as `{...ADULTS, ...NEWEST}`). The one
    /// clean way to derive a modified record from an immutable one; `{ ...base }` is a shallow
    /// copy.
    RecordUpdate {
        parts: Vec<RecordPart>,
        line: usize,
        col: usize,
    },
    /// Field access on a record: `r.name` (no parens — `r.method()` is a `Method`).
    Field {
        recv: Box<Expr>,
        name: String,
        line: usize,
        col: usize,
    },
    /// A DESTRUCTURED field — `let {a, b} = e in …` reads `a` and `b` through this node.
    /// The value if the record has the field, `missing` if it does not: the answer `get`
    /// gives, and the reason a destructure can name an optional key. A plain `.a` refuses
    /// instead, which is right for an access and wrong here. Written only by the parser's
    /// `destructure_record`; there is no surface spelling for it.
    FieldOrMissing {
        recv: Box<Expr>,
        name: String,
        line: usize,
        col: usize,
    },
    /// A DESTRUCTURED position — `let [a, b] = e in …` reads `a` and `b` through this node,
    /// and so does the statement `a, b = e`. Part `index` of a value that must be a tuple or
    /// an array of exactly `names` parts — or, when the pattern ends in `...rest`, of at least
    /// `names`, the read at `index == names` answering the rest (an array's rest is an array,
    /// a tuple's a tuple). A value of another type, or of the wrong length, is the error
    /// `a, b = …` has always given; a plain `e[i]` would say "index out of bounds" and let
    /// `[a, b] = [1, 2, 3]` pass. Written only by the parser's `destructure_positions`; there
    /// is no surface spelling for it.
    Part {
        recv: Box<Expr>,
        index: usize,
        names: usize,
        rest: bool,
        line: usize,
        col: usize,
    },
    Unary {
        op: UnOp,
        expr: Box<Expr>,
        line: usize,
        col: usize,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
        line: usize,
        col: usize,
    },
    /// Free function call, e.g. `print(x)`, `dna("ATGC")`.
    Call {
        name: String,
        args: Vec<Expr>,
        line: usize,
        col: usize,
    },
    /// Method call, e.g. `xs.mean()`, `seq.kmers(3)`.
    Method {
        recv: Box<Expr>,
        name: String,
        args: Vec<Expr>,
        /// Named arguments (`k: v`). Only ever non-empty for a *qualified module call*
        /// (`dep.f(a, k: v)`), which the module loader resolves into a plain positional
        /// `Call` against the callee's signature. A named argument on a genuine method call
        /// (a value's method) is rejected by the type checker — so no engine sees a `Method`
        /// with a non-empty `named`.
        named: Vec<(String, Expr)>,
        /// The free function this call site falls back to when dispatch fails — the UFCS
        /// half of ADR 0045 — as the name it actually resolves to. `None` means "the same
        /// name as the method", which is right for a single-file program and for every
        /// method call that has no such function.
        ///
        /// IT HAS TO BE A SEPARATE FIELD because the two names differ. `module::load`
        /// namespaces every top-level name once a second file is involved (`fn where`
        /// becomes `m0$where`), but a METHOD name is not a top-level name and must stay
        /// as written or it would match no type's table. Resolving the fallback from the
        /// method name is what made a single `import` line silently disable UFCS for every
        /// verb that collides with a built-in method.
        ufcs: Option<String>,
        line: usize,
        col: usize,
    },
    /// Call a first-class function *value* produced by an expression, not a bare
    /// name: `(rec.handler)(x)`, `(fns[i])(x)`. `Call` handles the bare-name case
    /// (which also resolves builtins); this handles everything else — the callee is
    /// evaluated to a `Value` and must be a function. Positional args only.
    CallValue {
        callee: Box<Expr>,
        args: Vec<Expr>,
        line: usize,
        col: usize,
    },
    /// Indexing, e.g. `xs[0]`, `xs[-1]`.
    Index {
        recv: Box<Expr>,
        index: Box<Expr>,
        line: usize,
        col: usize,
    },
    /// Slicing, e.g. `xs[1:3]`, `xs[:n]`, `xs[::2]`, `xs[::-1]` (Python semantics).
    Slice {
        recv: Box<Expr>,
        start: Option<Box<Expr>>,
        stop: Option<Box<Expr>>,
        step: Option<Box<Expr>>,
        line: usize,
        col: usize,
    },
    /// `x => body` or `(a, b) => body` — an anonymous function. Currently only
    /// meaningful as an argument to `map`/`filter`/`where`/`reduce`; `it` is the
    /// implicit one-parameter shorthand.
    Lambda {
        params: Vec<String>,
        /// Parallel to `params`: the optional `: Type` on each — `(x: Int) => x` (field
        /// build, 1.45b). Empty when none was written; the single-parameter `x => …` form
        /// has no annotation syntax. Checked by `helix check` exactly as a `fn`'s are, and
        /// inert at run time, exactly as a `fn`'s are.
        anns: Vec<Option<TypeAnn>>,
        /// Trailing literal defaults — `(x, n = 10) => …` carries `[10]`. A call short of
        /// `params.len()` by at most this many is padded at run time (`settle_args` in the
        /// walker, `settle_short` in the VM); the checker knows the range as `required`.
        defaults: Vec<Expr>,
        /// SHARED, not owned. Every closure the walker creates from this site holds this
        /// node, so "same code" is a pointer comparison — the fact function equality is
        /// built on (`values_equal`) — and creating a closure copies a pointer, not a
        /// tree. Passes that rewrite in place go through `Arc::make_mut`, which is free
        /// while the count is one, as it is until a program runs. An `Arc`, not an `Rc`, so
        /// that a parsed module can be kept for the process and handed to the next app's
        /// thread (`module::parsed_std`); a kept body is shared, and copied on its first write.
        body: std::sync::Arc<Expr>,
        /// `Some(path)` when this lambda was SYNTHESIZED from a bare bound function —
        /// `xs.map(double)` reads as `(it) => double(it)` — and `path` is the `double` it
        /// came from. The array reading uses the lambda, so kernels, the checker and the
        /// walker see what they always saw; a reading that hands the argument to a
        /// FUNCTION VALUE — a record's field, a free fn via UFCS — or that resolves a
        /// COLUMN NAME (a frame's `where`, in `ast_to_colexpr`) uses the path
        /// (`bound_origin`), so the value arrives rather than a wrapper. `R.all(U)` gave
        /// the field a lambda (a field build's finding) because the parser decided before
        /// the receiver existed; the decision is now carried to the consumer that knows it.
        bound: Option<Box<Expr>>,
    },
    /// `let a = x, b = y in body` — local bindings scoped to `body` (an
    /// expression). Bindings are sequential: later ones can use earlier ones.
    Let {
        bindings: Vec<(String, Expr)>,
        body: Box<Expr>,
        /// Written as `do { … }` rather than `let … in …`.
        ///
        /// The two lower to the SAME node — a `do` block's statements become bindings,
        /// with a bare statement bound to a throwaway `$do<N>` — so nothing else can tell
        /// them apart, and a lint that advised "use `do { … }`" was firing on blocks that
        /// already were one. Semantically irrelevant: no engine reads this.
        from_do: bool,
    },
    /// `if cond then a else b` — a value-producing expression, not a statement.
    If {
        cond: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Box<Expr>,
        line: usize,
        col: usize,
    },
    /// `try EXPR` — evaluate `EXPR`, catching any runtime error. Yields a record
    /// `{ok, value, error}`: on success `{ok: true, value: <result>, error: missing}`,
    /// on a runtime error `{ok: false, value: missing, error: <message>}`.
    Try {
        expr: Box<Expr>,
        line: usize,
        col: usize,
    },
    /// `match e { pat [if guard] => result, ... }` — try each arm against `e` in
    /// order; the first whose pattern matches (and whose optional `guard` holds,
    /// evaluated with the pattern's bindings in scope) yields its result. A
    /// value-producing expression (like `if`), not a statement.
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
        line: usize,
        col: usize,
    },
}

impl Expr {
    /// The source position of this expression, for error reporting. Variants that
    /// carry an explicit `(line, col)` return it; the few that don't (literals,
    /// `let`/lambda) return `(0, 0)` — those can't be the source of a positioned
    /// runtime render error in practice.
    pub fn position(&self) -> (usize, usize) {
        match self {
            Expr::Ident { line, col, .. }
            | Expr::Column { line, col, .. }
            | Expr::Field { line, col, .. }
            | Expr::FieldOrMissing { line, col, .. }
            | Expr::Part { line, col, .. }
            | Expr::Unary { line, col, .. }
            | Expr::Binary { line, col, .. }
            | Expr::Call { line, col, .. }
            | Expr::Method { line, col, .. }
            | Expr::CallValue { line, col, .. }
            | Expr::RecordUpdate { line, col, .. }
            | Expr::Index { line, col, .. }
            | Expr::Slice { line, col, .. }
            | Expr::If { line, col, .. }
            | Expr::Try { line, col, .. }
            | Expr::Match { line, col, .. } => (*line, *col),
            _ => (0, 0),
        }
    }

    /// A human label for a call target that is an expression rather than a bare
    /// name (used by [`Expr::CallValue`] in "`X` is not a function" / arity errors).
    /// Both engines derive it from the same AST node so their error text stays
    /// byte-identical — the differential oracle depends on that.
    pub fn call_label(&self) -> String {
        match self {
            Expr::Field { name, .. } => name.clone(),
            Expr::Ident { name, .. } => name.clone(),
            // `(fs[0])(…)` errors used to say "`this value` expects …" — render
            // the indexing the user actually wrote when it's simple enough.
            Expr::Index { recv, index, .. } => match (recv.as_ref(), index.as_ref()) {
                (Expr::Ident { name, .. }, Expr::Int(i)) => format!("{name}[{i}]"),
                (Expr::Ident { name, .. }, Expr::Ident { name: i, .. }) => {
                    format!("{name}[{i}]")
                }
                _ => "this value".to_string(),
            },
            _ => "this value".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Stmt {
    /// `x = expr` (mutable=false) or `mut x = expr` (mutable=true).
    /// Whether this defines a new binding or reassigns is resolved at runtime.
    /// `exported` is set by a leading `export` (only meaningful at a module's top
    /// level — it marks the binding as part of the module's public surface; ADR 0019).
    Assign {
        name: String,
        mutable: bool,
        exported: bool,
        value: Expr,
        line: usize,
        col: usize,
    },
    /// `fn name(a: T, b) -> R = expr` — a named function definition.
    /// Parameter and return annotations are optional (inferred when absent).
    /// `exported` mirrors `Assign` — a leading `export` makes it part of the public API.
    Func {
        name: String,
        params: Vec<(String, Option<TypeAnn>)>,
        /// Per-parameter default value, parallel to `params` (`None` = required). Defaults
        /// are literal expressions (`= 0`, `= true`, `= ""`, `= missing`). Kept on the node —
        /// not just in the parser's call-resolution table — so the module loader can fill a
        /// default when a *qualified* call `dep.f(...)` omits a trailing argument (the parser
        /// only sees same-file signatures, so cross-module defaults must live on the AST).
        defaults: Vec<Option<Expr>>,
        ret: Option<TypeAnn>,
        exported: bool,
        body: Expr,
        line: usize,
        col: usize,
    },
    /// `import a.b.c [as alias]` — load the module at the relative path
    /// `a/b/c.helix` and make its `export`ed definitions reachable as `alias.member`
    /// (the alias defaults to the last path segment, `c`; private names are not
    /// reachable — ADR 0019). Resolved and stripped by the module loader before
    /// type-checking; the rest of the pipeline never sees it.
    Import {
        /// Path segments, e.g. `["math", "stats"]` for `import math.stats`.
        segments: Vec<String>,
        /// The namespace the module is reached through — the `as` name, or the
        /// last path segment when no `as` clause is given. Unused for a selective
        /// import, which binds the chosen names directly rather than a namespace.
        alias: String,
        /// What the import binds: the whole module under `alias`, a chosen list of
        /// names unqualified, or every export unqualified (the glob form).
        names: ImportNames,
        line: usize,
        col: usize,
    },
    Expr(Expr),
}

impl Expr {
    /// The argument a FUNCTION VALUE should receive: the bound path a synthesized lambda
    /// came from (`Lambda.bound`), or the expression itself.
    pub fn bound_origin(&self) -> &Expr {
        match self {
            Expr::Lambda { bound: Some(origin), .. } => origin,
            e => e,
        }
    }
}

/// What an `import` binds (ADR 0019, and its 2026-09-05 addendum for the glob form).
#[derive(Debug, Clone, PartialEq)]
pub enum ImportNames {
    /// `import a.b [as alias]` — the whole module, reached through the alias.
    Module,
    /// `import a.b.{x, y}` — these names, unqualified.
    Selected(Vec<String>),
    /// `import a.b.*` [`except {x, y}`] — every exported name but those, unqualified.
    Glob { except: Vec<String> },
}
