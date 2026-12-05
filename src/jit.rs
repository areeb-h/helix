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
#[cfg(feature = "jit")]
use cranelift_jit::JITModule;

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
    pub arity: usize,
}

impl NativeFn {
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

impl Jit {
    /// Whether the code stops early when the runtime's wire trips (ADR 0074): compiled for a
    /// run with a wire and no budget. The VM then looks at the wire after each native call.
    pub fn stops_on_wire(&self) -> bool {
        #[cfg(feature = "jit")]
        {
            self._wire.is_some()
        }
        #[cfg(not(feature = "jit"))]
        {
            false
        }
    }
}

/// Owns the JIT module (and thus the executable code) plus the name → entry-point
/// table. Must outlive every native call.
pub struct Jit {
    #[cfg(feature = "jit")]
    _module: JITModule,
    /// The budget whose fuel the code decrements by address (ADR 0074), kept alive as long
    /// as the code is.
    #[cfg(feature = "jit")]
    _budget: Option<std::rc::Rc<crate::limits::Budget>>,
    /// The wire whose ceiling the code compares against by address, when it has no budget.
    #[cfg(feature = "jit")]
    _wire: Option<std::sync::Arc<crate::limits::Wire>>,
    by_name: HashMap<String, NativeFn>,
    /// Tail loops compiled with the globals they read appended as trailing `i64`
    /// parameters: name -> (entry point, those globals in parameter order, real arity).
    /// Dispatched only from the VM's `CallFn`, which resolves the names to global slots
    /// once and declines if any of them is not an `Int` at call time.
    cap_fns: HashMap<String, (*const u8, Vec<String>, usize)>,
    /// Native `extern "C" fn(i64,i64,i64)->i64` reduce loops, indexed by the
    /// `loop_idx` of [`crate::bytecode::Op::TryJitReduce`]. `None` for a site that
    /// the JIT declined (kept as a slot so indices stay aligned with the compiler).
    reduce_ptrs: Vec<Option<*const u8>>,
    /// Native `extern "C" fn(*const i64 src, *mut i64 dst, i64 len, *const i64 caps)` map
    /// kernels (Int source), indexed by [`crate::bytecode::Op::TryJitMap`]'s `kernel_idx`.
    map_ptrs: Vec<Option<*const u8>>,
    /// The `f64` specialization of each map kernel (Float source): `extern "C"
    /// fn(*const f64, *mut f64, i64, *const f64)`. Same index as `map_ptrs`; the VM picks
    /// by the receiver array's element type.
    map_ptrs_f64: Vec<Option<*const u8>>,
    /// The **mixed** specialization (Int source, float body): `extern "C"
    /// fn(*const i64, *mut f64, i64, *const i64)` — reads `i64`, writes `f64`, captures as i64.
    /// Same index as `map_ptrs`; taken for an `Int` array when no plain `i64` kernel exists.
    map_ptrs_mixed: Vec<Option<*const u8>>,
    /// The Int-ROOTED mixed specialization (i64 source, i64 result, Float intermediates).
    /// Same ABI as `map_ptrs` — `fn(*const i64, *mut i64, i64, *const i64)` — so it shares
    /// the i64 kernel's runners and in-place reuse. Same index as `map_ptrs`.
    map_ptrs_mixed_int: Vec<Option<*const u8>>,
    /// The VALUE-SCALAR variant of the plain mixed kernel: captures ride as `f64` BITS
    /// (an `Int` promoted at marshal, a `Float` passed through), dispatched when a runtime
    /// `Float` capture makes the Int-proven marshal decline. Same ABI as `map_ptrs_mixed`.
    map_ptrs_mixed_value: Vec<Option<*const u8>>,
    /// The Int-ROOTED value-scalar mixed specialization ("mapmiv"): i64 in, i64 out, captures
    /// as f64 bits. Same ABI as `map_ptrs_mixed_int`; dispatched when a runtime `Float`
    /// capture makes the Int-proven marshal decline. Same index as `map_ptrs`.
    map_ptrs_mixed_int_value: Vec<Option<*const u8>>,
    /// The FLOATS-source typed map specializations (`float_source_map_eligible`): `f64` in,
    /// `f64` out (`fsrc`) or `i64` out (`fsrc_int`), captures Int-proven — and the
    /// value-scalar twins (`_value`), captures as f64 bits. Same index as `map_ptrs`; a body
    /// has one root, so at most one of each pair holds code. Tried by a `Floats` receiver
    /// when the monomorphic `f64` kernel declined the body.
    map_ptrs_fsrc: Vec<Option<*const u8>>,
    map_ptrs_fsrc_int: Vec<Option<*const u8>>,
    map_ptrs_fsrc_value: Vec<Option<*const u8>>,
    map_ptrs_fsrc_int_value: Vec<Option<*const u8>>,
    /// FLOAT-PROVEN captures (`float_caps_map_eligible`), the third marshal: every capture a
    /// runtime `Value::Float`, loaded `f64` and typed a genuine Float. An Int source with a
    /// Float root (`mixed_fc`, the "mapm" ABI) or an Int root (`mixed_fc_int`, the i64 ABI);
    /// a Floats source with either root (`fsrc_fc*`, the "mapft" ABIs). Same index as
    /// `map_ptrs`; dispatched when the Int-proven and value-scalar marshals both declined.
    map_ptrs_mixed_fc: Vec<Option<*const u8>>,
    map_ptrs_mixed_fc_int: Vec<Option<*const u8>>,
    map_ptrs_fsrc_fc: Vec<Option<*const u8>>,
    map_ptrs_fsrc_fc_int: Vec<Option<*const u8>>,
    /// Native `extern "C" fn(*const i64 src, *mut i64 dst, i64 len, *const i64 caps) -> i64`
    /// (kept count) filter kernels, indexed by [`crate::bytecode::Op::TryJitFilter`]'s `kernel_idx`.
    filter_ptrs: Vec<Option<*const u8>>,
    /// The f64 (`Floats`-source) filter kernels — same index as `filter_ptrs`. The
    /// predicate POISONS (returns -1) when an ordering comparison meets a NaN, because
    /// the interpreter raises there; the dispatch then falls back to the bytecode loop.
    filter_ptrs_f64: Vec<Option<*const u8>>,
    /// Native `extern "C" fn(*const i64 src, i64 len, *const i64 caps, i64 want) -> i64`
    /// SEARCH kernels (`any`/`all`), indexed by [`crate::bytecode::Op::TryJitSearch`]'s
    /// `kernel_idx`: the first index whose predicate equals `want`, else `len`.
    search_ptrs: Vec<Option<*const u8>>,
    /// The f64 (`Floats`-source) search kernels — same index; -1 reports a NaN poison.
    search_ptrs_f64: Vec<Option<*const u8>>,
    /// Native fused-pipeline kernels (one of three signatures by shape — see
    /// [`define_fused_kernel`]), indexed by [`crate::bytecode::Op::TryJitFused`]'s
    /// `kernel_idx`.
    fused_ptrs: Vec<Option<*const u8>>,
    /// The Int-SOURCE twin of a scalar f64 fold (`fn(*const i64 src, i64 len, f64 init) ->
    /// f64`), same index as `fused_ptrs`; `None` for every other shape.
    fused_ptrs_isrc: Vec<Option<*const u8>>,
    /// Native `extern "C" fn(start, end, init, *mut i64 dst, *const i64 caps)` scan
    /// (prefix-fold) kernels, indexed by [`crate::bytecode::Op::TryJitScan`]'s `loop_idx`.
    scan_ptrs: Vec<Option<*const u8>>,
}

impl Jit {
    pub fn lookup(&self, name: &str) -> Option<NativeFn> {
        self.by_name.get(name).copied()
    }
    /// The capture-taking tail-loop entry point for `name`, with the globals it expects
    /// appended after its real parameters.
    pub fn capture_loop(&self, name: &str) -> Option<(*const u8, &[String], usize)> {
        self.cap_fns.get(name).map(|(p, c, a)| (*p, c.as_slice(), *a))
    }
    /// The native reduce loop for site `idx`, if one compiled.
    pub fn reduce_loop(&self, idx: usize) -> Option<*const u8> {
        self.reduce_ptrs.get(idx).copied().flatten()
    }
    /// The native `i64` map kernel for site `idx`, if one compiled.
    pub fn map_kernel(&self, idx: usize) -> Option<*const u8> {
        self.map_ptrs.get(idx).copied().flatten()
    }
    /// The native `f64` map kernel for site `idx`, if one compiled.
    pub fn map_kernel_f64(&self, idx: usize) -> Option<*const u8> {
        self.map_ptrs_f64.get(idx).copied().flatten()
    }
    /// The native **mixed** map kernel (Int source → Float result) for site `idx`.
    pub fn map_kernel_mixed(&self, idx: usize) -> Option<*const u8> {
        self.map_ptrs_mixed.get(idx).copied().flatten()
    }
    /// The native Int-ROOTED mixed map kernel (Int source → Int result through Float
    /// intermediates) for site `idx`.
    pub fn map_kernel_mixed_int(&self, idx: usize) -> Option<*const u8> {
        self.map_ptrs_mixed_int.get(idx).copied().flatten()
    }
    /// The value-scalar variant of the mixed map kernel for site `idx`.
    pub fn map_kernel_mixed_value(&self, idx: usize) -> Option<*const u8> {
        self.map_ptrs_mixed_value.get(idx).copied().flatten()
    }
    /// The Int-rooted value-scalar mixed map kernel for site `idx`.
    pub fn map_kernel_mixed_int_value(&self, idx: usize) -> Option<*const u8> {
        self.map_ptrs_mixed_int_value.get(idx).copied().flatten()
    }
    /// The Floats-source typed map kernel for site `idx` with Int-proven captures, and the
    /// kind of what it writes (`Float`: an `f64` buffer; `Int`: an `i64` one).
    pub fn map_kernel_fsrc(&self, idx: usize) -> Option<(*const u8, NumKind)> {
        if let Some(p) = self.map_ptrs_fsrc.get(idx).copied().flatten() {
            Some((p, NumKind::Float))
        } else {
            self.map_ptrs_fsrc_int.get(idx).copied().flatten().map(|p| (p, NumKind::Int))
        }
    }
    /// Its value-scalar twin (captures as f64 bits).
    pub fn map_kernel_fsrc_value(&self, idx: usize) -> Option<(*const u8, NumKind)> {
        if let Some(p) = self.map_ptrs_fsrc_value.get(idx).copied().flatten() {
            Some((p, NumKind::Float))
        } else {
            self.map_ptrs_fsrc_int_value.get(idx).copied().flatten().map(|p| (p, NumKind::Int))
        }
    }
    /// The Int-source FLOAT-PROVEN-captures kernel for site `idx`, and what it writes.
    pub fn map_kernel_mixed_fcaps(&self, idx: usize) -> Option<(*const u8, NumKind)> {
        if let Some(p) = self.map_ptrs_mixed_fc.get(idx).copied().flatten() {
            Some((p, NumKind::Float))
        } else {
            self.map_ptrs_mixed_fc_int.get(idx).copied().flatten().map(|p| (p, NumKind::Int))
        }
    }
    /// The Floats-source FLOAT-PROVEN-captures kernel for site `idx`, and what it writes.
    pub fn map_kernel_fsrc_fcaps(&self, idx: usize) -> Option<(*const u8, NumKind)> {
        if let Some(p) = self.map_ptrs_fsrc_fc.get(idx).copied().flatten() {
            Some((p, NumKind::Float))
        } else {
            self.map_ptrs_fsrc_fc_int.get(idx).copied().flatten().map(|p| (p, NumKind::Int))
        }
    }
    /// The native filter kernel for site `idx`, if one compiled.
    pub fn filter_kernel(&self, idx: usize) -> Option<*const u8> {
        self.filter_ptrs.get(idx).copied().flatten()
    }
    /// The native f64 (`Floats`-source) filter kernel for site `idx`, if one compiled.
    pub fn filter_kernel_f64(&self, idx: usize) -> Option<*const u8> {
        self.filter_ptrs_f64.get(idx).copied().flatten()
    }
    /// The native search kernel (`any`/`all`) for site `idx`, if one compiled.
    pub fn search_kernel(&self, idx: usize) -> Option<*const u8> {
        self.search_ptrs.get(idx).copied().flatten()
    }
    /// The native f64 (`Floats`-source) search kernel for site `idx`, if one compiled.
    pub fn search_kernel_f64(&self, idx: usize) -> Option<*const u8> {
        self.search_ptrs_f64.get(idx).copied().flatten()
    }
    /// The native fused-pipeline kernel for site `idx`, if one compiled.
    pub fn fused_kernel(&self, idx: usize) -> Option<*const u8> {
        self.fused_ptrs.get(idx).copied().flatten()
    }
    /// The Int-source twin of site `idx`'s scalar f64 fold, if one compiled.
    pub fn fused_kernel_int_src(&self, idx: usize) -> Option<*const u8> {
        self.fused_ptrs_isrc.get(idx).copied().flatten()
    }
    /// The native scan (prefix-fold) kernel for site `idx`, if one compiled.
    pub fn scan_loop(&self, idx: usize) -> Option<*const u8> {
        self.scan_ptrs.get(idx).copied().flatten()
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
pub use codegen::build;
#[cfg(all(test, feature = "jit", target_arch = "x86_64"))]
pub(crate) use codegen::TEST_NO_SSE41;

/// The engine-less twin: same signature, always declines — exactly what `build`
/// already does on every target outside [`target_supported`], so the VM's `jit = None`
/// path is proven by the whole existing suite.
#[cfg(not(feature = "jit"))]
pub fn build(
    program: &[crate::ast::Stmt],
    reduce_loops: &[crate::bytecode::ReduceLoop],
    map_kernels: &[crate::bytecode::ArrayKernel],
    filter_kernels: &[crate::bytecode::ArrayKernel],
    search_kernels: &[crate::bytecode::ArrayKernel],
    fused_kernels: &[crate::bytecode::FusedKernel],
    scan_loops: &[crate::bytecode::ReduceLoop],
    budget: Option<&std::rc::Rc<crate::limits::Budget>>,
    wire: Option<&std::sync::Arc<crate::limits::Wire>>,
) -> Option<Jit> {
    let _ = (program, reduce_loops, map_kernels, filter_kernels, search_kernels, fused_kernels, scan_loops, budget, wire);
    None
}
