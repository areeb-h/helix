//! Runtime values.
//!
//! Collections are wrapped in `Rc` so that binding, passing, and returning are
//! cheap O(1) clones rather than deep copies. Because everything is immutable,
//! this sharing is always safe — a first taste of the "zero-copy where possible"
//! principle (Arrow-backed columns come in a later phase).

use std::borrow::Cow;
use std::fmt;
use std::rc::Rc;

use ndarray::ArrayD;

use crate::ast::Expr;
use crate::backend::Df;
use crate::error::HelixError;
use crate::symbol::Symbol;

macro_rules! payload_vec {
    ($(#[$doc:meta])* $name:ident, $elem:ty) => {
        $(#[$doc])*
        #[derive(Clone, Default)]
        pub struct $name(pub Vec<$elem>);
        impl std::ops::Deref for $name {
            type Target = Vec<$elem>;
            #[inline]
            fn deref(&self) -> &Vec<$elem> {
                &self.0
            }
        }
        impl std::ops::DerefMut for $name {
            #[inline]
            fn deref_mut(&mut self) -> &mut Vec<$elem> {
                &mut self.0
            }
        }
        impl From<Vec<$elem>> for $name {
            #[inline]
            fn from(v: Vec<$elem>) -> Self {
                $name(v)
            }
        }
        impl FromIterator<$elem> for $name {
            #[inline]
            fn from_iter<I: IntoIterator<Item = $elem>>(it: I) -> Self {
                $name(it.into_iter().collect())
            }
        }
    };
}
payload_vec!(
    /// A tuple's elements. Its own type, not a bare `Vec`, so that freeing it can be
    /// counted: see [`crate::deep`].
    Items, Value
);
payload_vec!(
    /// A record's fields, in declaration order. Its own type for the same reason as
    /// [`Items`].
    Fields, (Symbol, Value)
);

// Freeing a container's payload — which happens only when its LAST reference goes — frees
// its contents on bounded native stack, so a value of any depth can go out of scope
// (`crate::deep`). Without these the compiler's drop glue recursed once per level, and a
// deep enough value (a few million levels; a chain of dicts far fewer) killed the process.
impl Drop for Items {
    fn drop(&mut self) {
        crate::deep::free_values(&mut self.0);
    }
}

impl Drop for Fields {
    fn drop(&mut self) {
        crate::deep::free_fields(&mut self.0);
    }
}

impl Drop for ArrayData {
    fn drop(&mut self) {
        match self {
            ArrayData::Values(v) => crate::deep::free_values(v),
            ArrayData::Enumerate { inner } => crate::deep::free_source(inner),
            ArrayData::Zip { a, b, .. } => {
                crate::deep::free_source(a);
                crate::deep::free_source(b);
            }
            ArrayData::Shared { buf, .. } => {
                if let Some(cell) = Rc::get_mut(buf) {
                    crate::deep::free_values(cell.get_mut());
                }
            }
            ArrayData::Ints(_) | ArrayData::Floats(_) | ArrayData::Range { .. } => {}
        }
    }
}

impl Drop for Dict {
    fn drop(&mut self) {
        // Each part is the dict's to free only if no other dict of its chain still shares it,
        // and worth counting only if it could nest.
        if let Some(m) = Rc::get_mut(&mut self.base)
            && crate::deep::map_nests(m)
        {
            crate::deep::free_map(std::mem::take(m));
        }
        if let Some(l) = Rc::get_mut(&mut self.adds)
            && crate::deep::log_nests(l.get_mut())
        {
            crate::deep::free_log(std::mem::take(l.get_mut()));
        }
        if let Some(c) = Rc::get_mut(&mut self.cache)
            && let Some((_, m)) = c.get_mut().as_mut()
            && let Some(m) = Rc::get_mut(m)
            && crate::deep::map_nests(m)
        {
            crate::deep::free_map(std::mem::take(m));
        }
    }
}

impl Drop for ClosureData {
    fn drop(&mut self) {
        if let Some(ups) = Rc::get_mut(&mut self.upvalues) {
            crate::deep::free_values(ups);
        }
    }
}

impl Drop for FuncVal {
    fn drop(&mut self) {
        if let Some(c) = Rc::get_mut(&mut self.captured) {
            crate::deep::free_named(c);
        }
        if let Some(d) = Rc::get_mut(&mut self.defaults) {
            crate::deep::free_values(d);
        }
    }
}

#[derive(Clone)]
pub enum Value {
    // The containers that can hold further values come FIRST, together: `Drop`
    // (`crate::deep::release`) tests "is this a container I own alone?" on every value
    // it frees, and with the six adjacent that test compiles to a range check and one
    // load instead of a branch per variant. Nothing else depends on the order.
    /// An immutable array. Held behind [`ArrayData`], which stores a homogeneous
    /// numeric array as a packed `Vec<i64>`/`Vec<f64>` (half the memory of boxed
    /// `Value`s, and cache/SIMD-friendly) and falls back to `Vec<Value>` for
    /// heterogeneous/nested data — a scientific language's central data structure.
    Array(Rc<ArrayData>),
    /// A fixed-size, heterogeneous tuple: `(1, "a", true)`.
    Tuple(Rc<Items>),
    /// An ordered record with identifier keys: `{name: "Ada", age: 41}`. Keys are
    /// interned [`Symbol`]s, so field lookup and dispatch compare a single `u32`
    /// (not a heap string), the names cost no per-record allocation, and equal
    /// field names across the whole program share one entry. The text is recovered
    /// only on cold paths (display, errors, JSON) via [`Symbol::as_str`].
    Record(Rc<Fields>),
    /// A keyed map with O(log n) lookup (ADR 0020) — the escape from O(n) `.where`/
    /// `.contains` scans for counting, vocabularies, bigram tables, etc. A `BTreeMap`
    /// (not a hash map) so iteration order is **deterministic** (sorted by key),
    /// matching Helix's reproducibility guarantee. Keys are hashable scalars
    /// ([`DictKey`]: int, string, bool, or DNA); values are any `Value`. Immutable —
    /// `insert`/`remove` return a new dict. Backed by [`Dict`]: a settled map plus
    /// a shared append-only log, so an insert costs O(1) whether or not the value
    /// is uniquely owned.
    Dict(Rc<Dict>),
    /// A VM **closure**: a compiled chunk plus the values it captured from its
    /// enclosing scope (upvalues). `VmFunc` covers a non-capturing lambda; this
    /// variant carries the captured environment for one that closes over enclosing
    /// locals. Boxed behind an `Rc` so `Value` stays 16 bytes; renders identically
    /// to any other function.
    Closure(Rc<ClosureData>),
    /// A function value — from `fn name(p) = expr` or an anonymous `p => expr`.
    /// Used by the tree-walker (which evaluates `body` directly). The two `Rc`s are
    /// collapsed behind one (`Rc<FuncVal>`) so this variant is one word, keeping
    /// `Value` at 16 bytes; the VM uses the inline `VmFunc` instead, so this never
    /// touches the bytecode hot path.
    Function(Rc<FuncVal>),
    Int(i64),
    Float(f64),
    /// An exact arbitrary-precision rational (numerator/denominator, always in
    /// lowest terms with a positive denominator) - for exact coefficients
    /// (PSLQ/lll), exact fractions, etc. Built with `rational(n, d)`. Boxed (one
    /// word) to keep `Value` at 16 bytes; never overflows (BigInt-backed).
    Rational(Rc<num_rational::BigRational>),
    Str(Rc<String>),
    /// An immutable byte string — arbitrary binary, which a [`Str`](Value::Str) cannot be.
    ///
    /// **WHY IT IS A SEPARATE TYPE.** A Helix `Str` is UTF-8 by definition, so it cannot hold
    /// a packed integer, a bitmap, a compressed block or a hash digest. ADR 0041 gave the
    /// storage substrate `read_at`, which had to REFUSE a slice splitting a multi-byte
    /// character — correct, and also the ceiling on what could be stored. Widening `Str` to
    /// hold arbitrary bytes was never the alternative: every string operation would then have
    /// to answer "what if this is not text", and somewhere the answer would be wrong.
    ///
    /// Ordered LEXICOGRAPHICALLY by byte, which is what a key needs — and what makes
    /// `to_hex()` an honest stand-in for the dict-key form this does not yet have, since hex
    /// preserves that same ordering.
    Bytes(Rc<Vec<u8>>),
    Bool(bool),
    /// HTTP headers — ordered `(name, value)` pairs whose LOOKUP is case-insensitive
    /// (RFC 9110 §5.1: field names are case-insensitive, and HTTP/2 lowercases them
    /// on the wire, so one program sees both spellings from different servers).
    /// Pairs rather than a map: insertion order is wire order, and a repeated name —
    /// `Set-Cookie` legitimately repeats — survives where a Dict collapsed it.
    /// Runtime-only (built by `http_request` responses and `conn.request()`); the
    /// checker sees `Unknown`, the opaque-type pattern shared with Dict and Net.
    Headers(Rc<Vec<(String, String)>>),
    /// A dense n-dimensional `f64` tensor (ndarray-backed). See ADR 0007.
    Tensor(Rc<ArrayD<f64>>),
    /// A columnar DataFrame, held behind the engine-agnostic backend seam (ADR
    /// 0012) as a **lazy** query plan. Verbs (`where`/`select`/`sort`/`group`)
    /// extend the plan; it materializes only at `print`/`count` — so a chain fuses
    /// into one multi-threaded pass and (with the polars ORACLE backend's
    /// streaming engine) can run over data far larger than RAM.
    ///
    /// Wrapped in a second `Rc` so this variant is **one word** (`Df` is a fat
    /// `Rc<dyn DataHandle>` = two words): that keeps `Value` at 16 bytes for the
    /// hot scalar/array paths. Cloning is still O(1) (outer `Rc` bump); the only
    /// cost is one extra allocation at frame *creation* (a cold path) and one extra
    /// indirection on access — both negligible since DataFrames never live in hot
    /// VM loops.
    DataFrame(Rc<Df>),
    /// The intermediate produced by `df.group(keys)`, consumed by an aggregation
    /// like `.mean(col)`. Boxed behind an `Rc` because it's a rare, transient value
    /// (never stored in arrays or hot loops); inlining its two-word payload would
    /// bloat *every* `Value` — and thus every VM stack push/pop/clone — for nothing.
    GroupBy(Rc<GroupByData>),
    /// A function value in the **VM**: a reference to a compiled chunk
    /// (`program.funcs[idx]`) plus its arity. Equivalent to `Function` for the user
    /// (same `<function/N>` rendering and `Function` type name); the VM uses a chunk
    /// reference instead of an AST body. No captured environment — Helix's free
    /// variables in a function value resolve to globals (the type checker rejects
    /// local-capture and higher-order calls), and globals are shared across frames.
    VmFunc {
        idx: u32,
        arity: u32,
    },
    /// A validated DNA sequence (uppercase A/C/G/T).
    Dna(Rc<String>),
    /// Absent data — distinct from any real value and from float `NaN`.
    /// See ADR 0001. Propagates through arithmetic/comparison; tested with
    /// `.is_missing()`, never `==`.
    Missing,
    /// The result of statements that produce no value (e.g. `print`).
    Unit,
    /// An opaque handle to a Python value (a module, function, or object) from the
    /// embedded-CPython bridge. Held behind `crate::python::PyHandle` so all pyo3
    /// contact stays in `src/python.rs`; cloning shares one strong Python reference
    /// and dropping releases it. See ADR/Phase 6. The `python` global is a handle
    /// too (a namespace marker). Always compiled; only its bridge body is gated.
    PyObject(Rc<crate::python::PyHandle>),
    /// A node in a reverse-mode autodiff graph (`src/autodiff.rs`): a tracked
    /// scalar/tensor that records how it was computed so `gradient(...)` can
    /// backpropagate. Created by `variable(x)`; one word (`Rc`), so `Value` stays
    /// 16 bytes. Pure at the surface — the graph's interior mutability is hidden.
    Node(Rc<crate::autodiff::Node>),
    /// An opaque network handle — a bound HTTP listener or a single accepted
    /// connection (see `src/serve.rs`). Held behind an `Rc` so the variant is one
    /// word. Effect-only (created by `listen`, consumed by `accept`/`respond`); never
    /// compared, serialized, or sent through a computed result, so — like `PyObject`
    /// — it falls through every value-equality / structural path with no extra arms.
    Net(Rc<crate::serve::NetHandle>),
    /// An open PostgreSQL connection (see `src/pg`). Opaque for the same reason `Net` and
    /// `Lock` are: effect-only, never compared, serialized or computed with, so it falls
    /// through every structural path with no extra arms.
    ///
    /// The `Rc` IS the lifetime: the socket shuts when the last handle to it goes, which
    /// in Helix is deterministic because values are reference-counted rather than
    /// collected. There is no `close` to forget, which is the same rule `Lock` relies on.
    ///
    /// The variant exists in EVERY build while only `--features postgres` can construct
    /// one — that is ADR 0032's gate-the-body pattern, which keeps the verb type-checking
    /// and describing itself everywhere. So the allow below is narrowed to exactly the
    /// configuration where "never constructed" is the intended truth, rather than being a
    /// blanket that could also hide a real dead branch.
    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    Db(Rc<crate::pg::Conn>),
    /// An opaque KERNEL-HELD file lock (see `src/filelock.rs`). Opaque for the same reason
    /// `Net` is: effect-only, never compared, serialized or computed with, so it falls
    /// through every structural path with no extra arms.
    ///
    /// The `Rc` is the lifetime: the lock lives exactly as long as the handle, because the
    /// kernel hangs it on the open descriptor inside. That is what makes it release on a
    /// CRASH as well as on a drop — the property `create_new`'s lock file cannot have.
    Lock(Rc<crate::filelock::LockHandle>),
}

/// A dict: a settled `base` map plus a shared, append-only log of pending inserts,
/// of which THIS value sees the first `len`.
///
/// WHY A LOG. `insert` used to clone the whole `BTreeMap`, so building a dictionary
/// in a fold was quadratic — 4.3 s at n=32,000 for the record-field spelling, 281x
/// the bare-local one. `Op::InsertIntoLocal` rescued the bare-local shape by taking
/// the accumulator out of its slot so the `Rc` was unique, but a dict living in a
/// RECORD FIELD is aliased by the record itself: refcount 2, `Rc::get_mut` fails,
/// full copy, every iteration.
///
/// The log removes the need for a unique `Rc` at all. `adds` sits behind
/// `Rc<RefCell<..>>`, so appending mutates through a SHARED handle, and the older
/// value stays correct because it reads only `adds[..len]` — nothing already
/// written can change under it. That is what makes this fix the OPERATION rather
/// than one syntactic spelling: every way of spelling an insert gets it.
///
/// READS MATERIALISE, and that is deliberate. Applying the log in order is what
/// makes overwrite correct without arithmetic — `count()` is NOT
/// `base.len() + adds.len()`, because an add over an existing key contributes
/// nothing, and `get` needs the LAST occurrence of a key rather than the first.
/// Both were named as traps before this was built; building the map instead of
/// reasoning about the log is what disposes of them. A read costs one merge, cached
/// per value, and a fold reads once at the end.
/// The map a dict presents to every reader.
pub type DictMap = std::collections::BTreeMap<DictKey, Value>;

/// A dict chain's merged view, together with the prefix of the log it covers.
/// Shared by every value in the chain, so a read at the tip extends it rather than
/// rebuilding from `base`.
type DictCache = Rc<std::cell::RefCell<Option<(usize, Rc<DictMap>)>>>;

/// A dict chain's append-only log: `Some(v)` an insert, `None` a remove.
type DictLog = Rc<std::cell::RefCell<Vec<(DictKey, Option<Value>)>>>;

pub struct Dict {
    base: Rc<DictMap>,
    /// Shared with every value in this chain. Append-only: an entry, once written,
    /// is never rewritten or removed, which is exactly the property that lets an
    /// older `len` keep meaning what it meant.
    ///
    /// An entry is `Some(v)` for an insert and `None` for a REMOVE — a tombstone, so
    /// `remove` appends exactly as `insert` does instead of settling the view. A remove
    /// that settled cost a full map copy per call: 9.3 s at n=32,000 for a fold that
    /// drains a dict, 17x per 4x the input.
    adds: DictLog,
    len: usize,
    /// The merged view and the prefix length it covers, SHARED along the chain.
    ///
    /// Per-value caching is what a first attempt did, and it was wrong in a way the
    /// plan had predicted: every insert makes a new value with an empty cache, so a
    /// read after each write rebuilds from `base`. Insert went O(n) -> O(1) and
    /// `get`-after-write went O(log n) -> O(n log n) — the cliff RELOCATED from one
    /// operation to a pair, and read-modify-write (every rate limiter, counter, memo
    /// table and session store) came out 13x slower than before the log existed.
    ///
    /// Storing the covered length is what lets a read EXTEND the cache by the few
    /// entries added since, instead of rebuilding. A read at the tip after one
    /// insert costs one `BTreeMap` insert, so the alternating shape is O(n log n)
    /// overall — what a plain `BTreeMap` always cost — while pure accumulation keeps
    /// its single merge at the end.
    cache: DictCache,
    /// Whether the LOG may hold a view (a dict or a shared array), shared along the chain
    /// and set on append — what lets [`reaches`] skip a log of plain values in O(1).
    log_views: Rc<std::cell::Cell<bool>>,
    /// The same question for `base`, answered once when the chain starts.
    base_views: bool,
}

impl Dict {
    pub fn from_map(m: std::collections::BTreeMap<DictKey, Value>) -> Dict {
        Dict::from_rc(Rc::new(m))
    }

    /// A fresh chain over an already-shared map — no copy. What a compaction rebases on.
    fn from_rc(m: Rc<DictMap>) -> Dict {
        let mut budget = CYCLE_SCAN_BUDGET;
        let base_views = m.values().any(|v| holds_view(v, &mut budget));
        Dict {
            base: m,
            adds: Rc::new(std::cell::RefCell::new(Vec::new())),
            len: 0,
            cache: Rc::new(std::cell::RefCell::new(None)),
            log_views: Rc::new(std::cell::Cell::new(false)),
            base_views,
        }
    }

    /// The merged view: `base` with `adds[..len]` applied in order, later wins.
    ///
    /// Every read goes through here, so no caller has to know a log exists.
    pub fn map(&self) -> Rc<std::collections::BTreeMap<DictKey, Value>> {
        if self.len == 0 {
            return self.base.clone();
        }
        // Two borrows, on two different cells, so they cannot contend with each
        // other. Neither can overlap a second borrow of its own cell either:
        // everything that runs while they are held is a `BTreeMap` clone and `Value`
        // clones, and a `Value` clone is shallow — every variant is a scalar or an
        // `Rc` handle — so no Helix code runs underneath to re-enter. ADR 0024 counts
        // these as panicking, correctly; this is the proof they cannot, and the
        // budget in `tests/cli.rs` is raised in the same commit.
        let adds = self.adds.borrow();
        let mut cache = self.cache.borrow_mut();

        if let Some((covered, m)) = cache.as_mut() {
            if *covered == self.len {
                return m.clone();
            }
            // THE TIP MOVED FORWARD: apply just the entries added since, rather than
            // merging the whole map again. This is the case a read-modify-write loop
            // hits every iteration, and rebuilding here is what made it quadratic.
            //
            // `make_mut` clones only if someone else still holds the view; in the
            // alternating shape the caller has dropped it by now, so the extension
            // lands in place. If they do hold it, they keep the map they were given
            // and this chain gets its own — which is what makes sharing the cache
            // safe rather than merely fast.
            if *covered < self.len
                && let Some(fresh) = adds.get(*covered..self.len)
            {
                let target = Rc::make_mut(m);
                for (k, v) in fresh {
                    apply_entry(target, k, v);
                }
                *covered = self.len;
                return m.clone();
            }
        }

        // No cache yet, or one covering a LONGER prefix — an older view, which the
        // plan expects to be rare by construction. Build from `base`.
        let mut m = (*self.base).clone();
        // `get(..len)`, never `[..len]`: `len` is within the log by construction —
        // it is only ever set to a length this value observed — but an index that is
        // wrong ABORTS THE HOST, and a total fallback costs nothing to write.
        for (k, v) in adds.get(..self.len).unwrap_or(&[]) {
            apply_entry(&mut m, k, v);
        }
        let rc = Rc::new(m);
        // An older view must not evict the tip's cache; the tip is what gets read
        // repeatedly, and demoting it would put the loop back where it started.
        let older_than_cache = matches!(cache.as_ref(), Some((covered, _)) if *covered > self.len);
        if !older_than_cache {
            *cache = Some((self.len, rc.clone()));
        }
        rc
    }
}

/// One log entry applied to a map: an insert, or a remove when the entry is a tombstone.
fn apply_entry(m: &mut DictMap, k: &DictKey, v: &Option<Value>) {
    match v {
        Some(v) => {
            m.insert(k.clone(), v.clone());
        }
        None => {
            m.remove(k);
        }
    }
}

/// When the log settles. At every power-of-two log length from `COMPACT_MIN` on, the
/// tip's merged view is brought up to date, and if at least HALF of what the chain holds
/// (`base` plus the log) is redundant — overwritten or removed — the tip settles into a
/// base of its own and starts an empty log.
///
/// WHY THE LOG IS BOUNDED. It records every write, not every key, so a dict that is
/// only ever OVERWRITTEN — a counter, a rate limiter, a session table, a `last_seen`
/// map in a server's top-level `mut` — grew with the number of writes: 687 MB for a
/// ten-key dict after 4,000,000 inserts, every overwritten value kept alive.
///
/// WHY ONLY WHEN REDUNDANT. Settling unconditionally (whenever the log outgrew twice the
/// base) bounded that, and cost a pure accumulation fold — distinct keys, nothing to
/// reclaim — 30% more peak memory at n=4,000,000, because a settled base is one more map
/// alive beside the view that extends it. Checking costs nothing a reader would not pay
/// anyway: the view is extended IN PLACE through the shared cache by just the entries
/// since the last check, so the checks of a fold sum to the one merge its final read
/// would have done. Settling copies the map once (the next read cannot extend a base
/// that older views still read), against at least as many redundant entries reclaimed,
/// so a write stays O(1) amortized and memory stays within a constant factor of the
/// live map.
const COMPACT_MIN: usize = 64;

/// How many values one cycle check may visit. Running out answers "may cycle", which only
/// sends the append down the copying path — slower for a huge value, never wrong. It also
/// bounds the scans' recursion depth, so a deeply nested value cannot exhaust the stack.
const CYCLE_SCAN_BUDGET: usize = 1024;

/// Whether `v` holds — anywhere inside it — a dict or a shared-buffer array: the two kinds of
/// value whose buffer is shared and mutable, and so the only way into a reference cycle.
/// Conservative: `true` when the budget runs out.
pub(crate) fn holds_view(v: &Value, budget: &mut usize) -> bool {
    if *budget == 0 {
        return true;
    }
    *budget -= 1;
    match v {
        Value::Dict(_) => true,
        Value::Array(a) => array_holds_view(a, budget),
        Value::Tuple(vs) => vs.iter().any(|x| holds_view(x, budget)),
        Value::Record(fs) => fs.iter().any(|(_, x)| holds_view(x, budget)),
        Value::Function(f) => f.captured.iter().any(|(_, x)| holds_view(x, budget)),
        Value::Closure(c) => c.upvalues.iter().any(|x| holds_view(x, budget)),
        _ => false,
    }
}

fn array_holds_view(a: &ArrayData, budget: &mut usize) -> bool {
    match a {
        ArrayData::Shared { .. } => true,
        ArrayData::Values(vs) => vs.iter().any(|x| holds_view(x, budget)),
        ArrayData::Enumerate { inner } => array_holds_view(inner, budget),
        ArrayData::Zip { a, b, .. } => array_holds_view(a, budget) || array_holds_view(b, budget),
        _ => false,
    }
}

/// Whether `v` can reach the shared buffer at `target` — a dict chain's log or a shared
/// array's buffer — through anything it holds. This is the cycle check: appending such a
/// value to that buffer would store an `Rc` to the buffer inside it, and the program's
/// values stop being the DAG `docs/memory-safety.md` relies on. A buffer whose flag says it
/// holds no views is skipped in O(1); conservative (`true`) when the budget runs out.
///
/// Called with no `borrow_mut` held anywhere: it takes shared borrows of other buffers
/// while it reads them, and the target itself is recognized by address, never borrowed.
///
/// NEITHER `.borrow()` BELOW CAN PANIC. A shared borrow fails only while a `borrow_mut` of
/// the same cell is live, and the only `borrow_mut`s of a log or a buffer are in
/// `dict_append` and `concat_shared` — which call this BEFORE taking theirs, and run no
/// Helix code while they hold one. (`Dict::map` mutably borrows the CACHE, a different cell.)
pub(crate) fn reaches(v: &Value, target: *const (), budget: &mut usize) -> bool {
    if *budget == 0 {
        return true;
    }
    *budget -= 1;
    match v {
        Value::Dict(d) => {
            if Rc::as_ptr(&d.adds) as *const () == target {
                return true;
            }
            if d.base_views && d.base.values().any(|x| reaches(x, target, budget)) {
                return true;
            }
            // The WHOLE log, not this view's prefix: the `Rc` keeps every entry alive, so
            // an entry past `len` — written through a newer view — closes a cycle just
            // as well (`c2 = c.insert("d", d)` then `d.insert("c", c)`: `c`'s prefix
            // does not hold `d`, its log does).
            d.log_views.get()
                && d.adds
                    .borrow()
                    .iter()
                    .any(|(_, x)| x.as_ref().is_some_and(|x| reaches(x, target, budget)))
        }
        Value::Array(a) => array_reaches(a, target, budget),
        Value::Tuple(vs) => vs.iter().any(|x| reaches(x, target, budget)),
        Value::Record(fs) => fs.iter().any(|(_, x)| reaches(x, target, budget)),
        Value::Function(f) => f.captured.iter().any(|(_, x)| reaches(x, target, budget)),
        Value::Closure(c) => c.upvalues.iter().any(|x| reaches(x, target, budget)),
        _ => false,
    }
}

fn array_reaches(a: &ArrayData, target: *const (), budget: &mut usize) -> bool {
    match a {
        // The whole buffer, for the reason given on the dict arm.
        ArrayData::Shared { buf, views, .. } => {
            if Rc::as_ptr(buf) as *const () == target {
                return true;
            }
            views.get() && buf.borrow().iter().any(|x| reaches(x, target, budget))
        }
        ArrayData::Values(vs) => vs.iter().any(|x| reaches(x, target, budget)),
        ArrayData::Enumerate { inner } => array_reaches(inner, target, budget),
        ArrayData::Zip { a, b, .. } => array_reaches(a, target, budget) || array_reaches(b, target, budget),
        _ => false,
    }
}

/// A [`Value::Dict`] key: a hashable, totally-orderable scalar. Floats are excluded
/// (NaN has no total order and float-equality keys are a footgun), as are arrays,
/// records, and other compound values — so a key is always cheap to compare and the
/// map's ordering is well-defined. The variant order here defines the cross-type sort
/// order used for deterministic iteration.
///
/// Equality and order are written out rather than derived: they are exactly the derived ones
/// (the variant first, in the order declared, then the contents; text by its bytes, a prefix
/// first), but text is compared a word at a time (`src/namemap.rs`) instead of with libc's
/// `memcmp`, whose cost for a short string depends on where the two strings sit in memory. A
/// dict lookup in a `BTreeMap` makes one comparison per level, so that cost was a function of
/// heap layout. The test `a_dict_key_orders_as_the_derived_order_did` holds them to a derived
/// copy.
#[derive(Debug, Clone)]
pub enum DictKey {
    Bool(bool),
    Int(i64),
    Str(Rc<String>),
    Dna(Rc<String>),
}

impl DictKey {
    /// The variant's place in the declared order.
    #[inline]
    fn rank(&self) -> u8 {
        match self {
            DictKey::Bool(_) => 0,
            DictKey::Int(_) => 1,
            DictKey::Str(_) => 2,
            DictKey::Dna(_) => 3,
        }
    }
}

impl PartialEq for DictKey {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (DictKey::Bool(a), DictKey::Bool(b)) => a == b,
            (DictKey::Int(a), DictKey::Int(b)) => a == b,
            (DictKey::Str(a), DictKey::Str(b)) | (DictKey::Dna(a), DictKey::Dna(b)) => {
                // `Rc`'s own `==` asks whether the two are one string first; so does this.
                Rc::ptr_eq(a, b) || crate::namemap::same_name(a, b)
            }
            _ => false,
        }
    }
}

impl Eq for DictKey {}

impl Ord for DictKey {
    #[inline]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (DictKey::Bool(a), DictKey::Bool(b)) => a.cmp(b),
            (DictKey::Int(a), DictKey::Int(b)) => a.cmp(b),
            (DictKey::Str(a), DictKey::Str(b)) | (DictKey::Dna(a), DictKey::Dna(b)) => {
                crate::namemap::byte_order(a.as_bytes(), b.as_bytes())
            }
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

impl PartialOrd for DictKey {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl DictKey {
    /// Convert a value into a dict key, rejecting unhashable kinds with a message.
    pub fn from_value(v: &Value) -> Result<DictKey, String> {
        match v {
            Value::Int(i) => Ok(DictKey::Int(*i)),
            Value::Bool(b) => Ok(DictKey::Bool(*b)),
            Value::Str(s) => Ok(DictKey::Str(s.clone())),
            Value::Dna(s) => Ok(DictKey::Dna(s.clone())),
            other => Err(format!(
                "a dict key must be an int, string, bool, or DNA sequence, not {}",
                crate::value::with_article(other.type_name())
            )),
        }
    }

    /// Recover the key as a `Value` (for `keys()` and display).
    pub fn to_value(&self) -> Value {
        match self {
            DictKey::Bool(b) => Value::Bool(*b),
            DictKey::Int(i) => Value::Int(*i),
            DictKey::Str(s) => Value::Str(s.clone()),
            DictKey::Dna(s) => Value::Dna(s.clone()),
        }
    }
}

/// The backing store of a [`Value::Array`]. Homogeneous numeric arrays are kept as
/// packed primitive `Vec`s — half the footprint of `Vec<Value>` (8 vs 16 bytes per
/// element) and contiguous, so reductions are cache-friendly and vectorizable.
/// Anything heterogeneous, nested, or containing `missing`/strings/bools uses
/// `Values`. Element access materializes a scalar `Value` on demand.
#[derive(Debug, Clone)]
pub enum ArrayData {
    /// General case: heterogeneous, nested, or non-numeric elements.
    Values(Vec<Value>),
    /// Homogeneous `Int` (an all-int literal, a materialized range, an int column).
    Ints(Vec<i64>),
    /// Homogeneous `Float`.
    Floats(Vec<f64>),
    /// A **lazy** arithmetic integer range: element `i` is `start + step * i` for `i` in
    /// `0..len` — the value `range(...)` returns, WITHOUT materializing the `Vec<i64>`. This
    /// makes `range(N).first()/.last()/.count()/.length()/.take()/.drop()` O(1) (the eager-
    /// materialization pain: `range(20M).first()` no longer allocates 160 MB). Behaviourally
    /// IDENTICAL to the equivalent `Ints` array — `get`/`len`/`to_values` produce the same
    /// elements — so any consumer without a lazy fast path reads it element-wise or materializes
    /// via [`ArrayData::to_ints`] or the engines' `densify_lazy`, staying bit-identical across all three
    /// engines. Invariant (upheld by `int_range`/`int_range_step`): `start + step*(len-1)` fits
    /// `i64`, so no element computation overflows.
    Range { start: i64, step: i64, len: usize },
    /// A **lazy** `enumerate()`: element `i` is the tuple `(i, inner[i])`, produced on
    /// demand — the value `xs.enumerate()` returns WITHOUT materializing the `Vec` of
    /// `Vec<Value>` tuples. `xs.enumerate().map((i, x) => …)` / `.filter(…)` iterate one
    /// transient tuple at a time (the VM's `CompNext` and the tree-walker's `iter_values`
    /// read element-wise), so a 100M-element enumerate no longer allocates ~5 GB of boxed
    /// tuples. Behaviourally IDENTICAL to the materialized tuple array — `get`/`len`/
    /// `to_values` yield the same `(index, element)` tuples — so any consumer without a
    /// lazy fast path materializes via [`ArrayData::to_values`] and stays bit-identical
    /// across all three engines. `inner` shares the receiver's `Rc` (no element copy).
    Enumerate { inner: std::rc::Rc<ArrayData> },
    /// A **lazy** `zip()`: element `i` is the tuple `(a[i], b[i])`, produced on demand —
    /// [`Enumerate`](ArrayData::Enumerate)'s symmetric twin, and for the same reason.
    /// `a.zip(a).length()` on a 5M range cost **631 MB** where the enumerate analogue cost
    /// 15 MB, because `zip` materialized a `Vec<Value>` of `Rc<Vec<Value>>` tuples before
    /// anything downstream could decline it. Both exist only to pair elements.
    ///
    /// Behaviourally IDENTICAL to that materialized tuple array by construction:
    /// `to_values()` IS `(0..len).map(get)`, and `get(i)` builds exactly the tuple the eager
    /// path built.
    ///
    /// TWO INVARIANTS, both load-bearing:
    ///
    /// 1. **`len` is `min(a.len(), b.len())`, computed ONCE at construction.** Not derived on
    ///    demand: `z = z.zip(z)` is legal, and a recursive `min` over a doubling chain is
    ///    exponential. It is also what makes truncation ("zip stops at the shorter side")
    ///    a stored fact rather than a re-derived one — `first`/`last` must read this `len`,
    ///    never `a.len()`, or a truncating zip indexes `b` out of bounds and aborts.
    /// 2. **Both `Rc`s are clones held for this value's lifetime.** So every `Rc::get_mut`
    ///    in-place optimizer in the tree declines on both sources, and neither buffer's
    ///    contents nor length can change underneath the frozen `len`.
    Zip { a: std::rc::Rc<ArrayData>, b: std::rc::Rc<ArrayData>, len: usize },
    /// A **lazy** append: this value's view of an APPEND-ONLY buffer that later appends
    /// may extend past `len`. What makes `acc = {xs: acc.xs.concat(e), …}` linear.
    ///
    /// THE PROBLEM. `Op::ConcatIntoLocal` makes a BARE accumulator linear by taking the
    /// value out of its slot, which leaves the `Rc` unique so the append extends in place.
    /// Through a record field there is no slot to take from: reading `acc.xs` clones the
    /// `Rc` while the record still holds one, so `Rc::get_mut` always fails and every step
    /// copies the whole accumulator. Measured at n=160,000 with startup subtracted: 12 ms
    /// bare against 2,591 ms through a field, and a 4n/n ratio of 27.9x against 3.0x. The
    /// shape is not niche — `mut` is top-level only, so a fold carrying two values *must*
    /// carry them in a record, which is what AGENTS.md teaches.
    ///
    /// WHY A SHARED BUFFER RATHER THAN THE `head`/`tail` TREE ADR 0029 SKETCHED. A tree
    /// grows one node per append, so n appends make a chain of depth n: `get` becomes O(n),
    /// a recursive traversal overflows the stack at the sizes that motivate the fix, and
    /// the nodes cost more memory than the elements. A buffer has none of that — `get` is
    /// O(1) and there is one allocation.
    ///
    /// WHY SHARING IS SAFE, which is the whole argument. The buffer is APPEND-ONLY and each
    /// value freezes its own `len`, so element `i < len` is written once and never changes.
    /// A value therefore only ever reads a prefix that is already settled, and two values
    /// over one buffer cannot observe each other. Appending is O(1) only for the NEWEST
    /// view (`len == buf.len()`); when an older view is extended — someone kept the
    /// shorter array and grew it again — the prefix is copied into a fresh buffer, which
    /// is O(n) exactly when the program really did branch. That is the same trade a
    /// persistent vector makes, without the tree.
    ///
    /// REPRESENTATION IS THE HAZARD, not the elements. `Value::array_sniff` REPACKS, so
    /// `[1, 2].concat([3])` must still be `Ints` — an `Ints` sum answers `Int` where the
    /// general path can answer `Float`, which is a wrong ANSWER and not a slow one. So
    /// this variant is materialized THROUGH `array_sniff` by [`ArrayData::densified`], and
    /// nothing but `concat` is allowed to observe it (see `call_method`).
    ///
    /// `views` says whether anything in the buffer may hold a view — a dict or another
    /// shared array — kept on every append, so the cycle check on the NEXT append
    /// (`reaches`) can skip a buffer of plain rows in O(1). See [`reaches`].
    Shared {
        buf: std::rc::Rc<std::cell::RefCell<Vec<Value>>>,
        len: usize,
        views: std::rc::Rc<std::cell::Cell<bool>>,
    },
}

/// Lowercase hex — how `Bytes` prints, and what `Bytes.to_hex()` returns. ONE
/// implementation, so the printed form and the method can never disagree.
pub fn bytes_to_hex(b: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for byte in b {
        s.push(HEX[(byte >> 4) as usize] as char);
        s.push(HEX[(byte & 0x0f) as usize] as char);
    }
    s
}

impl ArrayData {
    pub fn len(&self) -> usize {
        match self {
            ArrayData::Values(v) => v.len(),
            ArrayData::Ints(v) => v.len(),
            ArrayData::Floats(v) => v.len(),
            ArrayData::Range { len, .. } => *len,
            ArrayData::Enumerate { inner } => inner.len(),
            // The FROZEN length — see the variant's invariant 1. Never `a.len().min(b.len())`.
            ArrayData::Zip { len, .. } => *len,
            // The frozen length too, and for the same kind of reason: the buffer may be
            // LONGER than this value (a later append extended it), and reading `buf.len()`
            // here would make an older array silently grow.
            ArrayData::Shared { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The element at `i` as a `Value` (materializes one scalar for typed arrays).
    /// Callers index in range (bounds are checked at the language level first).
    pub fn get(&self, i: usize) -> Value {
        match self {
            ArrayData::Values(v) => v[i].clone(),
            ArrayData::Ints(v) => Value::Int(v[i]),
            ArrayData::Floats(v) => Value::Float(v[i]),
            // i128 intermediate so `step * i` can't overflow before the (in-range by the
            // invariant) result is cast back to `i64`.
            ArrayData::Range { start, step, .. } => {
                Value::Int((*start as i128 + *step as i128 * i as i128) as i64)
            }
            // Lazy `enumerate`: the `(index, element)` tuple, built on demand — identical
            // to the materialized `Value::Tuple([Int(i), inner[i]])`.
            ArrayData::Enumerate { inner } => {
                Value::tuple(vec![Value::Int(i as i64), inner.get(i)])
            }
            // O(1). `i < len <= buf.len()` and the buffer is append-only, so this slot is
            // settled — no later append can change what an existing value reads.
            //
            // NEITHER PANIC IS REACHABLE, which is what earns this a ratchet budget.
            // The INDEX: `len` is frozen at construction from the buffer's own length and
            // the buffer only grows, so `len <= buf.len()` always; callers index below
            // `len` (stated on `get`). The BORROW: the only `borrow_mut` in the codebase is
            // in `concat_shared`, which runs no Helix code and touches nothing else while
            // it holds the cell — so no `get` can be in flight during it.
            ArrayData::Shared { buf, .. } => buf.borrow()[i].clone(),
            // Lazy `zip`: the `(a[i], b[i])` pair, built on demand — identical to the
            // materialized `Value::Tuple([a[i], b[i]])` the eager path built.
            ArrayData::Zip { a, b, .. } => {
                Value::tuple(vec![a.get(i), b.get(i)])
            }
        }
    }

    /// The `i`-th element of a lazy range as a raw `i64` (helper for the typed fast paths).
    #[inline]
    fn range_at(start: i64, step: i64, i: usize) -> i64 {
        (start as i128 + step as i128 * i as i128) as i64
    }

    /// View a lazy [`ArrayData::Range`] (or an already-`Ints` array) as packed `i64`s — the
    /// `Ints` case borrows (zero-copy), the `Range` case materializes. `None` for `Floats`/
    /// `Values`. The escape hatch a consumer without a lazy fast path uses to treat a range as
    /// an ordinary `Int` array.
    pub fn to_ints(&self) -> Option<Cow<'_, [i64]>> {
        match self {
            ArrayData::Ints(v) => Some(Cow::Borrowed(v)),
            ArrayData::Range { start, step, len } => {
                Some(Cow::Owned((0..*len).map(|i| Self::range_at(*start, *step, i)).collect()))
            }
            _ => None,
        }
    }

    /// View the elements as `[Value]`. **Zero-cost** for the general (`Values`)
    /// case — a borrow — and materializes a fresh `Vec<Value>` only for a typed
    /// array. The fallback path for any operation without a typed fast path.
    pub fn to_values(&self) -> Cow<'_, [Value]> {
        match self {
            ArrayData::Values(v) => Cow::Borrowed(v),
            ArrayData::Ints(v) => Cow::Owned(v.iter().map(|&n| Value::Int(n)).collect()),
            ArrayData::Floats(v) => Cow::Owned(v.iter().map(|&f| Value::Float(f)).collect()),
            ArrayData::Range { .. } | ArrayData::Enumerate { .. } | ArrayData::Zip { .. } => {
                Cow::Owned((0..self.len()).map(|i| self.get(i)).collect())
            }
            // Owned, not borrowed: the elements live behind a `RefCell`, so there is no
            // slice to hand out with this value's lifetime. Only the value's own prefix.
            // The range and the borrow are unreachable panics for the same two reasons
            // given on `get`: `len <= buf.len()` by construction, and nothing holds the
            // cell across code that could re-enter.
            ArrayData::Shared { buf, len, .. } => Cow::Owned(buf.borrow()[..*len].to_vec()),
        }
    }

    /// Iterate the elements as owned `Value`s **without materializing a `Vec`** — the
    /// per-element hot-path alternative to `to_values()` (broadcast, elementwise ops)
    /// where the intermediate `Vec<Value>` would be allocated only to be iterated and
    /// dropped. Boxes one scalar (or clones one `Value`) on demand. Index-map form so it
    /// is a single concrete iterator type across the variants (no `Box<dyn>`).
    pub fn iter_values(&self) -> impl Iterator<Item = Value> + '_ {
        (0..self.len()).map(move |i| self.get(i))
    }

    /// This array as an ordinary eager one, or `None` if it already is.
    ///
    /// THROUGH `array_sniff`, which is the point rather than a detail: the representation
    /// decides ANSWERS, not just speed — `[1, 2, 3].sum()` is `Int` off the packed path and
    /// can be `Float` off the general one. So a [`Shared`](ArrayData::Shared) array becomes
    /// exactly the array the copying `concat` would have produced, and every consumer that
    /// matches on `Ints`/`Floats`/`Values` keeps working unchanged.
    pub fn densified(&self) -> Option<ArrayData> {
        match self {
            ArrayData::Shared { .. } => match Value::array_sniff(self.to_values().into_owned()) {
                Value::Array(a) => Some((*a).clone()),
                // `array_sniff` returns `Value::Array` for every input; anything else
                // would be a contract break rather than a case to handle.
                _ => None,
            },
            _ => None,
        }
    }

    /// `cur.concat(add)` as an O(1) append when `cur` is the NEWEST view of a shared
    /// buffer, or `None` to fall back to the exact copying path.
    ///
    /// Seeding costs one copy of the receiver, which is why a fold is linear overall: the
    /// seed happens once (on a short or empty accumulator) and every later step is O(1).
    /// Returning `None` is always safe — it is the behaviour that shipped. Every buffer it
    /// grows grows FALLIBLY: `Err` is an allocation the system refused (ADR 0024), which the
    /// caller reports rather than letting `Vec` abort the process.
    pub fn concat_shared(
        cur: &std::rc::Rc<ArrayData>,
        add: &ArrayData,
    ) -> Result<Option<Value>, MaterializeLimit> {
        use std::rc::Rc;
        match &**cur {
            ArrayData::Shared { buf, len, views } => {
                // THE ADDITION IS READ BEFORE THE BUFFER IS BORROWED, and that ordering is
                // load-bearing rather than stylistic. `xs.concat(xs)` is legal, and when
                // `add` is a view of THIS buffer, reading it while a `borrow_mut` is live
                // is a `RefCell` double borrow — a panic on a user-reachable path, which
                // ADR 0024 forbids outright. Collecting first costs O(|add|), which is the
                // payload's own cost and the same guard `concat_in_place` already pays.
                let mut addition: Vec<Value> = Vec::new();
                reserve_more(&mut addition, add.len())?;
                addition.extend(add.iter_values());
                // A CYCLE IS REFUSED BEFORE THE CELL IS TAKEN. Appending a value that holds
                // a view of THIS buffer (`a.concat([a])`, `a.concat([{inner: a}])`) would
                // store, inside the buffer, an `Rc` to the buffer: a cycle no drop ever
                // frees. Such an addition takes the fresh-buffer path below instead, which
                // stores the old buffer's view in a NEW buffer — no cycle. Checked here, with
                // no borrow held, because the scan reads other cells.
                let mut budget = CYCLE_SCAN_BUDGET;
                let target = Rc::as_ptr(buf) as *const ();
                let cyclic = addition.iter().any(|x| reaches(x, target, &mut budget));
                let mut vb = CYCLE_SCAN_BUDGET;
                let adds_view = addition.iter().any(|x| holds_view(x, &mut vb));
                // UNREACHABLE PANIC, and the lines above are the proof: every read of `add`
                // is finished before the cell is taken. Between here and each `drop(b)`
                // the only operations are `Vec::len`, a slice `to_vec` (which clones
                // `Value`s — `Rc` bumps, no cell access) and `extend` over an owned `Vec`.
                // No Helix code runs, so nothing can re-enter and no second borrow exists.
                let mut b = buf.borrow_mut();
                // NOT the newest view: someone kept this shorter array and is extending it
                // again. Copy its prefix into a fresh buffer rather than appending, or the
                // two branches would see each other's elements. A cyclic addition goes the
                // same way, for the reason above.
                if b.len() != *len || cyclic {
                    let mut fresh: Vec<Value> = Vec::new();
                    reserve_more(&mut fresh, *len + addition.len())?;
                    fresh.extend_from_slice(&b[..*len]);
                    drop(b);
                    fresh.extend(addition);
                    let len = fresh.len();
                    return Ok(Some(Value::Array(Rc::new(ArrayData::Shared {
                        buf: Rc::new(std::cell::RefCell::new(fresh)),
                        len,
                        views: Rc::new(std::cell::Cell::new(views.get() || adds_view)),
                    }))));
                }
                reserve_more(&mut *b, addition.len())?;
                b.extend(addition);
                let len = b.len();
                drop(b);
                if adds_view {
                    views.set(true);
                }
                Ok(Some(Value::Array(Rc::new(ArrayData::Shared {
                    buf: Rc::clone(buf),
                    len,
                    views: Rc::clone(views),
                }))))
            }
            // Seed. Every other variant becomes a buffer on its first append; the copy here
            // is the one the eager path would have made anyway. A brand-new buffer cannot be
            // reached by anything yet, so the only question is what it holds.
            _ => {
                let mut fresh: Vec<Value> = Vec::new();
                reserve_more(&mut fresh, cur.len() + add.len())?;
                fresh.extend(cur.iter_values());
                fresh.extend(add.iter_values());
                let len = fresh.len();
                let mut vb = CYCLE_SCAN_BUDGET;
                let any_view = fresh.iter().any(|x| holds_view(x, &mut vb));
                Ok(Some(Value::Array(Rc::new(ArrayData::Shared {
                    buf: Rc::new(std::cell::RefCell::new(fresh)),
                    len,
                    views: Rc::new(std::cell::Cell::new(any_view)),
                }))))
            }
        }
    }
}

/// An incremental, type-adaptive array builder. It accumulates packed `Int`/`Float`
/// while the pushed elements stay homogeneous, and promotes to a general
/// `Vec<Value>` on the first non-matching element. `finish()` yields the same array
/// as collecting a `Vec<Value>` and calling [`Value::array_sniff`] — but a numeric
/// comprehension result (`xs.map(...)`) never materializes the intermediate boxed
/// `Value`s, halving the transient memory of building a numeric column.
#[derive(Default)]
pub enum ColumnKind {
    #[default]
    Empty,
    Ints(Vec<i64>),
    Floats(Vec<f64>),
    Values(Vec<Value>),
}

/// The budget, in bytes of *estimated element heap*, for one materialized collection
/// of heap-valued elements. See [`ColumnBuilder::over_budget`].
///
/// This is a POLICY NUMBER, not a law of nature. 1 GiB is the line the project already
/// draws for a single oversized value (`repeat`'s scalar-string cap), so collection
/// materialization uses the same one rather than inventing a second.
pub const MATERIALIZE_BUDGET: usize = 1 << 30;

/// A conservative O(1) estimate of the heap a single element owns.
///
/// **Shallow on purpose.** A nested array counts its own buffer but not its children's,
/// because a deep walk would be O(n) per push and turn materialization quadratic. It is
/// therefore an UNDER-estimate for deeply nested elements — see the residual risk note
/// in `docs/v0.2.1-fix-plan.md` (B3).
fn element_heap_estimate(v: &Value) -> usize {
    // Every heap-valued element costs at least its `Value` slot plus an allocation
    // header; `[i]` measured ~64 B in practice, so the floor is deliberately not 0.
    const SLOT: usize = std::mem::size_of::<Value>() + 32;
    SLOT + match v {
        Value::Str(s) => s.len(),
        Value::Array(a) => a.len() * std::mem::size_of::<Value>(),
        Value::Record(fields) => fields.len() * (std::mem::size_of::<Value>() + 8),
        _ => 0,
    }
}

/// Why a materialization was refused. Both arms are ordinary Helix errors — ADR 0024:
/// a limit is reported, never signalled by killing the process.
pub enum MaterializeLimit {
    /// The *estimated* element heap passed [`MATERIALIZE_BUDGET`]. This is the guard for
    /// many small heap-valued elements — 100M one-element arrays are only 2.4 GB of
    /// `Vec<Value>` slots, so no single allocation is outrageous and the allocator would
    /// happily grant them one at a time until the machine died.
    Budget(usize),
    /// The allocator refused to grow the buffer: this one allocation was too big for the
    /// machine (or for a `ulimit`). Caught with `try_reserve`, which is exactly the case
    /// a byte budget CANNOT model, because the limit is the environment's, not ours.
    Alloc(usize),
}

/// Reserve room for one more element, doubling as `Vec` would, but *fallibly*.
///
/// `Vec::push` grows by reallocating to twice the capacity, and during the move both
/// buffers are live — so the transient peak is ~3x the current buffer. That overshoot is
/// what actually aborted: a 100M-element `i64` column is a legitimate 800 MB, but growing
/// it reallocates to 1 GiB, and `handle_alloc_error` aborts the process rather than
/// returning. `try_reserve` turns exactly that failure into a value we can report.
fn reserve_one<T>(v: &mut Vec<T>) -> Result<(), MaterializeLimit> {
    if v.len() == v.capacity() {
        let more = v.capacity().max(1);
        v.try_reserve(more).map_err(|_| {
            MaterializeLimit::Alloc((v.capacity() + more) * std::mem::size_of::<T>())
        })?;
    }
    Ok(())
}

/// Make room for `more` elements, growing as `Vec` would (amortized doubling) but
/// *fallibly*: the many-element sibling of [`reserve_one`], for appends of a whole array.
pub(crate) fn reserve_more<T>(v: &mut Vec<T>, more: usize) -> Result<(), MaterializeLimit> {
    v.try_reserve(more)
        .map_err(|_| MaterializeLimit::Alloc((v.len() + more).saturating_mul(std::mem::size_of::<T>())))
}

/// Promote a packed buffer to boxed `Value`s, reserving fallibly up front.
fn promote<T: Copy>(
    src: Vec<T>,
    wrap: fn(T) -> Value,
    extra: Value,
) -> Result<Vec<Value>, MaterializeLimit> {
    let mut vals: Vec<Value> = Vec::new();
    vals.try_reserve(src.len() + 1).map_err(|_| {
        MaterializeLimit::Alloc((src.len() + 1) * std::mem::size_of::<Value>())
    })?;
    vals.extend(src.into_iter().map(wrap));
    vals.push(extra);
    Ok(vals)
}

#[derive(Default)]
pub struct ColumnBuilder {
    kind: ColumnKind,
    /// Running estimate of heap owned by `Values` elements. Stays 0 for the packed
    /// `Ints`/`Floats` arms, whose cost is 8 bytes/element in one contiguous buffer and
    /// so is caught by [`reserve_one`]'s fallible growth instead — which is why the
    /// numeric hot path (`xs.map(i => i * 2)`) pays NOTHING for the estimate and keeps
    /// its packed representation.
    heap_bytes: usize,
}

impl ColumnBuilder {
    /// Append one element, refusing rather than aborting when it will not fit.
    ///
    /// On `Err` the partially built buffer has already been dropped, which frees the
    /// memory before the caller renders the error — deliberate, since we are by
    /// definition under memory pressure at that moment.
    pub fn push(&mut self, v: Value) -> Result<(), MaterializeLimit> {
        match (std::mem::take(&mut self.kind), v) {
            (ColumnKind::Empty, Value::Int(i)) => self.kind = ColumnKind::Ints(vec![i]),
            (ColumnKind::Empty, Value::Float(f)) => self.kind = ColumnKind::Floats(vec![f]),
            (ColumnKind::Empty, other) => {
                self.heap_bytes += element_heap_estimate(&other);
                self.kind = ColumnKind::Values(vec![other]);
            }
            (ColumnKind::Ints(mut v), Value::Int(i)) => {
                reserve_one(&mut v)?;
                v.push(i);
                self.kind = ColumnKind::Ints(v);
            }
            (ColumnKind::Floats(mut v), Value::Float(f)) => {
                reserve_one(&mut v)?;
                v.push(f);
                self.kind = ColumnKind::Floats(v);
            }
            (ColumnKind::Values(mut v), other) => {
                reserve_one(&mut v)?;
                self.heap_bytes += element_heap_estimate(&other);
                v.push(other);
                self.kind = ColumnKind::Values(v);
            }
            // Homogeneity broken: promote the packed buffer to boxed `Value`s.
            (ColumnKind::Ints(v), other) => {
                let n = v.len();
                let add = element_heap_estimate(&other);
                let vals = promote(v, Value::Int, other)?;
                self.heap_bytes = n * std::mem::size_of::<Value>() + add;
                self.kind = ColumnKind::Values(vals);
            }
            (ColumnKind::Floats(v), other) => {
                let n = v.len();
                let add = element_heap_estimate(&other);
                let vals = promote(v, Value::Float, other)?;
                self.heap_bytes = n * std::mem::size_of::<Value>() + add;
                self.kind = ColumnKind::Values(vals);
            }
        }
        match self.over_budget() {
            Some(bytes) => Err(MaterializeLimit::Budget(bytes)),
            None => Ok(()),
        }
    }

    /// `Some(bytes)` once the estimated element heap exceeds [`MATERIALIZE_BUDGET`].
    ///
    /// The caller turns this into a clean `HelixError` at its own source position.
    /// It has to be a PRE-EMPTIVE budget rather than a fallible allocation: by the
    /// time the process actually runs out, the allocation that fails is a *tiny* one
    /// (48 bytes, deep inside an unrelated `Rc`), and Rust's `handle_alloc_error`
    /// aborts the process — `try_reserve` on the result vector cannot see it coming.
    #[inline]
    pub fn over_budget(&self) -> Option<usize> {
        (self.heap_bytes > MATERIALIZE_BUDGET).then_some(self.heap_bytes)
    }

    pub fn finish(self) -> Value {
        match self.kind {
            ColumnKind::Empty => Value::array(Vec::new()),
            ColumnKind::Ints(v) => Value::int_array(v),
            ColumnKind::Floats(v) => Value::float_array(v),
            ColumnKind::Values(v) => Value::array(v),
        }
    }
}

/// The payload of a [`Value::GroupBy`] — the grouped frame plus its key columns,
/// held behind an `Rc` so the `Value` variant is one word wide.
pub struct GroupByData {
    pub handle: Df,
    pub keys: Rc<Vec<String>>,
}

/// The payload of a [`Value::Function`] (tree-walker function value), held behind
/// an `Rc` so the variant is one word wide.
pub struct FuncVal {
    pub params: Rc<Vec<String>>,
    pub body: Rc<Expr>,
    /// Variables captured from the enclosing scope when this was created — a
    /// closure's lexical environment, snapshotted by value (Helix locals are
    /// immutable, so by-value capture is exact). Empty for a top-level `fn`, whose
    /// free names are globals resolved at call time. Installed under the parameters
    /// when the function is applied, so a returned/stored closure still sees them.
    pub captured: Rc<Vec<(String, Value)>>,
    /// Trailing parameter defaults, as values — `(x, n = 10) => …` carries `[10]`, and a
    /// top-level `fn g(a, b = 5)` carries `[5]` so a VALUE of it (`h = g`) keeps them. A
    /// call short of `params.len()` by at most this many is padded from here.
    pub defaults: Rc<Vec<Value>>,
    /// The name this was DECLARED under by a top-level `fn` statement (`None`
    /// for a `=>` lambda). Drives the walker's tail-call optimization: a tail
    /// call is frame-reused only when it targets an unshadowed top-level `fn`
    /// **called by its declared name** — the exact shape the VM's
    /// `CallFn`→`TailCallFn` peephole optimizes. The name (not a bool) matters
    /// because an immutable-global ALIAS (`h = id`) shares this value, and the
    /// VM dispatches `h(..)` dynamically (`resolve` prefers globals), never
    /// frame-reusing it — the walker must refuse the same call.
    pub decl_name: Option<std::rc::Rc<str>>,
}

/// The payload of a [`Value::Closure`] — a compiled-chunk index plus the values it
/// closed over (upvalues), captured by value at creation (Helix locals are
/// immutable, so by-value capture is exact). The VM's analogue of [`FuncVal`].
pub struct ClosureData {
    pub idx: u32,
    pub arity: u32,
    /// Captured values (`Rc` so a call can share them into the frame with no copy).
    pub upvalues: Rc<Vec<Value>>,
}

// The interpreter copies `Value`s constantly (every VM stack op, every binding),
// so its size is a hot-path constant. Keep it small: scalars and Rc-wrapped
// collections fit in two words. A regression here (e.g. inlining a fat variant)
// would silently tax every clone.
const _: () = assert!(
    std::mem::size_of::<Value>() <= 16,
    "Value grew past 2 words — box the offending variant",
);

/// Every name [`Value::type_name`] can answer, in `type_slot` order. A name missing from
/// this list costs an allocation in [`Value::type_value`] and nothing else, so the list can
/// never make a program wrong — only slower than it could be.
const TYPE_NAME_LIST: [&str; 24] = [
    "Int",
    "Float",
    "Rational",
    "String",
    "Bool",
    "Array",
    "Tuple",
    "Record",
    "Tensor",
    "DataFrame",
    "GroupBy",
    "Function",
    "Dna",
    "Bytes",
    "Missing",
    "Unit",
    "PyObject",
    "Node",
    "Headers",
    "Dict",
    "Net",
    "Connection",
    "Lock",
    "Cursor",
];

thread_local! {
    /// The interned type names, built once per thread on first use.
    static TYPE_NAMES: Vec<Rc<String>> = TYPE_NAME_LIST.iter().map(|n| Rc::new((*n).to_string())).collect();
}

/// A name's index in [`TYPE_NAME_LIST`]. A `match` rather than a scan: the compiler turns
/// it into a length-and-bytes decision, which is the point of interning at all.
fn type_slot(name: &str) -> Option<usize> {
    Some(match name {
        "Int" => 0,
        "Float" => 1,
        "Rational" => 2,
        "String" => 3,
        "Bool" => 4,
        "Array" => 5,
        "Tuple" => 6,
        "Record" => 7,
        "Tensor" => 8,
        "DataFrame" => 9,
        "GroupBy" => 10,
        "Function" => 11,
        "Dna" => 12,
        "Bytes" => 13,
        "Missing" => 14,
        "Unit" => 15,
        "PyObject" => 16,
        "Node" => 17,
        "Headers" => 18,
        "Dict" => 19,
        "Net" => 20,
        "Connection" => 21,
        "Lock" => 22,
        "Cursor" => 23,
        _ => return None,
    })
}

impl Value {
    /// A tuple of these elements.
    #[inline]
    pub fn tuple(items: Vec<Value>) -> Value {
        Value::Tuple(Rc::new(Items(items)))
    }

    /// A record of these fields, in this order.
    #[inline]
    pub fn record(fields: Vec<(Symbol, Value)>) -> Value {
        Value::Record(Rc::new(Fields(fields)))
    }

    /// Wrap a backend DataFrame handle into a `Value`. The extra `Rc` keeps the
    /// `DataFrame` variant one word wide (see the variant's doc); construct through
    /// here so the wrapping lives in one place.
    pub fn dataframe(df: Df) -> Value {
        Value::DataFrame(Rc::new(df))
    }

    /// A general (`Values`) array. The default array constructor — use the typed
    /// ones below only when the elements are known-homogeneous primitives.
    pub fn array(items: Vec<Value>) -> Value {
        Value::Array(Rc::new(ArrayData::Values(items)))
    }

    /// A packed `Int` array (half the memory of boxed `Value`s).
    pub fn int_array(items: Vec<i64>) -> Value {
        Value::Array(Rc::new(ArrayData::Ints(items)))
    }

    /// A packed `Float` array.
    pub fn float_array(items: Vec<f64>) -> Value {
        Value::Array(Rc::new(ArrayData::Floats(items)))
    }

    /// A **lazy** integer range `[start, start+step, …]` of `len` elements — what `range(...)`
    /// returns without materializing the `Vec<i64>`. See [`ArrayData::Range`].
    pub fn lazy_range(start: i64, step: i64, len: usize) -> Value {
        Value::Array(Rc::new(ArrayData::Range { start, step, len }))
    }

    /// Build an array, **packing** it into a typed `Int`/`Float` column when the
    /// elements are homogeneous primitives (half the memory) — otherwise a general
    /// `Values` array. One O(n) scan; use for array literals and other places that
    /// build a `Vec<Value>` that is often homogeneous.
    pub fn array_sniff(items: Vec<Value>) -> Value {
        if !items.is_empty() && items.iter().all(|v| matches!(v, Value::Int(_))) {
            let ints = items
                .iter()
                .map(|v| if let Value::Int(i) = v { *i } else { 0 })
                .collect();
            Value::int_array(ints)
        } else if !items.is_empty() && items.iter().all(|v| matches!(v, Value::Float(_))) {
            let floats = items
                .iter()
                .map(|v| if let Value::Float(f) = v { *f } else { 0.0 })
                .collect();
            Value::float_array(floats)
        } else {
            Value::array(items)
        }
    }

    /// `cur.concat(add)` where `cur` is OWNED — extending it in place when nothing else
    /// holds a reference. Backs [`crate::bytecode::Op::ConcatIntoLocal`]; see that op for
    /// why the caller owning `cur` is the whole point.
    ///
    /// The fast paths are deliberately narrow, and each carries a REPRESENTATION proof.
    /// `array_sniff` REPACKS — a `Values` array whose contents happen to be homogeneous
    /// comes back as `Ints`, and an empty result comes back as `Values` — so extending in
    /// place is legal only where the sniffed result is provably the same representation:
    /// same packed form on both sides with a non-empty result (the two packed arms), or a
    /// `Values` accumulator gaining a NON-NUMERIC element, which makes repacking
    /// impossible by construction (the `Values` arm). That is not cosmetic: the
    /// representation decides which packed kernels a later stage can take, so the two
    /// spellings would silently diverge in performance and, through the packed paths,
    /// potentially in more than that. Everything else falls through to the identical
    /// `to_values` + `array_sniff` `concat` performs.
    ///
    /// Every buffer grows FALLIBLY; `Err` is an allocation the system refused (ADR 0024).
    pub fn concat_in_place(cur: Rc<ArrayData>, add: &ArrayData) -> Result<Value, MaterializeLimit> {
        let mut cur = cur;
        match (Rc::get_mut(&mut cur), add) {
            (Some(ArrayData::Ints(v)), ArrayData::Ints(w)) if !v.is_empty() || !w.is_empty() => {
                reserve_more(v, w.len())?;
                v.extend_from_slice(w);
                return Ok(Value::Array(cur));
            }
            (Some(ArrayData::Floats(v)), ArrayData::Floats(w)) if !v.is_empty() || !w.is_empty() => {
                reserve_more(v, w.len())?;
                v.extend_from_slice(w);
                return Ok(Value::Array(cur));
            }
            // A `Values` accumulator whose argument carries a NON-NUMERIC witness. The
            // representation argument that keeps this fast path honest: `array_sniff`
            // returns `Values` unless ALL elements are Int (or all Float), and the
            // witness makes that impossible for the combined result — so extending in
            // place is representation-identical to the `to_values` + `array_sniff` path
            // below, provably, not incidentally. A numeric-only `add` still falls
            // through: an all-int result must sniff back to packed `Ints`. The guard is
            // O(|add|) — the payload's own cost. This is what makes the fold spelling
            // `lines.reduce([], (acc, s) => acc.concat([s]))` linear for strings and
            // records (measured 218.5s -> sub-second at 256k pieces): without it every
            // step re-boxed the whole accumulator just to append one element.
            (Some(ArrayData::Values(v)), add)
                if add
                    .to_values()
                    .iter()
                    .any(|x| !matches!(x, Value::Int(_) | Value::Float(_))) =>
            {
                reserve_more(v, add.len())?;
                v.extend(add.to_values().iter().cloned());
                return Ok(Value::Array(cur));
            }
            _ => {}
        }
        let mut out: Vec<Value> = Vec::new();
        reserve_more(&mut out, cur.len() + add.len())?;
        out.extend(cur.iter_values());
        out.extend(add.iter_values());
        Ok(Value::array_sniff(out))
    }

    /// `cur.insert(k, v)` — O(1) amortized whoever else holds `cur`, by appending to its
    /// log. Every spelling of an insert reaches this: the dict method, and
    /// [`crate::bytecode::Op::InsertIntoLocal`] with its walker twin.
    pub fn insert_in_place(cur: Rc<Dict>, k: DictKey, v: Value) -> Value {
        Value::dict_append(cur, k, Some(v))
    }

    /// `cur.remove(k)` — the same append, with a tombstone. Removing a key that is not
    /// there appends one too; applying it is a no-op, so the answer is unchanged.
    pub fn remove_in_place(cur: Rc<Dict>, k: DictKey) -> Value {
        Value::dict_append(cur, k, None)
    }

    fn dict_append(cur: Rc<Dict>, k: DictKey, v: Option<Value>) -> Value {
        // A CYCLE IS REFUSED BEFORE THE LOG IS TAKEN. `d.insert("self", d)` — or a record or
        // closure holding `d` — would store, inside the log, an `Rc` to the log: a cycle no
        // drop ever frees (measured: 0.9 KB leaked per call, on all three engines). Such a
        // value takes the branch path below, which settles a NEW chain: the old chain's
        // view then lives in a map the old chain cannot reach. Checked with no borrow held,
        // because the scan reads other cells.
        let mut budget = CYCLE_SCAN_BUDGET;
        let target = Rc::as_ptr(&cur.adds) as *const ();
        let cyclic = v.as_ref().is_some_and(|x| reaches(x, target, &mut budget));
        let mut vb = CYCLE_SCAN_BUDGET;
        let adds_view = v.as_ref().is_some_and(|x| holds_view(x, &mut vb));
        if !cyclic {
            // Held only across a `push` and a length read — no Helix code runs under
            // it, and both paths below drop it before `map()` could take the same
            // cell. That ordering is what makes this borrow provably exclusive.
            let mut adds = cur.adds.borrow_mut();
            if cur.len == adds.len() {
                // AT THE TIP: append and hand back a view one longer. No unique
                // `Rc` is needed, which is the whole point — the caller may be a
                // record field with the record still holding a reference.
                adds.push((k, v));
                let len = adds.len();
                drop(adds);
                if adds_view {
                    cur.log_views.set(true);
                }
                let tip = Dict {
                    base: cur.base.clone(),
                    adds: cur.adds.clone(),
                    log_views: cur.log_views.clone(),
                    base_views: cur.base_views,
                    len,
                    // The SAME cache cell, not a fresh one. Handing the new tip an
                    // empty cache is precisely the bug this replaced: the next read
                    // would rebuild from `base` instead of extending by one entry.
                    cache: cur.cache.clone(),
                };
                // A checkpoint (see `COMPACT_MIN`): settle the tip into a base of its
                // own if half of the chain is dead weight. Older views keep the old log
                // for as long as they live, and read exactly what they read before.
                //
                // `3 * len >= base` is free and necessary: an entry hides at most one
                // key of `base`, so a shorter log cannot make half the chain redundant —
                // and without it a few writes to a large `to_dict()` result would copy
                // the whole map at the first checkpoint, read or not.
                if len >= COMPACT_MIN && len.is_power_of_two() && 3 * len >= cur.base.len() {
                    let view = tip.map();
                    if cur.base.len() + len >= 2 * view.len() {
                        return Value::Dict(Rc::new(Dict::from_rc(view)));
                    }
                }
                return Value::Dict(Rc::new(tip));
            }
        }
        // BRANCHING OFF AN OLDER VIEW. Entries past `len` already belong to values
        // that exist, and the log is append-only precisely so those keep meaning
        // what they meant — so this view settles into a base of its own and starts
        // a fresh log. The copy happens once per branch, not once per write.
        let mut m = (*cur.map()).clone();
        apply_entry(&mut m, &k, &v);
        Value::Dict(Rc::new(Dict::from_map(m)))
    }

    /// A dict from an already-built map — the ordinary way to construct one.
    pub fn dict(m: std::collections::BTreeMap<DictKey, Value>) -> Value {
        Value::Dict(Rc::new(Dict::from_map(m)))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Int(_) => "Int",
            Value::Float(_) => "Float",
            Value::Rational(_) => "Rational",
            Value::Str(_) => "String",
            Value::Bool(_) => "Bool",
            Value::Array(_) => "Array",
            Value::Tuple(_) => "Tuple",
            Value::Record(_) => "Record",
            Value::Tensor(_) => "Tensor",
            Value::DataFrame(_) => "DataFrame",
            Value::GroupBy(_) => "GroupBy",
            Value::Function(_) => "Function",
            Value::VmFunc { .. } => "Function",
            Value::Closure(_) => "Function",
            Value::Dna(_) => "Dna",
            Value::Bytes(_) => "Bytes",
            Value::Missing => "Missing",
            Value::Unit => "Unit",
            Value::PyObject(_) => "PyObject",
            Value::Node(_) => "Node",
            Value::Headers(_) => "Headers",
            Value::Dict(_) => "Dict",
            Value::Net(_) => "Net",
            Value::Db(c) => c.type_name(),
            Value::Lock(_) => "Lock",
        }
    }

    /// The type's name AS A HELIX VALUE, interned — one `Rc` per name for the life of the
    /// thread.
    ///
    /// `type_of` is how a program asks what it is holding, so every dispatcher in every
    /// library runs it: `let ty = type_of(v) in if ty == "Record" …`. Answering with a
    /// freshly built `String` in a fresh `Rc` made the idiom the language recommends cost
    /// two heap allocations per question — measured at 9.5% of a template render in the
    /// web field build, whose two hot dispatchers each ask one per hole.
    ///
    /// The name still comes from `type_name()`, so the two can never disagree, and a name
    /// the table does not list is allocated exactly as before: the table is an
    /// optimization, never a correctness dependency.
    pub fn type_value(&self) -> Value {
        let name = self.type_name();
        match type_slot(name) {
            Some(slot) => TYPE_NAMES.with(|names| Value::Str(names[slot].clone())),
            None => Value::Str(Rc::new(name.to_string())),
        }
    }

    /// Numeric view, for arithmetic and stats.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            Value::Rational(r) => {
                use num_traits::ToPrimitive;
                r.to_f64()
            }
            _ => None,
        }
    }
}

/// A record field as it is written back: bare when it is an identifier, quoted otherwise —
/// `{city: "oslo", "age >=": 18}` (a quoted key in a record brace, field build 1.27.4). The
/// quoted form re-parses to the same record, which is what a printed value owes its reader.
pub fn field_key_display(k: &str) -> std::borrow::Cow<'_, str> {
    let mut chars = k.chars();
    let bare = matches!(chars.next(), Some(c) if c == '_' || c.is_alphabetic())
        && chars.all(|c| c == '_' || c.is_alphanumeric());
    if bare {
        std::borrow::Cow::Borrowed(k)
    } else {
        std::borrow::Cow::Owned(format!("\"{k}\""))
    }
}

/// Format a float so integral values still read as floats (`2.0`, not `2`) — and so a value
/// of extreme magnitude reads in exponent form (`2.702159776422298e16`, `1e-5`) instead of as
/// a wall of digits: `print(1e21)` used to print `1000000000000000000000.0`, `"{1.5e300}"` was
/// a 303-character string, and a value past 2^53 printed positional digits the double does not
/// hold (field build, 1.34). Positional form is kept exactly while every printed digit is
/// significant — |x| in [1e-4, 1e16), the window Python's `repr` uses; beyond it, the
/// shortest round-trip digits and a plain exponent, Rust's `{:e}` spelling, which re-parses
/// as a Float literal because the exponent alone makes a literal a Float. `inf` and `NaN`
/// print as they always did. Every printer — `print`, interpolation, the REPL's grouped form,
/// frame cells, CSV, the PostgreSQL parameter text — comes through here, so they agree. JSON
/// (`to_json`) is the one exception on purpose: serde's own shortest spelling, a wire format
/// that already switched to an exponent at 1e16 (`1e+16`) and round-trips bit-identically.
pub fn fmt_float(x: f64) -> String {
    if !x.is_finite() {
        return format!("{x}");
    }
    let a = x.abs();
    if a != 0.0 && !(1e-4..1e16).contains(&a) {
        return format!("{x:e}");
    }
    if x == x.trunc() {
        format!("{x:.1}")
    } else {
        format!("{x}")
    }
}

// Manual Debug: a DataFrame handle isn't `Debug`, and we don't want `{:?}` to
// execute a query as a side effect. Scalars/arrays delegate to Display.
impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::DataFrame(_) => write!(f, "DataFrame(<lazy plan>)"),
            Value::GroupBy(g) => write!(f, "GroupBy(keys={:?})", g.keys),
            Value::Function(g) => write!(f, "Function(params={:?})", g.params),
            Value::VmFunc { arity, .. } => write!(f, "Function(arity={})", arity),
            Value::Closure(c) => write!(f, "Function(arity={})", c.arity),
            Value::Tensor(t) => write!(f, "Tensor(shape={:?})", t.shape()),
            Value::PyObject(h) => write!(f, "PyObject({})", h.repr()),
            other => write!(f, "{}", other),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(i) => write!(f, "{}", i),
            Value::Float(x) => write!(f, "{}", fmt_float(*x)),
            Value::Rational(r) => {
                if r.is_integer() {
                    write!(f, "{}", r.numer())
                } else {
                    write!(f, "{}/{}", r.numer(), r.denom())
                }
            }
            Value::Str(s) => write!(f, "{}", s),
            Value::Bool(b) => write!(f, "{}", b),
            Value::Dna(s) => write!(f, "{}", s),
            Value::Tensor(t) => write!(f, "{}", t),
            // Printing is the materialization point: execute the lazy plan. The
            // text is the FROZEN Helix format (framefmt, ADR 0033 Stage 0), never
            // an engine's own Display.
            Value::DataFrame(df) => write!(f, "{}", crate::framefmt::frame_text_lossy(&***df)),
            Value::GroupBy(g) => write!(f, "<grouped by {}>", g.keys.join(", ")),
            Value::Function(g) => write!(f, "<function/{}>", g.params.len()),
            Value::VmFunc { arity, .. } => write!(f, "<function/{}>", arity),
            Value::Closure(c) => write!(f, "<function/{}>", c.arity),
            Value::Missing => write!(f, "missing"),
            Value::Unit => write!(f, "()"),
            Value::Net(h) => match &**h {
                crate::serve::NetHandle::Listener(_) => write!(f, "<listener>"),
                crate::serve::NetHandle::Conn { .. } => write!(f, "<connection>"),
                crate::serve::NetHandle::Local(_) => write!(f, "<window listener>"),
                crate::serve::NetHandle::LocalConn(_) => write!(f, "<window connection>"),
                crate::serve::NetHandle::HttpStream { .. } => write!(f, "<http-stream>"),
                crate::serve::NetHandle::CookieJar(j) => write!(f, "<cookie-jar: {} cookies>", j.len()),
            },
            // Opaque, and prints as such: a connection has no value form, and printing
            // the target would put a host and user into program output by accident.
            Value::Db(c) => f.write_str(c.display_name()),
            Value::Lock(h) => {
                if h.is_released() {
                    write!(f, "<lock released: {}>", h.path)
                } else {
                    write!(f, "<lock: {}>", h.path)
                }
            }
            // HEX, IN FULL AND NEVER TRUNCATED. An elision would hide exactly the byte a
            // reader is hunting, and this project treats printed output as a FROZEN format —
            // so a "…" would be a lie that could never be removed without a versioned event.
            // Large values print large, which is already true of a large array.
            Value::Bytes(b) => {
                write!(f, "b\"{}\"", bytes_to_hex(b))
            }
            Value::PyObject(h) => write!(f, "{}", h.repr()),
            // A tracked value prints as its forward value (the graph stays hidden).
            Value::Node(n) => write!(f, "{}", crate::autodiff::node_value(n)),
            // Containers have ONE renderer, `write_text`: guarded for depth, aware of
            // sharing, held to the one-string cap. Here it runs lossy (a frame that cannot
            // be drawn prints its placeholder, as this impl always did) and cannot fail: a
            // value whose text would pass the cap prints its opening and an ellipsis. Until
            // this, such a value — one that holds a sub-value many times — printed until
            // the allocator gave up, and took the process with it (tables and CSV cells
            // come through here).
            Value::Array(_) | Value::Tuple(_) | Value::Record(_) | Value::Dict(_) => {
                let mut text = String::new();
                match write_text(&mut text, self, "print", true, 0, 0) {
                    Ok(()) => f.write_str(&text),
                    Err(_) => {
                        let mut end = text.len().min(256);
                        while !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        f.write_str(&text[..end])?;
                        f.write_str("…")
                    }
                }
            }
            // Headers print in WIRE ORDER with names as they arrived — the same
            // arrow notation as a Dict, so the two read alike, but unsorted,
            // because the order and the casing are information here.
            Value::Headers(pairs) => {
                write!(f, "{{")?;
                for (i, (k, val)) in pairs.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "\"{}\" => \"{}\"", k, val)?;
                }
                write!(f, "}}")
            }
        }
    }
}

/// Render a value for **user-facing output** (`print`, string interpolation) — a
/// *fallible* mirror of `Display`. A `DataFrame` materializes its lazy plan here,
/// so a failed query surfaces as a real `HelixError` (and a non-zero exit) instead
/// of being swallowed into a placeholder string by `Display`. Recurses into
/// collections so a frame nested in an Array/Tuple/Record propagates too; every
/// other (leaf) value can't fail and delegates to `Display`.
pub fn display_value(v: &Value, line: usize, col: usize) -> Result<String, HelixError> {
    let mut s = String::new();
    write_text(&mut s, v, "print", false, line, col)?;
    Ok(s)
}

/// One value's text being written: the buffer, and what every level of the walk needs.
struct Text<'a> {
    s: &'a mut String,
    /// The operation named when the text passes the one-string cap.
    op: &'a str,
    line: usize,
    col: usize,
    /// A frame that cannot be drawn prints its placeholder instead of failing.
    lossy: bool,
    /// This walk's number: a remembered span is an offset into THIS buffer.
    walk: usize,
}

/// Append `v`'s text to `s` — the one renderer behind `print`, interpolation, `Display` and
/// every cell.
///
/// ONE buffer for the whole value: building each level's text as its own `String` and
/// copying it into the level above made printing a value nested `d` deep cost O(d²). Every
/// append is held to the one-string cap, and a container met again is COPIED from where its
/// text already lies in the buffer rather than walked again — so a value that holds one
/// sub-value many times (`[x, x]` wrapped forty deep) is refused as soon as its text would
/// pass the cap, in about the time it takes to write that much text, instead of after a walk
/// of its 2^40 leaves (ADR 0024).
fn write_text(s: &mut String, v: &Value, op: &str, lossy: bool, line: usize, col: usize) -> Result<(), HelixError> {
    let _walk = crate::deep::scope();
    write_display(&mut Text { s, op, line, col, lossy, walk: crate::deep::walk_id() }, v)
}

fn write_display(t: &mut Text, v: &Value) -> Result<(), HelixError> {
    use crate::interp::growth::push;
    let (op, line, col) = (t.op, t.line, t.col);
    match v {
        Value::DataFrame(df) => {
            let frame = if t.lossy {
                crate::framefmt::frame_text_lossy(&***df)
            } else {
                crate::framefmt::frame_text(&***df, line, col)?
            };
            push(op, t.s, &frame, line, col)?;
        }
        Value::Array(items) => {
            push(op, t.s, "[", line, col)?;
            for (i, it) in items.to_values().iter().enumerate() {
                if i > 0 {
                    push(op, t.s, ", ", line, col)?;
                }
                write_elem(t, it)?;
            }
            push(op, t.s, "]", line, col)?;
        }
        Value::Tuple(items) => {
            push(op, t.s, "(", line, col)?;
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    push(op, t.s, ", ", line, col)?;
                }
                write_elem(t, it)?;
            }
            // a 1-tuple prints as `(x,)` to disambiguate from grouping
            push(op, t.s, if items.len() == 1 { ",)" } else { ")" }, line, col)?;
        }
        Value::Record(fields) => {
            // CANONICAL field order (sorted by name, decided 2026-08-24): `==` always
            // ignored order and `to_json` always sorted, so the printer was the one place a
            // record's CONSTRUCTION ROUTE showed — a doc example would document one code
            // path and fail on the other (field review §1.5). Sorting prints the VALUE.
            //
            // Perf shape: `as_str` takes the interner lock, so resolve each name ONCE (n
            // locks, not n·log n·2), and an already-sorted record — the common case once
            // writers adopt the canon — skips the index sort entirely.
            let names: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
            let mut order: Vec<usize> = (0..fields.len()).collect();
            if !names.windows(2).all(|w| w[0] <= w[1]) {
                order.sort_unstable_by(|&a, &b| names[a].cmp(names[b]));
            }
            push(op, t.s, "{", line, col)?;
            for (i, &fi) in order.iter().enumerate() {
                let (k, val) = &fields[fi];
                if i > 0 {
                    push(op, t.s, ", ", line, col)?;
                }
                push(op, t.s, &field_key_display(k.as_str()), line, col)?;
                push(op, t.s, ": ", line, col)?;
                write_elem(t, val)?;
            }
            push(op, t.s, "}", line, col)?;
        }
        // `{k => v}` arrow notation (sorted by key) — visually distinct from a record's
        // bare-identifier `{field: v}`; string keys and values are quoted. A frame inside a
        // dict has always printed its placeholder when it cannot be drawn, so the dict's
        // contents are written lossy whatever the caller asked.
        Value::Dict(map) => {
            let was_lossy = std::mem::replace(&mut t.lossy, true);
            let map = map.map();
            let mut out = push(op, t.s, "{", line, col);
            for (i, (k, val)) in map.iter().enumerate() {
                if out.is_err() {
                    break;
                }
                out = (|| {
                    if i > 0 {
                        push(op, t.s, ", ", line, col)?;
                    }
                    write_elem(t, &k.to_value())?;
                    push(op, t.s, " => ", line, col)?;
                    write_elem(t, val)
                })();
            }
            t.lossy = was_lossy;
            out?;
            push(op, t.s, "}", line, col)?;
        }
        // Scalars and other leaf values can't fail to render.
        other => push(op, t.s, &other.to_string(), line, col)?,
    }
    Ok(())
}

/// One element of a container: a string quoted, a scalar written, a container rendered in
/// place — one level deeper, on stack that [`crate::deep::nested`] guarantees — or, when
/// this walk has already written that very container, copied from where its text lies.
fn write_elem(t: &mut Text, v: &Value) -> Result<(), HelixError> {
    use crate::interp::growth::push;
    let (op, line, col) = (t.op, t.line, t.col);
    if let Value::Str(x) = v {
        push(op, t.s, "\"", line, col)?;
        push(op, t.s, x, line, col)?;
        return push(op, t.s, "\"", line, col);
    }
    let Some(node) = crate::deep::node(v) else { return write_display(t, v) };
    // A frame's text depends on `lossy`, so it is part of what a remembered span answers.
    let key = (node.key, t.walk, crate::deep::REL_TEXT | (t.lossy as u32) << 8);
    let (step, hit) = crate::deep::step(key, node.shared);
    if let Some(Value::Int(span)) = hit {
        let (start, len) = ((span >> 32) as usize, (span & 0xffff_ffff) as usize);
        if t.s.len().saturating_add(len) > crate::interp::MAX_STRING_LEN {
            return Err(crate::interp::growth::text_too_long(op, line, col));
        }
        t.s.try_reserve(len).map_err(|_| crate::interp::growth::no_memory_for(op, t.s.len() + len, line, col))?;
        t.s.extend_from_within(start..start + len);
        return Ok(());
    }
    let start = t.s.len();
    crate::deep::nested(|| write_display(t, v))?;
    let len = t.s.len() - start;
    step.done(|| Some(Value::Int((start as i64) << 32 | len as i64)), v, v);
    Ok(())
}

/// Append `v`'s display form straight into `buf` — the allocation-free counterpart
/// to [`display_value`] for the string-interpolation hot path (building many rows
/// like `"{id},{name},{score}\n"`). A scalar's `Display` writes directly into the
/// buffer with no throwaway `String`; collections and frames defer to
/// `display_value` (their rendering is itself fallible and less hot). The bytes are
/// identical to `buf.push_str(&display_value(v, …)?)`.
/// A type name with its indefinite article — "an Int", "a Float". Error text is read far
/// more often than it is written, and "a Int" is the kind of thing that makes a language
/// feel unfinished. Vowel-initial names are the common ones (`Int`, `Array`), so this is
/// not a rare case.
pub fn with_article(type_name: &str) -> String {
    // The tape's node is an implementation name a user never wrote — say what
    // it IS (dx-plan: route user-facing mentions through "a tracked value").
    if type_name == "Node" {
        return "a tracked value".to_string();
    }
    // The rule is about SOUND, not spelling. `U` is excluded deliberately: the only
    // U-initial type name is `Unit`, pronounced with a consonant glide — "a Unit", the
    // same as "a user". Every other vowel-initial name here (`Int`, `Array`) takes "an".
    let first = type_name.chars().next().unwrap_or(' ').to_ascii_uppercase();
    let article = if matches!(first, 'A' | 'E' | 'I' | 'O') { "an" } else { "a" };
    format!("{article} {type_name}")
}

pub fn write_value(buf: &mut String, v: &Value, line: usize, col: usize) -> Result<(), HelixError> {
    use std::fmt::Write as _;
    match v {
        // A dict is here with the other containers so that one whose text would pass the
        // one-string cap is refused, as they are; through `Display` it would be cut short.
        Value::Array(_) | Value::Tuple(_) | Value::Record(_) | Value::Dict(_) | Value::DataFrame(_) => {
            write_text(buf, v, "interpolation", false, line, col)?;
        }
        // The shapes that dominate interpolation, appended DIRECTLY. `write!(buf, "{}",
        // value)` costs two nested `fmt::Arguments` dispatches — one to reach
        // `Display for Value`, which then does `write!(f, "{}", inner)` for the scalar —
        // plus the `Formatter`'s width/fill/precision checks on each. These five arms
        // produce byte-for-byte what those `write!`s produce (see `Display for Value`),
        // so this is the same output on a shorter road.
        Value::Str(s) | Value::Dna(s) => buf.push_str(s),
        Value::Int(i) => push_i64(buf, *i),
        Value::Bool(b) => buf.push_str(if *b { "true" } else { "false" }),
        Value::Missing => buf.push_str("missing"),
        // Writing a scalar's `Display` into a `String` is infallible.
        other => {
            let _ = write!(buf, "{}", other);
        }
    }
    Ok(())
}

/// `"00", "01", … "99"` laid end to end — built by the compiler rather than typed out,
/// so it cannot be mistyped. Indexing it at `2 * n` gives the two digits of `n < 100`.
const DIGIT_PAIRS: [u8; 200] = {
    let mut t = [0u8; 200];
    let mut n = 0;
    while n < 100 {
        t[n * 2] = b'0' + (n / 10) as u8;
        t[n * 2 + 1] = b'0' + (n % 10) as u8;
        n += 1;
    }
    t
};

/// Append an `i64` in decimal — exactly the bytes `write!("{}", i)` writes.
/// `unsigned_abs` is what makes `i64::MIN` work: negating it would overflow, so the
/// sign is emitted first and the magnitude is accumulated as `u64`.
fn push_i64(buf: &mut String, i: i64) {
    if i < 0 {
        buf.push('-');
    }
    let mut m = i.unsigned_abs();
    // Digits fall out least-significant first, so they are staged in a fixed buffer
    // (a u64 is at most 20 digits) and copied out in one `push_str`. Two at a time:
    // a 19-digit value takes 10 divisions instead of 19, which is why this beats the
    // formatter on long integers as well as short ones.
    let mut digits = [0u8; 20];
    let mut n = digits.len();
    while m >= 100 {
        let p = (m % 100) as usize * 2;
        m /= 100;
        n -= 2;
        digits[n] = DIGIT_PAIRS[p];
        digits[n + 1] = DIGIT_PAIRS[p + 1];
    }
    if m < 10 {
        n -= 1;
        digits[n] = b'0' + m as u8;
    } else {
        let p = m as usize * 2;
        n -= 2;
        digits[n] = DIGIT_PAIRS[p];
        digits[n + 1] = DIGIT_PAIRS[p + 1];
    }
    match std::str::from_utf8(&digits[n..]) {
        Ok(s) => buf.push_str(s),
        // Unreachable — every byte staged above is `b'0'..=b'9'` — but the formatter
        // is right here and total, so there is no reason to make this a panic.
        Err(_) => {
            use std::fmt::Write as _;
            let _ = write!(buf, "{}", i);
        }
    }
}

/// A Dict's entries as record fields, for `{...dict, k: v}`.
///
/// A record field is a NAME, so only string keys can cross; an `Int`/`Bool`/`Dna` key
/// has no spelling as a field and is refused rather than skipped, because dropping part
/// of a payload silently is worse than not building it. Shared by the tree-walker and
/// the VM so the two cannot disagree about what a spread produced.
pub fn dict_as_record_fields(
    d: &Dict,
) -> Result<Vec<(crate::symbol::Symbol, Value)>, String> {
    let map = d.map();
    let mut out = Vec::with_capacity(map.len());
    for (k, val) in map.iter() {
        match k {
            DictKey::Str(s) => out.push((crate::symbol::Symbol::intern(s), val.clone())),
            other => {
                let shown = match other {
                    DictKey::Int(i) => i.to_string(),
                    DictKey::Bool(b) => b.to_string(),
                    DictKey::Dna(d) => d.to_string(),
                    DictKey::Str(_) => unreachable!("string keys handled above"),
                };
                return Err(format!(
                    "a record field must be a name, but this dict has the key `{shown}`"
                ));
            }
        }
    }
    Ok(out)
}

/// Is this a well-formed HTTP header field, safe to put on the wire?
///
/// `Err(message)` names what is wrong. Two separate rules, for two separate reasons:
///
/// * A NAME must be an RFC 9110 `token` — letters, digits, and ``!#$%&'*+-.^_`|~``.
///   A name with a space or a colon in it is not a header name, and a message built
///   from one is malformed in a way different intermediaries resolve differently,
///   which is the ground request smuggling grows in.
/// * A VALUE must not contain CR, LF, or NUL. This is HEADER INJECTION: the bytes
///   after a newline are read as another header, or as the start of a body, so a
///   caller-supplied string reaching a header without this check hands that caller
///   the rest of the message. Tab is allowed (it is legal whitespace in a value);
///   every other C0 control and DEL is not.
///
/// Shared by the client (`http_request`) and the server (`respond`) so neither can be
/// hardened while the other is not — a program is usually both.
/// `s` for an error message, with anything that isn't printable ASCII written as `\u{…}`.
/// Rust's `escape_debug` would do, but what it escapes has changed between Rust releases, and a
/// diagnostic must read the same whatever compiler built Helix.
pub fn escape_for_message(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' '..='~' => out.push(c),
            _ => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
        }
    }
    out
}

pub fn validate_header(name: &str, value: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("a header name cannot be empty".to_string());
    }
    // RFC 9110 §5.6.2 tchar.
    if let Some(bad) = name.chars().find(|c| {
        !(c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(*c))
    }) {
        let what = if bad == '\r' || bad == '\n' {
            format!("a newline in the header name `{}`", escape_for_message(name))
        } else {
            format!("the character `{}` in the header name `{}`", escape_for_message(&bad.to_string()), escape_for_message(name))
        };
        return Err(format!(
            "{what} — a header name may only contain letters, digits and !#$%&'*+-.^_`|~"
        ));
    }
    if let Some(bad) = value.chars().find(|c| {
        *c == '\r' || *c == '\n' || *c == '\0' || (c.is_control() && *c != '\t')
    }) {
        let what = match bad {
            '\r' | '\n' => "a newline",
            '\0' => "a NUL",
            _ => "a control character",
        };
        return Err(format!(
            "{what} in the value of header `{}` — this would inject additional headers \
             into the message. Strip or percent-encode the value before setting it.",
            escape_for_message(name)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `DictKey` derived before its order was written out: the oracle.
    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum DerivedKey {
        Bool(bool),
        Int(i64),
        Str(Rc<String>),
        Dna(Rc<String>),
    }

    fn derived(k: &DictKey) -> DerivedKey {
        match k {
            DictKey::Bool(b) => DerivedKey::Bool(*b),
            DictKey::Int(i) => DerivedKey::Int(*i),
            DictKey::Str(s) => DerivedKey::Str(s.clone()),
            DictKey::Dna(s) => DerivedKey::Dna(s.clone()),
        }
    }

    fn agree(a: &DictKey, b: &DictKey) {
        let (da, db) = (derived(a), derived(b));
        assert_eq!(a.cmp(b), da.cmp(&db), "{a:?} vs {b:?}");
        assert_eq!(a.partial_cmp(b), da.partial_cmp(&db), "{a:?} vs {b:?}");
        assert_eq!(a == b, da == db, "{a:?} vs {b:?}");
        assert_eq!(a == b, a.cmp(b).is_eq(), "{a:?} vs {b:?}: equality and order disagree");
    }

    /// `DictKey`'s written-out equality and order are the derived ones: every pair from a set
    /// that covers each variant, empty text, prefixes, shared 8-byte words, bytes from 0x80 up
    /// and every length to 24, then a seeded pseudo-random sweep.
    #[test]
    fn a_dict_key_orders_as_the_derived_order_did() {
        let mut texts: Vec<String> = vec![
            String::new(), "a".into(), "ab".into(), "abc".into(), "abcd".into(), "abcdefgh".into(),
            "abcdefghi".into(), "abcdefgh\u{e9}".into(), "abcdefgg".into(), "abcdefgz".into(),
            "\u{e9}".into(), "\u{80}".into(), "\u{7f}".into(), "z".into(), "\u{10ffff}".into(),
            "key_one".into(), "key_two".into(), "key_one_longer".into(), "\u{e9}t\u{e9}".into(),
        ];
        for n in 0..=24 {
            texts.push("m".repeat(n));
            texts.push("m".repeat(n) + "\u{e9}");
            let mut low = "m".repeat(n);
            low.push('a');
            texts.push(low);
            // One byte different at each position.
            for i in 0..n {
                let mut b = "m".repeat(n).into_bytes();
                b[i] = b'n';
                texts.push(String::from_utf8(b).unwrap_or_default());
                let mut b = "m".repeat(n).into_bytes();
                b[i] = b'l';
                texts.push(String::from_utf8(b).unwrap_or_default());
            }
        }
        let mut keys = vec![
            DictKey::Bool(false), DictKey::Bool(true), DictKey::Int(i64::MIN), DictKey::Int(-1),
            DictKey::Int(0), DictKey::Int(1), DictKey::Int(i64::MAX),
        ];
        for t in &texts {
            keys.push(DictKey::Str(Rc::new(t.clone())));
            keys.push(DictKey::Dna(Rc::new(t.clone())));
        }
        for a in &keys {
            for b in &keys {
                agree(a, b);
            }
            // The same text in a different `Rc`.
            agree(a, &a.clone());
            if let DictKey::Str(s) = a {
                agree(a, &DictKey::Str(Rc::new(s.as_str().to_string())));
            }
        }
        // Seeded pseudo-random text over an alphabet with one-, two-, three- and four-byte
        // characters, compared against each other and against one-character edits of itself.
        let alphabet = ['a', 'b', 'z', '\u{0}', '\u{7f}', '\u{80}', '\u{e9}', '\u{ff}', '\u{800}', '\u{ffff}', '\u{10000}'];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut random: Vec<DictKey> = Vec::new();
        for _ in 0..3000 {
            let len = (next() % 26) as usize;
            let mut chars: Vec<char> = (0..len).map(|_| alphabet[(next() % alphabet.len() as u64) as usize]).collect();
            let k = DictKey::Str(Rc::new(chars.iter().collect()));
            if !chars.is_empty() {
                let at = (next() % chars.len() as u64) as usize;
                chars[at] = alphabet[(next() % alphabet.len() as u64) as usize];
            }
            let edited = DictKey::Str(Rc::new(chars.iter().collect()));
            agree(&k, &edited);
            random.push(k);
        }
        for (i, a) in random.iter().enumerate() {
            for b in random.iter().skip(i).take(40) {
                agree(a, b);
                agree(b, a);
            }
        }
        // A sorted list is the same list either way.
        let mut ours: Vec<&DictKey> = random.iter().chain(keys.iter()).collect();
        let mut theirs: Vec<DerivedKey> = ours.iter().map(|k| derived(k)).collect();
        ours.sort();
        theirs.sort();
        assert_eq!(ours.iter().map(|k| derived(k)).collect::<Vec<_>>(), theirs);
    }

    /// `type_value` answers exactly what `type_name` does, and answers it from the interned
    /// table — the same `Rc` every time, so a dispatcher pays no allocation to ask. A
    /// misordered table would hand back the WRONG type name, which is why the table is
    /// checked against itself here and the answer against `type_name` for every value this
    /// test can build.
    #[test]
    fn a_type_name_is_interned_and_is_the_name_type_name_gives() {
        for (i, name) in TYPE_NAME_LIST.iter().enumerate() {
            assert_eq!(type_slot(name), Some(i), "`{name}` is not at its own index");
        }
        assert_eq!(type_slot("NotAType"), None, "an unlisted name must fall back to allocating");
        let values = [
            Value::Int(1),
            Value::Float(1.5),
            Value::Str(Rc::new("a".to_string())),
            Value::Bool(true),
            Value::array(vec![Value::Int(1)]),
            Value::tuple(vec![Value::Int(1)]),
            Value::Missing,
            Value::Unit,
            Value::Bytes(Rc::new(vec![1u8])),
        ];
        for v in &values {
            match v.type_value() {
                Value::Str(s) => assert_eq!(s.as_str(), v.type_name(), "{:?}", v.type_name()),
                other => panic!("type_value gave {other:?}"),
            }
            // Interned: asking twice hands back the same allocation, not a copy of it.
            let (Value::Str(a), Value::Str(b)) = (v.type_value(), v.type_value()) else {
                panic!("type_value must answer a String");
            };
            assert!(Rc::ptr_eq(&a, &b), "{} was allocated again", v.type_name());
        }
    }
}
