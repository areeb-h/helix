//! Tree-walking interpreter.

use std::rc::Rc;

use rustc_hash::FxHashMap;

use crate::ast::{BinOp, Expr, Stmt, UnOp};
use crate::backend::Df;
use crate::dataframe;
use crate::error::{suggest, HelixError};
use crate::symbol::Symbol;
use crate::tensor;
use crate::value::Value;

struct Binding {
    value: Value,
    mutable: bool,
}

/// Guards against runaway NON-TAIL recursion with a graceful error well before
/// the dedicated 2 GiB eval thread's stack overflows. Calibrated conservatively:
/// a debug build costs ~25 KB of native stack per Helix call, so even a complex
/// function body stays comfortably inside the stack at this depth. See `run_on_big_stack` (cli.rs).
/// SHARED with the bytecode VM (whose heap frames could go far deeper) so both
/// engines exhaust recursion at the same depth with the identical error — the
/// bit-identical mandate. Tail calls don't count: both engines reuse the frame
/// (the walker's trampoline in `call_function`, the VM's `TailCallFn`).
pub(crate) const MAX_CALL_DEPTH: usize = 20_000;

/// The tree-walker recurses on the NATIVE stack, and what one Helix call costs there
/// depends on the function's shape: measured in the gate build at 3.8 KB for
/// `g(1, 2, f(n - 1))`, 5.7 KB for `n + f(n - 1)`, 9.3 KB through a record literal,
/// 11 KB through `map`'s callback, 13 KB under a few nested parentheses — and ~25x that
/// in a debug build. A fixed thread stack therefore either aborted below
/// `MAX_CALL_DEPTH` (a SIGABRT where the VM, whose frames are on the heap, answers) or had
/// to be sized for the worst shape anyone writes. So every call checks the stack it has
/// left, and below this red zone continues on a fresh segment of `STACK_SEGMENT` bytes
/// (`stacker::maybe_grow`). The red zone is what ONE call may use before the next check:
/// a body's own expression nesting, between two calls.
pub(crate) const STACK_RED_ZONE: usize = if cfg!(debug_assertions) { 16 << 20 } else { 1 << 20 };
pub(crate) const STACK_SEGMENT: usize = if cfg!(debug_assertions) { 256 << 20 } else { 32 << 20 };

/// Ceiling on a single interpolated string's byte length. Interpolation nests, so
/// a doubling loop could otherwise grow a string until the allocator aborts; 1 GiB
/// is far past any legitimate message and leaves headroom under typical limits.
pub(crate) const MAX_STRING_LEN: usize = 1 << 30;

/// A body's `(local, field)` pairs whose read may take the field (`bytecode::take_heads_for`).
type TakeHeads = Rc<Vec<(String, String)>>;

pub struct Interp {
    /// The current frame's LOCALS: parameters, captured upvalues, `let`/binder/
    /// match bindings. Swapped out wholesale at every function-call boundary
    /// (`call_function` `mem::take`s it), so a callee can never see its
    /// caller's locals — name resolution is locals-then-globals, exactly the
    /// VM's local→upvalue→`LoadGlobal`. (A single flat map here used to give
    /// callees DYNAMIC scoping: a callee reading a global saw the caller's
    /// shadowing `let`/param — a verified walker/VM divergence.)
    env: FxHashMap<String, Binding>,
    /// Top-level bindings (globals + the seeded constants), resolved live —
    /// never captured, never hidden by the call-boundary swap.
    globals: FxHashMap<String, Binding>,
    /// Names declared by a top-level `fn` whose binding is the function itself
    /// (not the `mut`-collision case, where the mutable global keeps ownership).
    /// Reassigning or `mut`-re-declaring one is an error on BOTH engines: the
    /// VM binds `CallFn` targets at compile time, so late rebinding could never
    /// be honored there — forbidding it keeps the engines bit-identical.
    fn_decls: std::collections::HashSet<String>,
    /// Top-level `fn` names bound UP FRONT by [`Interp::hoist_top_level_fns`], so their
    /// definition statement knows not to bind them a second time (which would look like a
    /// reassignment of an immutable binding and error). See ADR 0027.
    hoisted: std::collections::HashSet<String>,
    depth: usize,
    /// A constant-folding sandbox (ADR 0050): impure builtins, authority, unknown names,
    /// writes to `fold_mut_names` and unbounded work abandon the evaluation instead of
    /// running. Read on the call, builtin and comprehension paths only — one predictable
    /// branch, false for every engine run.
    fold_mode: bool,
    /// `fold_mode`, or a [`crate::limits::Budget`] in `budget`: the one flag the call and
    /// comprehension paths test, so an engine run with no limits pays the same single
    /// predictable branch it paid for `fold_mode` alone (ADR 0074).
    metered: bool,
    /// The evaluation's step budget (ADR 0074), when it counts.
    budget: Option<Rc<crate::limits::Budget>>,
    /// The runtime's trip wire (ADR 0074): its ceiling is what the call depth is compared with.
    wire: std::sync::Arc<crate::limits::Wire>,
    /// The current body's `(local, field)` pairs whose read may TAKE the field — the
    /// tree-walker's twin of the compiler's `take_heads` (ADR 0029, record-field
    /// amendment). Set per frame by `call_function` and per fold by `reduce`; saved and
    /// restored at the same boundaries as `env`, so a callee never sees its caller's.
    take_heads: TakeHeads,
    /// `take_heads_for` per function body, computed once. The entry holds the body's `Rc`,
    /// which keeps its address from being reused by a different body (a REPL frees old
    /// statements) — a stale entry would license a take the analysis never proved.
    take_cache: FxHashMap<usize, (Rc<Expr>, TakeHeads)>,
    fold_mut_names: std::collections::HashSet<String>,
    /// Every top-level name the program binds — what a frame verb's resolver must tell from
    /// a column's name when the sandbox does not hold it (`fold_unknown_name`).
    fold_top_names: std::collections::HashSet<String>,
}

/// Result of running a statement: the value (for REPL auto-printing) and
/// whether it was a bare expression worth echoing.
pub struct StmtOutcome {
    pub value: Value,
    pub is_expr: bool,
}

/// Outcome of evaluating a function body in tail position — either a final
/// value, or a tail call to an unshadowed top-level `fn` that
/// `call_function`'s trampoline runs in the SAME frame (the walker's TCO;
/// mirrors `bytecode::tco_peephole`'s `CallFn`→`TailCallFn` rewrite exactly).
enum TailFlow {
    Value(Value),
    Call {
        /// The callee's declared name (an `Rc` clone — tail hops allocate
        /// nothing for diagnostics that almost never fire).
        name: std::rc::Rc<str>,
        func: std::rc::Rc<crate::value::FuncVal>,
        args: Vec<Value>,
        line: usize,
        col: usize,
    },
}

/// The call-arity refusal, worded identically at every layer — checker, VM, walker — and
/// for builtins and user functions alike: `takes N argument(s)`, or `takes M to N
/// arguments` for a function with defaults. It used to read `expects` for user functions
/// (and for the builtins that came through here) and `takes` for the rest: two spellings
/// of one refusal, which a field build noticed.
/// The fields a `...spread` contributes: a record's, or a dict's string keys as fields (the
/// request-builder shape — known typed fields plus a bag of caller options). Anything else has
/// no fields to give.
pub(crate) fn spread_fields(
    v: &Value,
    line: usize,
    col: usize,
) -> Result<Rc<crate::value::Fields>, HelixError> {
    match v {
        Value::Record(f) => Ok(f.clone()),
        Value::Dict(map) => Ok(Rc::new(
            crate::value::dict_as_record_fields(map).map_err(|m| HelixError::new(m, line, col))?.into(),
        )),
        other => Err(HelixError::new(
            format!(
                "`...` record update needs a record, got {}",
                crate::value::with_article(other.type_name())
            ),
            line,
            col,
        )
        .hint("the spread base must be a record or a dict, e.g. `{ ...resp, status: 500 }`.")),
    }
}

/// Set (override) or append one field of a record being built — a later part wins.
pub(crate) fn set_field(out: &mut Vec<(Symbol, Value)>, sym: Symbol, val: Value) {
    match out.iter_mut().find(|(s, _)| *s == sym) {
        Some(slot) => slot.1 = val,
        None => out.push((sym, val)),
    }
}

/// Spread `v`'s fields into a record being built, each winning over a same-named earlier
/// one. Shared by the walker's fold and the VM's `UpdateRecord`/`SpreadRecord`, so the
/// engines cannot disagree about what came out.
pub(crate) fn spread_into(
    out: &mut Vec<(Symbol, Value)>,
    v: &Value,
    line: usize,
    col: usize,
) -> Result<(), HelixError> {
    let fields = spread_fields(v, line, col)?;
    if out.is_empty() {
        out.extend(fields.iter().cloned());
        return Ok(());
    }
    for (s, val) in fields.iter() {
        set_field(out, *s, val.clone());
    }
    Ok(())
}

pub(crate) fn arity_err(name: &str, min: usize, max: usize, got: usize, line: usize, col: usize) -> HelixError {
    let want = if min == max {
        format!("{min} argument{}", if min == 1 { "" } else { "s" })
    } else {
        format!("{min} to {max} arguments")
    };
    HelixError::new(format!("`{name}` takes {want}, got {got}"), line, col)
}

/// `dict(pairs)` — Python's way to build a dict from pairs, and the commonest wrong call
/// of `dict`. One refusal for the checker and every engine: the bare arity error named no
/// way forward, and the engines' own wording differed from the checker's.
pub(crate) fn dict_arity_err(got: usize, line: usize, col: usize) -> HelixError {
    arity_err("dict", 0, 0, got, line, col).hint(
        "`dict()` is the empty Dict; build one from pairs with `pairs.to_dict()` \
         (an array of `(key, value)` tuples or 2-arrays), or counts with `xs.frequencies().to_dict()`.",
    )
}

/// The value of a literal default (`= 0`, `= -5`, `= ""`, `= true`, `= missing`) — the
/// only shapes the parser admits — so a function value can carry its defaults.
pub(crate) fn const_default_value(e: &Expr) -> Option<Value> {
    Some(match e {
        Expr::Int(i) => Value::Int(*i),
        Expr::Float(f) => Value::Float(*f),
        Expr::Str(s) => Value::Str(Rc::new(s.clone())),
        Expr::Bool(b) => Value::Bool(*b),
        Expr::Missing => Value::Missing,
        Expr::Unary { op: crate::ast::UnOp::Neg, expr, .. } => match const_default_value(expr)? {
            Value::Int(i) => Value::Int(i.checked_neg()?),
            Value::Float(f) => Value::Float(-f),
            _ => return None,
        },
        Expr::Array(items) => {
            Value::array(items.iter().map(const_default_value).collect::<Option<Vec<_>>>()?)
        }
        Expr::Tuple(items) => Value::tuple(
            items.iter().map(const_default_value).collect::<Option<Vec<_>>>()?,
        ),
        Expr::Record(fields) => Value::record(
            fields
                .iter()
                .map(|(k, v)| Some((Symbol::intern(k), const_default_value(v)?)))
                .collect::<Option<Vec<_>>>()?,
        ),
        _ => return None,
    })
}

/// A declaration's trailing defaults (its parallel `Option` list), as values.
pub(crate) fn trailing_defaults(defaults: &[Option<Expr>]) -> Vec<Value> {
    defaults.iter().flatten().filter_map(const_default_value).collect()
}

/// Pad a call short of its parameters with the function's trailing defaults, or refuse
/// the count: `(x, n = 10) => …` called with one argument runs with two. Shared by the
/// walker's calls and by the VM's function-valued-field route, which holds its
/// arguments as a `Vec` too.
pub(crate) fn settle_args(
    name: &str,
    params: usize,
    defaults: &[Value],
    mut args: Vec<Value>,
    line: usize,
    col: usize,
) -> Result<Vec<Value>, HelixError> {
    if args.len() == params {
        return Ok(args);
    }
    let min = params - defaults.len();
    if args.len() < params && args.len() >= min {
        args.extend(defaults[args.len() - min..].iter().cloned());
        return Ok(args);
    }
    Err(arity_err(name, min, params, args.len(), line, col))
}

/// Check a `match` arm guard's value. Shared by the walker and the VM's
/// `Op::GuardCheck` so the wording is byte-identical (the differential oracle
/// compares error messages) — and guard-specific, instead of borrowing the
/// `if`-condition or generic-boolean wording, which misled ("`if` condition…")
/// for a construct the user never wrote.
pub(crate) fn guard_bool(v: &Value, line: usize, col: usize) -> Result<bool, HelixError> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::Missing => Err(HelixError::new(
            "`match` guard is `missing` — cannot decide the arm",
            line,
            col,
        )
        .hint("handle the missing case first, e.g. `x if x.is_missing() => ...`.")),
        other => Err(HelixError::new(
            format!("a `match` guard must be a boolean, found a value of type {}", other.type_name()),
            line,
            col,
        )
        .hint("write a condition, e.g. `x if x > 0 => ...`.")),
    }
}

impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

/// **The** seeded numeric constants: name, value, and how the language describes
/// the name when a program tries to rebind it.
///
/// This list used to be written out SIX times — the interpreter's globals, the
/// bytecode compiler's global table, the checker's `env`, the checker's
/// `value_globals`, the module loader's shadow refusal, and the error message's
/// description table. Adding `nan` in v0.6.0 hit exactly the failure that shape
/// invites: three of the six were updated, so `helix check` said `ok` and `helix
/// run` said "`nan` is not defined" for the same one-line program. Six copies of one
/// fact will always drift; the fix is not more care, it is one copy.
pub const SEEDED_CONSTANTS: &[(&str, f64, &str)] = &[
    ("pi", std::f64::consts::PI, "3.14159..."),
    ("e", std::f64::consts::E, "Euler's number, 2.71828..."),
    ("inf", f64::INFINITY, "positive infinity"),
    ("nan", f64::NAN, "not-a-number"),
];

/// Every name predefined at the top level — the numeric constants plus the `python`
/// interop handle, which is seeded the same way but is not a number.
pub fn seeded_names() -> impl Iterator<Item = &'static str> {
    SEEDED_CONSTANTS.iter().map(|(n, _, _)| *n).chain(std::iter::once("python"))
}

impl Interp {
    pub fn new() -> Self {
        let mut globals = FxHashMap::default();
        // The math constants are predefined immutable bindings — from the one list
        // (`SEEDED_CONSTANTS`), so this cannot drift from the compiler's or the
        // checker's idea of what exists. `nan` joined them in v0.6.0: a doctrine
        // whose first sentence is "NaN is an ordinary Float value" (ADR 0036 policy
        // 3) cannot coherently refuse to let you write one.
        for (name, value, _) in SEEDED_CONSTANTS {
            globals.insert(
                (*name).to_string(),
                Binding { value: Value::Float(*value), mutable: false },
            );
        }
        // The `python` interop entry point — an opaque namespace handle. Always
        // present; without the `python` build feature its methods return a clean
        // "rebuild with --features python" error (see `crate::python`).
        globals.insert(
            "python".to_string(),
            Binding {
                value: Value::PyObject(std::rc::Rc::new(crate::python::PyHandle::namespace())),
                mutable: false,
            },
        );
        Interp {
            env: FxHashMap::default(),
            globals,
            fn_decls: std::collections::HashSet::new(),
            hoisted: std::collections::HashSet::new(),
            depth: 0,
            fold_mode: false,
            metered: false,
            budget: None,
            wire: crate::limits::wire_here(),
            take_heads: Rc::new(Vec::new()),
            take_cache: FxHashMap::default(),
            fold_mut_names: std::collections::HashSet::new(),
            fold_top_names: std::collections::HashSet::new(),
        }
    }

    /// The constant-folding sandbox (ADR 0050): a walker that refuses to run anything a
    /// load-time evaluation must not.
    pub(crate) fn sandbox() -> Self {
        let mut i = Self::new();
        i.fold_mode = true;
        i.metered = true;
        i
    }

    /// Run within `budget` (ADR 0074): every call, tail hop and comprehension element takes a
    /// step from it.
    pub(crate) fn set_budget(&mut self, budget: Option<Rc<crate::limits::Budget>>) {
        self.metered = self.fold_mode || budget.is_some();
        self.budget = budget;
    }

    /// A call's step under a budget (ADR 0074). Out of line: an unmetered run tests `metered`
    /// and goes on, and the fold charges its fuel inline, as it always did.
    #[cold]
    #[inline(never)]
    fn meter_call(&self) -> Result<(), HelixError> {
        if let Some(b) = &self.budget {
            b.step()?;
        }
        Ok(())
    }

    /// A tail hop's step under a budget. The step is taken AFTER the hop's arity is settled, which is
    /// where the VM's `TailCallFn` takes it, so a hop that is both short of arguments and
    /// over budget reports the same error on both engines.
    #[cold]
    #[inline(never)]
    fn meter_hop(
        &self,
        name: &str,
        f: &crate::value::FuncVal,
        args: &mut Vec<Value>,
        line: usize,
        col: usize,
    ) -> Result<(), HelixError> {
        if let Some(b) = &self.budget {
            *args = settle_args(name, f.params.len(), &f.defaults, std::mem::take(args), line, col)?;
            b.step()?;
        }
        Ok(())
    }

    /// The evaluation's budget, if it has one (a `within` may have given it one).
    pub(crate) fn budget(&self) -> Option<Rc<crate::limits::Budget>> {
        self.budget.clone()
    }

    /// Whether a limit has tripped (ADR 0074): then nothing catches the error but the
    /// `within` whose limit it was (none, for the wire's).
    pub(crate) fn limit_tripped(&self) -> bool {
        self.wire.stopped() || self.budget.as_ref().is_some_and(|b| b.tripped())
    }

    /// The runtime's trip wire, for the VM this interpreter hosts the builtins of.
    pub(crate) fn wire(&self) -> std::sync::Arc<crate::limits::Wire> {
        self.wire.clone()
    }

    /// Whether the runtime's wire has tripped: its error passes every `within` too.
    pub(crate) fn wire_tripped(&self) -> bool {
        self.wire.stopped()
    }

    /// How often a comprehension's loop looks (ADR 0074), as a mask of the element's index:
    /// every 4096 elements at the wire, or at every element when a budget takes its step.
    #[inline]
    pub(super) fn look_every(&self) -> usize {
        if self.budget.is_some() { 0 } else { 4095 }
    }

    /// A comprehension's look: the element's step under a budget, else the wire.
    #[inline(never)]
    pub(super) fn look(&self, line: usize, col: usize) -> Result<(), HelixError> {
        match &self.budget {
            Some(b) => b.step(),
            None => self.wire_check(line, col),
        }
    }

    pub(super) fn wire_check(&self, line: usize, col: usize) -> Result<(), HelixError> {
        if self.wire.ceiling().load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return Err(crate::limits::past_ceiling_of(&self.wire, line, col));
        }
        Ok(())
    }

    /// The top-level `mut` names a sandbox refuses to write.
    pub(crate) fn set_fold_mut_names(&mut self, names: std::collections::HashSet<String>) {
        self.fold_mut_names = names;
    }

    /// Every top-level name the program binds (ADR 0050; see `fold_unknown_name`).
    pub(crate) fn set_fold_top_names(&mut self, names: std::collections::HashSet<String>) {
        self.fold_top_names = names;
    }

    /// A name a frame verb resolved and did not find (ADR 0050). In the sandbox, a
    /// top-level name of the program — one not yet asked for, a mutable, one the sandbox
    /// could not evaluate — abandons the attempt, remembering the name so a pending one is
    /// bound on demand and the attempt retried; any other name is a column's, and the verb
    /// answers exactly as it does for the engines.
    pub(crate) fn fold_unknown_name(&self, name: &str) {
        if self.fold_mode && self.fold_top_names.contains(name) {
            crate::fold::refuse_name(name);
        }
    }

    pub(crate) fn is_declared_fn(&self, name: &str) -> bool {
        self.fn_decls.contains(name)
    }

    pub(crate) fn has_global(&self, name: &str) -> bool {
        self.globals.contains_key(name)
    }

    pub(crate) fn global_is_record(&self, name: &str) -> bool {
        matches!(self.globals.get(name), Some(Binding { value: Value::Record(_), .. }))
    }

    pub(crate) fn global_is_function(&self, name: &str) -> bool {
        matches!(self.globals.get(name), Some(Binding { value: Value::Function(_), .. }))
    }

    pub(crate) fn forget_global(&mut self, name: &str) {
        self.globals.remove(name);
    }

    /// The value a top-level name holds, if any.
    pub(crate) fn global_value(&self, name: &str) -> Option<&Value> {
        self.globals.get(name).map(|b| &b.value)
    }

    /// Hold `value` under a top-level immutable name — a binding hoisted for a
    /// devirtualized closure (ADR 0051), given to the sandbox directly as the engines will
    /// be given it by the statement placed first.
    pub(crate) fn hold_global(&mut self, name: String, value: Value) {
        self.globals.insert(name, Binding { value, mutable: false });
    }

    /// Resolve a name: the current frame's locals first, then the globals —
    /// the VM's local→upvalue→`LoadGlobal` order.
    fn lookup(&self, name: &str) -> Option<&Binding> {
        self.env.get(name).or_else(|| self.globals.get(name))
    }

    pub fn run(&mut self, program: &[Stmt]) -> Result<(), HelixError> {
        self.hoist_top_level_fns(program);
        for stmt in program {
            self.exec(stmt)?;
        }
        Ok(())
    }

    /// Bind every top-level `fn` before the first statement runs — ADR 0027's "a top-level
    /// `fn` is file-scoped". This is the half of that decision the WALKER owns: the compiled
    /// engines already register functions before running via the bytecode PASS ONE, and it was
    /// the walker's resolve-at-call-time that made a builtin shadow depend on where you
    /// stood in the file. `fn use(v) = round(v)` now means the user's `round` on both sides
    /// of `fn round`'s definition, not the builtin above it and the user's below.
    ///
    /// COLLISIONS DO NOT MOVE. A name that a top-level `Assign` binds, or that
    /// is already a seeded global, is skipped — so `fn inf(x)` over the immutable `inf`, and
    /// `mut f = 5` followed by `fn f(x)`, keep their definition-point behaviour exactly.
    /// Both sets are known statically, before anything runs.
    fn hoist_top_level_fns(&mut self, program: &[Stmt]) {
        let assigned: std::collections::HashSet<&str> = program
            .iter()
            .flat_map(|s| match s {
                Stmt::Assign { name, .. } => vec![name.as_str()],
                _ => Vec::new(),
            })
            .collect();
        for stmt in program {
            if let Stmt::Func { name, params, defaults, body, .. } = stmt
                && !assigned.contains(name.as_str())
                && !self.globals.contains_key(name)
                && !self.hoisted.contains(name)
            {
                let param_names: Vec<String> = params.iter().map(|(n, _)| n.clone()).collect();
                let f = Value::Function(Rc::new(crate::value::FuncVal {
                    params: Rc::new(param_names),
                    body: Rc::new(body.clone()),
                    captured: Rc::new(Vec::new()),
                    defaults: Rc::new(trailing_defaults(defaults)),
                    decl_name: Some(std::rc::Rc::from(name.as_str())),
                }));
                self.globals.insert(name.clone(), Binding { value: f, mutable: false });
                self.fn_decls.insert(name.clone());
                self.hoisted.insert(name.clone());
            }
        }
    }

    pub fn exec(&mut self, stmt: &Stmt) -> Result<StmtOutcome, HelixError> {
        match stmt {
            Stmt::Assign {
                name,
                mutable,
                value,
                line,
                col,
                ..
            } => {
                let v = self.eval(value)?;
                self.bind(name, v.clone(), *mutable, *line, *col)?;
                Ok(StmtOutcome {
                    value: Value::Unit,
                    is_expr: false,
                })
            }
            Stmt::Func {
                name,
                params,
                defaults,
                body,
                line,
                col,
                ..
            } => {
                // Already bound by `hoist_top_level_fns`, to exactly this function. Binding
                // it again would read as reassigning an immutable global and error.
                if self.hoisted.contains(name) {
                    return Ok(StmtOutcome { value: Value::Unit, is_expr: false });
                }
                // Annotations are checker-only; the interpreter needs just names.
                let param_names: Vec<String> = params.iter().map(|(n, _)| n.clone()).collect();
                let f = Value::Function(Rc::new(crate::value::FuncVal {
                    params: Rc::new(param_names),
                    body: Rc::new(body.clone()),
                    captured: Rc::new(Vec::new()), // top-level fn: free names are globals
                    defaults: Rc::new(trailing_defaults(defaults)),
                    decl_name: Some(std::rc::Rc::from(name.as_str())),
                }));
                // A `fn` over an existing MUTABLE global reassigns it (the VM stores
                // the function value into the global the same way) — that binding
                // stays reassignable, so it is NOT recorded as a fn declaration.
                let over_mut_global = matches!(self.globals.get(name), Some(b) if b.mutable);
                self.bind(name, f, false, *line, *col)?;
                if !over_mut_global {
                    self.fn_decls.insert(name.clone());
                }
                Ok(StmtOutcome {
                    value: Value::Unit,
                    is_expr: false,
                })
            }
            // Imports are resolved and stripped by the module loader before
            // execution; reaching here means one was used outside a file (e.g. the
            // REPL), which isn't supported.
            Stmt::Import { line, col, .. } => Err(HelixError::new(
                "`import` is only allowed at the top level of a file",
                *line,
                *col,
            )
            .hint("run a multi-module program from a file, not the REPL.")),
            Stmt::Expr(e) => {
                let v = self.eval(e)?;
                Ok(StmtOutcome {
                    value: v,
                    is_expr: true,
                })
            }
        }
    }

    fn bind(
        &mut self,
        name: &str,
        v: Value,
        mutable: bool,
        line: usize,
        col: usize,
    ) -> Result<(), HelixError> {
        // The folding sandbox never writes a top-level `mut` (ADR 0050): the write is the
        // program's side effect, and a fold must not perform it.
        if self.fold_mode && self.fold_mut_names.contains(name) {
            return Err(crate::fold::abort_err(line, col));
        }
        let immutable_err = || {
            let (msg, hint) = crate::error::immutable_reassign(name);
            Err(HelixError::new(msg, line, col).hint(hint))
        };
        // Statements only execute at the top level, so `bind` writes globals.
        match self.globals.get(name) {
            None => {
                self.globals.insert(name.to_string(), Binding { value: v, mutable });
                Ok(())
            }
            Some(existing) => {
                if mutable {
                    // `mut x = ...` on an existing name re-declares it as mutable —
                    // EXCEPT over a `fn` declaration: the VM binds `CallFn` targets
                    // at compile time and could never honor the rebinding, so it is
                    // an error on both engines.
                    if self.fn_decls.contains(name) {
                        return immutable_err();
                    }
                    self.globals.insert(name.to_string(), Binding { value: v, mutable: true });
                    Ok(())
                } else if existing.mutable {
                    // plain reassignment to a mutable binding
                    self.globals.get_mut(name).unwrap().value = v;
                    Ok(())
                } else {
                    immutable_err()
                }
            }
        }
    }

    fn eval(&mut self, e: &Expr) -> Result<Value, HelixError> {
        match e {
            Expr::Int(v) => Ok(Value::Int(*v)),
            Expr::Float(v) => Ok(Value::Float(*v)),
            Expr::Str(s) => Ok(Value::Str(Rc::new(s.clone()))),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Missing => Ok(Value::Missing),
            Expr::Column { name, line, col } => Err(HelixError::new(
                format!("`@{name}` is a column reference, and this position is read as a frame's own expression"),
                *line,
                *col,
            )
            .hint("a column expression is a value everywhere else — `p = @age > 30` — so bind it and pass the name here; the argument of a frame verb is read as the frame's own expression (ADR 0052).")),
            Expr::Interp(parts) => {
                // The last read of `p.f` as the head (`take_heads_for`): take, don't copy.
                if let Some(crate::ast::InterpPart::Expr(h, None)) = parts.first()
                    && let Expr::Field { recv, name: f, line: fl, col: fc } = &**h
                    && let Expr::Ident { name: p, .. } = &**recv
                    && self.take_heads.iter().any(|(tp, tf)| tp == p && tf == f)
                    && self.env.contains_key(p.as_str())
                {
                    return self.interp_take(e, parts, h, p, f, *fl, *fc);
                }
                // Same reservation as the VM's `Op::Interp` (literals exactly, four per
                // hole), so the two engines allocate alike. The walker EVALUATES holes
                // inside this loop, so `s` cannot be a reused scratch buffer: a hole
                // whose callee is itself an interpolated string re-enters here and would
                // clobber the partial result. A local `String` is re-entrant by nature.
                let mut cap = 0usize;
                let mut holes = 0usize;
                for part in parts {
                    match part {
                        crate::ast::InterpPart::Lit(t) => cap += t.len(),
                        crate::ast::InterpPart::Expr(..) => holes += 1,
                    }
                }
                let mut s = String::with_capacity(cap + holes * 4);
                for part in parts {
                    match part {
                        crate::ast::InterpPart::Lit(t) => s.push_str(t),
                        crate::ast::InterpPart::Expr(e, spec) => {
                            let v = self.eval(e)?;
                            let (l, c) = e.position();
                            match spec {
                                Some(fs) => s.push_str(
                                    &fs.apply(&v).map_err(|m| HelixError::new(m, l, c))?,
                                ),
                                // Hot path: format scalars straight into `s`, no throwaway String.
                                None => crate::value::write_value(&mut s, &v, l, c)?,
                            }
                        }
                    }
                    // Interpolation can nest (a value's display may itself be an
                    // interpolated string), so a `s = "{s}{s}"` loop doubles the
                    // string each frame — bounded only by recursion depth. Cap the
                    // accumulated length so runaway growth errors cleanly instead of
                    // aborting the allocator.
                    if s.len() > MAX_STRING_LEN {
                        let (l, c) = e.position();
                        return Err(HelixError::new(
                            format!("interpolated string exceeds {MAX_STRING_LEN} bytes"),
                            l,
                            c,
                        )
                        .hint("build large text incrementally or write it to a file instead."));
                    }
                }
                Ok(Value::Str(Rc::new(s)))
            }
            Expr::Ident { name, line, col } => match self.lookup(name) {
                Some(b) => Ok(b.value.clone()),
                None => {
                    // A name the folding sandbox does not hold — a mutable global, a binding
                    // it could not evaluate, a parameter — abandons the fold (ADR 0050),
                    // remembering the name: a top-level binding the program made earlier
                    // is evaluated on demand and the fold retried.
                    let err = HelixError::new(
                        format!("`{}` is not defined", name),
                        *line,
                        *col,
                    );
                    // The refusal abandons the attempt, and an abandoned attempt's error is
                    // discarded unseen (`Sandbox::guarded`), so it is not given the hint:
                    // the did-you-mean search over every name in scope was the costliest
                    // part of folding a program that imports `std.ui`.
                    if self.fold_mode {
                        crate::fold::refuse_name(name);
                        return Err(err);
                    }
                    let names: Vec<&str> = self
                        .env
                        .keys()
                        .chain(self.globals.keys())
                        .map(|s| s.as_str())
                        .collect();
                    // No fallback (see `types.rs`): `assign it first, e.g. `None = ...``
                    // is never good advice.
                    Err(match crate::suggest::hint(name, crate::suggest::Site::Value, &names) {
                        Some(h) => err.hint(h),
                        None => err,
                    })
                }
            },
            Expr::Array(items) => {
                let mut vals = Vec::with_capacity(items.len());
                for it in items {
                    vals.push(self.eval(it)?);
                }
                Ok(Value::array_sniff(vals))
            }
            Expr::Tuple(items) => {
                let mut vals = Vec::with_capacity(items.len());
                for it in items {
                    vals.push(self.eval(it)?);
                }
                Ok(Value::tuple(vals))
            }
            Expr::Record(fields) => {
                if let Some(e) = dataframe_ops::pinned_key_outside_frame(fields) {
                    return Err(e);
                }
                let mut vals = Vec::with_capacity(fields.len());
                for (k, v) in fields {
                    vals.push((Symbol::intern(k), self.eval(v)?));
                }
                Ok(Value::record(vals))
            }
            Expr::RecordUpdate { parts, line, col } => {
                // The parts in written order, a later one winning: each spread's fields (a
                // record's, or a dict's — the request-builder shape), each named field's
                // value. `spread_into`/`set_field` are the VM's ops' routine too.
                let mut out: Vec<(Symbol, Value)> = Vec::new();
                for part in parts {
                    match part {
                        crate::ast::RecordPart::Spread(e) => {
                            let v = self.eval(e)?;
                            spread_into(&mut out, &v, *line, *col)?;
                        }
                        crate::ast::RecordPart::Field(k, ve) => {
                            let val = self.eval(ve)?;
                            set_field(&mut out, Symbol::intern(k), val);
                        }
                    }
                }
                Ok(Value::record(out))
            }
            Expr::Field {
                recv,
                name,
                line,
                col,
            } => {
                let r = self.eval(recv)?;
                eval_field(&r, Symbol::intern(name), *line, *col)
            }
            Expr::FieldOrMissing { recv, name, line, col } => {
                let r = self.eval(recv)?;
                eval_field_or_missing(&r, Symbol::intern(name), *line, *col)
            }
            Expr::Part { recv, index, names, rest, line, col } => {
                let r = self.eval(recv)?;
                part_of(&r, *index, *names, *rest, *line, *col)
            }
            Expr::Unary { op, expr, line, col } => {
                let v = self.eval(expr)?;
                self.eval_unary(op, v, *line, *col)
            }
            Expr::Binary {
                op,
                left,
                right,
                line,
                col,
            } => {
                // Boolean ops short-circuit and use three-valued logic so that
                // `missing` propagates only when the result isn't already
                // determined (`true or missing` -> true; `false or missing` ->
                // missing). See ADR 0001.
                match op {
                    BinOp::And => {
                        let l = tri(&self.eval(left)?, *line, *col)?;
                        if l == Some(false) {
                            return Ok(Value::Bool(false)); // determined; skip right
                        }
                        let r = tri(&self.eval(right)?, *line, *col)?;
                        Ok(match (l, r) {
                            (_, Some(false)) => Value::Bool(false),
                            (Some(true), Some(true)) => Value::Bool(true),
                            _ => Value::Missing,
                        })
                    }
                    BinOp::Or => {
                        let l = tri(&self.eval(left)?, *line, *col)?;
                        if l == Some(true) {
                            return Ok(Value::Bool(true)); // determined; skip right
                        }
                        let r = tri(&self.eval(right)?, *line, *col)?;
                        Ok(match (l, r) {
                            (_, Some(true)) => Value::Bool(true),
                            (Some(false), Some(false)) => Value::Bool(false),
                            _ => Value::Missing,
                        })
                    }
                    // `a ?? b`: evaluate `b` only when `a` is missing.
                    BinOp::Coalesce => {
                        let l = self.eval(left)?;
                        if matches!(l, Value::Missing) {
                            self.eval(right)
                        } else {
                            Ok(l)
                        }
                    }
                    _ => {
                        let l = self.eval(left)?;
                        let r = self.eval(right)?;
                        eval_binary(op, l, r, *line, *col)
                    }
                }
            }
            Expr::Call {
                name,
                args,
                line,
                col,
            } => {
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval(a)?);
                }
                // A user binding of this name shadows a builtin of the same name —
                // defining `fn sign(..)` calls *your* function, not the math builtin.
                if let Some(b) = self.lookup(name) {
                    return match &b.value {
                        Value::Function(g) => {
                            let g = g.clone();
                            self.call_function(name, &g, vals, *line, *col)
                        }
                        // The name is bound, but not to something callable.
                        other => Err(HelixError::new(
                            format!("`{}` is {}, not a function", name, crate::value::with_article(other.type_name())),
                            *line,
                            *col,
                        )
                        .hint("only functions and the built-ins `print`/`dna`/`range` can be called.")),
                    };
                }
                // No user binding → the builtin.
                if crate::registry::lookup(name).is_some() {
                    return self.call_builtin(name, vals, *line, *col);
                }
                // Unknown. In the folding sandbox that is a name it does not hold — a
                // binding it could not evaluate, or one made earlier and not yet asked for,
                // which is evaluated on demand and the fold retried — and the fold is
                // abandoned, never reported.
                let err =
                    HelixError::new(format!("`{}` is not a known function", name), *line, *col);
                // Abandoned, so unseen: no hint (see `Expr::Ident` above).
                if self.fold_mode {
                    crate::fold::refuse_name(name);
                    return Err(err);
                }
                // The builtins are always in the suggester's universe, so only the user's
                // own functions need collecting here.
                let cands: Vec<&str> = self
                    .env
                    .iter()
                    .chain(self.globals.iter())
                    .filter(|(_, b)| matches!(b.value, Value::Function(_)))
                    .map(|(k, _)| k.as_str())
                    .collect();
                Err(match crate::suggest::hint(name, crate::suggest::Site::Function, &cands) {
                    Some(h) => err.hint(h),
                    None => err,
                })
            }
            Expr::CallValue {
                callee,
                args,
                line,
                col,
            } => {
                let callee_v = self.eval(callee)?;
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval(a)?);
                }
                let label = callee.call_label();
                match callee_v {
                    Value::Function(g) => self.call_function(&label, &g, vals, *line, *col),
                    // The expression evaluated to something that isn't callable.
                    // ONE hint string with the VM's CallValue arm — the engines'
                    // errors are compared byte-for-byte.
                    other => Err(HelixError::new(
                        format!("`{}` is {}, not a function", label, crate::value::with_article(other.type_name())),
                        *line,
                        *col,
                    )
                    .hint("only functions and the built-ins `print`/`dna`/`range` can be called.")),
                }
            }
            Expr::Method {
                recv,
                name,
                args,
                ufcs,
                line,
                col,
                ..
            } => {
                let recv_v = self.eval(recv)?;
                // THE NAME THE FALLBACK ASKS FOR, which is not always the one written.
                // `module::load` namespaces top-level names once a second file is
                // involved (`fn where` becomes `m0$where`) while a METHOD name stays as
                // written, because it is matched against type tables. Asking for the
                // written name is what made a single `import` line disable UFCS.
                let free = ufcs.as_deref().unwrap_or(name.as_str());
                // `is_missing` is universal — every value answers it. DataFrame and
                // GroupBy receivers are routed to their verb dispatch below, which
                // never reaches the universal handler in `call_method`, so intercept
                // it here; a frame/group is never `missing`, so the answer is `false`.
                if name == "is_missing"
                    && matches!(recv_v, Value::DataFrame(_) | Value::GroupBy(_))
                {
                    return df_is_missing(args.is_empty(), *line, *col);
                }
                // DataFrame / GroupBy verbs take their column arguments
                // *unevaluated* (column names and predicates), so they're routed
                // before the array comprehension path.
                match &recv_v {
                    Value::DataFrame(lf) => {
                        return self.eval_df_method((**lf).clone(), name, args, *line, *col);
                    }
                    Value::GroupBy(g) => {
                        return self.eval_groupby_method(
                            g.handle.clone(),
                            g.keys.clone(),
                            name,
                            args,
                            *line,
                            *col,
                        );
                    }
                    _ => {}
                }
                // Comprehension-style methods take an *unevaluated* expression
                // that is run once per element with `it` bound to the element.
                // The comprehension route — unless the receiver is not comprehension-
                // shaped AND the program declares a `fn` of this name, in which case the
                // call has a second reading and falls through to the value-method path
                // below, where the UFCS retry finds it.
                //
                // `RecvClass::Iterable.holds` is the VM's own test, CALLED here rather
                // than restated: the two engines have to agree about which `where` a
                // program meant, and one predicate is how that stays true. With no
                // function to fall back to, the route is taken exactly as before, so the
                // comprehension's own error and hint are unchanged.
                //
                // `position` is excluded because it has no second reading to offer: the
                // parser desugars it (`desugar_position`) before a `fn position` could be
                // seen here, so the VM emits no split for it and this must not either.
                // A FUNCTION-VALUED FIELD ANSWERS FIRST on a record whose type does not own
                // the name — method, then field, then free fn (ADR 0045), for EVERY name.
                // The comprehension shortcut below used to take `q.all(1)` to the
                // comprehension evaluator whenever no free `fn all` existed, and refuse it
                // there, while `q.count(1)` reached the field: one rule, missing in one place.
                if let Value::Record(fields) = &recv_v
                    && !crate::registry::type_owns_method("Record", name)
                    && let Some((_, Value::Function(h))) =
                        fields.iter().find(|(s, _)| s.as_str() == name)
                {
                    let h = h.clone();
                    let mut vals = Vec::with_capacity(args.len());
                    for a in args {
                        vals.push(self.eval(a.bound_origin())?);
                    }
                    return self.call_function(name, &h, vals, *line, *col);
                }
                let comp = matches!(
                    name.as_str(),
                    "map" | "filter" | "where" | "count_where" | "reduce" | "scan" | "any" | "all"
                );
                if (comp
                    && (crate::bytecode::RecvClass::Iterable.holds(&recv_v)
                        || self.ufcs_decl_fn(free).is_none()))
                    || name.as_str() == "position"
                    // `map_values` is a keyed receiver's comprehension (a record, a dict,
                    // `missing`); anything else takes the method path — a declared fn by
                    // UFCS, or the receiver's own refusal — exactly as the VM's split does.
                    || (name.as_str() == "map_values"
                        && crate::bytecode::RecvClass::Keyed.holds(&recv_v))
                {
                    return self.eval_comprehension(&recv_v, name, args, *line, *col);
                }
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    // A function value receives the origin of a synthesized lambda.
                    vals.push(self.eval(a.bound_origin())?);
                }
                // UFCS, RUN-TIME half. A method call that fails dispatch retries as
                // `name(recv, args…)` — first against a declared `fn` of that name,
                // then against a builtin of it. The VM's arm is the same three steps in
                // the same order, so the engines cannot disagree about what a fallback
                // produced.
                //
                // WHY THE DECISION CANNOT LIVE IN THE PARSER. The parse-time rewrite WAS
                // gated on no type owning the name — a global name test with no
                // idea what the receiver is. That makes every good verb name unusable by
                // a user's own library: `where`, `select`, `first`, `count`, `all`,
                // `join`, `sort`, `take`, `get`, `sum`, `min`, `max`, `unique` are all
                // some type's method, so `fn where(q, c)` beside `q.where(c)` on a record
                // failed with "type Record has no method `where`" while the function sat
                // two lines above it. Only the receiver settles it, and only run time
                // has the receiver. The name-directed rewrite is gone. A TYPE-directed one runs
                // after the checker (src/ufcs.rs) for receivers it can prove; both engines
                // decide the rest here.
                //
                // `ufcs_fallback_applies` is what makes retrying safe: a type that OWNS
                // the name never falls back, so a DataFrame's `where` is still the frame
                // verb and a real method's real error is never re-run as something else.
                //
                // Nothing is spent on the success path. The previous shape cloned the
                // arguments BEFORE dispatch so a retry could still reach them, and paid
                // for an `is_builtin_name` gate to keep that clone off hot loops — but
                // `call_method` only borrows, so the retry can move what is still there,
                // and the whole question moves inside the error arm, which a working
                // method call never reaches.
                // THE RECEIVER DECIDES, AND DECIDES BEFORE DISPATCH. When a `fn` of this
                // name is declared and the receiver's type does not own the name, dispatch
                // could only fail — so it is not attempted, and no error object is built
                // on the way to the answer. A function-valued FIELD is more specific than
                // a free name and goes first; then the free `fn`, with the receiver as its
                // first argument. The parser used to make this decision at parse time by
                // rewriting `x.f(y)` into `f(x, y)` for any declared `f` no type owned —
                // which lost the field reading entirely and could not see a PyObject
                // receiver. ADR 0045: only the receiver can settle it. The VM's arm is the
                // same route in the same order.
                if let Some(g) = self.ufcs_decl_fn(free)
                    && ufcs_fallback_applies(&recv_v, name)
                {
                    let mut fargs = Vec::with_capacity(vals.len() + 1);
                    fargs.push(recv_v);
                    fargs.extend(vals);
                    // Reported under the name the SOURCE says, not the namespaced one, so
                    // an arity error names `where` rather than `m0$where`.
                    return self.call_function(name, &g, fargs, *line, *col);
                }
                match call_method(&recv_v, name, &vals, *line, *col) {
                    // The folding sandbox pays for what a method PRODUCES as well as what
                    // it is handed (ADR 0050): `"x".repeat(n)` is bounded like a loop.
                    Ok(v) => {
                        if self.fold_mode && !crate::fold::charge(crate::fold::value_size(&v)) {
                            return Err(crate::fold::abort_err(*line, *col));
                        }
                        Ok(v)
                    }
                    Err(e) if ufcs_fallback_applies(&recv_v, name) => {
                        // Dispatch failed on a type that does not own the name, and NO
                        // `fn` of this name is declared — that case never gets here, the
                        // route above took it. What is left: a builtin of the name, then
                        // the method error with its did-you-mean intact. A function-valued
                        // FIELD was answered before the comprehension route, above — the
                        // one place the rule lives now.
                        // Every builtin but `within`, which runs its function under a scope of limits
                        // (ADR 0074) and is called only as itself.
                        if crate::registry::is_builtin_name(name) && name != "within" {
                            let mut bargs = Vec::with_capacity(vals.len() + 1);
                            bargs.push(recv_v);
                            bargs.extend(vals);
                            self.call_builtin(name, bargs, *line, *col)
                        } else if name == "within" {
                            Err(crate::limits::within_not_method(*line, *col))
                        } else {
                            Err(e)
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            Expr::Index {
                recv,
                index,
                line,
                col,
            } => {
                let recv_v = self.eval(recv)?;
                let idx_v = self.eval(index)?;
                eval_index(&recv_v, &idx_v, *line, *col)
            }
            Expr::Slice {
                recv,
                start,
                stop,
                step,
                line,
                col,
            } => {
                let recv_v = self.eval(recv)?;
                // Evaluate each present bound; a missing bound propagates.
                let part = |this: &mut Self, e: &Option<Box<Expr>>| -> Result<Option<i64>, HelixError> {
                    match e {
                        None => Ok(None),
                        Some(e) => match this.eval(e)? {
                            Value::Int(i) => Ok(Some(i)),
                            Value::Missing => Ok(None), // treat missing bound as omitted
                            other => Err(type_err("slice bound", "an integer", &other, *line, *col)),
                        },
                    }
                };
                let s = part(self, start)?;
                let e = part(self, stop)?;
                let st = part(self, step)?.unwrap_or(1);
                if st == 0 {
                    return Err(HelixError::new("slice step cannot be zero", *line, *col));
                }
                eval_slice(&recv_v, s, e, st, *line, *col)
            }
            Expr::Lambda { params, defaults, body, .. } => {
                // Capture the lambda's free *local* variables by value — its
                // lexical environment — so a returned or stored closure still sees
                // them after the defining call has returned.
                // Capture a free name iff it is bound in the current frame's
                // LOCALS (a binder, param, `let`, or captured upvalue) —
                // including one that SHADOWS a same-named global. Globals,
                // mutable or not, are never captured: they resolve live at
                // call time, exactly the VM's local→upvalue→`LoadGlobal`.
                let captured: Vec<(String, Value)> = crate::bytecode::free_names(params, body)
                    .into_iter()
                    .filter_map(|n| {
                        self.env.get(&n).map(|b| (n.clone(), b.value.clone()))
                    })
                    .collect();
                // The body is SHARED with the AST, so this is a pointer copy, not a tree
                // copy — and it is how two closures from one site are told apart from two
                // sites: `values_equal` compares that pointer.
                Ok(Value::Function(Rc::new(crate::value::FuncVal {
                    params: Rc::new(params.clone()),
                    body: Rc::clone(body),
                    captured: Rc::new(captured),
                    defaults: Rc::new(defaults.iter().filter_map(const_default_value).collect()),
                    decl_name: None,
                })))
            }
            Expr::Let { bindings, body, .. } => {
                // Bind sequentially (later bindings see earlier ones), evaluate
                // the body, then restore the outer scope. A FAILING initializer
                // must restore too (`bind_err`, not `?`): an early return here
                // used to leak the already-installed bindings — a caught error
                // then left a `let` shadow permanently visible, diverging from
                // the VM's slot locals (and from tail-position lets).
                let mut saved: Vec<(String, Option<Binding>)> = Vec::with_capacity(bindings.len());
                let mut bind_err: Option<HelixError> = None;
                for (name, expr) in bindings {
                    match self.eval(expr) {
                        Ok(v) => {
                            let prev = self
                                .env
                                .insert(name.clone(), Binding { value: v, mutable: false });
                            saved.push((name.clone(), prev));
                        }
                        Err(e) => {
                            bind_err = Some(e);
                            break;
                        }
                    }
                }
                let result = match bind_err {
                    Some(e) => Err(e),
                    None => self.eval(body),
                };
                for (name, prev) in saved.into_iter().rev() {
                    match prev {
                        Some(b) => {
                            self.env.insert(name, b);
                        }
                        None => {
                            self.env.remove(&name);
                        }
                    }
                }
                result
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
                line,
                col,
            } => {
                let c = self.eval(cond)?;
                if matches!(c, Value::Missing) {
                    return Err(HelixError::new(
                        "`if` condition is `missing` — cannot choose a branch",
                        *line,
                        *col,
                    )
                    .hint("a comparison with a value that is `missing` is `missing` too (`m.plan == \"pro\"` while `plan` is missing): give it a default first, `(m.plan ?? \"\") == \"pro\"`, or test `x.is_missing()`."));
                }
                let taken = as_bool(&c, *line, *col).map_err(|e| {
                    e.hint("an `if` condition must be a boolean, e.g. `if x > 0 then ... else ...`.")
                })?;
                if taken {
                    self.eval(then_branch)
                } else {
                    self.eval(else_branch)
                }
            }
            // `try EXPR` — evaluate `EXPR`, catching any runtime error into a record.
            Expr::Try { expr, .. } => Ok(match self.eval(expr) {
                Ok(v) => try_ok(v),
                // A tripped limit is not the program's error to handle (ADR 0074).
                Err(e) if self.limit_tripped() => return Err(e),
                Err(e) => try_err(e.message, e.hint),
            }),
            Expr::Match { scrutinee, arms, line, col } => {
                let v = self.eval(scrutinee)?;
                for arm in arms {
                    if let Some(binds) = pattern_match(&arm.pattern, &v) {
                        // Install every binding (save/restore); the guard and body see them.
                        let mut saved: Vec<(String, Option<Binding>)> =
                            Vec::with_capacity(binds.len());
                        for (name, val) in binds {
                            let prev = self
                                .env
                                .insert(name.clone(), Binding { value: val, mutable: false });
                            saved.push((name, prev));
                        }
                        // `Some(result)` takes this arm; `None` means the guard failed,
                        // so fall through to the next arm. A guard error propagates.
                        let outcome: Option<Result<Value, HelixError>> = match &arm.guard {
                            None => Some(self.eval(&arm.body)),
                            Some(g) => match self.eval(g).and_then(|gv| guard_bool(&gv, *line, *col)) {
                                Ok(true) => Some(self.eval(&arm.body)),
                                Ok(false) => None,
                                Err(e) => Some(Err(e)),
                            },
                        };
                        for (name, prev) in saved.into_iter().rev() {
                            match prev {
                                Some(b) => {
                                    self.env.insert(name, b);
                                }
                                None => {
                                    self.env.remove(&name);
                                }
                            }
                        }
                        if let Some(r) = outcome {
                            return r;
                        }
                    }
                }
                Err(HelixError::new("no `match` arm matched the value", *line, *col)
                    .hint("add a `_ => ...` arm to handle any remaining case."))
            }
        }
    }

    /// Apply a function: bind its parameters over the current scope, evaluate
    /// the body, then restore. Because the function's own name stays bound
    /// throughout, recursion works.
    ///
    /// A tail call to an unshadowed top-level `fn` REUSES this frame: the body
    /// is evaluated through [`Self::eval_tail`], and a `TailFlow::Call` restores
    /// the current bindings, rebinds the callee's, and loops — the walker's
    /// equivalent of the VM's `CallFn`→`TailCallFn` peephole and the JIT's
    /// native tail loops. Tail recursion is therefore constant-depth on every
    /// engine, and an *infinite* tail recursion spins (like `while true`)
    /// everywhere, instead of erroring at a depth only this engine had.
    /// Non-tail recursion still counts against the shared `MAX_CALL_DEPTH`.
    /// The declared `fn` a failed method call may retry against, or `None`.
    ///
    /// The walker's twin of the compiler's `ufcs_fn_slot`, and it has to agree with it
    /// exactly or the engines diverge on which `where` a program meant. `lookup` answers
    /// with whatever the name is bound to right here, so a local or a global holding
    /// something else has already shadowed the function and this returns `None` —
    /// matching the compiler, which stops at `NameRef::Local`/`Global` before it ever
    /// reaches a `Func` slot. `decl_name` is the second narrowing: only a value a
    /// top-level `fn` statement declared UNDER THIS NAME qualifies, which refuses an
    /// alias (`h = id` is a function value whose `decl_name` is `id`) the same way the
    /// compiler refuses it for being a global.
    fn ufcs_decl_fn(&self, name: &str) -> Option<Rc<crate::value::FuncVal>> {
        match &self.lookup(name)?.value {
            Value::Function(g) if g.decl_name.as_deref() == Some(name) => Some(g.clone()),
            _ => None,
        }
    }

    /// `take_heads_for` over a function body's parameters, cached per body.
    fn take_heads_of(&mut self, body: &Rc<Expr>, params: &[String]) -> TakeHeads {
        let key = Rc::as_ptr(body) as usize;
        if let Some((_, heads)) = self.take_cache.get(&key) {
            return heads.clone();
        }
        let heads: TakeHeads = Rc::new(
            params
                .iter()
                .flat_map(|p| {
                    crate::bytecode::take_heads_for(body, p).into_iter().map(move |f| (p.clone(), f))
                })
                .collect(),
        );
        self.take_cache.insert(key, (body.clone(), heads.clone()));
        heads
    }

    /// `"{p.f}…"` where this is the last read of `p.f` — the tree-walker's twin of the VM's
    /// `CheckLocalField` + `AppendStrFromLocalField`, in the same order: the field read
    /// first (its error before any tail hole runs), the cap after the head, the tail
    /// holes with the cap after each part, and only then — if the record bound to `p` is
    /// uniquely held — the take and the in-place append. Otherwise the string is built
    /// fresh, exactly as the ordinary arm builds it.
    #[allow(clippy::too_many_arguments)] // the head's parts are all distinct
    fn interp_take(
        &mut self,
        whole: &Expr,
        parts: &[crate::ast::InterpPart],
        head: &Expr,
        p: &str,
        f: &str,
        fl: usize,
        fc: usize,
    ) -> Result<Value, HelixError> {
        use crate::ast::InterpPart;
        let sym = Symbol::intern(f);
        let (hl, hc) = head.position();
        let (wl, wc) = whole.position();
        let too_long = || {
            HelixError::new(format!("interpolated string exceeds {MAX_STRING_LEN} bytes"), wl, wc)
                .hint("build large text incrementally or write it to a file instead.")
        };
        // 1. The head, read as `Expr::Field` reads it; a String is measured, anything else
        //    is formatted now, as the ordinary arm would format it.
        let (head_len, rendered_head) = {
            let v = match self.env.get(p) {
                Some(b) => eval_field(&b.value, sym, fl, fc)?,
                None => self.eval(head)?,
            };
            match &v {
                Value::Str(s) => (s.len(), None),
                other => {
                    let mut h = String::new();
                    crate::value::write_value(&mut h, other, hl, hc)?;
                    (h.len(), Some(h))
                }
            }
        };
        if head_len > MAX_STRING_LEN {
            return Err(too_long());
        }
        // 2. The tail, part by part.
        let mut tail = String::new();
        for part in &parts[1..] {
            match part {
                InterpPart::Lit(t) => tail.push_str(t),
                InterpPart::Expr(e, spec) => {
                    let v = self.eval(e)?;
                    let (l, c) = e.position();
                    match spec {
                        Some(fs) => tail.push_str(&fs.apply(&v).map_err(|m| HelixError::new(m, l, c))?),
                        None => crate::value::write_value(&mut tail, &v, l, c)?,
                    }
                }
            }
            if head_len + tail.len() > MAX_STRING_LEN {
                return Err(too_long());
            }
        }
        // 3. Everything fallible is done: take from a uniquely held record, or build fresh.
        if let Some(mut s) = rendered_head {
            s.push_str(&tail);
            return Ok(Value::Str(Rc::new(s)));
        }
        let taken = match self.env.get_mut(p).map(|b| &mut b.value) {
            Some(Value::Record(rc)) => Rc::get_mut(rc).and_then(|fields| {
                fields
                    .iter_mut()
                    .find(|(k, _)| *k == sym)
                    .map(|(_, v)| std::mem::replace(v, Value::Unit))
            }),
            _ => None,
        };
        let built = match taken {
            Some(Value::Str(cur)) => match Rc::try_unwrap(cur) {
                Ok(mut s) => {
                    if s.try_reserve(tail.len()).is_err() {
                        return Err(crate::vm::materialize_refused(
                            crate::value::MaterializeLimit::Alloc(s.len() + tail.len()),
                            wl,
                            wc,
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
                let v = match self.env.get(p) {
                    Some(b) => eval_field(&b.value, sym, fl, fc)?,
                    None => self.eval(head)?,
                };
                let mut s = String::with_capacity(head_len + tail.len());
                crate::value::write_value(&mut s, &v, hl, hc)?;
                s.push_str(&tail);
                s
            }
        };
        Ok(Value::Str(Rc::new(built)))
    }

    /// Every Helix call the walker makes enters here, so this is where the native stack
    /// is checked and, when it runs short, extended (see `STACK_RED_ZONE`).
    fn call_function(
        &mut self,
        name: &str,
        f: &Rc<crate::value::FuncVal>,
        args: Vec<Value>,
        line: usize,
        col: usize,
    ) -> Result<Value, HelixError> {
        if stacker::remaining_stack().is_some_and(|left| left >= STACK_RED_ZONE) {
            return self.call_function_here(name, f, args, line, col);
        }
        self.call_function_on_new_segment(name, f, args, line, col)
    }

    /// Out of line so the growing path's frame never widens the common call's: deep
    /// recursion touches every frame, and a wider one measured ~25% slower.
    #[cold]
    #[inline(never)]
    fn call_function_on_new_segment(
        &mut self,
        name: &str,
        f: &Rc<crate::value::FuncVal>,
        args: Vec<Value>,
        line: usize,
        col: usize,
    ) -> Result<Value, HelixError> {
        stacker::grow(STACK_SEGMENT, || self.call_function_here(name, f, args, line, col))
    }

    fn call_function_here(
        &mut self,
        name: &str,
        f: &Rc<crate::value::FuncVal>,
        args: Vec<Value>,
        line: usize,
        col: usize,
    ) -> Result<Value, HelixError> {
        // Arity BEFORE the depth guard — the VM checks arity first at every
        // call op, so a wrong-arity call sitting exactly at the depth boundary
        // must report the arity error on both engines.
        let args = settle_args(name, f.params.len(), &f.defaults, args, line, col)?;
        if self.metered {
            if self.fold_mode {
                if !crate::fold::charge(1) {
                    return Err(crate::fold::abort_err(line, col));
                }
            } else {
                self.meter_call()?;
            }
        }
        self.depth += 1;
        // The ceiling is `MAX_CALL_DEPTH` until the runtime's wire trips it to 0 (ADR 0074):
        // a stop or a deadline then fails this comparison, and `past_ceiling_of` says which.
        if self.depth > self.wire.ceiling().load(std::sync::atomic::Ordering::Relaxed)
            || (self.fold_mode && self.depth > crate::fold::MAX_DEPTH)
        {
            self.depth -= 1;
            // In the sandbox the depth is a budget, not the program's error: abandon.
            if self.fold_mode {
                return Err(crate::fold::abort_err(line, col));
            }
            return Err(crate::limits::past_ceiling_of(&self.wire, line, col));
        }
        // THE FRAME BOUNDARY: swap the caller's locals out wholesale, so the
        // callee resolves names against ITS OWN params/captured, then globals —
        // never the caller's locals (a flat shared map used to give callees
        // dynamic scoping, a verified walker/VM divergence).
        let caller_locals = std::mem::take(&mut self.env);
        let caller_heads = std::mem::take(&mut self.take_heads);
        let mut cur_f: Rc<crate::value::FuncVal> = f.clone();
        let mut cur_args = args;
        // Set only by a tail transfer (an Rc clone of the callee's declared
        // name — no allocation); entry-call errors use the borrowed `name`.
        let mut hop_name: Option<std::rc::Rc<str>> = None;
        let (mut cur_line, mut cur_col) = (line, col);
        let result = loop {
            // Entry arity was checked above; tail transfers re-check here —
            // mirroring `TailCallFn`'s arity-only (no depth) check.
            cur_args = match settle_args(
                hop_name.as_deref().unwrap_or(name),
                cur_f.params.len(),
                &cur_f.defaults,
                cur_args,
                cur_line,
                cur_col,
            ) {
                Ok(a) => a,
                Err(e) => break Err(e),
            };
            // Fresh frame: any leftover locals belong to the frame a tail
            // transfer just ended (its lets/matches restored themselves; this
            // drops its params/captured). Captured lexical environment first,
            // then the parameters on top so they shadow on any name clash.
            self.env.clear();
            for (n, v) in cur_f.captured.iter() {
                self.env.insert(n.clone(), Binding { value: v.clone(), mutable: false });
            }
            for (p, a) in cur_f.params.iter().zip(std::mem::take(&mut cur_args)) {
                self.env.insert(p.clone(), Binding { value: a, mutable: false });
            }
            let body = cur_f.body.clone();
            self.take_heads = self.take_heads_of(&body, &cur_f.params);
            match self.eval_tail(&body) {
                Ok(TailFlow::Value(v)) => break Ok(v),
                Ok(TailFlow::Call { name: n, func, args: mut a, line: l, col: c }) => {
                    // A hop enters no new depth, so it compares the depth it is at with the
                    // ceiling: true only once the wire has dropped it to 0 (ADR 0074).
                    if self.depth > self.wire.ceiling().load(std::sync::atomic::Ordering::Relaxed) {
                        break Err(crate::limits::past_ceiling_of(&self.wire, l, c));
                    }
                    if self.metered {
                        if self.fold_mode {
                            if !crate::fold::charge(1) {
                                break Err(crate::fold::abort_err(l, c));
                            }
                        } else if let Err(e) = self.meter_hop(&n, &func, &mut a, l, c) {
                            break Err(e);
                        }
                    }
                    hop_name = Some(n);
                    cur_f = func;
                    cur_args = a;
                    cur_line = l;
                    cur_col = c;
                }
                Err(e) => break Err(e),
            }
        };
        // Frame over — the caller's locals come back exactly as they were.
        self.env = caller_locals;
        self.take_heads = caller_heads;
        self.depth -= 1;
        result
    }

    /// Evaluate a function-body expression in TAIL position: a tail call to an
    /// unshadowed top-level `fn` returns as [`TailFlow::Call`] for
    /// `call_function`'s trampoline instead of recursing. Tail positions mirror
    /// the VM peephole exactly — the body itself, `if` branches, `let` bodies,
    /// and `match` arm bodies (a `try` body is NOT tail: its result must be
    /// wrapped in this frame; guards, conditions, bindings, and arguments are
    /// operands, not results). Every non-tail shape defers to [`Self::eval`],
    /// so semantics stay in one place.
    fn eval_tail(&mut self, e: &Expr) -> Result<TailFlow, HelixError> {
        match e {
            Expr::If { cond, then_branch, else_branch, line, col } => {
                // Condition handling mirrors `eval`'s `If` arm byte-for-byte.
                let c = self.eval(cond)?;
                if matches!(c, Value::Missing) {
                    return Err(HelixError::new(
                        "`if` condition is `missing` — cannot choose a branch",
                        *line,
                        *col,
                    )
                    .hint("a comparison with a value that is `missing` is `missing` too (`m.plan == \"pro\"` while `plan` is missing): give it a default first, `(m.plan ?? \"\") == \"pro\"`, or test `x.is_missing()`."));
                }
                let taken = as_bool(&c, *line, *col).map_err(|e| {
                    e.hint("an `if` condition must be a boolean, e.g. `if x > 0 then ... else ...`.")
                })?;
                if taken {
                    self.eval_tail(then_branch)
                } else {
                    self.eval_tail(else_branch)
                }
            }
            Expr::Let { bindings, body, .. } => {
                // Mirrors `eval`'s `Let` arm; only the body is tail.
                let mut saved: Vec<(String, Option<Binding>)> = Vec::with_capacity(bindings.len());
                let mut bind_err: Option<HelixError> = None;
                for (name, expr) in bindings {
                    match self.eval(expr) {
                        Ok(v) => {
                            let prev = self.env.insert(
                                name.clone(),
                                Binding { value: v, mutable: false },
                            );
                            saved.push((name.clone(), prev));
                        }
                        Err(e) => {
                            bind_err = Some(e);
                            break;
                        }
                    }
                }
                let result = match bind_err {
                    Some(e) => Err(e),
                    None => self.eval_tail(body),
                };
                for (name, prev) in saved.into_iter().rev() {
                    match prev {
                        Some(b) => {
                            self.env.insert(name, b);
                        }
                        None => {
                            self.env.remove(&name);
                        }
                    }
                }
                result
            }
            Expr::Match { scrutinee, arms, line, col } => {
                // Mirrors `eval`'s `Match` arm; only the arm BODY is tail (the
                // scrutinee and guards are operands).
                let v = self.eval(scrutinee)?;
                for arm in arms {
                    if let Some(binds) = pattern_match(&arm.pattern, &v) {
                        let mut saved: Vec<(String, Option<Binding>)> =
                            Vec::with_capacity(binds.len());
                        for (name, val) in binds {
                            let prev = self.env.insert(
                                name.clone(),
                                Binding { value: val, mutable: false },
                            );
                            saved.push((name, prev));
                        }
                        let outcome: Option<Result<TailFlow, HelixError>> = match &arm.guard {
                            None => Some(self.eval_tail(&arm.body)),
                            Some(g) => match self.eval(g).and_then(|gv| guard_bool(&gv, *line, *col)) {
                                Ok(true) => Some(self.eval_tail(&arm.body)),
                                Ok(false) => None,
                                Err(e) => Some(Err(e)),
                            },
                        };
                        for (name, prev) in saved.into_iter().rev() {
                            match prev {
                                Some(b) => {
                                    self.env.insert(name, b);
                                }
                                None => {
                                    self.env.remove(&name);
                                }
                            }
                        }
                        if let Some(r) = outcome {
                            return r;
                        }
                    }
                }
                Err(HelixError::new("no `match` arm matched the value", *line, *col)
                    .hint("add a `_ => ...` arm to handle any remaining case."))
            }
            Expr::Call { name, args, line, col } => {
                // A tail call is frame-reused only for an unshadowed top-level
                // `fn` CALLED BY ITS DECLARED NAME — exactly the shape the VM
                // peephole rewrites to `TailCallFn`. A shadowing frame local, a
                // mutable global, an ALIAS (`h = id` — same value, but the VM's
                // `resolve` prefers globals and dispatches `h(..)` via
                // `CallValue`, never peepholed), and `CallValue` itself all
                // recurse here too. The lookup is pure (bindings cannot change
                // during an expression), so checking it before argument
                // evaluation is unobservable and lets the non-tail path defer
                // to `eval` without double-evaluating arguments.
                let target = if self.env.contains_key(name) {
                    None
                } else {
                    match self.globals.get(name) {
                        Some(b) if !b.mutable => match &b.value {
                            Value::Function(g) => match &g.decl_name {
                                Some(d) if d.as_ref() == name.as_str() => {
                                    Some((g.clone(), d.clone()))
                                }
                                _ => None,
                            },
                            _ => None,
                        },
                        _ => None,
                    }
                };
                match target {
                    Some((g, decl)) => {
                        let mut vals = Vec::with_capacity(args.len());
                        for a in args {
                            vals.push(self.eval(a)?);
                        }
                        Ok(TailFlow::Call {
                            name: decl,
                            func: g,
                            args: vals,
                            line: *line,
                            col: *col,
                        })
                    }
                    None => Ok(TailFlow::Value(self.eval(e)?)),
                }
            }
            _ => Ok(TailFlow::Value(self.eval(e)?)),
        }
    }

    /// Unary negation / logical-not. `pub(crate)` so the bytecode VM can reuse
    /// the exact same semantics via its builtin-host interpreter.
    pub(crate) fn eval_unary(
        &self,
        op: &UnOp,
        v: Value,
        line: usize,
        col: usize,
    ) -> Result<Value, HelixError> {
        eval_unary(op, v, line, col)
    }
}

/// The scalar unary kernel, free-standing so the native DataFrame engine can
/// evaluate cells through the interpreter's own semantics (ADR 0034).
pub(crate) fn eval_unary(
    op: &UnOp,
    v: Value,
    line: usize,
    col: usize,
) -> Result<Value, HelixError> {
    match op {
        UnOp::Neg => match v {
            // wrapping so `-(i64::MIN)` doesn't panic in debug
            Value::Int(i) => Ok(Value::Int(i.wrapping_neg())),
            Value::Float(f) => Ok(Value::Float(-f)),
            Value::Missing => Ok(Value::Missing),
            // A tracked value: `-x` IS `0.0 - x`, which the tape already
            // differentiates — the field carried 52 load-bearing `0.0 - x`
            // sites working around exactly this arm's absence.
            n @ Value::Node(_) => crate::autodiff::binary(
                &crate::ast::BinOp::Sub,
                &Value::Float(0.0),
                &n,
                line,
                col,
            ),
            // The sweep found `-t` refusing while `0.0 - t` and `-variable(t)`
            // both worked — same for rationals. Every numeric value negates.
            Value::Tensor(t) => Ok(Value::Tensor(std::rc::Rc::new(t.mapv(|x| -x)))),
            Value::Rational(q) => Ok(Value::Rational(std::rc::Rc::new(-(*q).clone()))), // negation propagates
            other => Err(HelixError::new(
                format!("cannot negate a value of type {}", other.type_name()),
                line,
                col,
            )),
        },
        UnOp::Not => match v {
            Value::Bool(b) => Ok(Value::Bool(!b)),
            Value::Missing => Ok(Value::Missing), // not missing -> missing
            other => Err(HelixError::new(
                format!("expected a boolean, found a value of type {}", other.type_name()),
                line,
                col,
            )),
        },
    }
}
// ---------- free helpers ----------

// `as_bool` and `tri` run on every condition: a small function each, with the error built out
// of line, so a condition costs one call and one compare. They stay out of line themselves:
// inlined into the VM loop they move its register allocation, which made a counting loop 0.75%
// slower (callgrind, `sum` without the JIT).
#[inline(never)]
pub(crate) fn as_bool(v: &Value, line: usize, col: usize) -> Result<bool, HelixError> {
    match v {
        Value::Bool(b) => Ok(*b),
        other => Err(not_a_bool(other, line, col)),
    }
}

#[cold]
#[inline(never)]
fn not_a_bool(other: &Value, line: usize, col: usize) -> HelixError {
    HelixError::new(
        format!("expected a boolean, found a value of type {}", other.type_name()),
        line,
        col,
    )
    .hint("Helix has no \"truthiness\" — use an explicit comparison like `x > 0`.")
}

/// Three-valued view of a value for boolean logic: `Some(bool)` for a real
/// boolean, `None` for `missing`, error otherwise.
#[inline(never)]
pub(crate) fn tri(v: &Value, line: usize, col: usize) -> Result<Option<bool>, HelixError> {
    match v {
        Value::Bool(b) => Ok(Some(*b)),
        Value::Missing => Ok(None),
        other => Err(not_a_bool(other, line, col)),
    }
}

use num_traits::ToPrimitive as _AsIntToPrim;

pub(crate) fn as_int(v: &Value, who: &str, line: usize, col: usize) -> Result<i64, HelixError> {
    match v {
        Value::Int(i) => Ok(*i),
        // An integer-valued rational (denominator 1) is that integer.
        Value::Rational(r) if r.is_integer() => r.to_i64().ok_or_else(|| {
            type_err(who, "an integer in range", v, line, col)
        }),
        // An *integer-valued* float (e.g. `1.0` from `least_squares`/`lll`, a lattice
        // coefficient, or arithmetic that stayed whole) counts as that integer — so
        // `gcd`/`range`/`//`/… accept it directly. A fractional or out-of-range float
        // is a clear error (use `round`/`floor`/`trunc` to choose how to convert).
        Value::Float(f)
            if f.fract() == 0.0 && *f >= -9.223_372_036_854_776e18 && *f < 9.223_372_036_854_776e18 =>
        {
            Ok(*f as i64)
        }
        other => Err(type_err(who, "an integer", other, line, col)),
    }
}

fn type_err(who: &str, want: &str, got: &Value, line: usize, col: usize) -> HelixError {
    // A tape node is an implementation detail a user never wrote — name what it
    // IS, and say where the differentiable surface is documented.
    if matches!(got, Value::Node(_)) {
        return HelixError::new(
            format!("`{who}` expected {want}, found a tracked value"),
            line,
            col,
        )
        .hint("`helix describe <name>` says whether an operation is differentiable.");
    }
    HelixError::new(
        format!("`{}` expected {}, found a value of type {}", who, want, got.type_name()),
        line,
        col,
    )
}

fn arity(name: &str, args: &[Value], want: usize, line: usize, col: usize) -> Result<(), HelixError> {
    if args.len() == want {
        Ok(())
    } else {
        Err(HelixError::new(
            format!(
                "`{}` takes {} argument{}, got {}",
                name,
                want,
                if want == 1 { "" } else { "s" },
                args.len()
            ),
            line,
            col,
        ))
    }
}

/// The binder parameter name(s) and body for a comprehension. `x => ...` names
/// one binder; `(a, b) => ...` destructures each element into two; a bare
/// expression uses the implicit `it`.
pub(crate) fn comprehension_params(arg: &Expr) -> (Vec<String>, &Expr) {
    match arg {
        Expr::Lambda { params, body, .. } => (params.clone(), body.as_ref()),
        other => (vec!["it".to_string()], other),
    }
}


mod dataframe_ops;
pub(crate) use dataframe_ops::*;

fn comp_arity(name: &str, example: &str, line: usize, col: usize) -> HelixError {
    HelixError::new(
        format!("`{}` takes exactly one expression", name),
        line,
        col,
    )
    .hint(format!("e.g. `xs.{}{}`.", name, example))
}

/// A comprehension's function must bind the element. `xs.map(() => 5)` ignores
/// every element, which is a bug, not a constant-map — so BOTH engines reject it
/// BEFORE iterating, with the identical message.
///
/// This exists because the walker used to have no such check: it only noticed
/// when the destructure failed, so `xs.map(() => 5)` SUCCEEDED on an empty `xs`
/// (the lambda is never invoked → `[]`) and failed with a different message
/// ("cannot destructure a value of type Int into 0 parameters") once `xs` had
/// data. That is the worst possible shape for a bug — it ships green and
/// detonates on real input — and it diverged from the VM, which rejects up
/// front. The rejection must not depend on whether any element exists.
pub(crate) fn comp_needs_binder(
    params: &[String],
    name: &str,
    hint: &str,
    line: usize,
    col: usize,
) -> Result<(), HelixError> {
    if params.is_empty() {
        return Err(HelixError::new(
            format!("`{}`'s function needs at least one parameter", name),
            line,
            col,
        )
        .hint(hint.to_string()));
    }
    Ok(())
}

/// Match `pat` against `v`. `None` means no match; `Some(binds)` means it matched,
/// binding the listed names (left-to-right; empty for a pure literal or `_`).
/// Recursive for tuple/record patterns. Shared by the tree-walker AND the VM (whose
/// `MatchArm` op calls this), so the two engines match identically.
pub(crate) fn pattern_match(pat: &crate::ast::Pattern, v: &Value) -> Option<Vec<(String, Value)>> {
    use crate::ast::Pattern;
    let lit = |matched: bool| if matched { Some(Vec::new()) } else { None };
    match pat {
        Pattern::Wildcard => Some(Vec::new()),
        Pattern::Bind(name) => Some(vec![(name.clone(), v.clone())]),
        Pattern::Int(i) => lit(matches!(v, Value::Int(x) if x == i)),
        Pattern::Float(f) => lit(matches!(v, Value::Float(x) if x == f)),
        Pattern::Str(s) => lit(matches!(v, Value::Str(x) if x.as_str() == s.as_str())),
        Pattern::Bool(b) => lit(matches!(v, Value::Bool(x) if x == b)),
        Pattern::Missing => lit(matches!(v, Value::Missing)),
        // A range asks about MAGNITUDE, so it matches any number in `[lo, hi)`
        // however that number is written — unlike the literal patterns above, which
        // test identity within one representation. Non-numbers simply do not match:
        // there is no ordering to ask the question with.
        Pattern::Range { lo, hi } => lit(match v {
            Value::Int(x) => {
                let x = *x as f64;
                x >= *lo && x < *hi
            }
            Value::Float(x) => x >= lo && x < hi,
            _ => false,
        }),
        Pattern::Tuple(pats) => {
            let items = match v {
                Value::Tuple(items) => items,
                _ => return None,
            };
            if items.len() != pats.len() {
                return None;
            }
            let mut binds = Vec::new();
            for (p, item) in pats.iter().zip(items.iter()) {
                binds.extend(pattern_match(p, item)?);
            }
            Some(binds)
        }
        Pattern::Record(fields) => {
            let rec = match v {
                Value::Record(rec) => rec,
                _ => return None,
            };
            let mut binds = Vec::new();
            for (key, subpat) in fields {
                // Only the listed fields are required (a partial match).
                let fv = rec.iter().find(|(k, _)| k.as_str() == key.as_str()).map(|(_, val)| val)?;
                binds.extend(pattern_match(subpat, fv)?);
            }
            Some(binds)
        }
        // Alternatives are bindingless (enforced at parse time), so any match yields
        // no bindings — keeping the two engines' stack/slot layout consistent.
        Pattern::Or(pats) => {
            if pats.iter().any(|alt| pattern_match(alt, v).is_some()) {
                Some(Vec::new())
            } else {
                None
            }
        }
    }
}

/// The names a pattern binds, left-to-right — the static counterpart of the values
/// `pattern_match` returns (same order). Used by the compiler (to declare an arm's
/// locals) and by the free-variable and module-rewrite passes.
pub(crate) fn pattern_binding_names(pat: &crate::ast::Pattern) -> Vec<String> {
    use crate::ast::Pattern;
    fn go(pat: &Pattern, out: &mut Vec<String>) {
        match pat {
            Pattern::Bind(name) => out.push(name.clone()),
            Pattern::Tuple(pats) => pats.iter().for_each(|p| go(p, out)),
            Pattern::Record(fields) => fields.iter().for_each(|(_, p)| go(p, out)),
            // Recurse alternatives so the "or-patterns can't bind" check sees any
            // (even nested) binding; a valid bindingless `Or` contributes nothing.
            Pattern::Or(alts) => alts.iter().for_each(|p| go(p, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    go(pat, &mut out);
    out
}

/// The interned field names of a `try` result record (`ok`/`value`/`error`),
/// resolved once rather than per `try` — a `try` inside a `map` builds one of
/// these per element, so the keys must not re-hit the interner each time.
struct TryKeys {
    ok: Symbol,
    value: Symbol,
    error: Symbol,
    help: Symbol,
}
static TRY_KEYS: std::sync::LazyLock<TryKeys> = std::sync::LazyLock::new(|| TryKeys {
    ok: Symbol::intern("ok"),
    value: Symbol::intern("value"),
    error: Symbol::intern("error"),
    help: Symbol::intern("help"),
});

/// The result record of `try EXPR` on success: `{ok: true, value: v, error: missing}`.
/// Shared by both engines so the record shape is identical.
pub(crate) fn try_ok(v: Value) -> Value {
    let k = &*TRY_KEYS;
    Value::record(vec![
        (k.ok, Value::Bool(true)),
        (k.value, v),
        (k.error, Value::Missing),
        (k.help, Value::Missing),
    ])
}

/// The result record of `try EXPR` on a runtime error:
/// `{ok: false, value: missing, error: <message>}`.
/// `help` is the error's hint — where every actionable spelling lives — or `missing`. A
/// program could read the message and not the help, so no test could assert that the
/// guidance exists (field build); now it can.
pub(crate) fn try_err(message: String, help: Option<String>) -> Value {
    let k = &*TRY_KEYS;
    Value::record(vec![
        (k.ok, Value::Bool(false)),
        (k.value, Value::Missing),
        (k.error, Value::Str(Rc::new(message))),
        (k.help, help.map(|h| Value::Str(Rc::new(h))).unwrap_or(Value::Missing)),
    ])
}


/// Apply a scalar operation across a value, broadcasting over arrays and
/// propagating `missing` — the spine of the math standard library.
fn broadcast_unary(
    v: &Value,
    scalar: &dyn Fn(&Value) -> Result<Value, HelixError>,
) -> Result<Value, HelixError> {
    match v {
        Value::Array(items) => {
            let out: Result<Vec<Value>, HelixError> = items
                .iter_values()
                // One result per distinct element (`deep::mapped`): an array that holds one
                // sub-array many times maps to an array that shares in the same places,
                // where a tree-shaped result would not fit in memory. The function being
                // applied is one closure for the whole walk; its address names it.
                .map(|e| {
                    let applying = scalar as *const dyn Fn(&Value) -> Result<Value, HelixError> as *const u8 as usize;
                    crate::deep::mapped(crate::deep::REL_UNARY, &e, applying, || {
                        crate::deep::nested(|| broadcast_unary(&e, scalar))
                    })
                })
                .collect();
            Ok(Value::array(out?))
        }
        // Apply the scalar op to every tensor element (math fns yield Float).
        Value::Tensor(t) => {
            let mut data = Vec::with_capacity(t.len());
            for &x in t.iter() {
                match scalar(&Value::Float(x))? {
                    Value::Float(f) => data.push(f),
                    Value::Int(i) => data.push(i as f64),
                    other => {
                        return Err(HelixError::new(
                            format!("cannot apply this to a tensor (produced {})", crate::value::with_article(other.type_name())),
                            0,
                            0,
                        ))
                    }
                }
            }
            let out = ndarray::ArrayD::from_shape_vec(t.raw_dim(), data)
                .expect("same length as source tensor");
            Ok(Value::Tensor(Rc::new(out)))
        }
        Value::Missing => Ok(Value::Missing),
        other => scalar(other),
    }
}

/// Arrays/tensors at or above this many elements map in parallel (rayon); below it
/// the thread hand-off costs more than it saves, so the small-array hot path stays
/// sequential. The mapped result is order-preserving, hence byte-identical either way.
/// `pub(crate)` so the JIT map kernels (`jit::ffi::run_map_chunked`) share the exact
/// same cutoff — one documented threshold across both engines.
pub(crate) const PAR_MATH_THRESHOLD: usize = 1 << 15;

/// Map a monomorphized `f64 -> f64` over a packed buffer, in parallel past the
/// threshold. Order-preserving, so the output is identical to the sequential map.
fn map_f64_buf(xs: &[f64], f: fn(f64) -> f64) -> Vec<f64> {
    if xs.len() >= PAR_MATH_THRESHOLD {
        use rayon::prelude::*;
        xs.par_iter().map(|&x| f(x)).collect()
    } else {
        xs.iter().map(|&x| f(x)).collect()
    }
}

/// Map a closure over a packed buffer into a new typed buffer — the generic form of
/// [`map_f64_buf`] for `i64→i64` (`abs`/`sign` of ints) and `f64→i64` (`floor`/`sign` of
/// floats). Order-preserving and parallel past the threshold, so the result is identical
/// to the per-element path — just without materializing a `Vec<Value>` for every element.
fn map_buf<T, U>(xs: &[T], f: impl Fn(T) -> U + Sync + Send) -> Vec<U>
where
    T: Copy + Sync,
    U: Send,
{
    if xs.len() >= PAR_MATH_THRESHOLD {
        use rayon::prelude::*;
        xs.par_iter().map(|&x| f(x)).collect()
    } else {
        xs.iter().map(|&x| f(x)).collect()
    }
}

/// Map a same-type function over a packed buffer **in place** (a uniquely-owned array
/// reused instead of allocating a fresh one). Order-preserving and parallel past the
/// threshold, so the result is byte-identical to the allocating `map_buf`.
fn map_buf_inplace<T: Copy + Send>(a: &mut [T], f: impl Fn(T) -> T + Sync + Send) {
    if a.len() >= PAR_MATH_THRESHOLD {
        use rayon::prelude::*;
        a.par_iter_mut().for_each(|x| *x = f(*x));
    } else {
        a.iter_mut().for_each(|x| *x = f(*x));
    }
}

/// A float→float math function (sqrt, sin, exp, …) lifted to Helix values.
///
/// Packed numeric arrays and tensors take a fast path that maps straight over the
/// `f64`/`i64` buffer into a new buffer — no per-element `Value` boxing (the old path
/// materialized a `Vec<Value>` for *every* element) and, past a size threshold, in
/// parallel across cores. Heterogeneous (`Values`) arrays, scalars, and `missing`
/// keep the general `broadcast_unary` path, so results are unchanged.
fn apply_float_fn(
    name: &str,
    f: fn(f64) -> f64,
    v: Value,
    line: usize,
    col: usize,
) -> Result<Value, HelixError> {
    use crate::value::ArrayData;
    // A LAZY-APPEND array is materialized to exactly the array the copying `concat` would
    // have produced, BEFORE any packed dispatch. The representation decides the ANSWER and
    // not merely the speed — an `Ints` reduction answers `Int` where the general path
    // answers `Float` — so the `Shared` arms below are unreachable. They stay for
    // exhaustiveness, grouped with the other non-packed variants so reaching one is safe.
    if let Value::Array(a) = &v
        && let Some(d) = a.densified()
    {
        return apply_float_fn(name, f, Value::Array(Rc::new(d)), line, col);
    }
    let scalar_fallback = |v: &Value| {
        broadcast_unary(v, &|s| match s.as_f64() {
            Some(x) => Ok(Value::Float(f(x))),
            None => Err(type_err(name, "a number or array of numbers", s, line, col)),
        })
    };
    match v {
        Value::Array(mut a) => {
            // A uniquely-owned `Floats` buffer is mapped IN PLACE (f64→f64 preserves type),
            // so chains like `sqrt(abs(xs))` reuse the intermediate instead of allocating.
            if let Some(ArrayData::Floats(buf)) = Rc::get_mut(&mut a) {
                map_buf_inplace(buf, f);
                return Ok(Value::Array(a));
            }
            match &*a {
                ArrayData::Floats(xs) => Ok(Value::float_array(map_f64_buf(xs, f))),
                // `i64 → f64` changes the element type, so it allocates a fresh buffer.
                ArrayData::Ints(xs) => Ok(Value::float_array(map_buf(xs, move |x: i64| f(x as f64)))),
                // A range maps its (materialized) i64 elements to `f64` — same as the `Ints` path.
                ArrayData::Range { .. } => Ok(Value::float_array(
                    a.to_ints().unwrap().iter().map(|&x| f(x as f64)).collect(),
                )),
                ArrayData::Values(_)
                | ArrayData::Enumerate { .. }
                | ArrayData::Zip { .. }
                | ArrayData::Shared { .. } => scalar_fallback(&Value::Array(a)),
            }
        }
        Value::Tensor(t) => {
            // Contiguous tensors map over the slice (parallel past the threshold);
            // a non-contiguous view (e.g. a transpose) falls back to ndarray's mapv.
            match t.as_slice() {
                Some(xs) => {
                    let out = map_f64_buf(xs, f);
                    let arr = ndarray::ArrayD::from_shape_vec(t.raw_dim(), out)
                        .expect("same length as source tensor");
                    Ok(Value::Tensor(Rc::new(arr)))
                }
                None => Ok(Value::Tensor(Rc::new(t.mapv(f)))),
            }
        }
        other => scalar_fallback(&other),
    }
}

/// A rounding function (floor/ceil/round/trunc) that yields whole `Int`s. A packed
/// `Int`/`Float` array maps straight over its buffer (an `Int` array is returned
/// unchanged — rounding an integer is a no-op); heterogeneous/scalar inputs keep the
/// general path. Output identical to the per-element map, no per-element boxing.
fn apply_round_fn(
    name: &str,
    f: fn(f64) -> f64,
    v: &Value,
    line: usize,
    col: usize,
) -> Result<Value, HelixError> {
    use crate::value::ArrayData;
    // A LAZY-APPEND array is materialized to exactly the array the copying `concat` would
    // have produced, BEFORE any packed dispatch. The representation decides the ANSWER and
    // not merely the speed — an `Ints` reduction answers `Int` where the general path
    // answers `Float` — so the `Shared` arms below are unreachable. They stay for
    // exhaustiveness, grouped with the other non-packed variants so reaching one is safe.
    if let Value::Array(a) = v
        && let Some(d) = a.densified()
    {
        return apply_round_fn(name, f, &Value::Array(Rc::new(d)), line, col);
    }
    match v {
        Value::Array(ad) => match &**ad {
            // Checked per element (same rule as `round_to_i64`): an out-of-range / non-finite
            // element ERRORS rather than silently saturating the whole packed conversion.
            ArrayData::Floats(xs) => xs
                .iter()
                .map(|&x| round_to_i64(name, f(x), line, col))
                .collect::<Result<Vec<i64>, _>>()
                .map(Value::int_array),
            ArrayData::Ints(xs) => Ok(Value::int_array(xs.clone())),
            // Rounding whole numbers is a no-op — return the range unchanged (it is already `Int`).
            ArrayData::Range { .. } => Ok(Value::Array(ad.clone())),
            ArrayData::Values(_)
            | ArrayData::Enumerate { .. }
            | ArrayData::Zip { .. }
            | ArrayData::Shared { .. } => round_box(name, f, v, line, col),
        },
        // A tensor stays a whole-valued FLOAT tensor, so apply the f64 rounding
        // function directly — no i64 conversion, meaning `round(tensor([1e30]))`
        // rounds to itself instead of raising the spurious Int-range error the
        // scalar path (whose result really is an `Int`) correctly raises.
        Value::Tensor(t) => {
            let mut data = Vec::with_capacity(t.len());
            for &x in t.iter() {
                data.push(f(x));
            }
            let out = ndarray::ArrayD::from_shape_vec(t.raw_dim(), data)
                .expect("same length as source tensor");
            Ok(Value::Tensor(Rc::new(out)))
        }
        // Scalars keep the exact general path.
        _ => round_box(name, f, v, line, col),
    }
}

/// The per-element rounding closure for heterogeneous arrays, scalars, and `missing`.
/// Convert a rounded float to `i64`, ERRORING (instead of silently saturating, which is what
/// `as i64` does — `1e30 as i64` is `i64::MAX`, `NaN as i64` is `0`) when the result is not
/// finite or lies outside the i64 range. `round`/`floor`/`ceil`/`trunc` all return `Int`, so a
/// magnitude a 64-bit integer cannot hold has no honest answer — raising beats handing back
/// `i64::MAX`/`i64::MIN`/`0` as if it were real data. The bounds are the exactly-representable
/// f64 values `-(2^63)` (= `i64::MIN`) and `2^63` (= `i64::MAX + 1`); the upper bound is strict
/// because `2^63` is not a valid `i64`, and every whole f64 below it casts without saturating.
fn round_to_i64(name: &str, x: f64, line: usize, col: usize) -> Result<i64, HelixError> {
    const MIN: f64 = -9_223_372_036_854_775_808.0; // i64::MIN, exact in f64
    const LIMIT: f64 = 9_223_372_036_854_775_808.0; // 2^63 = i64::MAX + 1, exact in f64
    // The half-open range also rejects NaN and ±inf (all fall outside), so no separate
    // `is_finite` check is needed.
    if (MIN..LIMIT).contains(&x) {
        Ok(x as i64)
    } else {
        Err(HelixError::new(
            format!("`{name}` cannot produce an integer from {x}: the result is out of the 64-bit integer range"),
            line,
            col,
        )
        .hint("`round`/`floor`/`ceil`/`trunc` return an Int — keep the value within ±9.2e18, or use `round(x, digits)` to stay a Float."))
    }
}

fn round_box(name: &str, f: fn(f64) -> f64, v: &Value, line: usize, col: usize) -> Result<Value, HelixError> {
    broadcast_unary(v, &|s| match s {
        Value::Int(i) => Ok(Value::Int(*i)),
        Value::Float(x) => Ok(Value::Int(round_to_i64(name, f(*x), line, col)?)),
        other => Err(type_err(name, "a number or array of numbers", other, line, col)),
    })
}

/// `abs` — preserves `Int` (`wrapping_abs`, matching the arithmetic ops) and `Float`. A
/// packed `Int`/`Float` array maps over its buffer (no boxing); everything else keeps the
/// exact general path. Output identical to the per-element map.
pub(crate) fn apply_abs(v: Value, line: usize, col: usize) -> Result<Value, HelixError> {
    use crate::value::ArrayData;
    // A LAZY-APPEND array is materialized to exactly the array the copying `concat` would
    // have produced, BEFORE any packed dispatch. The representation decides the ANSWER and
    // not merely the speed — an `Ints` reduction answers `Int` where the general path
    // answers `Float` — so the `Shared` arms below are unreachable. They stay for
    // exhaustiveness, grouped with the other non-packed variants so reaching one is safe.
    if let Value::Array(a) = &v
        && let Some(d) = a.densified()
    {
        return apply_abs(Value::Array(Rc::new(d)), line, col);
    }
    let boxed = |v: &Value| {
        broadcast_unary(v, &|s| match s {
            Value::Int(i) => Ok(Value::Int(i.wrapping_abs())),
            Value::Float(x) => Ok(Value::Float(x.abs())),
            other => Err(type_err("abs", "a number or array of numbers", other, line, col)),
        })
    };
    match v {
        Value::Array(mut a) => {
            // `abs` preserves the element type, so a uniquely-owned Int/Float buffer is
            // mapped IN PLACE; a shared one (or a `Values` array) takes the copy path.
            match Rc::get_mut(&mut a) {
                Some(ArrayData::Floats(buf)) => {
                    map_buf_inplace(buf, |x: f64| x.abs());
                    return Ok(Value::Array(a));
                }
                Some(ArrayData::Ints(buf)) => {
                    map_buf_inplace(buf, |x: i64| x.wrapping_abs());
                    return Ok(Value::Array(a));
                }
                _ => {}
            }
            match &*a {
                ArrayData::Floats(xs) => Ok(Value::float_array(map_buf(xs, |x: f64| x.abs()))),
                ArrayData::Ints(xs) => Ok(Value::int_array(map_buf(xs, |x: i64| x.wrapping_abs()))),
                ArrayData::Range { .. } => Ok(Value::int_array(
                    a.to_ints().unwrap().iter().map(|&x| x.wrapping_abs()).collect(),
                )),
                ArrayData::Values(_)
                | ArrayData::Enumerate { .. }
                | ArrayData::Zip { .. }
                | ArrayData::Shared { .. } => boxed(&Value::Array(a)),
            }
        }
        other => boxed(&other),
    }
}

/// `sign` → `Int` (`1`/`-1`/`0`). Packed arrays map over the buffer; everything else keeps
/// the exact general path.
pub(crate) fn apply_sign(v: &Value, line: usize, col: usize) -> Result<Value, HelixError> {
    use crate::value::ArrayData;
    // A LAZY-APPEND array is materialized to exactly the array the copying `concat` would
    // have produced, BEFORE any packed dispatch. The representation decides the ANSWER and
    // not merely the speed — an `Ints` reduction answers `Int` where the general path
    // answers `Float` — so the `Shared` arms below are unreachable. They stay for
    // exhaustiveness, grouped with the other non-packed variants so reaching one is safe.
    if let Value::Array(a) = v
        && let Some(d) = a.densified()
    {
        return apply_sign(&Value::Array(Rc::new(d)), line, col);
    }
    fn fsign(x: f64) -> i64 {
        if x > 0.0 {
            1
        } else if x < 0.0 {
            -1
        } else {
            0
        }
    }
    if let Value::Array(ad) = v {
        match &**ad {
            ArrayData::Floats(xs) => return Ok(Value::int_array(map_buf(xs, fsign))),
            ArrayData::Ints(xs) => return Ok(Value::int_array(map_buf(xs, |x: i64| x.signum()))),
            ArrayData::Range { .. } => {
                return Ok(Value::int_array(
                    ad.to_ints().unwrap().iter().map(|&x| x.signum()).collect(),
                ));
            }
            ArrayData::Values(_)
            | ArrayData::Enumerate { .. }
            | ArrayData::Zip { .. }
            | ArrayData::Shared { .. } => {}
        }
    }
    broadcast_unary(v, &|s| match s {
        Value::Int(i) => Ok(Value::Int(i.signum())),
        Value::Float(x) => Ok(Value::Int(fsign(*x))),
        other => Err(type_err("sign", "a number or array of numbers", other, line, col)),
    })
}

/// Two scalar numbers (or `missing`) for two-argument math functions.
fn two_nums(
    name: &str,
    a: &Value,
    b: &Value,
    line: usize,
    col: usize,
) -> Result<Option<(f64, f64)>, HelixError> {
    if matches!(a, Value::Missing) || matches!(b, Value::Missing) {
        return Ok(None); // signal missing-propagation
    }
    let x = a
        .as_f64()
        .ok_or_else(|| type_err(name, "a number", a, line, col))?;
    let y = b
        .as_f64()
        .ok_or_else(|| type_err(name, "a number", b, line, col))?;
    Ok(Some((x, y)))
}

/// A tensor shape argument: a Helix array of non-negative integers, `[2, 3]`.
fn tensor_shape_arg(v: &Value, line: usize, col: usize) -> Result<Vec<usize>, HelixError> {
    match v {
        Value::Array(items) => items
            .to_values()
            .iter()
            .map(|x| match x {
                Value::Int(i) if *i >= 0 => Ok(*i as usize),
                _ => Err(HelixError::new(
                    "shape entries must be non-negative integers",
                    line,
                    col,
                )),
            })
            .collect(),
        other => Err(type_err("shape", "an array like `[2, 3]`", other, line, col)),
    }
}

/// Eager integer range, capped so a typo like `range(10000000000)` raises a
/// clean error instead of exhausting memory and aborting.
fn int_range(a: i64, b: i64, line: usize, col: usize) -> Result<Value, HelixError> {
    const MAX_RANGE: i128 = 100_000_000;
    let len = (b as i128) - (a as i128);
    if len > MAX_RANGE {
        return Err(HelixError::new(
            format!("`range` would build {} elements, which is too large", len),
            line,
            col,
        )
        .hint("keep ranges under 100 million elements."));
    }
    // LAZY: return an `ArrayData::Range` (O(1), no allocation) — consumers materialize on demand
    // (see `ArrayData::to_ints`/`densify`), so `range(N).first()/.count()/.take()` never build the
    // `Vec<i64>`. Behaviour is bit-identical to the materialized `Int` array.
    Ok(Value::lazy_range(a, 1, len.max(0) as usize))
}

/// `range(start, stop, step)` — half-open, step may be negative for a descending
/// range. A zero step is an error (it would never terminate).
fn int_range_step(a: i64, b: i64, step: i64, line: usize, col: usize) -> Result<Value, HelixError> {
    if step == 0 {
        return Err(HelixError::new("`range` step must not be zero".to_string(), line, col)
            .hint("use a positive step to count up or a negative step to count down."));
    }
    const MAX_RANGE: i128 = 100_000_000;
    // Number of elements: ceil(|stop - start| / |step|), clamped at 0 when the
    // direction of `step` points away from `stop`.
    let span = (b as i128) - (a as i128);
    let stride = step as i128;
    let len = if (span > 0) == (stride > 0) && span != 0 {
        (span.abs() + stride.abs() - 1) / stride.abs()
    } else {
        0
    };
    if len > MAX_RANGE {
        return Err(HelixError::new(
            format!("`range` would build {} elements, which is too large", len),
            line,
            col,
        )
        .hint("ranges are materialized eagerly — keep them under 100 million elements."));
    }
    // LAZY: `len` is exactly the element count computed above, and each element `a + step*i`
    // (for `i` in `0..len`) is in `[a, b)` so it fits `i64` — the `ArrayData::Range` invariant.
    // No `Vec` is built; consumers materialize on demand. Bit-identical to the eager array.
    Ok(Value::lazy_range(a, step, len.max(0) as usize))
}

fn make_dna(s: &str, line: usize, col: usize) -> Result<Value, HelixError> {
    let mut out = String::with_capacity(s.len());
    for (i, ch) in s.chars().enumerate() {
        let up = ch.to_ascii_uppercase();
        if crate::interp::methods::is_iupac_dna(up) {
            out.push(up);
        } else {
            return Err(HelixError::new(
                format!("`{}` is not a valid DNA base (at position {})", ch, i),
                line,
                col,
            )
            .hint("DNA may contain A, C, G, T, N, or an IUPAC ambiguity code (R Y S W K M B D H V)."));
        }
    }
    Ok(Value::Dna(Rc::new(out)))
}


mod access;
pub(crate) use access::*;


pub(crate) mod ops;
pub(crate) use ops::*;


mod methods;
pub(crate) use methods::*;

#[cfg(test)]
mod tests;

pub(crate) mod builtins;
/// Re-exported for `helix test`, which fails a file that asserted nothing.
pub(crate) use builtins::ASSERTIONS_RUN;
pub(crate) use builtins::{To, capture_begin, capture_take, out_text, set_sink};

mod comprehensions;

pub(crate) mod growth;
pub(crate) use comprehensions::{map_values_elements, map_values_rebuild, map_values_shape, not_an_array};
