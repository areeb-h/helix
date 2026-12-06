//! Cranelift JIT — Track B of the performance roadmap.
//!
//! Compiles the numeric-recursion core of a program to **native machine code**,
//! specialized per concrete type (the Julia recipe: monomorphization). The VM
//! dispatches to a native version when the argument types match, falling back to
//! bytecode otherwise. Once execution enters native code, all internal recursion
//! stays native, which is where the speed comes from.
//!
//! Two kinds of function specialization are emitted (see [`build`]): the `i64` one, taken when
//! every argument is an `Int` (every op then yields `Int`, exactly as in the interpreter), and
//! the **mixed** ones ([`MixedFn`]): one per per-parameter `Int`/`Float` reading taken from
//! explicit annotations, dispatched only when every argument's runtime type matches its
//! reading (never a promotion). A float comparison that meets a NaN bails through a poison
//! slot to the bytecode, which raises the interpreter's exact error, so a NaN cannot be
//! ordered silently in native code (see [`MixedFn`]).
//!
//! A function is eligible (for a given numeric kind) when its body uses only
//! constructs that lower to that kind: literals, params/`let` locals, the kind's
//! arithmetic (`+ - *` for both; `/` additionally for `f64`), an `if` with a
//! comparison condition, and calls to other functions eligible in the same kind.
//! Eligibility is a fixpoint (a fn calling an ineligible fn is ineligible) and
//! caps arity at [`MAX_ARITY`].
//!
//! Semantics match the interpreter's *release* behaviour: integer arithmetic
//! wraps on overflow.
//!
//! SAFETY: calling generated code is inherently `unsafe`. Every `unsafe` block in the
//! JIT lives in the [`ffi`] submodule (`jit/ffi.rs`) — the FFI trampolines that
//! transmute a finalized code pointer to its `extern "C"` type and call it — each
//! guarded by the VM's type/arity check so the native ABI contract always holds. The
//! rest of this file is safe analysis + Cranelift codegen. The JIT deals only in
//! scalar `i64`/`f64` — no heap, no `Rc` — so it adds no leak surface.
//!
//! PLATFORMS: the generated code uses the target's own C calling convention — the one
//! `extern "C"` names there — so the transmute is sound wherever [`target_supported`]
//! says so, and `build` declines everywhere else. See that function for the list and
//! for what each entry rests on.

use std::collections::HashMap;


use crate::ast::Expr;
use crate::ast::TypeAnn;

// The JIT's only `unsafe`: the FFI trampolines that call finalized native code. Kept in
// their own file so that boundary is a single auditable unit; re-exported so callers
// still use `crate::jit::call_i64`, etc.
mod ffi;
pub use ffi::*;

const MAX_ARITY: usize = 6;

/// Whether this build's target is one the JIT generates native code for.
///
/// The VM calls generated code by transmuting a code pointer to an `extern "C" fn`
/// (`jit/ffi.rs`), so native code may exist only where three things have been established:
///
/// 1. **The convention.** Cranelift's default convention for the target IS the platform's C
///    convention, which is what Rust's `extern "C"` means there: System V on x86-64 and
///    AArch64 Linux and on x86-64 macOS, Apple's AArch64 variant on Apple Silicon, and the
///    Windows x64 convention on x86-64 Windows (`CallConv::triple_default` in
///    cranelift-codegen; `codegen::make_module` re-checks the answer at run time and declines
///    on a mismatch). Every runner signature is `i64`/`f64`/pointer only, at most seven
///    arguments, so no narrow-integer extension or aggregate rule is in play.
/// 2. **Executable memory.** cranelift-jit writes code into read-write pages and only then
///    makes them read-execute, so a page holding code is never writable while it can run
///    (`docs/memory-safety.md` has the per-platform detail). Where the system
///    refuses the second step (a macOS app signed with the hardened runtime and without an
///    entitlement for unsigned executable memory), `build` declines and the VM runs
///    everything — see [`Backend::OsRefusedExecutableMemory`].
/// 3. **A CI job on real hardware** (`jit-platforms` in `.github/workflows/ci.yml`) that
///    fails if native code is NOT generated there and runs the three-engine checks.
///
/// Anything else — AArch64 Windows (Cranelift would pick the x64 Windows convention for
/// it), 32-bit targets, RISC-V, s390x, the BSDs, Android, iOS — keeps declining: correct,
/// just not native. Adding a target means establishing all three, not editing this list.
/// Android in particular fails the third: CI's `mobile` job builds an Android binary but
/// nothing runs it, and the phone profile (`--features mobile`) leaves the `jit` feature
/// out in any case, so a phone build carries no Cranelift at all.
///
/// Ungated (no `jit` feature needed) so `has_feature("jit")` and `helix jit-explain` can
/// tell the truth in every build.
pub const fn target_supported() -> bool {
    cfg!(any(
        all(
            target_arch = "x86_64",
            any(target_os = "linux", target_os = "macos", target_os = "windows")
        ),
        all(target_arch = "aarch64", any(target_os = "linux", target_os = "macos")),
    ))
}

/// Why this process has no native code, when the reason is not the program's shapes.
/// `Ready` means the JIT can build; everything else makes `build` decline wholesale.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
// A build without the feature only ever answers `FeatureOff`.
#[cfg_attr(not(feature = "jit"), allow(dead_code))]
pub enum Backend {
    /// Native code can be generated and run here.
    Ready,
    /// The binary was built without the `jit` feature.
    FeatureOff,
    /// The build target is outside [`target_supported`].
    UnsupportedTarget,
    /// AArch64 Linux without a usable `membarrier` system call (an old kernel, a seccomp
    /// sandbox, a user-mode emulator): cranelift-jit could not publish code without
    /// panicking, so none is built. See `code_publication_available`.
    NoCodePublication,
    /// The operating system refused to make generated code executable. That is a policy of
    /// the system, not a fault: macOS's hardened runtime forbids unsigned executable memory
    /// unless the app's signature carries an entitlement for it, SELinux can deny
    /// `execmem`, and a Windows process can prohibit dynamic code. Helix asks for no
    /// exemption from any of them.
    OsRefusedExecutableMemory,
    /// Cranelift could not be set up for this CPU (never observed on a supported target).
    SetupFailed,
}

impl Backend {
    /// A stable identifier for `jit-explain --json`.
    pub fn id(self) -> &'static str {
        match self {
            Backend::Ready => "ready",
            Backend::FeatureOff => "feature-off",
            Backend::UnsupportedTarget => "unsupported-target",
            Backend::NoCodePublication => "no-membarrier",
            Backend::OsRefusedExecutableMemory => "os-refused-executable-memory",
            Backend::SetupFailed => "setup-failed",
        }
    }
}

/// 0 = nothing went wrong; 1 = the OS refused executable memory; 2 = Cranelift setup failed.
/// Latched for the life of the process: either will happen again on the next build, and
/// compiling a program first only to throw the code away is work for nothing.
static BACKEND_FAULT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Whether native code can be built in this process, and if not, why. Ungated, so
/// `helix jit-explain` can report it in every build.
pub fn backend() -> Backend {
    if !cfg!(feature = "jit") {
        return Backend::FeatureOff;
    }
    if !target_supported() {
        return Backend::UnsupportedTarget;
    }
    match BACKEND_FAULT.load(std::sync::atomic::Ordering::Relaxed) {
        1 => return Backend::OsRefusedExecutableMemory,
        2 => return Backend::SetupFailed,
        _ => {}
    }
    #[cfg(feature = "jit")]
    if !code_publication_available() {
        return Backend::NoCodePublication;
    }
    Backend::Ready
}

#[cfg(feature = "jit")]
pub(crate) fn note_os_refused_executable_memory() {
    BACKEND_FAULT.store(1, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(feature = "jit")]
pub(crate) fn note_setup_failed() {
    // Never overwrite the more specific answer.
    let _ = BACKEND_FAULT.compare_exchange(
        0,
        2,
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// Whether cranelift-jit can finish publishing code on this machine without panicking.
///
/// On AArch64 a core may have fetched instructions from a page before new code landed in
/// it, so after writing code cranelift-jit asks the kernel to make every core of the
/// process resynchronise: on Linux, the `membarrier` system call. If that call fails,
/// cranelift-jit **panics** (`expect("Failed pipeline flush")`), and a release build of
/// Helix aborts on a panic — so a kernel without `membarrier`, a seccomp sandbox that
/// filters it, or a user-mode emulator that does not implement it would turn "run my
/// program" into a crash the moment a kernel site compiled. This asks the kernel which
/// `membarrier` commands it supports (a read-only query) and answers whether the exact
/// sequence cranelift-jit runs can succeed; when it cannot, `build` declines and the VM
/// runs everything. x86-64 has coherent instruction caches and makes no such call, and
/// macOS and Windows use calls that do not fail this way.
#[cfg(feature = "jit")]
pub(crate) fn code_publication_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        // Asked once: the kernel's answer does not change while the process runs.
        static USABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        cfg!(not(target_arch = "aarch64")) || *USABLE.get_or_init(membarrier_usable)
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// The decision `wasmtime_jit_icache_coherence::pipeline_flush_mt` will reach on AArch64
/// Linux, made from the kernel's own list of supported commands instead of by trying:
/// it issues `PRIVATE_EXPEDITED_SYNC_CORE` (registering first when the kernel answers
/// `EPERM`), and on a kernel too old to know that command falls back to `GLOBAL`. Compiled
/// on every Linux target so the x86-64 test suite type-checks and runs it.
#[cfg(all(feature = "jit", target_os = "linux"))]
pub(crate) fn membarrier_usable() -> bool {
    use rustix::thread::{MembarrierQuery as Q, membarrier_query};
    // An empty answer means the system call itself is unavailable (no such call, or
    // filtered): every later `membarrier` would fail too.
    let supported = membarrier_query();
    if supported.contains(Q::PRIVATE_EXPEDITED_SYNC_CORE) {
        supported.contains(Q::REGISTER_PRIVATE_EXPEDITED_SYNC_CORE)
    } else {
        supported.contains(Q::GLOBAL)
    }
}

/// How many mixed READINGS one function can hold: the signature its body implies, and the
/// all-`Int` one an unannotated helper gets beside it (see `mixed_fn_readings`).
pub const MAX_MIXED_READINGS: usize = 2;

/// The two scalar specializations. `pub` because [`mixed_fn_sigs`] hands its table to the
/// bytecode compiler, which types calls by these kinds.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NumKind {
    Int,
    Float,
}

impl NumKind {
    #[cfg_attr(not(feature = "jit"), allow(dead_code))]
    fn suffix(self) -> &'static str {
        match self {
            NumKind::Int => "i",
            NumKind::Float => "f",
        }
    }
}

/// The **mixed** (per-parameter `Int`/`Float`, from explicit annotations) tail-loop
/// specialization of a user function. Everything crosses the FFI boundary as `i64` BIT
/// PATTERNS so the existing [`call_i64`] trampolines work for any parameter mix: a
/// `Float` parameter is passed as `f64::to_bits` and bitcast back in the prologue; a
/// `Float` result is bitcast to bits in the epilogue and `f64::from_bits` at the VM.
/// Pure bit moves — no numeric conversion, bit-exact.
///
/// The native signature carries ONE extra trailing slot: a `*mut i8` POISON pointer.
/// The interpreter RAISES on a NaN comparison ("cannot compare these values"), where
/// native `fcmp` would silently order it — so every float comparison in the loop first
/// checks `fcmp Unordered` and, on NaN, bails immediately to a poison block (store 1,
/// return). The VM then DISCARDS the native result and falls through to the bytecode
/// path, which re-runs the call and raises the exact interpreter error. The bail must
/// be immediate (not accumulate-and-store like the fdiv poison in bounded reduce
/// loops): a tail loop can be infinite, and a NaN inside one must error like the
/// interpreter, not spin natively.
#[derive(Clone, Copy)]
pub struct MixedFn {
    pub ptr: *const u8,
    /// Bit `j` set ⇔ parameter `j` is `Float` (arity ≤ [`MAX_ARITY`] ≤ 16 bits). The VM
    /// dispatches this specialization only when every argument's runtime type matches.
    pub float_mask: u16,
    /// Whether the result is `Float` (returned as raw bits).
    pub ret_float: bool,
}

/// The native entry points for one user function (whichever specializations
/// compiled), plus its arity. `Copy` so the VM can pull it out cheaply.
#[derive(Clone, Copy)]
pub struct NativeFn {
    pub i64_ptr: Option<*const u8>,
    pub f64_ptr: Option<*const u8>,
    /// The mixed-parameter specializations that compiled, one per READING (parameter-kind
    /// pattern), in table order. [`NativeFn::mixed_for`] picks the one a call can take.
    pub mixed: [Option<MixedFn>; MAX_MIXED_READINGS],
    /// A `u32` (the JIT compiles up to six parameters), so `heat` fits where a `usize` arity
    /// was and the VM's table of entries keeps its size.
    pub arity: u32,
    /// 0 once the function's entry points are settled. A COLD entry of the lazy JIT (ADR
    /// 0090) has none yet, and counts the calls left before it compiles (see [`Jit::warm`]).
    pub heat: u32,
}

impl NativeFn {
    /// An entry with no entry points.
    pub fn none(arity: u32) -> NativeFn {
        NativeFn { i64_ptr: None, f64_ptr: None, mixed: [None; MAX_MIXED_READINGS], arity, heat: 0 }
    }

    /// Whether this entry has no entry point at all.
    pub fn is_empty(&self) -> bool {
        self.i64_ptr.is_none() && self.f64_ptr.is_none() && self.mixed.iter().all(Option::is_none)
    }

    /// The mixed specialization compiled for exactly these arguments' RUNTIME types — every
    /// `Float` argument where its mask bit is set and an `Int` everywhere else — or `None`, in
    /// which case the caller runs the bytecode. Never a promotion: an `Int` argument does not
    /// take a `Float` reading, because the two compute different things (`x * x` wraps as an
    /// `i64` and rounds as an `f64`).
    pub fn mixed_for(&self, args: &[crate::value::Value]) -> Option<MixedFn> {
        use crate::value::Value;
        self.mixed.iter().flatten().copied().find(|m| {
            args.iter().enumerate().all(|(j, v)| {
                if m.float_mask >> j & 1 == 1 {
                    matches!(v, Value::Float(_))
                } else {
                    matches!(v, Value::Int(_))
                }
            })
        })
    }
}

/// One specialization of one kind of kernel site: what the VM asks the JIT for at a
/// `TryJit*` op, and what the JIT compiles (ADR 0090). The order is the order the eager
/// [`build`] compiles them in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Spec {
    /// `range(a, b).reduce(init, body)`: `fn(start, end, init) -> acc` (see `define_reduce_loop`).
    Reduce,
    /// The `i64` map over an `Int` source: `fn(*const i64, *mut i64, len, *const i64 caps)`.
    Map,
    /// The `f64` map over a `Float` source: `fn(*const f64, *mut f64, len, *const f64 caps)`.
    MapF64,
    /// The mixed map (Int source, float body, `f64` result): `fn(*const i64, *mut f64, len,
    /// *const i64)`; taken for an `Int` array when no plain `i64` kernel exists.
    MapMixed,
    /// The value-scalar variant of the mixed map: captures ride as `f64` BITS, for when a
    /// runtime `Float` capture makes the Int-proven marshal decline. The `MapMixed` ABI.
    MapMixedValue,
    /// The Int-ROOTED mixed map (i64 source, i64 result, Float intermediates); the `Map` ABI.
    MapMixedInt,
    /// The Int-rooted value-scalar mixed map ("mapmiv"); the `Map` ABI.
    MapMixedIntValue,
    /// The FLOATS-source typed maps (`float_source_map_eligible`): `f64` in, `f64` out
    /// (`MapFsrc`) or `i64` out (`MapFsrcInt`), captures Int-proven, and their value-scalar
    /// twins (captures as `f64` bits). A body has one root, so at most one of each pair builds.
    MapFsrc,
    MapFsrcInt,
    MapFsrcValue,
    MapFsrcIntValue,
    /// FLOAT-PROVEN captures (`float_caps_map_eligible`): every capture a runtime `Float`. An
    /// Int source with a Float root (the `MapMixed` ABI) or an Int root (the `Map` ABI), and a
    /// Floats source with either root (the `MapFsrc` ABIs).
    MapMixedFc,
    MapMixedFcInt,
    MapFsrcFc,
    MapFsrcFcInt,
    /// `fn(*const i64 src, *mut i64 dst, len, *const i64 caps) -> kept`.
    Filter,
    /// The `Floats`-source filter: the predicate POISONS (returns -1) when an ordering
    /// comparison meets a NaN, because the interpreter raises there.
    FilterF64,
    /// `any`/`all`: `fn(*const i64 src, len, *const i64 caps, want) -> first index`.
    Search,
    /// The `Floats`-source search; -1 reports a NaN poison.
    SearchF64,
    /// A fused pipeline (one of three signatures by shape; see `define_fused_kernel`).
    Fused,
    /// The Int-SOURCE twin of a scalar f64 fold: `fn(*const i64, len, f64 init) -> f64`.
    FusedIsrc,
    /// A prefix fold: `fn(start, end, init, *mut i64 dst, *const i64 caps)`.
    Scan,
}

/// Every [`Spec`], in order.
pub const SPECS: [Spec; 22] = [
    Spec::Reduce,
    Spec::Map,
    Spec::MapF64,
    Spec::MapMixed,
    Spec::MapMixedValue,
    Spec::MapMixedInt,
    Spec::MapMixedIntValue,
    Spec::MapFsrc,
    Spec::MapFsrcInt,
    Spec::MapFsrcValue,
    Spec::MapFsrcIntValue,
    Spec::MapMixedFc,
    Spec::MapMixedFcInt,
    Spec::MapFsrcFc,
    Spec::MapFsrcFcInt,
    Spec::Filter,
    Spec::FilterF64,
    Spec::Search,
    Spec::SearchF64,
    Spec::Fused,
    Spec::FusedIsrc,
    Spec::Scan,
];

/// The kinds of kernel site, each indexed by its own table in [`crate::bytecode::Program`].
/// A site becomes hot as a whole; its specializations then compile as the VM asks for them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    /// `reduce_loops`: `TryJitReduce`, and `TryJitNestedReduce`'s inner loop.
    Reduce,
    /// `map_kernels`.
    Map,
    /// `filter_kernels`.
    Filter,
    /// `search_kernels`.
    Search,
    /// `fused_kernels`.
    Fused,
    /// `scan_loops`.
    Scan,
}

const FAMILIES: usize = 6;

impl Spec {
    #[cfg_attr(not(feature = "jit"), allow(dead_code))]
    pub(crate) fn family(self) -> Family {
        match self {
            Spec::Reduce => Family::Reduce,
            Spec::Filter | Spec::FilterF64 => Family::Filter,
            Spec::Search | Spec::SearchF64 => Family::Search,
            Spec::Fused | Spec::FusedIsrc => Family::Fused,
            Spec::Scan => Family::Scan,
            _ => Family::Map,
        }
    }
}

/// Where one specialization of one site stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(feature = "jit"), allow(dead_code))]
pub(crate) enum Slot {
    /// Not asked for yet (the lazy JIT only).
    Unasked,
    /// With the background compiler (the lazy JIT only); the VM runs the site meanwhile.
    Pending,
    /// Settled: the entry point, or `None` where the specialization does not apply.
    Done(Option<*const u8>),
}

/// A site's heat once it is hot: from then on [`Jit::hot`] is one load and one compare.
const HOT: u32 = u32::MAX;

/// When the lazy JIT compiles (ADR 0090). The numbers are measured; see the ADR.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(feature = "jit"), allow(dead_code))]
pub struct Tuning {
    /// A site is hot at its first execution over at least this many elements.
    pub site_n: usize,
    /// ... or once the elements it has run over, plus [`Tuning::site_call`] per execution,
    /// reach this many.
    pub site_work: u32,
    /// What one execution of a site costs beyond its elements, in elements.
    pub site_call: u32,
    /// A function is hot at its K-th call. A function that calls itself is a loop, and is
    /// hot at its first.
    pub fn_calls: u32,
    /// Compile on a background thread, and run the VM until the code is ready; or compile at
    /// the trigger, where the code is needed. `None` decides at the first compile: in the
    /// background when Helix may use more than one thread, and at the trigger when it has one
    /// (`HELIX_THREADS=1`, which ADR 0079's gate runs with), so such a run is deterministic.
    pub background: Option<bool>,
    /// With `background`, an execution over at least this many elements compiles where it
    /// is: running it on the VM would cost more than the compile.
    pub inline_n: usize,
}

impl Tuning {
    /// The measured defaults (ADR 0090).
    pub fn measured() -> Tuning {
        Tuning { site_n: 16, site_work: 1024, site_call: 16, fn_calls: 1024, background: None, inline_n: 4096 }
    }
}

/// A capture-taking tail loop: its entry point, the globals it takes after its parameters (in
/// that order), and its real arity.
pub type CapLoop = (*const u8, Vec<String>, usize);

/// The native code for one program: the entry points of whatever has compiled, by site and
/// specialization and by function name. The eager JIT ([`build`]) compiles everything before
/// the program starts; the lazy one ([`lazy`]) compiles a site or a function when it is hot
/// and owns what it needs to do that. Must outlive every native call.
pub struct Jit<'p> {
    tables: Tables,
    /// Per [`Family`], per site: the work seen so far, or [`HOT`].
    heat: [Box<[std::cell::Cell<u32>]>; FAMILIES],
    /// The elements of the execution [`Jit::hot`] last saw, which decides whether a compile
    /// it triggers runs where it is (`Tuning::inline_n`).
    last_n: std::cell::Cell<usize>,
    #[cfg_attr(not(feature = "jit"), allow(dead_code))]
    tuning: Tuning,
    #[cfg(feature = "jit")]
    engine: codegen::Engine<'p>,
    #[cfg(not(feature = "jit"))]
    _program: std::marker::PhantomData<&'p ()>,
    /// The VM's view of the functions, by index: made at the first `exec` and shared by
    /// every later one ([`Jit::fn_cells`]).
    fn_cells: std::cell::OnceCell<FnCells>,
}

/// A capture-taking tail loop as the VM calls it: its entry point, the global slots of the
/// globals it takes after its parameters, and its real arity.
pub type CapCall = (*const u8, Vec<usize>, usize);

/// What the VM's `CallFn` reads for function `idx`: its entry (a cold one warms, ADR 0090),
/// and its capture-taking tail loop once it has one. Made once per program rather than once
/// per `exec`, so an event looks up no names, and a function's heat carries from one event
/// to the next.
pub struct FnCells {
    pub fns: Box<[std::cell::Cell<Option<NativeFn>>]>,
    pub caps: Box<[std::cell::OnceCell<CapCall>]>,
}

impl FnCells {
    /// `cap` with its capture names resolved to global slots: none where a name is not a
    /// global, which disables the specialization rather than guessing at it.
    pub fn resolve((ptr, caps, arity): CapLoop, global_names: &[String]) -> Option<CapCall> {
        let slots: Option<Vec<usize>> = caps.iter().map(|c| global_names.iter().position(|g| g == c)).collect();
        Some((ptr, slots?, arity))
    }
}

/// What the VM reads: entry points by site and by function.
pub(crate) struct Tables {
    /// Per [`Spec`], per site.
    pub(crate) slots: Vec<Box<[std::cell::Cell<Slot>]>>,
    /// The native entry points of each user function. The lazy JIT starts with a COLD entry
    /// (no entry point, `heat` > 0) for every function it could compile.
    pub(crate) fns: std::cell::RefCell<HashMap<String, NativeFn>>,
    /// Tail loops compiled with the globals they read appended as trailing `i64`
    /// parameters, by name. Dispatched only from the VM's `CallFn`, which resolves the names
    /// to global slots and declines if any of them is not an `Int` at call time.
    pub(crate) cap_fns: std::cell::RefCell<HashMap<String, CapLoop>>,
}

impl Tables {
    /// Tables of `site_counts(spec)` slots each, all in state `slot`.
    #[cfg_attr(not(feature = "jit"), allow(dead_code))]
    pub(crate) fn new(site_counts: impl Fn(Spec) -> usize, slot: Slot) -> Tables {
        Tables {
            slots: SPECS
                .iter()
                .map(|&s| (0..site_counts(s)).map(|_| std::cell::Cell::new(slot)).collect())
                .collect(),
            fns: Default::default(),
            cap_fns: Default::default(),
        }
    }
}

impl<'p> Jit<'p> {
    #[cfg(feature = "jit")]
    pub(crate) fn new(
        tables: Tables,
        family_counts: [usize; FAMILIES],
        heat: u32,
        tuning: Tuning,
        engine: codegen::Engine<'p>,
    ) -> Jit<'p> {
        Jit {
            tables,
            heat: family_counts.map(|n| (0..n).map(|_| std::cell::Cell::new(heat)).collect()),
            last_n: std::cell::Cell::new(0),
            tuning,
            engine,
            fn_cells: std::cell::OnceCell::new(),
        }
    }

    /// Start with `cells` as the functions' entries by index ([`Jit::fn_cells`]): the lazy
    /// JIT's cold entries, made with the JIT.
    #[cfg(feature = "jit")]
    pub(crate) fn set_fn_cells(&self, cells: FnCells) {
        let _ = self.fn_cells.set(cells);
    }

    /// The functions' entries by index for a program whose functions are `func_names` and
    /// globals `global_names`, made the first time it is asked for (the lazy JIT's are made
    /// with it).
    pub fn fn_cells(&self, func_names: &[String], global_names: &[String]) -> &FnCells {
        self.fn_cells.get_or_init(|| FnCells {
            fns: func_names.iter().map(|n| std::cell::Cell::new(self.lookup(n))).collect(),
            caps: func_names
                .iter()
                .map(|n| {
                    let cell = std::cell::OnceCell::new();
                    if let Some(c) = self.capture_loop(n).and_then(|c| FnCells::resolve(c, global_names)) {
                        let _ = cell.set(c);
                    }
                    cell
                })
                .collect(),
        })
    }

    /// Whether site `i` of `family` runs native code for an execution over `n` elements. The
    /// eager JIT's sites are always hot; the lazy JIT's become hot at their first execution
    /// over `Tuning::site_n` elements, or once their work adds up to `Tuning::site_work`,
    /// and stay hot. Asked once per execution, before any entry point: a site switches
    /// engine only between executions, never inside one.
    #[inline(never)]
    pub fn hot(&self, family: Family, i: usize, n: usize) -> bool {
        self.last_n.set(n);
        match self.heat[family as usize].get(i) {
            Some(h) if h.get() == HOT => true,
            Some(h) => self.heat_up(h, n),
            None => false,
        }
    }

    #[cold]
    fn heat_up(&self, h: &std::cell::Cell<u32>, n: usize) -> bool {
        let t = &self.tuning;
        let work = h.get().saturating_add(u32::try_from(n).unwrap_or(u32::MAX)).saturating_add(t.site_call);
        if n >= t.site_n || work >= t.site_work {
            h.set(HOT);
            true
        } else {
            h.set(work);
            false
        }
    }

    /// Specialization `spec` of site `i`: its entry point once it has compiled. The lazy JIT
    /// compiles it here the first time it is asked for (or hands it to the background
    /// compiler and answers `None` until it is ready).
    #[inline]
    fn spec(&self, spec: Spec, i: usize) -> Option<*const u8> {
        match self.tables.slots[spec as usize].get(i)?.get() {
            Slot::Done(p) => p,
            _ => self.spec_slow(spec, i),
        }
    }

    #[cold]
    fn spec_slow(&self, spec: Spec, i: usize) -> Option<*const u8> {
        #[cfg(feature = "jit")]
        self.engine.ask_site(&self.tables, spec, i, self.last_n.get() >= self.tuning.inline_n);
        match self.tables.slots[spec as usize][i].get() {
            Slot::Done(p) => p,
            _ => None,
        }
    }

    /// The entry points of the user function `name`. The lazy JIT answers a COLD entry for a
    /// function it could compile (`heat` > 0, no entry point), which the VM warms with
    /// [`Jit::warm`].
    pub fn lookup(&self, name: &str) -> Option<NativeFn> {
        self.tables.fns.borrow().get(name).copied()
    }

    /// One call of the cold function `name`, whose entry the VM holds as `nf`: counts it, and
    /// at the K-th call compiles the function (or hands it to the background compiler). Once
    /// it has compiled, `nf` becomes its entry (`heat` 0) and the answer is its
    /// capture-taking tail loop, if it has one.
    #[cfg_attr(not(feature = "jit"), allow(unused_variables))]
    pub fn warm(&self, name: &str, nf: &mut NativeFn) -> Option<CapLoop> {
        if nf.heat > 1 {
            nf.heat -= 1;
            return None;
        }
        #[cfg(feature = "jit")]
        if self.engine.ask_fn(&self.tables, name) {
            *nf = self.lookup(name).unwrap_or(NativeFn::none(nf.arity));
            return self.capture_loop(name);
        }
        nf.heat = 1;
        None
    }

    /// The capture-taking tail-loop entry point for `name`, with the globals it expects
    /// appended after its real parameters.
    pub fn capture_loop(&self, name: &str) -> Option<CapLoop> {
        self.tables.cap_fns.borrow().get(name).cloned()
    }
    /// The native reduce loop for site `idx`, if one compiled.
    pub fn reduce_loop(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::Reduce, idx)
    }
    /// The native `i64` map kernel for site `idx`, if one compiled.
    pub fn map_kernel(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::Map, idx)
    }
    /// The native `f64` map kernel for site `idx`, if one compiled.
    pub fn map_kernel_f64(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::MapF64, idx)
    }
    /// The native **mixed** map kernel (Int source → Float result) for site `idx`.
    pub fn map_kernel_mixed(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::MapMixed, idx)
    }
    /// The native Int-ROOTED mixed map kernel (Int source → Int result through Float
    /// intermediates) for site `idx`.
    pub fn map_kernel_mixed_int(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::MapMixedInt, idx)
    }
    /// The value-scalar variant of the mixed map kernel for site `idx`.
    pub fn map_kernel_mixed_value(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::MapMixedValue, idx)
    }
    /// The Int-rooted value-scalar mixed map kernel for site `idx`.
    pub fn map_kernel_mixed_int_value(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::MapMixedIntValue, idx)
    }
    /// The first of a Float-root / Int-root pair of specializations that has code, and the
    /// kind of what it writes (`Float`: an `f64` buffer; `Int`: an `i64` one).
    fn rooted(&self, float: Spec, int: Spec, idx: usize) -> Option<(*const u8, NumKind)> {
        if let Some(p) = self.spec(float, idx) {
            Some((p, NumKind::Float))
        } else {
            self.spec(int, idx).map(|p| (p, NumKind::Int))
        }
    }
    /// The Floats-source typed map kernel for site `idx` with Int-proven captures, and the
    /// kind of what it writes (`Float`: an `f64` buffer; `Int`: an `i64` one).
    pub fn map_kernel_fsrc(&self, idx: usize) -> Option<(*const u8, NumKind)> {
        self.rooted(Spec::MapFsrc, Spec::MapFsrcInt, idx)
    }
    /// Its value-scalar twin (captures as f64 bits).
    pub fn map_kernel_fsrc_value(&self, idx: usize) -> Option<(*const u8, NumKind)> {
        self.rooted(Spec::MapFsrcValue, Spec::MapFsrcIntValue, idx)
    }
    /// The Int-source FLOAT-PROVEN-captures kernel for site `idx`, and what it writes.
    pub fn map_kernel_mixed_fcaps(&self, idx: usize) -> Option<(*const u8, NumKind)> {
        self.rooted(Spec::MapMixedFc, Spec::MapMixedFcInt, idx)
    }
    /// The Floats-source FLOAT-PROVEN-captures kernel for site `idx`, and what it writes.
    pub fn map_kernel_fsrc_fcaps(&self, idx: usize) -> Option<(*const u8, NumKind)> {
        self.rooted(Spec::MapFsrcFc, Spec::MapFsrcFcInt, idx)
    }
    /// The native filter kernel for site `idx`, if one compiled.
    pub fn filter_kernel(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::Filter, idx)
    }
    /// The native f64 (`Floats`-source) filter kernel for site `idx`, if one compiled.
    pub fn filter_kernel_f64(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::FilterF64, idx)
    }
    /// The native search kernel (`any`/`all`) for site `idx`, if one compiled.
    pub fn search_kernel(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::Search, idx)
    }
    /// The native f64 (`Floats`-source) search kernel for site `idx`, if one compiled.
    pub fn search_kernel_f64(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::SearchF64, idx)
    }
    /// The native fused-pipeline kernel for site `idx`, if one compiled.
    pub fn fused_kernel(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::Fused, idx)
    }
    /// The Int-source twin of site `idx`'s scalar f64 fold, if one compiled.
    pub fn fused_kernel_int_src(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::FusedIsrc, idx)
    }
    /// The native scan (prefix-fold) kernel for site `idx`, if one compiled.
    pub fn scan_loop(&self, idx: usize) -> Option<*const u8> {
        self.spec(Spec::Scan, idx)
    }
}

pub(crate) struct FnDef<'a> {
    name: &'a str,
    params: &'a [(String, Option<TypeAnn>)],
    body: &'a Expr,
}

// ---------- the feature seam (ADR 0032) ----------
//
// Everything that TOUCHES Cranelift lives in `codegen` (gated); everything the
// bytecode compiler consults to shape programs lives in `analysis` (ungated) —
// so a build without the JIT compiles IDENTICAL bytecode. The `jit` feature
// changes execution speed, never program shape or output: the same contract as
// `HELIX_NOJIT=1`, decided at build time instead of run time.
mod analysis;
pub use analysis::*;

#[cfg(feature = "jit")]
mod codegen;
#[cfg(feature = "jit")]
pub use codegen::{build, lazy};
#[cfg(all(test, feature = "jit", target_arch = "x86_64"))]
pub(crate) use codegen::TEST_NO_SSE41;

/// The engine-less twin: same signature, always declines — exactly what `build`
/// already does on every target outside [`target_supported`], so the VM's `jit = None`
/// path is proven by the whole existing suite.
#[cfg(not(feature = "jit"))]
pub fn build<'p>(
    program: &[crate::ast::Stmt],
    reduce_loops: &[crate::bytecode::ReduceLoop],
    map_kernels: &[crate::bytecode::ArrayKernel],
    filter_kernels: &[crate::bytecode::ArrayKernel],
    search_kernels: &[crate::bytecode::ArrayKernel],
    fused_kernels: &[crate::bytecode::FusedKernel],
    scan_loops: &[crate::bytecode::ReduceLoop],
) -> Option<Jit<'p>> {
    let _ = (program, reduce_loops, map_kernels, filter_kernels, search_kernels, fused_kernels, scan_loops);
    None
}

/// The engine-less twin of the lazy JIT: always declines.
#[cfg(not(feature = "jit"))]
pub fn lazy<'p>(
    program: &'p [crate::ast::Stmt],
    prog: &'p crate::bytecode::Program,
    tuning: Tuning,
) -> Option<Jit<'p>> {
    let _ = (program, prog, tuning);
    None
}
