//! Cranelift codegen — the GATED half of the JIT (ADR 0032). Everything here
//! emits or finalizes native code; the eligibility analysis it consults lives
//! ungated in `super::analysis`, so bytecode never differs across builds.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::types::{F64, I8, I64};
use cranelift_codegen::ir::{AbiParam, Block, InstBuilder, MemFlagsData, Type, Value as ClValue};
use cranelift_codegen::isa::CallConv;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module};

use crate::ast::{BinOp, Expr, Stmt, UnOp};
use crate::bytecode::{CaptureKind, Op};

#[allow(unused_imports)]
use super::*;
use super::analysis::{
    bodies_eligible, eligible_set, float_reduce_body_eligible, infer_f64_typed, mixed_fn_readings,
    mixed_reading, recursive_funcs, sig_reading, reduce_bodies_eligible, reduce_multiacc_term, tail_loop_captures,
    tail_loopable_set, MixedSig, ACC_IDENTS,
};


/// The kernel sites of a program, as the bytecode compiler laid them out.
#[derive(Clone, Copy)]
pub(crate) struct Sites<'p> {
    pub(crate) reduce_loops: &'p [crate::bytecode::ReduceLoop],
    pub(crate) map_kernels: &'p [crate::bytecode::ArrayKernel],
    pub(crate) filter_kernels: &'p [crate::bytecode::ArrayKernel],
    pub(crate) search_kernels: &'p [crate::bytecode::ArrayKernel],
    pub(crate) fused_kernels: &'p [crate::bytecode::FusedKernel],
    pub(crate) scan_loops: &'p [crate::bytecode::ReduceLoop],
}

impl<'p> Sites<'p> {
    fn of(prog: &'p crate::bytecode::Program) -> Sites<'p> {
        Sites {
            reduce_loops: &prog.reduce_loops,
            map_kernels: &prog.map_kernels,
            filter_kernels: &prog.filter_kernels,
            search_kernels: &prog.search_kernels,
            fused_kernels: &prog.fused_kernels,
            scan_loops: &prog.scan_loops,
        }
    }

    fn family(&self, f: Family) -> usize {
        match f {
            Family::Reduce => self.reduce_loops.len(),
            Family::Map => self.map_kernels.len(),
            Family::Filter => self.filter_kernels.len(),
            Family::Search => self.search_kernels.len(),
            Family::Fused => self.fused_kernels.len(),
            Family::Scan => self.scan_loops.len(),
        }
    }

    fn families(&self) -> [usize; 6] {
        [Family::Reduce, Family::Map, Family::Filter, Family::Search, Family::Fused, Family::Scan]
            .map(|f| self.family(f))
    }

    fn is_empty(&self) -> bool {
        self.families().iter().all(|&n| n == 0)
    }
}

/// How one map, filter or search specialization is built from its site's stored kernel:
/// its symbol prefix, its shape, the element kind it reads, its root, and its marshal.
fn array_spec(spec: Spec) -> (&'static str, KernelShape, NumKind, Option<NumKind>, bool, bool) {
    use NumKind::{Float as F, Int as I};
    match spec {
        Spec::Map => ("map", KernelShape::Map, I, None, false, false),
        Spec::MapF64 => ("mapf", KernelShape::Map, F, None, false, false),
        // The mixed `Int`-source → `Float` specialization (`range.map(j => j*0.001)`): reads
        // `i64`, writes `f64`. `elem_kind` is ignored when mixed (the body is typed per node).
        Spec::MapMixed => ("mapm", KernelShape::Map, I, Some(F), false, false),
        // Its VALUE-SCALAR variant: captures ride as f64 bits, for when a runtime `Float`
        // capture makes the Int-proven marshal decline.
        Spec::MapMixedValue => ("mapmv", KernelShape::Map, I, Some(F), true, false),
        // The Int-ROOTED mixed specialization: i64 in, i64 OUT, Float intermediates
        // (`to_int(to_float(i) * 1.5)`). Same ABI as the plain i64 kernel.
        Spec::MapMixedInt => ("mapmi", KernelShape::Map, I, Some(I), false, false),
        // Its VALUE-SCALAR variant: `range(…).map(floor(it / s))` with a Float `s`.
        Spec::MapMixedIntValue => ("mapmiv", KernelShape::Map, I, Some(I), true, false),
        // The FLOATS-source typed maps: Int-proven or value-scalar captures, each with a
        // Float root (`f64` out) or an Int root (`i64` out). A body has one root, so at most
        // one of each pair builds; the VM tries the `f64` kernel first and these after it.
        Spec::MapFsrc => ("mapft", KernelShape::Map, F, Some(F), false, false),
        Spec::MapFsrcInt => ("mapfti", KernelShape::Map, F, Some(I), false, false),
        Spec::MapFsrcValue => ("mapftv", KernelShape::Map, F, Some(F), true, false),
        Spec::MapFsrcIntValue => ("mapftiv", KernelShape::Map, F, Some(I), true, false),
        // FLOAT-PROVEN captures, the third marshal (`float_caps_map_eligible`): an Int or a
        // Float source, a Float or an Int root, every capture a runtime Float.
        Spec::MapMixedFc => ("mapmF", KernelShape::Map, I, Some(F), false, true),
        Spec::MapMixedFcInt => ("mapmFi", KernelShape::Map, I, Some(I), false, true),
        Spec::MapFsrcFc => ("mapftF", KernelShape::Map, F, Some(F), false, true),
        Spec::MapFsrcFcInt => ("mapftFi", KernelShape::Map, F, Some(I), false, true),
        Spec::Filter => ("filter", KernelShape::Filter, I, None, false, false),
        // The f64 (`Floats`-source) filter: the predicate compiles under the `F64Proof`
        // comparison subset; a NaN meeting an ordering comparison poisons at run time (the
        // kernel returns -1) and the dispatch falls back to the bytecode loop for the
        // interpreter's exact error.
        Spec::FilterF64 => ("filterf", KernelShape::Filter, F, None, false, false),
        // `any`/`all` as SEARCH kernels, from the same predicate analyses as the filters,
        // lowered to "first index whose predicate equals `want`".
        Spec::Search => ("search", KernelShape::Search, I, None, false, false),
        Spec::SearchF64 => ("searchf", KernelShape::Search, F, None, false, false),
        Spec::Reduce | Spec::Fused | Spec::FusedIsrc | Spec::Scan => unreachable!("not an array kernel"),
    }
}

/// Which body a declared function id holds, by its index in [`Compiler::funcs`].
#[derive(Clone, Copy)]
enum FnBody {
    /// The `i64` specialization.
    Int(usize),
    /// A mixed specialization of the function (its reading is in `mixed_defs`).
    Mixed(usize),
}

/// The units one user function compiles to: its `i64` specialization, its mixed readings
/// (id, float mask, whether the result is a Float), and its capture-taking tail loop.
#[derive(Default)]
struct FnUnits<'p> {
    i64: Option<FuncId>,
    mixed: Vec<(FuncId, u16, bool)>,
    cap: Option<(FuncId, Vec<&'p str>)>,
}

/// Cranelift's work on one function, ready to copy into the module.
struct Compiled {
    id: FuncId,
    align: u64,
    bytes: Vec<u8>,
    relocs: Vec<cranelift_module::ModuleReloc>,
}

/// Compiles a program's functions and kernel sites, all of them ([`build`]) or one at a time
/// as they are asked for ([`lazy`]). A function is declared up front, so whatever calls it can
/// be generated before it is; its body is generated when it is first needed, by its own
/// compile or by a unit that calls it (see [`Compiler::commit`]).
pub(crate) struct Compiler<'p> {
    /// Every top-level function, in program order.
    funcs: Vec<FnDef<'p>>,
    sites: Sites<'p>,
    module: JITModule,
    /// What `module` compiles for; the background compiler compiles with the same.
    isa: cranelift_codegen::isa::OwnedTargetIsa,
    host: HostFns,
    /// The functions with an `i64` specialization ([`eligible_set`]).
    int_eligible: HashSet<&'p str>,
    /// The tail-self-recursive ones, which compile as native loops.
    tail_loop: HashSet<&'p str>,
    /// Every user function's name, so a builtin a user function shadows is never compiled as
    /// the builtin.
    user_fns: HashSet<&'p str>,
    /// The mixed readings ([`mixed_fn_sigs`]), in the shape the map analyses take.
    msig_table: MixedSigTable,
    /// The declared `i64` specializations, by name.
    fn_ids: HashMap<&'p str, FuncId>,
    /// The declared mixed specializations: their signatures, and their ids in reading order.
    mixed_sigs: HashMap<&'p str, Vec<MixedSig>>,
    mixed_ids: HashMap<&'p str, Vec<FuncId>>,
    /// Each mixed reading's float mask and kinds, by id.
    mixed_defs: HashMap<FuncId, (u16, Vec<NumKind>, NumKind)>,
    /// The capture-taking tail loops ([`tail_loop_captures`]): the globals each reads.
    cap_loops: HashMap<&'p str, Vec<&'p str>>,
    bodies: HashMap<FuncId, FnBody>,
    /// The functions generated so far: defined, or on their way to the background compiler.
    emitted: HashSet<FuncId>,
    ctx: cranelift_codegen::Context,
    bctx: FunctionBuilderContext,
    /// While a unit is gathered for the background compiler: its functions' IR, in order.
    deferred: Option<Vec<(FuncId, cranelift_codegen::ir::Function)>>,
    /// A function that generated code calls could not be generated, so nothing may be
    /// finalized again: its relocation would have nothing to point at.
    broken: bool,
    /// Something was defined since the last finalize.
    fresh: bool,
}

impl<'p> Compiler<'p> {
    /// A compiler for `program`, with every function that has a specialization declared (so
    /// that anything can call it), or `None` where Cranelift cannot be set up.
    fn new(program: &'p [Stmt], sites: Sites<'p>) -> Option<Compiler<'p>> {
        let funcs: Vec<FnDef<'p>> = fn_defs(program);
        let Some((mut module, isa)) = make_module() else {
            crate::jit::note_setup_failed();
            return None;
        };
        let host = HostFns::declare(&mut module)?;
        // Only the i64 specialization is type-safe: with all-`Int` args every op (and
        // returning a param) yields `Int`, exactly matching the interpreter. The f64
        // specialization always returns `Float`, but a float-arg function can still
        // produce an `Int` (a literal, or an Int-only subexpression) — so f64 codegen
        // would diverge from the interpreter on result type. Float functions run on
        // the VM instead (correct, and they're not hot after recursion is excluded).
        let kind = NumKind::Int;
        let int_eligible = eligible_set(&funcs, kind);
        // Tail-self-recursive members of `int_eligible` compile as native loops (their
        // recursion exclusion is lifted in `eligible_set` via this same pure predicate).
        let tail_loop = tail_loopable_set(&funcs);
        // All user-function names — so the f64 kernel's inline builtins (`sqrt`/`abs`/`min`/
        // `max`) are recognized only when not shadowed by a user function of the same name.
        let user_fns: HashSet<&str> = funcs.iter().map(|f| f.name).collect();
        let mut bodies = HashMap::new();
        // Eligible user functions, declared first so kernels and other functions can call them.
        let mut fn_ids: HashMap<&str, FuncId> = HashMap::new();
        for (i, f) in funcs.iter().enumerate() {
            if int_eligible.contains(f.name) {
                let mut sig = module.make_signature();
                // The target's C convention, to match the `extern "C"` transmute (`c_abi`).
                sig.call_conv = c_abi(&module);
                for _ in f.params {
                    sig.params.push(AbiParam::new(kind.cl_type()));
                }
                sig.returns.push(AbiParam::new(kind.cl_type()));
                let id = module
                    .declare_function(&format!("{}${}", f.name, kind.suffix()), Linkage::Local, &sig)
                    .ok()?;
                fn_ids.insert(f.name, id);
                bodies.insert(id, FnBody::Int(i));
            }
        }
        // TAIL LOOPS THAT READ A GLOBAL. `value_eligible`'s `Ident` arm admits only
        // parameters, so one global read anywhere in a tail-recursive function dropped the
        // whole loop to the bytecode VM — measured at 10M iterations, 0.01s compiled against
        // 0.80s interpreted. These compile with the globals appended as trailing `i64`
        // parameters, which the VM reads and marshals at dispatch.
        //
        // Like the MIXED specializations below, they are dispatched ONLY from the VM's
        // `CallFn`: they live outside `fn_ids` / `int_eligible`, so no kernel and no other
        // native can call them with the wrong signature, and `int_eligible_fns` — the
        // bytecode compiler's view of what a kernel may call — is untouched.
        let cap_loops: HashMap<&str, Vec<&str>> = tail_loop_captures(&funcs, &int_eligible, kind).into_iter().collect();

        // MIXED (per-parameter Int/Float, from explicit annotations) tail-loop
        // specializations — the mandelbrot-class scalar loops whose state is f64 but whose
        // counter/result is i64, dispatched ONLY from the VM's `CallFn` (never from kernels
        // or other natives, so they live outside `fn_ids` / `int_eligible` and cannot
        // interfere with any existing path). The external signature is uniformly all-`i64`
        // (bits ABI — see [`MixedFn`]); the prologue bitcasts Float params, the epilogue
        // bitcasts a Float result. A function can hold more than one READING (see
        // `mixed_fn_readings`); both maps list them in the same order, so a reading's index
        // is its key in each.
        let mut mixed_sigs: HashMap<&str, Vec<MixedSig>> = HashMap::new();
        let mut mixed_ids: HashMap<&str, Vec<FuncId>> = HashMap::new();
        let mut mixed_defs = HashMap::new();
        // The same signatures in the OWNED, name-keyed shape the map analyses take — the twin
        // of what the bytecode compiler computed via `mixed_fn_sigs`, so compile gate and
        // build gate are reading one table.
        let msig_table: MixedSigTable = mixed_fn_sigs(program);
        // Eligibility + declaration, in program order. Each accepted function's signature
        // enters `mixed_sigs` immediately, so a LATER mixed body may call an EARLIER one
        // (`fn escape(px: Int, py: Int) = step(…)` — the define-before-use rule guarantees
        // callees precede callers). Recursive functions qualify only in the tail-loopable
        // shape; non-recursive ones compile straight-line with the same walker/codegen.
        let recursive = recursive_funcs(&funcs);
        for (i, f) in funcs.iter().enumerate() {
            let readings = mixed_fn_readings(f, &tail_loop, &recursive, &int_eligible, &mixed_sigs, &user_fns);
            let mut fsigs: Vec<MixedSig> = Vec::with_capacity(readings.len());
            let mut fids: Vec<FuncId> = Vec::with_capacity(readings.len());
            for (r, (mask, param_kinds, ret_kind)) in readings.into_iter().enumerate() {
                // A body whose every path re-loops never returns; `Int` is a placeholder.
                let ret_kind = ret_kind.unwrap_or(NumKind::Int);
                // arity user slots + the trailing poison-pointer slot (see [`MixedFn`]).
                let n_slots = f.params.len() + 1;
                let mut sig = module.make_signature();
                sig.call_conv = c_abi(&module);
                for _ in 0..n_slots {
                    sig.params.push(AbiParam::new(I64));
                }
                sig.returns.push(AbiParam::new(I64));
                let Ok(id) = module.declare_function(&format!("{}$mixed{r}", f.name), Linkage::Local, &sig)
                else {
                    break;
                };
                fsigs.push(MixedSig { params: param_kinds.clone(), ret: ret_kind });
                fids.push(id);
                bodies.insert(id, FnBody::Mixed(i));
                mixed_defs.insert(id, (mask, param_kinds, ret_kind));
            }
            if !fsigs.is_empty() {
                mixed_sigs.insert(f.name, fsigs);
                mixed_ids.insert(f.name, fids);
            }
        }
        let ctx = module.make_context();
        Some(Compiler {
            funcs,
            sites,
            module,
            isa,
            host,
            int_eligible,
            tail_loop,
            user_fns,
            msig_table,
            fn_ids,
            mixed_sigs,
            mixed_ids,
            mixed_defs,
            cap_loops,
            bodies,
            emitted: HashSet::new(),
            ctx,
            bctx: FunctionBuilderContext::new(),
            deferred: None,
            broken: false,
            fresh: false,
        })
    }

    /// Define the function whose IR is in the context as `id` — in place, or gathered for the
    /// background compiler — and then generate whatever it calls that is not generated yet.
    /// False only when `id` itself was refused, which leaves nothing referring to it; a callee
    /// that fails marks the compiler broken.
    fn commit(&mut self, id: FuncId) -> bool {
        let callees: Vec<FuncId> = self
            .ctx
            .func
            .params
            .user_named_funcs()
            .values()
            .filter(|n| n.namespace == 0)
            .map(|n| FuncId::from_u32(n.index))
            .filter(|c| self.bodies.contains_key(c))
            .collect();
        let defined = match &mut self.deferred {
            Some(batch) => {
                let func = std::mem::replace(&mut self.ctx.func, cranelift_codegen::ir::Function::new());
                batch.push((id, func));
                true
            }
            None => self.module.define_function(id, &mut self.ctx).is_ok(),
        };
        self.fresh |= defined && self.deferred.is_none();
        self.module.clear_context(&mut self.ctx);
        if !defined {
            return false;
        }
        self.emitted.insert(id);
        for c in callees {
            if !self.emitted.contains(&c) && !self.body(c) {
                self.broken = true;
            }
        }
        true
    }

    /// Generate and commit the body of the declared function `id`.
    fn body(&mut self, id: FuncId) -> bool {
        match self.bodies.get(&id).copied() {
            Some(FnBody::Int(i)) => {
                self.gen_int(i);
                self.commit(id)
            }
            Some(FnBody::Mixed(i)) => {
                self.gen_mixed(i, id);
                self.commit(id)
            }
            None => false,
        }
    }

    /// The `i64` specialization of `funcs[i]`, into the context.
    fn gen_int(&mut self, i: usize) {
        let kind = NumKind::Int;
        let Compiler { funcs, module, ctx, bctx, fn_ids, tail_loop, .. } = self;
        let f = &funcs[i];
        ctx.func.signature.call_conv = c_abi(module);
        for _ in f.params {
            ctx.func.signature.params.push(AbiParam::new(kind.cl_type()));
        }
        ctx.func.signature.returns.push(AbiParam::new(kind.cl_type()));

        let mut builder = FunctionBuilder::new(&mut ctx.func, bctx);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        builder.seal_block(entry);

        let mut vars: HashMap<&str, Variable> = HashMap::new();
        for (i, (pname, _)) in f.params.iter().enumerate() {
            let pv = builder.block_params(entry)[i];
            let var = builder.declare_var(kind.cl_type());
            builder.def_var(var, pv);
            vars.insert(pname.as_str(), var);
        }

        if tail_loop.contains(f.name) {
            // Tail-self-recursive: lower as a native LOOP. Every tail self-call
            // rebinds the parameter Variables and jumps back to `hdr` — no native
            // stack growth, exactly the VM's `TailCallFn` frame reuse. `hdr` stays
            // unsealed until the body is generated (back-edges pending); Cranelift's
            // seal-late Variable mechanism builds the loop phis.
            let param_vars: Vec<Variable> = f.params.iter().map(|(p, _)| vars[p.as_str()]).collect();
            let hdr = builder.create_block();
            let exit = builder.create_block();
            let ret = builder.declare_var(kind.cl_type());
            // Dominating default so `exit`'s `use_var` is defined even for a body
            // whose every path re-loops (`fn f(n) = f(n)` — which then spins exactly
            // like the VM's TailCallFn would; this value is never read).
            let zero = builder.ins().iconst(I64, 0);
            builder.def_var(ret, zero);
            builder.ins().jump(hdr, &[]);
            builder.switch_to_block(hdr);
            let tl = TailLoop { self_name: f.name, params: &param_vars, hdr, exit, ret };
            gen_tail(&mut builder, f.body, &mut vars, fn_ids, module, kind, &tl);
            builder.seal_block(hdr);
            builder.switch_to_block(exit);
            builder.seal_block(exit);
            let rv = builder.use_var(ret);
            builder.ins().return_(&[rv]);
        } else {
            let ret = gen_value(&mut builder, f.body, &mut vars, fn_ids, module, kind);
            builder.ins().return_(&[ret]);
        }
        builder.finalize(module.target_config());
    }

    /// The capture-taking tail loop of `funcs[i]`, declared, generated and committed.
    fn gen_cap(&mut self, i: usize, caps: &[&'p str]) -> Option<FuncId> {
        let kind = NumKind::Int;
        let Compiler { funcs, module, ctx, bctx, fn_ids, .. } = self;
        let f = &funcs[i];
        let nparams = f.params.len();
        let total = nparams + caps.len();
        let mut sig = module.make_signature();
        sig.call_conv = c_abi(module);
        for _ in 0..total {
            sig.params.push(AbiParam::new(kind.cl_type()));
        }
        sig.returns.push(AbiParam::new(kind.cl_type()));
        let id = module.declare_function(&format!("{}$caploop", f.name), Linkage::Local, &sig).ok()?;

        ctx.func.signature = sig;
        let mut builder = FunctionBuilder::new(&mut ctx.func, bctx);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        builder.seal_block(entry);

        // Parameters first, then the captures — the order `tail_loop_captures`
        // returned them in, which is the order the VM marshals.
        let mut vars: HashMap<&str, Variable> = HashMap::new();
        let mut param_vars: Vec<Variable> = Vec::with_capacity(nparams);
        for j in 0..total {
            let pv = builder.block_params(entry)[j];
            let var = builder.declare_var(kind.cl_type());
            builder.def_var(var, pv);
            let name: &str = if j < nparams { f.params[j].0.as_str() } else { caps[j - nparams] };
            vars.insert(name, var);
            if j < nparams {
                param_vars.push(var);
            }
        }

        let hdr = builder.create_block();
        let exit = builder.create_block();
        let ret = builder.declare_var(kind.cl_type());
        let zero = builder.ins().iconst(I64, 0);
        builder.def_var(ret, zero);
        builder.ins().jump(hdr, &[]);
        builder.switch_to_block(hdr);
        // `params` is the REAL parameters only. `gen_tail`'s back-edge zips the
        // self-call's arguments against this slice, so the trailing capture
        // variables are never rebound — which is exactly right: a global cannot
        // change while native code is running, so a capture is loop-invariant.
        let tl = TailLoop { self_name: f.name, params: &param_vars, hdr, exit, ret };
        gen_tail(&mut builder, f.body, &mut vars, fn_ids, module, kind, &tl);
        builder.seal_block(hdr);
        builder.switch_to_block(exit);
        builder.seal_block(exit);
        let rv = builder.use_var(ret);
        builder.ins().return_(&[rv]);
        builder.finalize(module.target_config());
        self.commit(id).then_some(id)
    }

    /// The mixed reading `id` of `funcs[i]`, into the context.
    fn gen_mixed(&mut self, i: usize, id: FuncId) {
        let Compiler { funcs, module, ctx, bctx, mixed_sigs, mixed_ids, mixed_defs, host, .. } = self;
        let f = &funcs[i];
        let (_, param_kinds, ret_kind) = &mixed_defs[&id];
        let ret_kind = *ret_kind;
        let n_slots = f.params.len() + 1;
        ctx.func.signature.call_conv = c_abi(module);
        for _ in 0..n_slots {
            ctx.func.signature.params.push(AbiParam::new(I64));
        }
        ctx.func.signature.returns.push(AbiParam::new(I64));

        let mut builder = FunctionBuilder::new(&mut ctx.func, bctx);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        builder.seal_block(entry);

        // Params: raw i64 slots; Float ones are bitcast back to f64 (pure bit move).
        let mut vars: HashMap<&str, Variable> = HashMap::new();
        let mut env: HashMap<&str, NumKind> = HashMap::new();
        let mut param_vars: Vec<Variable> = Vec::with_capacity(f.params.len());
        for (j, (pname, _)) in f.params.iter().enumerate() {
            let raw = builder.block_params(entry)[j];
            let k = param_kinds[j];
            let var = builder.declare_var(k.cl_type());
            let val = match k {
                NumKind::Int => raw,
                NumKind::Float => builder.ins().bitcast(F64, MemFlagsData::new(), raw),
            };
            builder.def_var(var, val);
            vars.insert(pname.as_str(), var);
            env.insert(pname.as_str(), k);
            param_vars.push(var);
        }

        // Same loop skeleton as the i64 tail branch (see `gen_tail`): unsealed
        // header, dominating ret default, back-edges rebind the param Variables.
        // Plus the poison machinery: the trailing param is the `*mut i8` poison
        // pointer; every float comparison bails to `poison_blk` on an unordered
        // (NaN) operand, which stores 1 and returns — the VM then discards the
        // result and re-runs on bytecode, raising the interpreter's exact error.
        let poison_ptr = builder.block_params(entry)[f.params.len()];
        let hdr = builder.create_block();
        let exit = builder.create_block();
        let poison_blk = builder.create_block();
        let ret = builder.declare_var(ret_kind.cl_type());
        let zero = match ret_kind {
            NumKind::Int => builder.ins().iconst(I64, 0),
            NumKind::Float => builder.ins().f64const(0.0),
        };
        builder.def_var(ret, zero);
        builder.ins().jump(hdr, &[]);
        builder.switch_to_block(hdr);
        let tl = MixedTail {
            self_name: f.name,
            params: &param_vars,
            param_kinds,
            hdr,
            exit,
            ret,
            poison_blk,
            poison_ptr,
            sigs: mixed_sigs,
            ids: mixed_ids,
            host,
        };
        gen_tail_mixed(&mut builder, f.body, &mut vars, &mut env, module, &tl);
        builder.seal_block(hdr);
        // poison_blk: unreachable when the body has no float comparisons — filled
        // regardless (Cranelift accepts filled unreachable blocks, as with the
        // all-paths-loop exit in the i64 tail branch).
        builder.switch_to_block(poison_blk);
        builder.seal_block(poison_blk);
        let one8 = builder.ins().iconst(I8, 1);
        builder.ins().store(MemFlagsData::trusted(), one8, poison_ptr, 0);
        let z64 = builder.ins().iconst(I64, 0);
        builder.ins().return_(&[z64]);
        builder.switch_to_block(exit);
        builder.seal_block(exit);
        let rv = builder.use_var(ret);
        let out = match ret_kind {
            NumKind::Int => rv,
            NumKind::Float => builder.ins().bitcast(I64, MemFlagsData::new(), rv),
        };
        builder.ins().return_(&[out]);
        builder.finalize(module.target_config());
    }

    /// Compile the units of the user function `name` that are not generated yet: its `i64`
    /// specialization, its capture-taking tail loop, its mixed readings.
    fn function(&mut self, name: &str) -> FnUnits<'p> {
        let mut u = FnUnits::default();
        let Some(i) = self.funcs.iter().rposition(|f| f.name == name) else {
            return u;
        };
        let name = self.funcs[i].name;
        if let Some(&id) = self.fn_ids.get(name)
            && (self.emitted.contains(&id) || self.body(id))
        {
            u.i64 = Some(id);
        }
        if let Some(caps) = self.cap_loops.get(name).cloned()
            && let Some(id) = self.gen_cap(i, &caps)
        {
            u.cap = Some((id, caps));
        }
        for id in self.mixed_ids.get(name).cloned().unwrap_or_default() {
            if self.emitted.contains(&id) || self.body(id) {
                let (mask, _, ret) = &self.mixed_defs[&id];
                u.mixed.push((id, *mask, *ret == NumKind::Float));
            }
        }
        u
    }

    /// Compile specialization `spec` of site `i`, or `None` where it does not apply.
    fn site(&mut self, spec: Spec, i: usize) -> Option<FuncId> {
        let id = match spec {
            Spec::Reduce => self.reduce_site(i),
            Spec::Scan => self.scan_site(i),
            Spec::Fused | Spec::FusedIsrc => self.fused_site(i, spec == Spec::FusedIsrc),
            _ => self.array_site(spec, i),
        };
        // A unit that failed half-way leaves its IR behind; the next one starts clean.
        if id.is_none() {
            self.module.clear_context(&mut self.ctx);
        }
        id
    }

    /// A `reduce` loop, as a native `fn(i64,i64,i64)->i64`. Eligibility is re-checked
    /// defensively: a site that is not compilable keeps running the bytecode loop.
    fn reduce_site(&mut self, i: usize) -> Option<FuncId> {
        let rl = &self.sites.reduce_loops[i];
        if !reduce_bodies_eligible(rl, &self.int_eligible, &self.user_fns, &self.msig_table) {
            return None;
        }
        // Both shapes take 3 params (start, end, and `init` for a scalar acc or an
        // `acc_ptr` for a tuple acc); a scalar returns the accumulator, a tuple writes
        // its slots back through the pointer (no return). A **scalar f64** reduce takes
        // its `init` and returns its result as `f64` (the i64 counter is still i64).
        let float = rl.bodies.len() == 1 && rl.float;
        let mut sig = self.module.make_signature();
        sig.call_conv = c_abi(&self.module);
        sig.params.push(AbiParam::new(I64)); // start
        sig.params.push(AbiParam::new(I64)); // end
        sig.params.push(AbiParam::new(if float { F64 } else { I64 })); // init (f64) / acc_ptr
        if rl.bodies.len() == 1 {
            sig.returns.push(AbiParam::new(if float { F64 } else { I64 }));
        }
        let id = self.module.declare_function(&format!("reduce${i}"), Linkage::Local, &sig).ok()?;
        let Compiler { module, ctx, bctx, fn_ids, msig_table, mixed_ids, host, .. } = self;
        let mixed_tables = MixedTables { sigs: msig_table, ids: mixed_ids };
        define_reduce_loop(module, ctx, bctx, rl, fn_ids, &mixed_tables, host)?;
        self.commit(id).then_some(id)
    }

    /// A `scan` (prefix-fold) loop — a SERIAL kernel (see `define_scan_loop`). Same defensive
    /// re-check discipline as the reduce loops: re-derive the capture list from the body with
    /// the SAME collector the compiler used and require it to reproduce the stored one
    /// exactly, so codegen's `caps[i]` and the VM's push order cannot drift.
    fn scan_site(&mut self, i: usize) -> Option<FuncId> {
        let rl = &self.sites.scan_loops[i];
        let ok = rl.bodies.len() == 1
            && !rl.float
            && rl.index_bounds.is_empty()
            && rl.captures.iter().all(|c| c.kind == CaptureKind::Scalar)
            && reduce_loop_captures(&rl.bodies[0], &rl.pa, &rl.pb, &self.int_eligible)
                .is_some_and(|(caps, bnds, _)| caps == rl.captures && bnds.is_empty());
        if !ok {
            return None;
        }
        let mut sig = self.module.make_signature();
        sig.call_conv = c_abi(&self.module);
        for _ in 0..5 {
            sig.params.push(AbiParam::new(I64)); // start, end, init, dst, caps
        }
        let id = self.module.declare_function(&format!("scan${i}"), Linkage::Local, &sig).ok()?;
        let Compiler { module, ctx, bctx, fn_ids, .. } = self;
        define_scan_loop(module, ctx, bctx, rl, fn_ids)?;
        self.commit(id).then_some(id)
    }

    /// A fuseable pipeline. `int_src` builds the Int-SOURCE twin of a scalar f64 fold — the
    /// same `(src, len, init) -> f64` signature over i64 elements — and declines every other
    /// shape.
    fn fused_site(&mut self, i: usize, int_src: bool) -> Option<FuncId> {
        let k = &self.sites.fused_kernels[i];
        if !fusion_eligible(k, &self.int_eligible, &self.user_fns) {
            return None;
        }
        // A scalar **float** reduce takes its `init` as `f64` (param 2) and returns `f64`;
        // everything else is `i64`. A tuple reduce writes its slots through `acc_ptr` (no
        // return) — see `define_fused_kernel`.
        let float_reduce = matches!(&k.sink,
            crate::bytecode::FusionSink::Reduce { bodies, float: true, .. } if bodies.len() == 1);
        let tuple_reduce = matches!(&k.sink,
            crate::bytecode::FusionSink::Reduce { bodies, .. } if bodies.len() > 1);
        // The Int-source twin exists only for a scalar f64 fold over an array with no stages
        // (the shape the `enough` gate admits), and only when the body types with the
        // element an Int — `acc + x`, `acc + x * 0.5`, `acc + to_float(x)`. Re-derived here
        // from the stored body, the same drift guard every other twin build has.
        if int_src {
            let ok = float_reduce
                && !k.source_is_range
                && k.stages.is_empty()
                && match &k.sink {
                    crate::bytecode::FusionSink::Reduce { pa, pb, bodies, .. } => {
                        let mut binders: HashMap<&str, NumKind> = HashMap::new();
                        binders.insert(pa.as_str(), NumKind::Float);
                        binders.insert(pb.as_str(), NumKind::Int);
                        infer_f64_typed(&bodies[0], &binders, &self.user_fns) == Some(NumKind::Float)
                    }
                    _ => false,
                };
            if !ok {
                return None;
            }
        }
        let mut sig = self.module.make_signature();
        sig.call_conv = c_abi(&self.module);
        sig.params.push(AbiParam::new(I64)); // src pointer / range start
        sig.params.push(AbiParam::new(I64)); // length / range end
        sig.params.push(AbiParam::new(if float_reduce { F64 } else { I64 })); // init (f64 for a float reduce)
        if !tuple_reduce {
            sig.returns.push(AbiParam::new(if float_reduce { F64 } else { I64 }));
        }
        let tag = if int_src { "fusedi" } else { "fused" };
        let id = self.module.declare_function(&format!("{tag}${i}"), Linkage::Local, &sig).ok()?;
        let Compiler { module, ctx, bctx, fn_ids, host, .. } = self;
        define_fused_kernel(module, ctx, bctx, k, fn_ids, host, int_src)?;
        self.commit(id).then_some(id)
    }

    /// A `map`, `filter` or search specialization of a site. Eligibility per kind: filter
    /// (Int comparison), mixed map (Int source, float body — `mixed_map_eligible`), Float map
    /// (the safe `+ - *` subset over a Floats source — `map_kernel_captures_f64`), or Int map
    /// (capture-aware, body re-checked so a captured-var body compiles).
    fn array_site(&mut self, spec: Spec, i: usize) -> Option<FuncId> {
        let (tag, shape, elem_kind, mixed_root, value_scalars, float_caps) = array_spec(spec);
        let k = match shape {
            KernelShape::Map => &self.sites.map_kernels[i],
            KernelShape::Filter => &self.sites.filter_kernels[i],
            KernelShape::Search => &self.sites.search_kernels[i],
        };
        let eligible = &self.int_eligible;
        let user_fns = &self.user_fns;
        let msigs = &self.msig_table;
        // A search is a predicate kernel: admitted by the filter analyses, and returning an i64
        // (the found index) as the filter returns its kept count — the same 4 × i64 signature.
        let is_filter = matches!(shape, KernelShape::Filter | KernelShape::Search);
        // An INDEXED body (`a[it]`) is admitted by the i64 path (caps marshaled from `Ints`
        // arrays) and by the MIXED path (caps marshaled from `Floats` arrays, F64 loads,
        // f64 result) — each specialization re-derives the capture list from the body and
        // must reproduce the stored one exactly, so codegen's `caps[j]` and the VM's load
        // order cannot drift. The f64-SOURCE map and filter still decline indexed bodies:
        // their source is a data array, i.e. an element-value binder — the gather shape
        // whose bounds are undischargeable (see `ArrayKernel::index_bounds`) — and that is
        // permanent, not a v1 gap.
        let indexed = !k.index_bounds.is_empty();
        let ok = if is_filter && float_caps {
            false
        } else if is_filter {
            // Two filter specializations from the same stored kernel, like "map"/"mapf":
            // the i64 pass re-checks under the Int comparison subset, the f64 pass under
            // the `F64Proof` one. Each requires its re-derived capture list to equal the
            // stored one, so codegen's `caps[j]` and the VM's marshal order cannot drift.
            !indexed
                && if matches!(elem_kind, NumKind::Float) {
                    filter_kernel_eligible_f64(&k.body, &k.binder, user_fns).is_some_and(|c| c == k.captures)
                } else {
                    filter_kernel_eligible(&k.body, &k.binder, eligible).is_some_and(|c| c == k.captures)
                }
        } else if mixed_root.is_some() && float_caps {
            // FLOAT-PROVEN captures (`float_caps_map_eligible`), either source, either root:
            // unindexed, `raises` re-derived, the capture list matching the stored one by
            // names and order (the kinds are a loading decision, as for "mapmv").
            !indexed
                && body_raises(&k.body, user_fns, msigs) == k.raises
                && float_caps_map_eligible(&k.body, &k.binder, elem_kind, eligible, user_fns, msigs).is_some_and(
                    |(c, root)| {
                        Some(root) == mixed_root
                            && c.len() == k.captures.len()
                            && c.iter().zip(&k.captures).all(|(a, b)| a.name == b.name)
                    },
                )
        } else if mixed_root.is_some() && matches!(elem_kind, NumKind::Float) {
            // The FLOATS-source typed map (`float_source_map_eligible`): the mixed family's
            // per-node typing with the element a Float, so `to_int(it)`, `it / 2.0`,
            // `floor(it)` over a `Floats` array reach native code. Unindexed only: an
            // element-value binder cannot discharge a gather's bounds. The root must be the
            // one THIS pass builds (Float writes `f64`, Int writes `i64`), `raises` is
            // re-derived, and the capture list must reproduce the stored one — by kind for the
            // Int-proven build, by names and order for the value-scalar one (its kinds are a
            // loading decision, as "mapmv"'s are).
            !indexed
                && body_raises(&k.body, user_fns, msigs) == k.raises
                && if value_scalars {
                    float_source_map_value_scalar_eligible(&k.body, &k.binder, eligible, user_fns, msigs)
                        .is_some_and(|(c, root)| {
                            Some(root) == mixed_root
                                && c.len() == k.captures.len()
                                && c.iter().zip(&k.captures).all(|(a, b)| a.name == b.name)
                        })
                } else {
                    float_source_map_eligible(&k.body, &k.binder, eligible, user_fns, msigs)
                        .is_some_and(|(c, root)| Some(root) == mixed_root && c == k.captures)
                }
        } else if mixed_root.is_some() && value_scalars {
            // The value-scalar variant, Float root ("mapmv") or Int root ("mapmiv"): unindexed
            // only, and the `MixT` analysis must admit the body (each capture used only where
            // a genuine float promotes it) with the root THIS pass builds. Compared by NAMES
            // AND ORDER against the stored list — the stored kinds are the plain analysis's
            // `Scalar`s, while this specialization's are `ScalarValue`; the kinds are a
            // per-specialization loading decision, not an identity.
            !indexed
                && body_raises(&k.body, user_fns, msigs) == k.raises
                && mixed_map_value_scalar_eligible(&k.body, &k.binder, eligible, user_fns, msigs).is_some_and(
                    |(c, root)| {
                        Some(root) == mixed_root
                            && c.len() == k.captures.len()
                            && c.iter().zip(&k.captures).all(|(a, b)| a.name == b.name)
                    },
                )
        } else if mixed_root == Some(NumKind::Float) {
            // `raises` decides the built SIGNATURE (poison out-param or not), so it gets the
            // same drift guard as the capture list: re-derive from the body and require the
            // stored flag to match, or the VM would call a 5-param kernel through a 4-param
            // wrapper.
            body_raises(&k.body, user_fns, msigs) == k.raises
                && if indexed {
                    // Synthetic `$aff*` naming is a deterministic function of the body (dedup
                    // by printed form), so the re-derived capture list — `$aff` slots included
                    // — must equal the stored one exactly or the build declines.
                    mixed_map_captures_indexed(&k.body, &k.binder, eligible, user_fns, msigs)
                        .is_some_and(|(c, bnd, _)| c == k.captures && bnd == k.index_bounds)
                } else {
                    // Same drift guard as the indexed arms: re-derive the capture list and
                    // require it to equal the stored one, so codegen's `caps[j]` and the VM's
                    // marshal order cannot disagree.
                    mixed_map_eligible(&k.body, &k.binder, eligible, user_fns, msigs).is_some_and(|c| c == k.captures)
                }
        } else if mixed_root == Some(NumKind::Int) {
            // The Int-ROOTED mixed map (i64 out through Float intermediates). The extra
            // `map_kernel_captures(..).is_none()` leg keeps it from double-compiling bodies
            // the plain i64 kernel already covers — an i64-closed body is trivially also
            // Int-rooted-mixed-eligible, and the i64 specialization wins at dispatch, so a
            // second kernel for it would be pure waste. No indexed form yet: an indexed
            // Int-rooted body has shown up in no probe, and its bounds discharge would be
            // unexercised safety code.
            !indexed
                && body_raises(&k.body, user_fns, msigs) == k.raises
                && mixed_map_int_root_eligible(&k.body, &k.binder, eligible, user_fns, msigs)
                    .is_some_and(|c| c == k.captures)
                && map_kernel_captures(&k.body, &k.binder, eligible).is_none()
        } else if matches!(elem_kind, NumKind::Float) {
            !indexed && map_kernel_captures_f64(&k.body, &k.binder, user_fns).is_some()
        } else if indexed {
            // Re-derive from the body and require the SAME capture list the compiler stored,
            // so codegen's `caps[j]` and the VM's load order cannot drift apart.
            map_kernel_captures_indexed(&k.body, &k.binder, eligible)
                .is_some_and(|(c, bnd, _)| c == k.captures && bnd == k.index_bounds)
        } else {
            map_kernel_captures(&k.body, &k.binder, eligible).is_some()
        };
        if !ok {
            return None;
        }
        let mut sig = self.module.make_signature();
        sig.call_conv = c_abi(&self.module);
        for _ in 0..3 {
            sig.params.push(AbiParam::new(I64)); // src, dst, len (pointers + length: i64)
        }
        // The caps pointer is the 4th param for BOTH shapes, matching what
        // `define_array_kernel` actually builds.
        sig.params.push(AbiParam::new(I64)); // caps ptr (loop-invariant captures)
        if mixed_root.is_some() && k.raises {
            sig.params.push(AbiParam::new(I64)); // poison out-cell ptr (raising rounders)
        }
        if is_filter {
            sig.returns.push(AbiParam::new(I64)); // kept count
        }
        let id = self.module.declare_function(&format!("{tag}${i}"), Linkage::Local, &sig).ok()?;
        let Compiler { module, ctx, bctx, fn_ids, msig_table, mixed_ids, host, .. } = self;
        define_array_kernel(
            module, ctx, bctx, k, shape, fn_ids, elem_kind, mixed_root, value_scalars, float_caps, msig_table,
            mixed_ids, host,
        )?;
        self.commit(id).then_some(id)
    }

    /// Relocate what was defined since the last finalize, and turn its pages from read-write
    /// to read-execute. The only way this fails is the operating system refusing that last
    /// step (a hardened-runtime macOS app without an entitlement for it, SELinux `execmem`, a
    /// Windows process that prohibits dynamic code). That is the system's decision and Helix
    /// does not work around it: no native code, the VM runs everything, and `jit-explain`
    /// says why.
    fn finalize(&mut self) -> bool {
        if self.broken {
            return false;
        }
        if !std::mem::take(&mut self.fresh) {
            return true;
        }
        if self.module.finalize_definitions().is_err() {
            crate::jit::note_os_refused_executable_memory();
            self.broken = true;
            return false;
        }
        true
    }

    /// Copy in a function the background compiler finished.
    fn define_compiled(&mut self, f: &Compiled) -> bool {
        let ok = self.module.define_function_bytes(f.id, f.align, &f.bytes, &f.relocs).is_ok();
        self.fresh |= ok;
        ok
    }

    fn ptr(&self, id: FuncId) -> *const u8 {
        self.module.get_finalized_function(id)
    }

    /// A function's entry once its units are finalized.
    fn native_fn(&self, u: &FnUnits, arity: usize) -> NativeFn {
        let mut nf = NativeFn::none(arity as u32);
        nf.i64_ptr = u.i64.map(|id| self.ptr(id));
        // Readings arrive in table order; a slot past the last one cannot occur (see
        // `mixed_fn_readings`, which yields at most `MAX_MIXED_READINGS`).
        for (slot, &(id, float_mask, ret_float)) in nf.mixed.iter_mut().zip(&u.mixed) {
            *slot = Some(MixedFn { ptr: self.ptr(id), float_mask, ret_float });
        }
        nf
    }

    /// Record a finalized function's entries in `tables`.
    fn install_fn(&self, tables: &Tables, name: &str, u: &FnUnits) {
        let Some(f) = self.funcs.iter().rev().find(|f| f.name == name) else {
            return;
        };
        let arity = f.params.len();
        let nf = self.native_fn(u, arity);
        let mut fns = tables.fns.borrow_mut();
        if nf.is_empty() {
            fns.remove(name);
        } else {
            fns.insert(name.to_string(), nf);
        }
        if let Some((id, caps)) = &u.cap {
            tables
                .cap_fns
                .borrow_mut()
                .insert(name.to_string(), (self.ptr(*id), caps.iter().map(|c| c.to_string()).collect(), arity));
        }
    }
}

/// The top-level functions of `program`, in program order.
fn fn_defs(program: &[Stmt]) -> Vec<FnDef<'_>> {
    program
        .iter()
        .filter_map(|s| match s {
            Stmt::Func { name, params, body, .. } => Some(FnDef { name, params, body }),
            _ => None,
        })
        .collect()
}

/// Compile every eligible numeric function — and every JIT-eligible kernel site the
/// compiler flagged — to native code before the program runs, or `None` if nothing
/// compiled (so the caller skips the JIT). `jit-explain` reports from this, and the tests
/// hold the lazy JIT ([`lazy`]) to it.
pub fn build<'p>(
    program: &[Stmt],
    reduce_loops: &[crate::bytecode::ReduceLoop],
    map_kernels: &[crate::bytecode::ArrayKernel],
    filter_kernels: &[crate::bytecode::ArrayKernel],
    search_kernels: &[crate::bytecode::ArrayKernel],
    fused_kernels: &[crate::bytecode::FusedKernel],
    scan_loops: &[crate::bytecode::ReduceLoop],
) -> Option<Jit<'p>> {
    // The native call transmutes Cranelift output to `extern "C"`, so native code may
    // exist only on a target where the convention we generate IS that one and the rest
    // of what `crate::jit::target_supported` lists has been established. On every other
    // target, decline to JIT and let the VM run everything — correct, just not native.
    // Likewise where the machine cannot publish code, or once the operating system has
    // refused executable memory in this process (`Backend`): it will refuse again, and
    // compiling first would be work thrown away.
    if crate::jit::backend() != crate::jit::Backend::Ready {
        return None;
    }
    let sites = Sites { reduce_loops, map_kernels, filter_kernels, search_kernels, fused_kernels, scan_loops };
    if !program.iter().any(|s| matches!(s, Stmt::Func { .. })) && sites.is_empty() {
        return None;
    }
    let mut c = Compiler::new(program, sites)?;
    let names: Vec<&str> = c.funcs.iter().map(|f| f.name).collect();
    let mut units: Vec<(&str, FnUnits)> = Vec::new();
    for name in names {
        let u = c.function(name);
        if u.i64.is_some() || u.cap.is_some() || !u.mixed.is_empty() {
            units.push((name, u));
        }
    }
    let ids: Vec<Vec<Option<FuncId>>> = SPECS
        .iter()
        .map(|&spec| (0..site_count(&sites, spec)).map(|i| c.site(spec, i)).collect())
        .collect();
    // An eager build that could not generate everything it declared has nothing it can
    // finalize, as before: a failed definition declined the whole build.
    if c.broken || (units.is_empty() && ids.iter().flatten().all(Option::is_none)) {
        return None;
    }
    if !c.finalize() {
        return None;
    }
    let tables = Tables::new(|s| site_count(&sites, s), Slot::Done(None));
    for (slots, ids) in tables.slots.iter().zip(&ids) {
        for (slot, id) in slots.iter().zip(ids) {
            slot.set(Slot::Done(id.map(|id| c.ptr(id))));
        }
    }
    for (name, u) in &units {
        c.install_fn(&tables, name, u);
    }
    let Compiler { module, .. } = c;
    Some(Jit::new(tables, sites.families(), crate::jit::HOT, crate::jit::Tuning::measured(), Engine::Eager(module)))
}

/// The number of sites a specialization has.
fn site_count(sites: &Sites, spec: Spec) -> usize {
    sites.family(spec.family())
}

/// What owns a program's native code.
pub(crate) enum Engine<'p> {
    /// Everything compiled before the program started; the module only keeps the code alive.
    Eager(#[allow(dead_code)] JITModule),
    /// Compiles as sites and functions get hot (ADR 0090).
    Lazy(std::cell::RefCell<Lazy<'p>>),
}

impl<'p> Engine<'p> {
    /// Settle specialization `spec` of site `i` if it can be: compile it, or hand it to the
    /// background compiler. `inline` compiles it where it is even with the background
    /// compiler, because the execution that asks is long enough to be worth the wait.
    pub(crate) fn ask_site(&self, tables: &Tables, spec: Spec, i: usize, inline: bool) {
        if let Engine::Lazy(l) = self {
            l.borrow_mut().ask_site(tables, spec, i, inline);
        }
    }

    /// Settle the function `name` if it can be; whether it is settled.
    pub(crate) fn ask_fn(&self, tables: &Tables, name: &str) -> bool {
        match self {
            Engine::Lazy(l) => l.borrow_mut().ask_fn(tables, name),
            Engine::Eager(_) => true,
        }
    }
}

/// A unit with the background compiler, in the order it answers.
enum Waiting<'p> {
    Site(Spec, usize, FuncId),
    /// A function, and whether it waits for an answer of its own: one whose units a kernel
    /// handed over already waits only for the units ahead of it.
    Fn(String, FnUnits<'p>, bool),
}

/// The lazy JIT's state (ADR 0090): the program, the compiler once something is hot, and
/// the compiler thread once there is a compiler.
pub(crate) struct Lazy<'p> {
    program: &'p [Stmt],
    sites: Sites<'p>,
    /// The functions with an `i64` or a mixed specialization, as the bytecode compiler
    /// found them.
    int_fns: &'p HashSet<String>,
    mixed_fns: &'p MixedSigTable,
    /// `Some` once decided: at the first compile, from `Tuning::background` or, when that
    /// leaves it open, from whether Helix may use more than one thread.
    background: Option<bool>,
    /// Boxed: made only once something compiles, and the size of a program's JIT until then.
    compiler: Option<Box<Compiler<'p>>>,
    /// Nothing more compiles: Cranelift could not be set up, the compiler broke, or the
    /// operating system refused executable memory.
    dead: bool,
    /// The functions whose bodies call themselves: loops, hot at their first call.
    calls_self: HashSet<&'p str>,
    worker: Option<Worker>,
    waiting: std::collections::VecDeque<Waiting<'p>>,
    /// The functions asked for: false while with the background compiler, true once settled.
    fns: HashMap<String, bool>,
}

impl<'p> Lazy<'p> {
    /// The compiler, made on first use, with whether it compiles in the background and
    /// whether the compiler thread is there. Cranelift's back end runs on that thread in both
    /// modes (at the trigger, the VM waits for it), so a compile's working memory is never the
    /// VM's: the VM's heap is as it would be without the JIT, and so is what its next large
    /// allocation costs.
    fn compiler(&mut self) -> Option<(&mut Compiler<'p>, bool, bool)> {
        if self.dead {
            return None;
        }
        if self.compiler.is_none() {
            match Compiler::new(self.program, self.sites) {
                Some(c) => {
                    // A system that will not start a thread compiles where it is asked.
                    self.worker = Worker::spawn(c.isa.clone());
                    self.compiler = Some(Box::new(c));
                }
                None => self.dead = true,
            }
        }
        let c = self.compiler.as_deref_mut()?;
        let threaded = self.worker.is_some();
        let background = threaded && *self.background.get_or_insert_with(may_use_threads);
        Some((c, background, threaded))
    }

}

/// Whether Helix may use more than one thread: what the size of its thread pool will be, read
/// the way the pool reads it, without building the pool (which starts its threads).
fn may_use_threads() -> bool {
    let set = |v: &str| crate::launch::var(v).and_then(|s| s.trim().parse::<usize>().ok()).filter(|&n| n > 0);
    let n = set("HELIX_THREADS")
        .or_else(|| set("RAYON_NUM_THREADS"))
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from));
    n > 1
}

impl<'p> Lazy<'p> {
    /// Hand a batch to the compiler thread. A batch that cannot be handed over leaves
    /// declared functions without a definition, so nothing compiles after it.
    fn send(&mut self, batch: Vec<(FuncId, cranelift_codegen::ir::Function)>) -> bool {
        let sent = self.worker.as_ref().and_then(|w| w.jobs.as_ref()).is_some_and(|j| j.send(batch).is_ok());
        self.dead |= !sent;
        sent
    }

    /// Install what the compiler thread has finished; with `block`, everything handed to it.
    fn poll(&mut self, tables: &Tables, block: bool) {
        while let Some(front) = self.waiting.front() {
            let ok = if matches!(front, Waiting::Fn(_, _, false)) {
                true
            } else {
                let Some(w) = &self.worker else { return };
                let answer = if block {
                    w.done.recv().ok()
                } else {
                    match w.done.try_recv() {
                        Ok(a) => Some(a),
                        Err(std::sync::mpsc::TryRecvError::Empty) => return,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
                    }
                };
                let Some(c) = self.compiler.as_mut() else { return };
                match answer {
                    Some(Some(done)) => done.iter().all(|f| c.define_compiled(f)),
                    _ => false,
                }
            };
            let unit = self.waiting.pop_front();
            let Some(c) = self.compiler.as_mut() else { return };
            c.broken |= !ok;
            let ok = c.finalize();
            self.dead |= !ok;
            match unit {
                Some(Waiting::Site(spec, i, id)) => {
                    tables.slots[spec as usize][i].set(Slot::Done(ok.then(|| c.ptr(id))));
                }
                Some(Waiting::Fn(name, u, _)) => {
                    if ok {
                        c.install_fn(tables, &name, &u);
                    } else {
                        tables.fns.borrow_mut().remove(&name);
                    }
                    self.fns.insert(name, true);
                }
                None => {}
            }
        }
    }

    fn ask_site(&mut self, tables: &Tables, spec: Spec, i: usize, inline: bool) {
        let slot = &tables.slots[spec as usize][i];
        self.poll(tables, false);
        if slot.get() != Slot::Unasked {
            return;
        }
        // One unit of a site at a time with the background compiler: the VM asks for the
        // next specialization of its cascade only once the one it asked for has answered,
        // so nothing compiles that the site will not use.
        if self.waiting.iter().any(|w| matches!(w, Waiting::Site(s, j, _) if s.family() == spec.family() && *j == i)) {
            return;
        }
        let Some((c, background, threaded)) = self.compiler() else {
            slot.set(Slot::Done(None));
            return;
        };
        if threaded {
            c.deferred = Some(Vec::new());
            let id = c.site(spec, i);
            let batch = c.deferred.take().unwrap_or_default();
            match id {
                Some(id) if self.send(batch) => {
                    self.waiting.push_back(Waiting::Site(spec, i, id));
                    slot.set(Slot::Pending);
                    if !background || inline {
                        self.poll(tables, true);
                    }
                }
                _ => slot.set(Slot::Done(None)),
            }
        } else {
            let id = c.site(spec, i);
            let ok = c.finalize();
            let entry = id.filter(|_| ok).map(|id| c.ptr(id));
            self.dead |= !ok;
            slot.set(Slot::Done(entry));
        }
    }

    /// Whether `name` can compile to anything, before setting up the compiler for it: it
    /// has an `i64` or a mixed specialization, or it is a loop that reads globals.
    fn may_compile(&self, name: &str, calls_self: bool) -> bool {
        if self.int_fns.contains(name) || self.mixed_fns.contains_key(name) {
            return true;
        }
        if !calls_self {
            return false;
        }
        let funcs = fn_defs(self.program);
        let eligible: HashSet<&str> = self.int_fns.iter().map(String::as_str).collect();
        funcs.iter().rev().find(|f| f.name == name).is_some_and(|f| {
            crate::jit::analysis::tail_loop_capture(f, &funcs, &eligible, NumKind::Int, None).is_some()
        })
    }

    fn ask_fn(&mut self, tables: &Tables, name: &str) -> bool {
        self.poll(tables, false);
        if let Some(&settled) = self.fns.get(name) {
            return settled;
        }
        let calls_self = self.calls_self.contains(name);
        let could = self.compiler.is_some() || self.may_compile(name, calls_self);
        let idle = self.waiting.is_empty();
        let Some((c, background, threaded)) = (if could { self.compiler() } else { None }) else {
            tables.fns.borrow_mut().remove(name);
            self.fns.insert(name.to_string(), true);
            return true;
        };
        if threaded {
            c.deferred = Some(Vec::new());
            let u = c.function(name);
            let batch = c.deferred.take().unwrap_or_default();
            if batch.is_empty() && idle {
                // Nothing new to compile: what it has is finalized already (a kernel called it).
                let ok = c.finalize();
                if ok {
                    c.install_fn(tables, name, &u);
                } else {
                    tables.fns.borrow_mut().remove(name);
                }
                self.dead |= !ok;
                self.fns.insert(name.to_string(), true);
                return true;
            }
            // With nothing new, its units are on their way with a kernel that called it.
            let answers = !batch.is_empty();
            if answers && !self.send(batch) {
                tables.fns.borrow_mut().remove(name);
                self.fns.insert(name.to_string(), true);
                return true;
            }
            self.waiting.push_back(Waiting::Fn(name.to_string(), u, answers));
            self.fns.insert(name.to_string(), false);
            if background {
                return false;
            }
            self.poll(tables, true);
            return true;
        }
        let u = c.function(name);
        let ok = c.finalize();
        if ok {
            c.install_fn(tables, name, &u);
        } else {
            tables.fns.borrow_mut().remove(name);
        }
        self.dead |= !ok;
        self.fns.insert(name.to_string(), true);
        true
    }
}

/// The compiler thread: Cranelift's back end, from IR to machine code and relocations, for
/// the batches the VM's thread hands it. The VM's thread keeps the module, copies the code
/// in and finalizes it, so only it ever writes or publishes executable memory.
struct Worker {
    jobs: Option<std::sync::mpsc::Sender<Vec<(FuncId, cranelift_codegen::ir::Function)>>>,
    done: std::sync::mpsc::Receiver<Option<Vec<Compiled>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    fn spawn(isa: cranelift_codegen::isa::OwnedTargetIsa) -> Option<Worker> {
        let (jobs, todo) = std::sync::mpsc::channel::<Vec<(FuncId, cranelift_codegen::ir::Function)>>();
        let (answer, done) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("helix-jit".into())
            .spawn(move || {
                for job in todo {
                    let out: Option<Vec<Compiled>> =
                        job.into_iter().map(|(id, func)| compile_function(&*isa, id, func)).collect();
                    if answer.send(out).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Worker { jobs: Some(jobs), done, thread: Some(thread) })
    }
}

impl Drop for Worker {
    /// Let the thread finish what it was handed and stop, so a run's work is the same
    /// whatever the thread had got to.
    fn drop(&mut self) {
        drop(self.jobs.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// What `JITModule::define_function` does before it copies code into the module: compile,
/// and read off the alignment, the bytes and the relocations.
fn compile_function(
    isa: &dyn cranelift_codegen::isa::TargetIsa,
    id: FuncId,
    func: cranelift_codegen::ir::Function,
) -> Option<Compiled> {
    let mut ctx = cranelift_codegen::Context::for_function(func);
    let align = ctx.compile(isa, &mut cranelift_codegen::control::ControlPlane::default()).ok()?.buffer.alignment;
    let code = ctx.compiled_code()?;
    let relocs = code
        .buffer
        .relocs()
        .iter()
        .map(|r| cranelift_module::ModuleReloc::from_mach_reloc(r, &ctx.func, id))
        .collect();
    Some(Compiled { id, align: u64::from(align), bytes: code.code_buffer().to_vec(), relocs })
}

/// The lazy JIT for a compiled program (ADR 0090): nothing compiles until a site or a
/// function is hot. `None` where native code cannot be built here, or the program has
/// nothing that could compile.
pub fn lazy<'p>(program: &'p [Stmt], prog: &'p crate::bytecode::Program, tuning: Tuning) -> Option<Jit<'p>> {
    if crate::jit::backend() != crate::jit::Backend::Ready {
        return None;
    }
    let sites = Sites::of(prog);
    // A function that calls itself is a loop: every call of it is many. What the bytecode
    // compiler made of it says so without another pass over the source.
    let mut calls_self: HashSet<&'p str> = HashSet::new();
    for (i, chunk) in prog.funcs.iter().enumerate().skip(1) {
        let own = |idx: &u32| *idx as usize == i;
        if chunk.code.iter().any(|op| matches!(op, Op::CallFn { idx, .. } | Op::TailCallFn { idx, .. } if own(idx))) {
            calls_self.insert(prog.func_names[i].as_str());
        }
    }
    let int_fns: &HashSet<String> = &prog.jit_fns;
    let mixed_fns: &MixedSigTable = &prog.mixed_sigs;
    // A COLD entry for every function that may compile: the VM counts its calls in it.
    let tables = Tables::new(|s| site_count(&sites, s), Slot::Unasked);
    {
        let mut fns = tables.fns.borrow_mut();
        for (i, name) in prog.func_names.iter().enumerate().skip(1) {
            let is_loop = calls_self.contains(name.as_str());
            if int_fns.contains(name) || mixed_fns.contains_key(name) || is_loop {
                let mut nf = NativeFn::none(prog.funcs[i].n_params);
                nf.heat = if is_loop { 1 } else { tuning.fn_calls.max(1) };
                fns.insert(name.clone(), nf);
            }
        }
        if fns.is_empty() && sites.is_empty() {
            return None;
        }
    }
    let state = Lazy {
        program,
        sites,
        int_fns,
        mixed_fns,
        background: tuning.background,
        compiler: None,
        dead: false,
        calls_self,
        worker: None,
        waiting: Default::default(),
        fns: HashMap::new(),
    };
    Some(Jit::new(tables, sites.families(), 0, tuning, Engine::Lazy(std::cell::RefCell::new(state))))
}

/// All stages and the reduce sink of a fused pipeline must be JIT-eligible.
fn fusion_eligible(k: &crate::bytecode::FusedKernel, fns: &impl FnNames, user_fns: &impl FnNames) -> bool {
    use crate::bytecode::{FusionSink, FusionStage};
    k.stages.iter().all(|s| match s {
        FusionStage::Map { binder, body } => map_kernel_eligible(body, binder, fns),
        // A fused pipeline has no caps slice, so a CAPTURING predicate must decline here and
        // fall to the standalone filter kernel (which does carry captures) instead.
        FusionStage::Filter { binder, body } => filter_kernel_fusable(body, binder, fns),
    }) && match &k.sink {
        FusionSink::Collect | FusionSink::Count => true,
        // A float reduce is checked against the f64 subset (using `user_fns` to exclude a
        // user-shadowed `sqrt`/`min`, exactly like the f64 map path); the i64 path uses
        // `bodies_eligible`. Scalar (1 body) over `{pa, pb}`; tuple (N>1) over the f64 slots
        // `{$acc0…, pb}` (the array element `pb` is `f64`).
        FusionSink::Reduce { pa, pb, bodies, float: true } if bodies.len() == 1 => {
            float_reduce_body_eligible(&bodies[0], pa, pb, &HashSet::<&str>::new(), user_fns)
        }
        FusionSink::Reduce { pb, bodies, float: true, .. } => {
            let n = bodies.len();
            (2..=MAX_ACC_SLOTS).contains(&n) && {
                let mut binders: HashMap<&str, NumKind> = HashMap::new();
                for &slot in ACC_IDENTS.iter().take(n) {
                    binders.insert(slot, NumKind::Float);
                }
                binders.insert(pb.as_str(), NumKind::Float);
                bodies.iter().all(|c| infer_f64_typed(c, &binders, user_fns) == Some(NumKind::Float))
            }
        }
        FusionSink::Reduce { pa, pb, bodies, float: false } => bodies_eligible(pa, pb, bodies, fns),
    }
}

/// What an array kernel does with each element.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KernelShape {
    /// `dst[i] = body(src[i])`.
    Map,
    /// Compaction: keep `src[i]` where the predicate holds; returns the kept count.
    Filter,
    /// Search (`any`/`all`): return the first `i` whose predicate equals `want`, else `len`.
    Search,
}

/// Build the JIT module, or `None` on any setup failure (so the caller falls
/// back to the VM instead of aborting — these `unwrap`s previously turned a
/// renamed Cranelift flag or an unsupported host into a hard process abort).
/// The host functions a kernel body may CALL, declared once per module as imports: the
/// transcendentals (`f64 -> f64`) by Helix name, and `**` (`(f64, f64) -> f64`). They are the
/// very Rust functions the walker applies (`crate::jit::ffi`), so a kernel's answer is the
/// interpreter's answer bit for bit. Threaded to every typed lowering through its context.
struct HostFns {
    unary: HashMap<&'static str, FuncId>,
    binary: HashMap<&'static str, FuncId>,
    pow: FuncId,
}

impl HostFns {
    fn declare(module: &mut JITModule) -> Option<HostFns> {
        let mut sig1 = module.make_signature();
        sig1.call_conv = c_abi(module);
        sig1.params.push(AbiParam::new(F64));
        sig1.returns.push(AbiParam::new(F64));
        let mut unary: HashMap<&'static str, FuncId> = HashMap::new();
        for (name, _) in crate::jit::JIT_HOST_UNARY {
            let id = module.declare_function(&format!("jit_host_{name}"), Linkage::Import, &sig1).ok()?;
            unary.insert(name, id);
        }
        let mut sig2 = module.make_signature();
        sig2.call_conv = c_abi(module);
        sig2.params.push(AbiParam::new(F64));
        sig2.params.push(AbiParam::new(F64));
        sig2.returns.push(AbiParam::new(F64));
        let pow = module.declare_function("jit_host_pow", Linkage::Import, &sig2).ok()?;
        let mut binary: HashMap<&'static str, FuncId> = HashMap::new();
        for (name, _) in crate::jit::JIT_HOST_BINARY {
            let id = module.declare_function(&format!("jit_host2_{name}"), Linkage::Import, &sig2).ok()?;
            binary.insert(name, id);
        }
        Some(HostFns { unary, binary, pow })
    }

    /// Call the unary host function for `name` on an `f64`. The analyses admit only names
    /// in `JIT_HOST_UNARY`, which is exactly what `declare` imported.
    fn call_unary(
        &self,
        module: &mut JITModule,
        b: &mut FunctionBuilder,
        name: &str,
        x: ClValue,
    ) -> ClValue {
        let Some(&fid) = self.unary.get(name) else {
            unreachable!("a host builtin the analyses did not admit reached codegen")
        };
        let fref = module.declare_func_in_func(fid, b.func);
        let call = b.ins().call(fref, &[x]);
        b.inst_results(call)[0]
    }

    /// Call the two-argument host function for `name` (`JIT_HOST_BINARY`) on two `f64`s.
    fn call_binary(&self, module: &mut JITModule, b: &mut FunctionBuilder, name: &str, x: ClValue, y: ClValue) -> ClValue {
        let Some(&fid) = self.binary.get(name) else {
            unreachable!("a host builtin the analyses did not admit reached codegen")
        };
        let fref = module.declare_func_in_func(fid, b.func);
        let call = b.ins().call(fref, &[x, y]);
        b.inst_results(call)[0]
    }

    /// `a ** b` on two `f64`s, the walker's rule (`jit_host_pow`).
    fn call_pow(&self, module: &mut JITModule, b: &mut FunctionBuilder, a: ClValue, e: ClValue) -> ClValue {
        let fref = module.declare_func_in_func(self.pow, b.func);
        let call = b.ins().call(fref, &[a, e]);
        b.inst_results(call)[0]
    }
}

/// The calling convention `extern "C"` names on this target, or `None` where the JIT is
/// off. Written out per target rather than read from Cranelift, so it is an INDEPENDENT
/// statement of what the transmutes in `jit/ffi.rs` assume: `make_module` compares
/// Cranelift's own answer against it and declines on a mismatch, and a unit test holds it
/// equal to `crate::jit::target_supported`.
///
/// - x86-64 Linux and macOS, AArch64 Linux: the System V psABI / AAPCS64.
/// - AArch64 macOS: Apple's variant of AAPCS64 (it differs in how arguments on the STACK
///   are packed and in who extends narrow integers; the runners pass at most seven
///   64-bit values, all in registers, so neither rule is ever exercised).
/// - x86-64 Windows: the x64 convention (four register slots shared by position between
///   integer and float arguments, 32 bytes of shadow space, the rest on the stack).
fn extern_c_call_conv() -> Option<CallConv> {
    if cfg!(all(target_arch = "x86_64", target_os = "windows")) {
        Some(CallConv::WindowsFastcall)
    } else if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
        Some(CallConv::AppleAarch64)
    } else if cfg!(any(
        all(target_arch = "x86_64", any(target_os = "linux", target_os = "macos")),
        all(target_arch = "aarch64", target_os = "linux"),
    )) {
        Some(CallConv::SystemV)
    } else {
        None
    }
}

/// The convention every generated function and every host import is declared with: the
/// target's C convention, which is what the `extern "C"` types in `jit/ffi.rs` name.
/// `make_module` has already checked it against [`extern_c_call_conv`].
fn c_abi(module: &JITModule) -> CallConv {
    module.isa().default_call_conv()
}

/// The rounding functions Cranelift calls instead of emitting an instruction, on an x86-64
/// CPU without SSE4.1 (`roundsd`); every AArch64 CPU has the instructions. Registered by
/// name so the JIT never has to find `floor` in the process by `dlsym` — a lookup that
/// fails in a statically linked binary, and cranelift-jit panics on an unresolved libcall.
/// They are the same `f64` operations the interpreter applies, and exact, so a kernel and
/// the interpreter agree bit for bit either way.
extern "C" fn jit_libcall_ceil(x: f64) -> f64 {
    x.ceil()
}
extern "C" fn jit_libcall_floor(x: f64) -> f64 {
    x.floor()
}
extern "C" fn jit_libcall_trunc(x: f64) -> f64 {
    x.trunc()
}

#[cfg(all(test, target_arch = "x86_64"))]
thread_local! {
    /// Test-only: build the next modules on this thread as an x86-64 CPU without SSE4.1
    /// would, so the rounders go through the registered libcalls.
    pub(crate) static TEST_NO_SSE41: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn make_module() -> Option<(JITModule, cranelift_codegen::isa::OwnedTargetIsa)> {
    let mut flag_builder = settings::builder();
    flag_builder.set("use_colocated_libcalls", "false").ok()?;
    flag_builder.set("is_pic", "false").ok()?;
    // Optimize generated code — the e-graph mid-end (constant folding, GVN,
    // strength reduction, branch/alias opts). Default is "none"; this is a free
    // codegen-quality win, paid once at compile time.
    flag_builder.set("opt_level", "speed").ok()?;
    // A frame larger than a page touches each page it spans, in order, before using it,
    // so it cannot step over the guard page below the stack: on Windows that page is how
    // the stack grows at all, and everywhere it is what turns an overflow into a fault
    // instead of a write into whatever lies beyond. Inline probes need no runtime
    // function, and a frame under a page (every kernel seen so far) emits nothing.
    flag_builder.set("enable_probestack", "true").ok()?;
    flag_builder.set("probestack_strategy", "inline").ok()?;
    let isa_builder = cranelift_native::builder().ok()?;
    #[cfg(all(test, target_arch = "x86_64"))]
    let isa_builder = {
        let mut b = isa_builder;
        if TEST_NO_SSE41.with(|c| c.get()) {
            for flag in ["has_sse41", "has_sse42", "has_avx", "has_avx2", "has_fma"] {
                b.set(flag, "false").ok()?;
            }
        }
        b
    };
    let isa = isa_builder.finish(settings::Flags::new(flag_builder)).ok()?;
    // The transmutes in `jit/ffi.rs` are sound only if this is the target's C convention.
    // It is derived from the target triple, so a mismatch would be a Cranelift or
    // target-lexicon change — and then the answer is no native code, not undefined behaviour.
    if Some(isa.default_call_conv()) != extern_c_call_conv() {
        return None;
    }
    let mut builder = JITBuilder::with_isa(isa.clone(), cranelift_module::default_libcall_names());
    // The host functions kernels call by name (`HostFns`): the transcendentals and `**`.
    for (name, f) in crate::jit::JIT_HOST_UNARY {
        builder.symbol(format!("jit_host_{name}"), *f as usize as *const u8);
    }
    builder.symbol("jit_host_pow", crate::jit::jit_host_pow as *const () as *const u8);
    for (name, f) in crate::jit::JIT_HOST_BINARY {
        builder.symbol(format!("jit_host2_{name}"), *f as usize as *const u8);
    }
    builder.symbol("jit_host_isqrt", crate::jit::jit_host_isqrt as *const () as *const u8);
    // The libcalls a rounder can become (see `jit_libcall_floor`), under the names
    // `default_libcall_names` gives them.
    builder.symbol("ceil", jit_libcall_ceil as *const () as *const u8);
    builder.symbol("floor", jit_libcall_floor as *const () as *const u8);
    builder.symbol("trunc", jit_libcall_trunc as *const () as *const u8);
    Some((JITModule::new(builder), isa))
}


// ---------- codegen ----------

/// Emit the native prefix-fold loop for `range(start,end).scan(init, (pa,pb)=>body)`:
/// `acc=init; j=0; x=start; while x<end { acc=body(acc,x); dst[j]=acc; j+=1; x+=1 }`.
/// The reduce loop's i64 scalar shape, plus one store per iteration — each successive
/// accumulator lands in `dst[j]`, which is exactly what the bytecode loop's `CompMapPush`
/// collects. SERIAL by definition: element *j* depends on element *j−1*, so there is no
/// parallel form and byte-identity needs no ordering argument. Integer arithmetic wraps
/// (`iadd`/`imul`) as everywhere else, and an empty range writes nothing.
///
/// Signature: `fn(start, end, init, dst, caps)`, all `i64` (two pointers ride as `i64`).
/// `dst` has exactly `end - start` slots — the caller allocates from the SAME endpoints it
/// passes here, and the VM capped the length before dispatch. `caps` carries the
/// loop-invariant `Scalar` captures in the stored order, loaded once in the entry block.
fn define_scan_loop<'a>(
    module: &mut JITModule,
    ctx: &mut cranelift_codegen::Context,
    bctx: &mut FunctionBuilderContext,
    rl: &'a crate::bytecode::ReduceLoop,
    fn_ids: &HashMap<&'a str, FuncId>,
) -> Option<()> {
    ctx.func.signature.call_conv = c_abi(module);
    for _ in 0..5 {
        ctx.func.signature.params.push(AbiParam::new(I64));
    }
    let mut b = FunctionBuilder::new(&mut ctx.func, bctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);
    let p = b.block_params(entry).to_vec();
    let (start, end, init, dst, caps_ptr) = (p[0], p[1], p[2], p[3], p[4]);

    let acc = b.declare_var(I64);
    let x = b.declare_var(I64);
    let j = b.declare_var(I64);
    let dst_var = b.declare_var(I64);
    let end_var = b.declare_var(I64);
    b.def_var(acc, init);
    b.def_var(x, start);
    let zero = b.ins().iconst(I64, 0);
    b.def_var(j, zero);
    b.def_var(dst_var, dst);
    b.def_var(end_var, end);

    // Bind the binders and the hoisted capture loads. Insertion order matters for nothing —
    // codegen resolves by name — but the caps' SLOT order is the stored capture order, which
    // the build gate proved identical to what the VM pushes.
    let mut vars: HashMap<&'a str, Variable> = HashMap::new();
    for (i, cap) in rl.captures.iter().enumerate() {
        let v = b.ins().load(I64, MemFlagsData::trusted(), caps_ptr, (i * 8) as i32);
        let cv = b.declare_var(I64);
        b.def_var(cv, v);
        vars.insert(cap.name.as_str(), cv);
    }
    vars.insert(rl.pa.as_str(), acc);
    vars.insert(rl.pb.as_str(), x);

    let header = b.create_block();
    let body_blk = b.create_block();
    let exit_blk = b.create_block();
    b.ins().jump(header, &[]);

    b.switch_to_block(header);
    let xv = b.use_var(x);
    let ev = b.use_var(end_var);
    let cond = b.ins().icmp(IntCC::SignedLessThan, xv, ev);
    b.ins().brif(cond, body_blk, &[], exit_blk, &[]);

    b.switch_to_block(body_blk);
    b.seal_block(body_blk);
    let r = gen_value(&mut b, &rl.bodies[0], &mut vars, fn_ids, module, NumKind::Int);
    b.def_var(acc, r);
    let jv = b.use_var(j);
    let off = b.ins().imul_imm_s(jv, 8);
    let dp = b.use_var(dst_var);
    let addr = b.ins().iadd(dp, off);
    b.ins().store(MemFlagsData::trusted(), r, addr, 0);
    let nj = b.ins().iadd_imm_s(jv, 1);
    b.def_var(j, nj);
    let xv2 = b.use_var(x);
    let nx = b.ins().iadd_imm_s(xv2, 1);
    b.def_var(x, nx);
    b.ins().jump(header, &[]);
    b.seal_block(header);

    b.switch_to_block(exit_blk);
    b.seal_block(exit_blk);
    b.ins().return_(&[]);

    b.finalize(module.target_config());
    Some(())
}

/// Emit a native loop for `range(start,end).reduce(init, (pa,pb)=>body)`:
/// `acc=init; x=start; while x<end { acc=body(acc,x); x+=1 } return acc`.
/// Integer arithmetic wraps (`iadd`/`imul`), matching the interpreter's release
/// semantics, and the empty range returns `init` — identical to the VM loop.
// Eight parameters: the builder's five plus the three tables a body may call into.
#[allow(clippy::too_many_arguments)]
fn define_reduce_loop(
    module: &mut JITModule,
    ctx: &mut cranelift_codegen::Context,
    bctx: &mut FunctionBuilderContext,
    rl: &crate::bytecode::ReduceLoop,
    fn_ids: &HashMap<&str, FuncId>,
    mixed: &MixedTables,
    host: &HostFns,
) -> Option<()> {
    // Scalar accumulator (1 body): `fn(start, end, init) -> i64`. Tuple accumulator
    // (N bodies): `fn(start, end, acc_ptr)` — the N `i64` slots are loaded from / stored
    // to `acc_ptr`, kept in N registers across the loop. Both keep `i64` arithmetic
    // wrapping, matching the interpreter (and the differential oracle).
    let n = rl.bodies.len();
    let scalar = n == 1;
    // An `f64` accumulator over the `i64` counter `pb`: the body is lowered per-node (integer
    // subexpressions of `pb` stay `i64`, promoting at the first float operand). `float` covers
    // both the scalar (1 slot) and tuple (N>1 slots) shapes; the counter stays `i64`.
    let float = rl.float;
    let float_scalar = scalar && float;
    let slot_ty = if float { F64 } else { I64 }; // accumulator slot register
    // param2: scalar → the init VALUE (f64 for a float scalar); tuple → the `acc_ptr` (i64).
    let third_ty = if float_scalar { F64 } else { I64 };
    // A scalar body may capture loop-invariant outer `i64` values, passed via a 4th
    // pointer param `caps` (the nested-fold case). Tuple/float accumulators don't capture.
    let has_caps = scalar && !rl.captures.is_empty();
    // A RAISING scalar f64 reduce takes an extra `*mut i8` **poison** out-param: the codegen ORs
    // `divisor == 0` into it (a `/0` where the interpreter raises), and the VM falls back if set.
    // Mutually exclusive with `has_caps` — a caps body (the float dot-product) never divides.
    //
    // `rl.raises` is READ, not re-derived. This decides the built SIGNATURE, and the VM must
    // select its call wrapper by the same answer: a 5-argument kernel invoked through a
    // 4-argument signature is undefined behaviour, not a wrong number. Both sides now read
    // one field the compiler set, so they cannot drift — which is what makes it safe to widen
    // the predicate to cover calls, whose callee bodies the VM cannot even see.
    let needs_poison = float_scalar && !has_caps && rl.raises;
    ctx.func.signature.call_conv = c_abi(module);
    ctx.func.signature.params.push(AbiParam::new(I64)); // start
    ctx.func.signature.params.push(AbiParam::new(I64)); // end
    ctx.func.signature.params.push(AbiParam::new(third_ty)); // scalar: init; tuple: acc_ptr (i64)
    if has_caps {
        ctx.func.signature.params.push(AbiParam::new(I64)); // caps: *const i64
    }
    if needs_poison {
        ctx.func.signature.params.push(AbiParam::new(I64)); // poison: *mut i8 (dividing scalar f64)
    }
    if scalar {
        ctx.func.signature.returns.push(AbiParam::new(third_ty));
    }

    let mut b = FunctionBuilder::new(&mut ctx.func, bctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);
    let start = b.block_params(entry)[0];
    let end = b.block_params(entry)[1];
    let third = b.block_params(entry)[2]; // scalar: init value; tuple: acc slot pointer
    // The poison out-param (dividing scalar f64 only) is the block param right after `third`
    // (no caps in that case). An `i8` poison var, seeded to 0, is OR'd by the Div arm and stored
    // back through this pointer at loop exit.
    let poison_ptr = if needs_poison { Some(b.block_params(entry)[3]) } else { None };
    let poison_var: Option<Variable> = if needs_poison {
        let v = b.declare_var(I8);
        let zero = b.ins().iconst(I8, 0);
        b.def_var(v, zero);
        Some(v)
    } else {
        None
    };
    // Everything a mixed CALLEE needs, built only when this kernel actually carries poison —
    // the callee's ABI ends in a `*mut i8` it may set, and without somewhere for that flag to
    // land the call would silently swallow the callee's `/0` or NaN compare. `raises` (which
    // counts a mixed call) is what guarantees `needs_poison` is true whenever the analysis
    // admitted one, so `None` here means the body provably contains no mixed call.
    let mixed_ctx: Option<MixedCallCtx> = needs_poison.then(|| MixedCallCtx {
        sigs: mixed.sigs,
        ids: mixed.ids,
        poison_cell: b.create_sized_stack_slot(cranelift_codegen::ir::StackSlotData::new(
            cranelift_codegen::ir::StackSlotKind::ExplicitSlot,
            8,
            3,
        )),
    });

    let x_var = b.declare_var(I64);
    let end_var = b.declare_var(I64);
    b.def_var(x_var, start);
    b.def_var(end_var, end);

    // One register per accumulator slot. Scalar seeds slot 0 with `init`; tuple loads
    // each slot from `acc_ptr[k]`. An f64 accumulator's slots are `f64` (8 bytes either way,
    // so the i64 `acc_ptr` carries the f64 bit patterns the VM packed/unpacks).
    let acc_vars: Vec<Variable> = (0..n).map(|_| b.declare_var(slot_ty)).collect();
    if scalar {
        b.def_var(acc_vars[0], third);
    } else {
        for (k, &v) in acc_vars.iter().enumerate() {
            let loaded = b.ins().load(slot_ty, MemFlagsData::trusted(), third, (k * 8) as i32);
            b.def_var(v, loaded);
        }
    }

    // Load each captured value once (loop-invariant) from the `caps` pointer (4th param). The
    // load TYPE is per cap kind, not per kernel: a `ScalarValue` (a VALUE scalar such as the
    // coefficient `c` in `s + c*a[i]`) rides as `f64` — the VM packs `Value::Int` as
    // `(i as f64).to_bits()` or passes `Value::Float`'s bits — while a `Scalar` (an INDEX
    // scalar) and every array BASE POINTER are `i64`. Typing the load by the cap is what keeps
    // a pointer from being read as a float and vice versa.
    let cap_vars: Vec<Variable> = if has_caps {
        let caps_ptr = b.block_params(entry)[3];
        rl.captures
            .iter()
            .enumerate()
            .map(|(j, cap)| {
                let ty = if cap.kind == CaptureKind::ScalarValue { F64 } else { I64 };
                let v = b.ins().load(ty, MemFlagsData::trusted(), caps_ptr, (j * 8) as i32);
                let var = b.declare_var(ty);
                b.def_var(var, v);
                var
            })
            .collect()
    } else {
        Vec::new()
    };

    // MULTI-ACCUMULATOR fast path (i64 scalar associative SUM `acc = acc + term(pb)`): the single
    // accumulator serialises on the add-latency dependency chain, so split it into K independent
    // partial accumulators over a K-strided main loop + a remainder tail, combined at exit. Integer
    // add is associative + commutative, so `init + Σ term` is BIT-IDENTICAL regardless of grouping —
    // ~2.3× per core (breaks the latency chain). The caps/index machinery rides `vars` unchanged; a
    // range under the length K degrades gracefully to the tail (== the single-accumulator loop).
    if let Some(term) = reduce_multiacc_term(rl) {
        const K: i64 = 4;
        // `main_end = start + (n/K)*K` — the largest K-multiple within `[start,end)`, computed once
        // (i128-safe span is already VM-capped at 100M), so the strided loop never overflows `x+K`.
        let n = b.ins().isub(end, start);
        let kc = b.ins().iconst(I64, K);
        let blocks = b.ins().sdiv(n, kc);
        let main_len = b.ins().imul(blocks, kc);
        let main_end = b.ins().iadd(start, main_len);

        let macc: Vec<Variable> = (0..K).map(|_| b.declare_var(I64)).collect();
        let zero = b.ins().iconst(I64, 0);
        for &m in &macc {
            b.def_var(m, zero); // partials start at the additive identity; `init` is added at exit
        }
        let pb_var = b.declare_var(I64); // rebound to `x+d` before lowering `term`
        let mut vars: HashMap<&str, Variable> = HashMap::new();
        vars.insert(rl.pb.as_str(), pb_var);
        for (j, cap) in rl.captures.iter().enumerate() {
            if let Some(&cv) = cap_vars.get(j) {
                vars.insert(cap.name.as_str(), cv);
            }
        }

        let main_hdr = b.create_block();
        let main_body = b.create_block();
        let tail_hdr = b.create_block();
        let tail_body = b.create_block();
        let done = b.create_block();

        b.ins().jump(main_hdr, &[]);

        // main_hdr: `x < main_end ?`
        b.switch_to_block(main_hdr);
        let xh = b.use_var(x_var);
        let cmain = b.ins().icmp(IntCC::SignedLessThan, xh, main_end);
        b.ins().brif(cmain, main_body, &[], tail_hdr, &[]);

        // main_body: K independent partials at x+0..x+K-1
        b.switch_to_block(main_body);
        b.seal_block(main_body);
        let xb = b.use_var(x_var);
        for (d, &m) in macc.iter().enumerate() {
            let xd = if d == 0 {
                xb
            } else {
                let dc = b.ins().iconst(I64, d as i64);
                b.ins().iadd(xb, dc)
            };
            b.def_var(pb_var, xd);
            let t = gen_value(&mut b, term, &mut vars, fn_ids, module, NumKind::Int);
            let a = b.use_var(m);
            let na = b.ins().iadd(a, t);
            b.def_var(m, na);
        }
        let kc2 = b.ins().iconst(I64, K);
        let xbn = b.use_var(x_var);
        let nx = b.ins().iadd(xbn, kc2);
        b.def_var(x_var, nx);
        b.ins().jump(main_hdr, &[]);
        b.seal_block(main_hdr);

        // tail_hdr: `x < end ?` (the final `(end-start) mod K` elements)
        b.switch_to_block(tail_hdr);
        let xt = b.use_var(x_var);
        let et = b.use_var(end_var);
        let ctail = b.ins().icmp(IntCC::SignedLessThan, xt, et);
        b.ins().brif(ctail, tail_body, &[], done, &[]);

        // tail_body: fold single-stride into macc[0]
        b.switch_to_block(tail_body);
        b.seal_block(tail_body);
        let xtb = b.use_var(x_var);
        b.def_var(pb_var, xtb);
        let tt = gen_value(&mut b, term, &mut vars, fn_ids, module, NumKind::Int);
        let a0 = b.use_var(macc[0]);
        let na0 = b.ins().iadd(a0, tt);
        b.def_var(macc[0], na0);
        let one = b.ins().iconst(I64, 1);
        let nxt = b.ins().iadd(xtb, one);
        b.def_var(x_var, nxt);
        b.ins().jump(tail_hdr, &[]);
        b.seal_block(tail_hdr);

        // done: `init + Σ macc` — the horizontal combine (acc_vars[0] was seeded to `init`)
        b.switch_to_block(done);
        b.seal_block(done);
        let mut total = b.use_var(acc_vars[0]);
        for &m in &macc {
            let mv = b.use_var(m);
            total = b.ins().iadd(total, mv);
        }
        b.ins().return_(&[total]);

        b.finalize(module.target_config());
        return Some(());
    }

    let header = b.create_block();
    let body_blk = b.create_block();
    let exit_blk = b.create_block();

    b.ins().jump(header, &[]);

    // header: `x < end ?` — branch into the body or out. Sealed only after the
    // body's back-edge is emitted (its two predecessors are entry and body).
    b.switch_to_block(header);
    let xv = b.use_var(x_var);
    let ev = b.use_var(end_var);
    let cond = b.ins().icmp(IntCC::SignedLessThan, xv, ev);
    b.ins().brif(cond, body_blk, &[], exit_blk, &[]);

    b.switch_to_block(body_blk);
    b.seal_block(body_blk);
    let mut vars: HashMap<&str, Variable> = HashMap::new();
    if scalar {
        vars.insert(rl.pa.as_str(), acc_vars[0]);
    } else {
        for (k, &v) in acc_vars.iter().enumerate() {
            vars.insert(ACC_IDENTS[k], v);
        }
    }
    vars.insert(rl.pb.as_str(), x_var);
    // Bind each captured variable to its (loop-invariant) loaded `i64`. A `Scalar` cap's
    // slot IS its value (read by a bare `Ident`); an `ArrayI64` cap's slot is the packed
    // array base pointer (read by the `Index` arm of `gen_value` as `caps_slot + idx*8`).
    // Both ride `vars` transparently — eligibility guarantees a name is used one way only,
    // so the same map never confuses a value for a base.
    for (j, cap) in rl.captures.iter().enumerate() {
        if let Some(&cv) = cap_vars.get(j) {
            vars.insert(cap.name.as_str(), cv);
        }
    }
    // Compute every component from the OLD slot values, then assign — so a component that
    // reads another slot (`(a[0] + x, a[1] + a[0])`) sees the pre-update value.
    let mut new_vals: Vec<ClValue> = Vec::with_capacity(n);
    if float {
        // f64 fold over the i64 counter `pb`: typed per-node (roots are `f64`, eligibility-
        // guaranteed). Scalar binds `pa`; a tuple binds the `$acc{k}` slots. `vars` is unused.
        let mut binders: HashMap<&str, (Variable, NumKind)> = HashMap::new();
        if scalar {
            binders.insert(rl.pa.as_str(), (acc_vars[0], NumKind::Float));
        } else {
            for (k, &v) in acc_vars.iter().enumerate() {
                binders.insert(ACC_IDENTS[k], (v, NumKind::Float));
            }
        }
        binders.insert(rl.pb.as_str(), (x_var, NumKind::Int));
        // ArrayF64 captures (v1b float dot-product): each `cap_var` holds the packed f64-array
        // base pointer; the `Index` arm reads `arr[pb]` from it. Scalar float reduces only;
        // empty for the capture-free scalar/tuple float folds.
        let mut arrays: HashMap<&str, Variable> = HashMap::new();
        for (j, cap) in rl.captures.iter().enumerate() {
            if let Some(&cv) = cap_vars.get(j) {
                match cap.kind {
                    CaptureKind::ArrayF64 => {
                        arrays.insert(cap.name.as_str(), cv);
                    }
                    // A loop-invariant `i64` scalar an affine index reads (`i`/`n` in `a[i*n+k]`).
                    // Bound as an `Int` binder so the generic `Index` arm can evaluate the ORIGINAL
                    // index expression from it. Synthetic `$aff*` caps carry the same index's
                    // pre-computed base/coef for the VM's bounds check ONLY — the body never names
                    // them, so binding them here is harmless and they simply go unread.
                    // An INDEX scalar: `i64` (`i`/`n` in `a[i*n+k]`), bound as an `Int` binder so
                    // the generic `Index` arm can evaluate the ORIGINAL index expression from it.
                    CaptureKind::Scalar => {
                        binders.insert(cap.name.as_str(), (cv, NumKind::Int));
                    }
                    // A VALUE scalar (the coefficient `c` in `s + c*a[i]`): loaded `f64` below,
                    // so it is a `Float` binder. `infer_f64_indexed` admitted it only where a
                    // genuine float promotes it, which is what makes the `f64` typing match the
                    // interpreter bit-for-bit.
                    CaptureKind::ScalarValue => {
                        binders.insert(cap.name.as_str(), (cv, NumKind::Float));
                    }
                    CaptureKind::ArrayI64 => {}
                }
            }
        }
        let mut cx = F64Ctx {
            binders: &mut binders,
            arrays: &arrays,
            poison: poison_var,
            fn_ids,
            module,
            mixed: mixed_ctx.as_ref(),
            host,
        };
        for body in &rl.bodies {
            new_vals.push(gen_f64_typed(&mut b, body, &mut cx).0);
        }
    } else {
        for body in &rl.bodies {
            let v = gen_value(&mut b, body, &mut vars, fn_ids, module, NumKind::Int);
            new_vals.push(v);
        }
    }
    for (k, &v) in acc_vars.iter().enumerate() {
        b.def_var(v, new_vals[k]);
    }
    let xv2 = b.use_var(x_var);
    let one = b.ins().iconst(I64, 1);
    let nx = b.ins().iadd(xv2, one);
    b.def_var(x_var, nx);
    b.ins().jump(header, &[]);

    b.seal_block(header);

    b.switch_to_block(exit_blk);
    b.seal_block(exit_blk);
    // Write the accumulated poison flag back through the out-param before returning (dividing
    // scalar f64 only). Non-zero ⇒ some iteration divided by zero ⇒ the VM discards this result
    // and falls back to the exact-erroring bytecode loop.
    if let (Some(pv), Some(pp)) = (poison_var, poison_ptr) {
        let pval = b.use_var(pv);
        b.ins().store(MemFlagsData::trusted(), pval, pp, 0);
    }
    if scalar {
        let result = b.use_var(acc_vars[0]);
        b.ins().return_(&[result]);
    } else {
        for (k, &v) in acc_vars.iter().enumerate() {
            let val = b.use_var(v);
            b.ins().store(MemFlagsData::trusted(), val, third, (k * 8) as i32);
        }
        b.ins().return_(&[]);
    }

    b.finalize(module.target_config());
    Some(())
}

/// Emit a native per-element kernel over a packed `i64` buffer:
/// - **map** `extern "C" fn(src,dst,len)`: `for i in 0..len { dst[i] = body(src[i]) }`.
/// - **filter** `extern "C" fn(src,dst,len,caps)->i64`: a branchless compaction —
///   `store dst[w]=src[i]; w += pred(src[i])` — returning `w` (kept count), so
///   `dst[0..w]` holds the kept elements in order. Integer arithmetic wraps, matching
///   the interpreter's release semantics and the bytecode loop byte-for-byte.
/// - **search** `extern "C" fn(src,len,caps,want)->i64`: the first `i` whose predicate
///   equals `want`, else `len` — `any` (want 1) and `all` (want 0) in one kernel, stopping
///   exactly where the bytecode loop short-circuits. The f64 pass reports a NaN poison met
///   on the way as -1, and the dispatch falls back to the loop that raises.
#[allow(clippy::too_many_arguments)]
fn define_array_kernel<'a>(
    module: &mut JITModule,
    ctx: &mut cranelift_codegen::Context,
    bctx: &mut FunctionBuilderContext,
    k: &'a crate::bytecode::ArrayKernel,
    shape: KernelShape,
    fn_ids: &HashMap<&'a str, FuncId>,
    elem_kind: NumKind,
    mixed_root: Option<NumKind>,
    value_scalars: bool,
    float_caps: bool,
    msigs: &MixedSigTable,
    mixed_ids: &HashMap<&str, Vec<FuncId>>,
    host: &HostFns,
) -> Option<()> {
    // Element + capture values are `i64` (map over an `Int` array) or `f64` (map over a
    // `Float` array); the buffer pointers and length are always `i64`. Filter is `Int`.
    // A `mixed` map reads `i64` elements through a per-node-typed body; its ROOT decides
    // what it writes — `Some(Float)` stores the `f64` result, `Some(Int)` the `i64` one
    // (float intermediates, integer output — `to_int(to_float(i) * 1.5)`).
    let is_filter = shape == KernelShape::Filter;
    let is_search = shape == KernelShape::Search;
    let mixed = mixed_root.is_some();
    // The FLOATS-source typed map: the mixed family's per-node typing over an `f64` element
    // (`float_source_map_eligible`) — reads `f64`, writes what its root says.
    let fsrc = mixed && matches!(elem_kind, NumKind::Float);
    let elem_ty = if fsrc || (!mixed && matches!(elem_kind, NumKind::Float)) { F64 } else { I64 };
    // A RAISING body (a rounder that can leave i64 range — `ArrayKernel::raises`) takes a
    // 5th param: the poison out-cell (`*mut i64`). Only the mixed families can admit such
    // bodies; the i64/f64/filter analyses reject the rounders outright.
    let raising = mixed && k.raises;
    // A predicate with a loop in it (`range(a, b).all(...)`) stops where the walker would
    // raise — a range over 100 million elements — by setting the poison and returning -1,
    // exactly as the f64 predicate does on a NaN; the dispatch then reruns the bytecode loop.
    let bails = !mixed && crate::jit::cond_has_loop(&k.body);
    // Both the value-scalar and the Float-proven builds load every capture as `f64` and type
    // it `Float`; they differ in the ANALYSIS that admitted the body and the marshal that
    // enters the kernel.
    let promote_caps = value_scalars || float_caps;
    ctx.func.signature.call_conv = c_abi(module);
    for _ in 0..3 {
        ctx.func.signature.params.push(AbiParam::new(I64)); // src, dst, len
    }
    // The caps pointer is the 4th param for BOTH shapes — a filter predicate may capture
    // loop-invariant `i64` scalars exactly as a map body may. Filter additionally RETURNS the
    // kept count; that is the only signature difference.
    ctx.func.signature.params.push(AbiParam::new(I64)); // caps ptr
    if raising {
        ctx.func.signature.params.push(AbiParam::new(I64)); // poison out-cell ptr
    }
    if is_filter || is_search {
        ctx.func.signature.returns.push(AbiParam::new(I64));
    }

    let mut b = FunctionBuilder::new(&mut ctx.func, bctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);
    let params = b.block_params(entry).to_vec();
    // The same four `i64` params read two ways: map/filter take `(src, dst, len, caps)`; a
    // search has no output buffer and takes `(src, len, caps, want)` — its `dst` slot below
    // is a dead alias of `src`.
    let (src, dst, len, caps_ptr, want_v) = if is_search {
        (params[0], params[0], params[1], Some(params[2]), Some(params[3]))
    } else {
        (params[0], params[1], params[2], Some(params[3]), None)
    };
    let poison_ptr = raising.then(|| params[4]);

    let i_var = b.declare_var(I64); // read cursor
    let w_var = b.declare_var(I64); // write cursor (filter); == i for map
    let src_var = b.declare_var(I64);
    let dst_var = b.declare_var(I64);
    let len_var = b.declare_var(I64);
    // The poison accumulator every `gen_value_typed` body receives; a non-raising body never
    // writes it and the dead variable costs nothing. Stored to the out-cell at exit when the
    // signature carries one.
    let poison_var = b.declare_var(I64);
    let zero = b.ins().iconst(I64, 0);
    b.def_var(i_var, zero);
    b.def_var(w_var, zero);
    b.def_var(src_var, src);
    b.def_var(dst_var, dst);
    b.def_var(len_var, len);
    b.def_var(poison_var, zero);

    // Hoist the loop-invariant capture loads into the entry (pre-loop) block — read each
    // once rather than re-loading it from `caps` on every iteration (mirrors the reduce
    // kernel's entry-block capture loads). Immediate-offset load straight off `caps_ptr`.
    let cap_vars: Vec<Variable> = if let Some(cp) = caps_ptr {
        k.captures
            .iter()
            .enumerate()
            .map(|(j, cap)| {
                // Load type per cap KIND, not per kernel — this is what keeps a base pointer
                // from being reinterpreted as an `f64`, or a value scalar from riding as the
                // wrong width:
                //   * Scalar (an INDEX scalar, or a value scalar in the i64/f64 map) → the
                //     element type: `i64` for the i64 kernel, `f64` for the f64 (Floats-source)
                //     kernel, which the VM marshals to match.
                //   * ScalarValue in the MIXED kernel → `f64` (SAXPY's coefficient; the VM
                //     marshals `Value::Int`→f64 or passes `Value::Float` bits). Elsewhere it
                //     rides `i64` exactly like a Scalar.
                //   * ArrayI64/ArrayF64 → a base POINTER, always `i64`.
                use crate::bytecode::CaptureKind as CK;
                let ty = match cap.kind {
                    // The value-scalar variant loads EVERY scalar cap as `f64` bits — the
                    // stored kinds are the plain analysis's `Scalar`s, but this
                    // specialization's marshal promotes each to f64 at dispatch.
                    CK::Scalar | CK::ScalarValue if mixed && promote_caps => F64,
                    CK::ScalarValue if mixed => F64,
                    // An Int-PROVEN capture of the Floats-source typed map is an `i64` whatever
                    // the element is: its integer subexpressions must wrap like the walker's.
                    CK::Scalar if fsrc => I64,
                    CK::Scalar | CK::ScalarValue => elem_ty,
                    CK::ArrayI64 | CK::ArrayF64 => I64,
                };
                let v = b.ins().load(ty, MemFlagsData::trusted(), cp, (j * 8) as i32);
                let cvar = b.declare_var(ty);
                b.def_var(cvar, v);
                cvar
            })
            .collect()
    } else {
        Vec::new()
    };

    let header = b.create_block();
    let body_blk = b.create_block();
    let exit_blk = b.create_block();
    b.ins().jump(header, &[]);

    // header: `i < len ?`
    b.switch_to_block(header);
    let iv = b.use_var(i_var);
    let lv = b.use_var(len_var);
    let cond = b.ins().icmp(IntCC::SignedLessThan, iv, lv);
    b.ins().brif(cond, body_blk, &[], exit_blk, &[]);

    b.switch_to_block(body_blk);
    b.seal_block(body_blk);
    // elem = src[i]
    let iv2 = b.use_var(i_var);
    let ioff = b.ins().imul_imm_s(iv2, 8);
    let srcp = b.use_var(src_var);
    let saddr = b.ins().iadd(srcp, ioff);
    let elem = b.ins().load(elem_ty, MemFlagsData::trusted(), saddr, 0);
    let elem_var = b.declare_var(elem_ty);
    b.def_var(elem_var, elem);

    let mut vars: HashMap<&'a str, Variable> = HashMap::new();
    vars.insert(k.binder.as_str(), elem_var);
    // Bind each captured variable to its pre-hoisted entry-block load (loop-invariant;
    // `caps[j]` is `i64` for an `Int` kernel, `f64` for a `Float` one — the VM coerces).
    for (j, cap) in k.captures.iter().enumerate() {
        vars.insert(cap.name.as_str(), cap_vars[j]);
    }

    if is_filter {
        // dst[w] = elem; w += (pred ? 1 : 0)
        let wv = b.use_var(w_var);
        let woff = b.ins().imul_imm_s(wv, 8);
        let dstp = b.use_var(dst_var);
        let daddr = b.ins().iadd(dstp, woff);
        b.ins().store(MemFlagsData::trusted(), elem, daddr, 0);
        // `elem_kind` selects the comparison family (icmp for the i64 pass, fcmp for the
        // f64 one); the poison variable is only ever written by Float ordering
        // comparisons, so the i64 pass leaves it dead exactly as before.
        let keep = gen_cond(&mut b, &k.body, &mut vars, fn_ids, module, elem_kind, Some(poison_var));
        let keep64 = b.ins().uextend(I64, keep);
        let wv2 = b.use_var(w_var);
        let nw = b.ins().iadd(wv2, keep64);
        b.def_var(w_var, nw);
    } else if is_search {
        // `pred(elem) == want` ends the search with this index — after checking the poison
        // accumulated so far, because a NaN met on the way means the interpreter would have
        // raised BEFORE reaching this element, and the fall-through must get to do that.
        let pred = gen_cond(&mut b, &k.body, &mut vars, fn_ids, module, elem_kind, Some(poison_var));
        let pred64 = b.ins().uextend(I64, pred);
        // Present by construction (the search shape read it from the 4th param); a missing
        // one declines the kernel rather than panicking inside codegen.
        let want_val = want_v?;
        let hit = b.ins().icmp(IntCC::Equal, pred64, want_val);
        let hit_blk = b.create_block();
        let cont_blk = b.create_block();
        b.ins().brif(hit, hit_blk, &[], cont_blk, &[]);
        b.switch_to_block(hit_blk);
        b.seal_block(hit_blk);
        let iv_hit = b.use_var(i_var);
        let ret = if matches!(elem_kind, NumKind::Float) || bails {
            let pv = b.use_var(poison_var);
            let bad = b.ins().icmp_imm_s(IntCC::NotEqual, pv, 0);
            let neg1 = b.ins().iconst(I64, -1);
            b.ins().select(bad, neg1, iv_hit)
        } else {
            iv_hit
        };
        b.ins().return_(&[ret]);
        b.switch_to_block(cont_blk);
        b.seal_block(cont_blk);
    } else {
        // dst[i] = body(elem). A mixed map types the body node-by-node (i64 element in,
        // root kind out); the plain map uses the monomorphized `elem_kind` codegen.
        let r = if let Some(root) = mixed_root {
            // The `ScalarValue` caps ride as `f64` in this kernel — hand their names to the
            // typed codegen so its `Ident` arm types them `Float` (the prologue loaded them
            // F64). In the value-scalar variant EVERY capture rides that way.
            let f64_scalars: HashSet<&str> = if promote_caps {
                k.captures.iter().map(|c| c.name.as_str()).collect()
            } else {
                k.captures
                    .iter()
                    .filter(|c| c.kind == crate::bytecode::CaptureKind::ScalarValue)
                    .map(|c| c.name.as_str())
                    .collect()
            };
            // The cell a mixed CALLEE writes its poison flag into (its ABI wants a pointer;
            // ours is a register accumulator). One slot per kernel, reset before each call.
            let cell = b.create_sized_stack_slot(cranelift_codegen::ir::StackSlotData::new(
                cranelift_codegen::ir::StackSlotKind::ExplicitSlot,
                8,
                3,
            ));
            let mixed_ctx = MixedCallCtx { sigs: msigs, ids: mixed_ids, poison_cell: cell };
            let mut cx = TypedCtx {
                vars: &vars,
                binder: &k.binder,
                binder_kind: if fsrc { NumKind::Float } else { NumKind::Int },
                f64_scalars: &f64_scalars,
                fn_ids,
                module,
                mixed: &mixed_ctx,
                poison: poison_var,
                host,
            };
            let (r, kind) = gen_value_typed(&mut b, &k.body, &mut cx);
            // The build gate re-derived the root via the same analysis this codegen mirrors,
            // so a mismatch here is a twin-drift bug, not a runtime condition.
            debug_assert!(kind == root, "mixed map root drifted between analysis and codegen");
            r
        } else {
            gen_value(&mut b, &k.body, &mut vars, fn_ids, module, elem_kind)
        };
        let iv3 = b.use_var(i_var);
        let doff = b.ins().imul_imm_s(iv3, 8);
        let dstp = b.use_var(dst_var);
        let daddr = b.ins().iadd(dstp, doff);
        b.ins().store(MemFlagsData::trusted(), r, daddr, 0);
    }

    let iv4 = b.use_var(i_var);
    let ni = b.ins().iadd_imm_s(iv4, 1);
    b.def_var(i_var, ni);
    b.ins().jump(header, &[]);
    b.seal_block(header);

    b.switch_to_block(exit_blk);
    b.seal_block(exit_blk);
    // A raising kernel reports its accumulated poison through the out-cell — written once,
    // at exit, so the loop itself carries the flag in a register.
    if let Some(pp) = poison_ptr {
        let pv = b.use_var(poison_var);
        b.ins().store(MemFlagsData::trusted(), pv, pp, 0);
    }
    if is_search {
        // Exhausted without a hit: `len` — or -1 when the f64 predicate met a NaN, so the
        // dispatch falls back to the loop that raises at the exact element.
        let lv = b.use_var(len_var);
        let ret = if matches!(elem_kind, NumKind::Float) || bails {
            let pv = b.use_var(poison_var);
            let bad = b.ins().icmp_imm_s(IntCC::NotEqual, pv, 0);
            let neg1 = b.ins().iconst(I64, -1);
            b.ins().select(bad, neg1, lv)
        } else {
            lv
        };
        b.ins().return_(&[ret]);
    } else if is_filter {
        let wv = b.use_var(w_var);
        // The f64 filter reports an accumulated NaN poison as -1 — the runner maps it to
        // `None` and the dispatch falls back to the bytecode loop, which raises the
        // interpreter's "cannot compare these values" at the exact element. The i64 pass
        // never writes the poison variable, so its return is the plain count as before.
        let ret = if !mixed && (matches!(elem_kind, NumKind::Float) || bails) {
            let pv = b.use_var(poison_var);
            let bad = b.ins().icmp_imm_s(IntCC::NotEqual, pv, 0);
            let neg1 = b.ins().iconst(I64, -1);
            b.ins().select(bad, neg1, wv)
        } else {
            wv
        };
        b.ins().return_(&[ret]);
    } else {
        b.ins().return_(&[]);
    }

    b.finalize(module.target_config());
    Some(())
}

/// Emit a fused pipeline as one native loop with no intermediate arrays. Threads each
/// element through the stages in registers (a `Map` transforms it; a `Filter` branches a
/// rejected element to the loop's continue block — stream fusion's *Skip*), then the sink
/// (`Collect`: `dst[w]=cur; w++`, return kept count; `Reduce`: `acc=red(acc,cur)`, return
/// acc). Source is an `Int` array (`src,…,len`) or a `range` counter (`start,end`).
/// Signatures: array+Collect `fn(src,dst,len)->i64`; array+Reduce `fn(src,len,init)->i64`;
/// range+Reduce `fn(start,end,init)->i64`. Integer arithmetic wraps, matching the oracle.
/// `int_src`: the scalar f64 fold's Int-source twin — i64 elements, promoted where the body
/// does, into an f64 accumulator (`xs.reduce(0.0, (acc, x) => acc + x)` over an Int array).
#[allow(clippy::too_many_arguments)] // the kernel's parts, and one shape flag
fn define_fused_kernel<'a>(
    module: &mut JITModule,
    ctx: &mut cranelift_codegen::Context,
    bctx: &mut FunctionBuilderContext,
    k: &'a crate::bytecode::FusedKernel,
    fn_ids: &HashMap<&'a str, FuncId>,
    host: &HostFns,
    int_src: bool,
) -> Option<()> {
    use crate::bytecode::{FusionSink, FusionStage};
    let is_reduce = matches!(k.sink, FusionSink::Reduce { .. });
    let n_acc = match &k.sink {
        FusionSink::Reduce { bodies, .. } => bodies.len(),
        _ => 0,
    };
    let tuple_reduce = n_acc > 1;
    // A float-flagged reduce sink folds a `Float` array (the VM dispatches it only on a
    // `Floats` source): scalar (1 slot) → the accumulator is `f64`; tuple (N>1) → every slot
    // is `f64`. The element is `f64` in both. The i64 paths keep `I64` throughout.
    let float_sink = matches!(&k.sink, FusionSink::Reduce { float: true, .. });
    let float_reduce = float_sink && n_acc == 1; // scalar f64 accumulator
    let float_tuple = float_sink && n_acc > 1; // N-slot f64 accumulator
    let acc_ty = if float_reduce { F64 } else { I64 }; // scalar accumulator register
    let slot_ty = if float_tuple { F64 } else { I64 }; // tuple slot register
    // The Int-source twin reads i64 elements into the f64 fold.
    let elem_ty = if float_sink && !int_src { F64 } else { I64 }; // Float-array element

    ctx.func.signature.call_conv = c_abi(module);
    ctx.func.signature.params.push(AbiParam::new(I64)); // src pointer / range start
    ctx.func.signature.params.push(AbiParam::new(I64)); // length / range end
    ctx.func.signature.params.push(AbiParam::new(acc_ty)); // init (f64 for a float reduce)
    // Scalar reduce / collect / count return one value (accumulator or kept count); a
    // tuple reduce instead writes its N slots back through the `acc_ptr` (param 3).
    if !tuple_reduce {
        ctx.func.signature.returns.push(AbiParam::new(acc_ty));
    }

    let mut b = FunctionBuilder::new(&mut ctx.func, bctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);
    let (p0, p1, p2) = (b.block_params(entry)[0], b.block_params(entry)[1], b.block_params(entry)[2]);

    let idx_var = b.declare_var(I64); // read cursor (array index `i`, or range counter `x`)
    let limit_var = b.declare_var(I64);
    let sink_var = b.declare_var(acc_ty); // scalar accumulator (f64 for a float reduce) / cursor
    let src_var = b.declare_var(I64);
    let dst_var = b.declare_var(I64);
    // A tuple reduce keeps its N slots in their own registers (loaded from `acc_ptr`); an
    // f64 tuple's slots are `f64`.
    let acc_vars: Vec<Variable> = (0..if tuple_reduce { n_acc } else { 0 })
        .map(|_| b.declare_var(slot_ty))
        .collect();
    let z = b.ins().iconst(I64, 0);

    // Wire the three params to roles by shape: range → (start,end,init?); array+reduce →
    // (src,len,init); array+count → (src,len,_); array+collect → (src,dst,len). The
    // accumulator (`sink_var`) starts at the reduce `init`, else 0 (a counter / write
    // cursor).
    if k.source_is_range {
        b.def_var(idx_var, p0); // x starts at `start`
        b.def_var(limit_var, p1); // `end`
        b.def_var(sink_var, if is_reduce { p2 } else { z });
        b.def_var(src_var, z);
        b.def_var(dst_var, z);
    } else {
        b.def_var(idx_var, z);
        b.def_var(src_var, p0);
        match &k.sink {
            FusionSink::Collect => {
                b.def_var(limit_var, p2); // len
                b.def_var(sink_var, z); // w = 0
                b.def_var(dst_var, p1);
            }
            FusionSink::Reduce { .. } => {
                b.def_var(limit_var, p1); // len
                b.def_var(sink_var, p2); // acc init
                b.def_var(dst_var, z);
            }
            FusionSink::Count => {
                b.def_var(limit_var, p1); // len
                b.def_var(sink_var, z); // counter = 0
                b.def_var(dst_var, z);
            }
        }
    }
    // A tuple reduce's third param is the `acc_ptr`; seed each slot register from it.
    // (`sink_var` was harmlessly set to the pointer above and stays unused.)
    if tuple_reduce {
        for (k2, &v) in acc_vars.iter().enumerate() {
            let loaded = b.ins().load(slot_ty, MemFlagsData::trusted(), p2, (k2 * 8) as i32);
            b.def_var(v, loaded);
        }
    }

    let header = b.create_block();
    let body = b.create_block();
    let cont = b.create_block();
    let exit = b.create_block();
    b.ins().jump(header, &[]);

    // header: idx < limit ?
    b.switch_to_block(header);
    let iv = b.use_var(idx_var);
    let lv = b.use_var(limit_var);
    let cond = b.ins().icmp(IntCC::SignedLessThan, iv, lv);
    b.ins().brif(cond, body, &[], exit, &[]);

    // body: load the element, run stages, run the sink.
    b.switch_to_block(body);
    b.seal_block(body);
    let elem = if k.source_is_range {
        b.use_var(idx_var) // the counter value itself
    } else {
        let i = b.use_var(idx_var);
        let off = b.ins().imul_imm_s(i, 8);
        let base = b.use_var(src_var);
        let addr = b.ins().iadd(base, off);
        // The element is `f64` for any float reduce (scalar or tuple — `Floats` source), else
        // `i64` (8 bytes either way). `elem_ty` (not `acc_ty`) so an f64 *tuple*, whose scalar
        // `acc_ty` is the unused `I64`, still loads an `f64` element.
        b.ins().load(elem_ty, MemFlagsData::trusted(), addr, 0)
    };
    let cur_var = b.declare_var(elem_ty);
    b.def_var(cur_var, elem);

    // Thread the element through the stages. A Map rebinds `cur`; a Filter splits the
    // straight-line body and sends a rejected element to `cont` (skip the sink).
    for stage in &k.stages {
        match stage {
            FusionStage::Map { binder, body: bexpr } => {
                let mut vars: HashMap<&'a str, Variable> = HashMap::new();
                vars.insert(binder.as_str(), cur_var);
                let nv = gen_value(&mut b, bexpr, &mut vars, fn_ids, module, NumKind::Int);
                b.def_var(cur_var, nv);
            }
            FusionStage::Filter { binder, body: bexpr } => {
                let mut vars: HashMap<&'a str, Variable> = HashMap::new();
                vars.insert(binder.as_str(), cur_var);
                let keep = gen_cond(&mut b, bexpr, &mut vars, fn_ids, module, NumKind::Int, None);
                let accept = b.create_block();
                b.ins().brif(keep, accept, &[], cont, &[]);
                b.switch_to_block(accept);
                b.seal_block(accept);
            }
        }
    }

    // sink
    match &k.sink {
        FusionSink::Collect => {
            let w = b.use_var(sink_var);
            let off = b.ins().imul_imm_s(w, 8);
            let base = b.use_var(dst_var);
            let addr = b.ins().iadd(base, off);
            let cur = b.use_var(cur_var);
            b.ins().store(MemFlagsData::trusted(), cur, addr, 0);
            let nw = b.ins().iadd_imm_s(w, 1);
            b.def_var(sink_var, nw);
        }
        FusionSink::Reduce { pa, pb, bodies, .. } => {
            if float_tuple {
                // N `f64` slots → N components, typed per-node over `{$acc0…(Float), pb(Float
                // element)}`, computed from the OLD slots then assigned.
                let mut binders: HashMap<&str, (Variable, NumKind)> = HashMap::new();
                for (k2, &v) in acc_vars.iter().enumerate() {
                    binders.insert(ACC_IDENTS[k2], (v, NumKind::Float));
                }
                binders.insert(pb.as_str(), (cur_var, NumKind::Float));
                let no_arrays: HashMap<&str, Variable> = HashMap::new();
                // No poison and no mixed table: this shape admits no user call at all (its
                // analysis `infer_f64_typed` guards its call arm on `!user_fns.contains`).
                let mut cx = F64Ctx {
                    binders: &mut binders,
                    arrays: &no_arrays,
                    poison: None,
                    fn_ids,
                    module,
                    mixed: None,
                    host,
                };
                let new_vals: Vec<ClValue> =
                    bodies.iter().map(|body| gen_f64_typed(&mut b, body, &mut cx).0).collect();
                for (k2, &v) in acc_vars.iter().enumerate() {
                    b.def_var(v, new_vals[k2]);
                }
            } else if tuple_reduce {
                // N slots → N components, computed from the OLD slots then assigned.
                let mut vars: HashMap<&'a str, Variable> = HashMap::new();
                for (k2, &v) in acc_vars.iter().enumerate() {
                    vars.insert(ACC_IDENTS[k2], v);
                }
                vars.insert(pb.as_str(), cur_var);
                let mut new_vals: Vec<ClValue> = Vec::with_capacity(n_acc);
                for body in bodies {
                    new_vals.push(gen_value(&mut b, body, &mut vars, fn_ids, module, NumKind::Int));
                }
                for (k2, &v) in acc_vars.iter().enumerate() {
                    b.def_var(v, new_vals[k2]);
                }
            } else if float_reduce {
                // The scalar `f64` accumulator: typed per node over `{pa (Float), pb (Float
                // element)}` — the same lowering the tuple form uses, and the twin of the
                // `infer_f64_typed` gate that admitted the body, so the transcendentals, `**`,
                // `let` and negation compile here too. No poison: the gate admits no `/`.
                let mut binders: HashMap<&str, (Variable, NumKind)> = HashMap::new();
                binders.insert(pa.as_str(), (sink_var, NumKind::Float));
                // The element is an Int in the Int-source twin: the typed lowering promotes it
                // exactly where the interpreter's `arith` does.
                binders.insert(pb.as_str(), (cur_var, if int_src { NumKind::Int } else { NumKind::Float }));
                let no_arrays: HashMap<&str, Variable> = HashMap::new();
                let mut cx = F64Ctx {
                    binders: &mut binders,
                    arrays: &no_arrays,
                    poison: None,
                    fn_ids,
                    module,
                    mixed: None,
                    host,
                };
                let (nacc, _) = gen_f64_typed(&mut b, &bodies[0], &mut cx);
                b.def_var(sink_var, nacc);
            } else {
                let mut vars: HashMap<&'a str, Variable> = HashMap::new();
                vars.insert(pa.as_str(), sink_var);
                vars.insert(pb.as_str(), cur_var);
                let nacc = gen_value(&mut b, &bodies[0], &mut vars, fn_ids, module, NumKind::Int);
                b.def_var(sink_var, nacc);
            }
        }
        FusionSink::Count => {
            // A surviving element bumps the counter; nothing is stored.
            let w = b.use_var(sink_var);
            let nw = b.ins().iadd_imm_s(w, 1);
            b.def_var(sink_var, nw);
        }
    }
    b.ins().jump(cont, &[]);

    // cont: advance the cursor and loop. (Predecessors: the sink fall-through plus every
    // filter's reject edge — all emitted above, so seal now.)
    b.switch_to_block(cont);
    b.seal_block(cont);
    let i = b.use_var(idx_var);
    let ni = b.ins().iadd_imm_s(i, 1);
    b.def_var(idx_var, ni);
    b.ins().jump(header, &[]);
    b.seal_block(header);

    b.switch_to_block(exit);
    b.seal_block(exit);
    if tuple_reduce {
        // Write the folded slots back through `acc_ptr`; no scalar return.
        for (k2, &v) in acc_vars.iter().enumerate() {
            let val = b.use_var(v);
            b.ins().store(MemFlagsData::trusted(), val, p2, (k2 * 8) as i32);
        }
        b.ins().return_(&[]);
    } else {
        let result = b.use_var(sink_var); // kept count (collect) or accumulator (reduce)
        b.ins().return_(&[result]);
    }

    b.finalize(module.target_config());
    Some(())
}

/// Loop context for a tail-self-recursive function body ([`build`]'s tail branch): the
/// function's own name, its parameter `Variable`s in declaration order (captured BEFORE
/// any `let` shadowing, so the back-edge rebinds the real parameters), the loop
/// header/exit blocks, and the result variable the exit block returns.
struct TailLoop<'p> {
    self_name: &'p str,
    params: &'p [Variable],
    hdr: Block,
    exit: Block,
    ret: Variable,
}

/// Generate a tail-self-recursive function body as a native loop. Tail positions — `if`
/// branches and `let` bodies, exactly what `self_calls_tail_only` admitted — recurse; a
/// tail self-call evaluates ALL its argument values first (they must read the *current*
/// parameters: `go(n - 1, acc + n)` reads the same `n` twice), then rebinds the parameter
/// Variables and jumps back to the header; any other expression is a value position —
/// compute it (self-free by eligibility), store the result, jump to the exit. Every path
/// terminates its block, so there is no merge block: the CFG is exactly a `while` loop.
fn gen_tail<'a>(
    b: &mut FunctionBuilder,
    e: &'a Expr,
    vars: &mut HashMap<&'a str, Variable>,
    fn_ids: &HashMap<&str, FuncId>,
    module: &mut JITModule,
    kind: NumKind,
    tl: &TailLoop,
) {
    match e {
        Expr::If { cond, then_branch, else_branch, .. } => {
            let then_b = b.create_block();
            let else_b = b.create_block();
            let cv = gen_cond(b, cond, vars, fn_ids, module, kind, None);
            b.ins().brif(cv, then_b, &[], else_b, &[]);
            b.switch_to_block(then_b);
            b.seal_block(then_b);
            gen_tail(b, then_branch, vars, fn_ids, module, kind, tl);
            b.switch_to_block(else_b);
            b.seal_block(else_b);
            gen_tail(b, else_branch, vars, fn_ids, module, kind, tl);
        }
        Expr::Let { bindings, body, .. } => {
            // Same shadow/restore discipline as `gen_value`'s Let — the map mutation
            // must be undone for a sibling `if` branch generated after this subtree.
            let mut saved: Vec<(&'a str, Option<Variable>)> = Vec::new();
            for (n, v) in bindings {
                let vv = gen_value(b, v, vars, fn_ids, module, kind);
                let var = b.declare_var(kind.cl_type());
                b.def_var(var, vv);
                saved.push((n.as_str(), vars.insert(n.as_str(), var)));
            }
            gen_tail(b, body, vars, fn_ids, module, kind, tl);
            for (n, old) in saved.into_iter().rev() {
                match old {
                    Some(o) => {
                        vars.insert(n, o);
                    }
                    None => {
                        vars.remove(n);
                    }
                }
            }
        }
        Expr::Call { name, args, .. } if name == tl.self_name => {
            // The back-edge. Evaluate every argument BEFORE rebinding any parameter —
            // later arguments read the pre-call parameter values, never a fresh rebind.
            let argv: Vec<ClValue> = args
                .iter()
                .map(|a| gen_value(b, a, vars, fn_ids, module, kind))
                .collect();
            for (var, v) in tl.params.iter().zip(argv) {
                b.def_var(*var, v);
            }
            b.ins().jump(tl.hdr, &[]);
        }
        other => {
            let v = gen_value(b, other, vars, fn_ids, module, kind);
            b.def_var(tl.ret, v);
            b.ins().jump(tl.exit, &[]);
        }
    }
}

/// Generate a mixed-eligible VALUE expression over a typed environment, returning the
/// value and its kind. The env-generalization of [`gen_value_typed`], mirroring
/// [`infer_typed_env`] node for node: Int⊗Int arms are byte-identical to `gen_value`'s
/// i64 codegen; a Float side promotes the Int side via `fcvt_from_sint` (the
/// interpreter's numeric promotion); builtins follow the interpreter's kinds exactly.
/// Bail to `poison` before a native `srem`/`sdiv` that would TRAP. Two inputs do:
/// a zero divisor (which the interpreter RAISES on), and `(i64::MIN, -1)` (which the
/// interpreter does NOT raise on — it wraps — but which traps natively, so the VM has to
/// produce it). Both are immediate bails rather than accumulate-and-store, for the reason
/// the `/` arm records: a tail loop can be infinite, so the error cannot wait.
fn div_guard(b: &mut FunctionBuilder, lv: ClValue, rv: ClValue, poison: Block) {
    let zero = b.ins().iconst(I64, 0);
    let is_zero = b.ins().icmp(IntCC::Equal, rv, zero);
    let min = b.ins().iconst(I64, i64::MIN);
    let neg1 = b.ins().iconst(I64, -1);
    let l_min = b.ins().icmp(IntCC::Equal, lv, min);
    let r_neg1 = b.ins().icmp(IntCC::Equal, rv, neg1);
    let overflow = b.ins().band(l_min, r_neg1);
    let bad = b.ins().bor(is_zero, overflow);
    let cont = b.create_block();
    b.ins().brif(bad, poison, &[], cont, &[]);
    b.switch_to_block(cont);
    b.seal_block(cont);
}

/// [`div_guard`] for a typed kernel, whose poison is a flag it returns at the end rather than
/// a block: a zero divisor, where the walker raises, and `(i64::MIN, -1)`, which the walker
/// wraps but `srem`/`sdiv` trap on, set the flag (the VM then runs the bytecode loop, which
/// raises or wraps as the walker does), and the divisor answered is 1 there, so the native
/// division that follows cannot trap and its (discarded) result is defined.
fn typed_div_guard(b: &mut FunctionBuilder, lv: ClValue, rv: ClValue, poison: Variable) -> ClValue {
    let zero = b.ins().iconst(I64, 0);
    let is_zero = b.ins().icmp(IntCC::Equal, rv, zero);
    let min = b.ins().iconst(I64, i64::MIN);
    let neg1 = b.ins().iconst(I64, -1);
    let l_min = b.ins().icmp(IntCC::Equal, lv, min);
    let r_neg1 = b.ins().icmp(IntCC::Equal, rv, neg1);
    let overflow = b.ins().band(l_min, r_neg1);
    let bad = b.ins().bor(is_zero, overflow);
    let bad64 = b.ins().uextend(I64, bad);
    let pv = b.use_var(poison);
    let npv = b.ins().bor(pv, bad64);
    b.def_var(poison, npv);
    let one = b.ins().iconst(I64, 1);
    b.ins().select(bad, one, rv)
}

/// Bail to `poison` when a shift count leaves `0..=63`, which the interpreter raises on
/// and where a native shift is undefined.
fn shift_guard(b: &mut FunctionBuilder, rv: ClValue, poison: Block) {
    let zero = b.ins().iconst(I64, 0);
    let below = b.ins().icmp(IntCC::SignedLessThan, rv, zero);
    let sixty_four = b.ins().iconst(I64, 64);
    let above = b.ins().icmp(IntCC::SignedGreaterThanOrEqual, rv, sixty_four);
    let bad = b.ins().bor(below, above);
    let cont = b.create_block();
    b.ins().brif(bad, poison, &[], cont, &[]);
    b.switch_to_block(cont);
    b.seal_block(cont);
}

fn gen_value_env<'a>(
    b: &mut FunctionBuilder,
    e: &'a Expr,
    vars: &HashMap<&'a str, Variable>,
    env: &HashMap<&'a str, NumKind>,
    module: &mut JITModule,
    tl: &MixedTail,
) -> (ClValue, NumKind) {
    match e {
        Expr::Int(i) => (b.ins().iconst(I64, *i), NumKind::Int),
        Expr::Float(f) => (b.ins().f64const(*f), NumKind::Float),
        Expr::Ident { name, .. } => (b.use_var(vars[name.as_str()]), env[name.as_str()]),
        Expr::Binary { op, left, right, .. } => {
            let (lv, lk) = gen_value_env(b, left, vars, env, module, tl);
            let (rv, rk) = gen_value_env(b, right, vars, env, module, tl);
            // `/` is ALWAYS float division in Helix (`10 / 2 == 5.0`), so it takes the f64
            // branch even for two `Int` operands.
            if lk == NumKind::Int && rk == NumKind::Int && !matches!(op, BinOp::Div | BinOp::Pow) {
                let v = match op {
                    BinOp::Add => b.ins().iadd(lv, rv),
                    BinOp::Sub => b.ins().isub(lv, rv),
                    BinOp::Mul => b.ins().imul(lv, rv),
                    // `%` and `//` are EUCLIDEAN in Helix, not truncating:
                    //   7 % -3 == 1   7 // -3 == -2      -7 % 3 == 2   -7 // 3 == -3
                    // The old lowering was correct only because the gate guaranteed a
                    // POSITIVE constant — adding `rv` back is `rem_euclid` only for
                    // `rv > 0`, and subtracting one is floor only for `rv > 0`. These are
                    // the general forms, matching `i64::rem_euclid` / `div_euclid`
                    // instruction for instruction, wrapping included.
                    BinOp::Mod => {
                        div_guard(b, lv, rv, tl.poison_blk);
                        let zero = b.ins().iconst(I64, 0);
                        let rem = b.ins().srem(lv, rv);
                        // `wrapping_abs`, which is what `rem_euclid` uses: `abs(i64::MIN)`
                        // is not representable and wraps back to itself, and the `iadd`
                        // below wraps with it — so this stays exact for every divisor.
                        let neg_r = b.ins().ineg(rv);
                        let r_pos = b.ins().icmp(IntCC::SignedGreaterThan, rv, zero);
                        let abs_r = b.ins().select(r_pos, rv, neg_r);
                        let fixed = b.ins().iadd(rem, abs_r);
                        let is_neg = b.ins().icmp(IntCC::SignedLessThan, rem, zero);
                        b.ins().select(is_neg, fixed, rem)
                    }
                    BinOp::FloorDiv => {
                        div_guard(b, lv, rv, tl.poison_blk);
                        let zero = b.ins().iconst(I64, 0);
                        let q = b.ins().sdiv(lv, rv);
                        let rem = b.ins().srem(lv, rv);
                        // `div_euclid`: step the quotient AWAY from zero when the
                        // remainder is negative — down for a positive divisor, up for a
                        // negative one. The old `q - 1` was the `rv > 0` half only.
                        let qm1 = b.ins().iadd_imm_s(q, -1);
                        let qp1 = b.ins().iadd_imm_s(q, 1);
                        let r_pos = b.ins().icmp(IntCC::SignedGreaterThan, rv, zero);
                        let adj = b.ins().select(r_pos, qm1, qp1);
                        let is_neg = b.ins().icmp(IntCC::SignedLessThan, rem, zero);
                        b.ins().select(is_neg, adj, q)
                    }
                    BinOp::BitAnd => b.ins().band(lv, rv),
                    BinOp::BitOr => b.ins().bor(lv, rv),
                    BinOp::BitXor => b.ins().bxor(lv, rv),
                    // A constant in range keeps the immediate form (no count register,
                    // no guard); anything else is guarded and shifted by the register.
                    BinOp::Shl => match **right {
                        Expr::Int(n) if (0..=63).contains(&n) => b.ins().ishl_imm_u(lv, n),
                        _ => {
                            shift_guard(b, rv, tl.poison_blk);
                            b.ins().ishl(lv, rv)
                        }
                    },
                    // `>>` on i64 is arithmetic (sign-extending) in Rust -> `sshr`.
                    BinOp::Shr => match **right {
                        Expr::Int(n) if (0..=63).contains(&n) => b.ins().sshr_imm_u(lv, n),
                        _ => {
                            shift_guard(b, rv, tl.poison_blk);
                            b.ins().sshr(lv, rv)
                        }
                    },
                    _ => unreachable!("ineligible operator reached mixed-env codegen"),
                };
                (v, NumKind::Int)
            } else {
                let lf = if lk == NumKind::Int { b.ins().fcvt_from_sint(F64, lv) } else { lv };
                let rf = if rk == NumKind::Int { b.ins().fcvt_from_sint(F64, rv) } else { rv };
                let v = match op {
                    BinOp::Add => b.ins().fadd(lf, rf),
                    BinOp::Sub => b.ins().fsub(lf, rf),
                    BinOp::Mul => b.ins().fmul(lf, rf),
                    // Any eligible divisor: a zero one is inf/NaN on every engine (ADR 0048),
                    // exactly what `fdiv` answers, so there is nothing to bail on — unlike the
                    // NaN-compare bail, which stays immediate for the reason it always had.
                    BinOp::Div => b.ins().fdiv(lf, rf),
                    // `**`: the walker's `powi`/`powf` rule, as a host call. Never raises.
                    BinOp::Pow => tl.host.call_pow(module, b, lf, rf),
                    _ => unreachable!("ineligible operator reached mixed-env codegen"),
                };
                (v, NumKind::Float)
            }
        }
        Expr::Unary { op: UnOp::Neg, expr, .. } => {
            let (v, k) = gen_value_env(b, expr, vars, env, module, tl);
            match k {
                NumKind::Int => (b.ins().ineg(v), NumKind::Int),
                NumKind::Float => (b.ins().fneg(v), NumKind::Float),
            }
        }
        Expr::Call { name, args, .. } => {
            if tl.sigs.contains_key(name.as_str()) {
                // A mixed sibling: generate the arguments, take the READING compiled for
                // exactly their kinds (`infer_typed_env` admitted the call only if one
                // exists), marshal to the bits ABI (Float → raw bits in i64 slots), pass OUR
                // poison pointer as its trailing slot, call.
                let generated: Vec<(ClValue, NumKind)> =
                    args.iter().map(|a| gen_value_env(b, a, vars, env, module, tl)).collect();
                let kinds: Vec<NumKind> = generated.iter().map(|(_, k)| *k).collect();
                let Some((r, sig)) = sig_reading(tl.sigs, name, &kinds) else {
                    unreachable!("a mixed call with no reading for its argument kinds reached codegen")
                };
                let fref = module.declare_func_in_func(tl.ids[name.as_str()][r], b.func);
                let mut argv: Vec<ClValue> = Vec::with_capacity(args.len() + 1);
                for (v, ak) in generated {
                    argv.push(match ak {
                        NumKind::Int => v,
                        NumKind::Float => b.ins().bitcast(I64, MemFlagsData::new(), v),
                    });
                }
                argv.push(tl.poison_ptr);
                let call = b.ins().call(fref, &argv);
                let raw = b.inst_results(call)[0];
                // The callee shares our poison flag: if it NaN-bailed, bail HERE too —
                // otherwise this body could keep looping on a garbage 0 result where
                // the bytecode re-run would have raised immediately.
                let p = b.ins().load(I8, MemFlagsData::trusted(), tl.poison_ptr, 0);
                let cont = b.create_block();
                b.ins().brif(p, tl.poison_blk, &[], cont, &[]);
                b.switch_to_block(cont);
                b.seal_block(cont);
                let v = match sig.ret {
                    NumKind::Int => raw,
                    NumKind::Float => b.ins().bitcast(F64, MemFlagsData::new(), raw),
                };
                return (v, sig.ret);
            }
            match name.as_str() {
                "sqrt" => {
                    let (av, ak) = gen_value_env(b, &args[0], vars, env, module, tl);
                    let af =
                        if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                    (b.ins().sqrt(af), NumKind::Float)
                }
                // `hypot` and `log(x, base)`: a host call on two promoted arguments.
                n if args.len() == 2 && crate::jit::jit_host_binary(n).is_some() => {
                    let (av, ak) = gen_value_env(b, &args[0], vars, env, module, tl);
                    let af =
                        if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                    let (bv, bk) = gen_value_env(b, &args[1], vars, env, module, tl);
                    let bf =
                        if bk == NumKind::Int { b.ins().fcvt_from_sint(F64, bv) } else { bv };
                    (tl.host.call_binary(module, b, n, af, bf), NumKind::Float)
                }
                // The transcendentals: a host call to the walker's own function.
                n if crate::jit::jit_host_unary(n).is_some() => {
                    let (av, ak) = gen_value_env(b, &args[0], vars, env, module, tl);
                    let af =
                        if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                    (tl.host.call_unary(module, b, n, af), NumKind::Float)
                }
                // `to_float` IS that promotion with nothing applied after it: an `i64` becomes
                // `f64` via `fcvt_from_sint` (the interpreter's `*i as f64`), and an `f64`
                // passes through unchanged.
                "to_float" => {
                    let (av, ak) = gen_value_env(b, &args[0], vars, env, module, tl);
                    let af =
                        if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                    (af, NumKind::Float)
                }
                "abs" => {
                    let (av, ak) = gen_value_env(b, &args[0], vars, env, module, tl);
                    match ak {
                        NumKind::Int => (b.ins().iabs(av), NumKind::Int),
                        NumKind::Float => (b.ins().fabs(av), NumKind::Float),
                    }
                }
                // `to_int`: saturating float->int, the identity on an `Int`. `fcvt_to_sint_sat`
                // matches the interpreter exactly -- NaN to 0, +-inf to the i64 extremes.
                "to_int" => {
                    let (av, ak) = gen_value_env(b, &args[0], vars, env, module, tl);
                    match ak {
                        NumKind::Int => (av, NumKind::Int),
                        NumKind::Float => (b.ins().fcvt_to_sint_sat(I64, av), NumKind::Int),
                    }
                }
                // `sign`: 1 / -1 / 0. Both comparisons are FALSE for NaN, so the selects fall
                // through to 0 -- which is what the interpreter returns for NaN (it compares
                // rather than using `signum`, which would propagate NaN).
                "sign" => {
                    let (av, ak) = gen_value_env(b, &args[0], vars, env, module, tl);
                    let one = b.ins().iconst(I64, 1);
                    let neg = b.ins().iconst(I64, -1);
                    let zero = b.ins().iconst(I64, 0);
                    let (gt, lt) = match ak {
                        NumKind::Int => {
                            let z = b.ins().iconst(I64, 0);
                            (
                                b.ins().icmp(IntCC::SignedGreaterThan, av, z),
                                b.ins().icmp(IntCC::SignedLessThan, av, z),
                            )
                        }
                        NumKind::Float => {
                            let z = b.ins().f64const(0.0);
                            (
                                b.ins().fcmp(FloatCC::GreaterThan, av, z),
                                b.ins().fcmp(FloatCC::LessThan, av, z),
                            )
                        }
                    };
                    let lo = b.ins().select(lt, neg, zero);
                    (b.ins().select(gt, one, lo), NumKind::Int)
                }
                "min" | "max" => {
                    let (av, ak) = gen_value_env(b, &args[0], vars, env, module, tl);
                    let (cv, _ck) = gen_value_env(b, &args[1], vars, env, module, tl);
                    let le = name == "min";
                    let cc =
                        if le { FloatCC::LessThanOrEqual } else { FloatCC::GreaterThanOrEqual };
                    match ak {
                        NumKind::Int => {
                            let af = b.ins().fcvt_from_sint(F64, av);
                            let cf = b.ins().fcvt_from_sint(F64, cv);
                            let keep = b.ins().fcmp(cc, af, cf);
                            (b.ins().select(keep, av, cv), NumKind::Int)
                        }
                        NumKind::Float => {
                            let keep = b.ins().fcmp(cc, av, cv);
                            (b.ins().select(keep, av, cv), NumKind::Float)
                        }
                    }
                }
                _ => unreachable!("ineligible call reached mixed-env codegen"),
            }
        }
        _ => unreachable!("ineligible mixed-env expr reached codegen"),
    }
}

/// Generate a mixed-eligible condition (see [`cond_typed_ok`]): `and`/`or` as
/// `band`/`bor` of sub-conditions (both sides pure, so eager evaluation is
/// observationally identical to short-circuiting for VALUES — and a NaN in an eagerly-
/// evaluated side that the interpreter would have short-circuited past just triggers
/// the poison FALLBACK, which re-runs on bytecode and short-circuits correctly);
/// comparisons pick `icmp`/`fcmp` by their (same-kind, per eligibility) operand kind.
///
/// Every FLOAT comparison is NaN-guarded: the interpreter RAISES on an unordered
/// compare, so `fcmp Unordered` branches to the poison block FIRST — the ordered
/// compare only runs on ordered operands. The bail must be immediate: a tail loop can
/// be infinite, and a NaN inside one must error like the interpreter, not spin.
fn gen_cond_env<'a>(
    b: &mut FunctionBuilder,
    e: &'a Expr,
    vars: &HashMap<&'a str, Variable>,
    env: &HashMap<&'a str, NumKind>,
    module: &mut JITModule,
    tl: &MixedTail,
) -> ClValue {
    match e {
        Expr::Binary { op: BinOp::And, left, right, .. } => {
            let l = gen_cond_env(b, left, vars, env, module, tl);
            let r = gen_cond_env(b, right, vars, env, module, tl);
            b.ins().band(l, r)
        }
        Expr::Binary { op: BinOp::Or, left, right, .. } => {
            let l = gen_cond_env(b, left, vars, env, module, tl);
            let r = gen_cond_env(b, right, vars, env, module, tl);
            b.ins().bor(l, r)
        }
        Expr::Binary { op, left, right, .. } => {
            let (l, lk) = gen_value_env(b, left, vars, env, module, tl);
            let (r, _rk) = gen_value_env(b, right, vars, env, module, tl);
            match lk {
                NumKind::Int => {
                    let cc = match op {
                        BinOp::Lt => IntCC::SignedLessThan,
                        BinOp::Gt => IntCC::SignedGreaterThan,
                        BinOp::Le => IntCC::SignedLessThanOrEqual,
                        BinOp::Ge => IntCC::SignedGreaterThanOrEqual,
                        BinOp::Eq => IntCC::Equal,
                        BinOp::Ne => IntCC::NotEqual,
                        _ => unreachable!("only comparisons reach mixed cond codegen"),
                    };
                    b.ins().icmp(cc, l, r)
                }
                NumKind::Float => {
                    // NaN bail: unordered operands → poison block (→ VM fallback →
                    // the interpreter's "cannot compare these values (NaN?)" error).
                    let uno = b.ins().fcmp(FloatCC::Unordered, l, r);
                    let ordered = b.create_block();
                    b.ins().brif(uno, tl.poison_blk, &[], ordered, &[]);
                    b.switch_to_block(ordered);
                    b.seal_block(ordered);
                    let cc = match op {
                        BinOp::Lt => FloatCC::LessThan,
                        BinOp::Gt => FloatCC::GreaterThan,
                        BinOp::Le => FloatCC::LessThanOrEqual,
                        BinOp::Ge => FloatCC::GreaterThanOrEqual,
                        BinOp::Eq => FloatCC::Equal,
                        BinOp::Ne => FloatCC::NotEqual,
                        _ => unreachable!("only comparisons reach mixed cond codegen"),
                    };
                    b.ins().fcmp(cc, l, r)
                }
            }
        }
        _ => unreachable!("ineligible condition reached mixed cond codegen"),
    }
}

/// Loop context for a MIXED tail-recursive body ([`build`]'s mixed pass) — the typed
/// sibling of [`TailLoop`]: parameter Variables AND their kinds in declaration order,
/// plus the NaN-poison machinery (see [`MixedFn`]): float comparisons bail to
/// `poison_blk` on an unordered operand, mirroring the interpreter's NaN-compare error.
struct MixedTail<'p> {
    self_name: &'p str,
    params: &'p [Variable],
    param_kinds: &'p [NumKind],
    hdr: Block,
    exit: Block,
    ret: Variable,
    /// Target of the NaN-compare / poisoned-callee bail; it stores 1 through the
    /// poison pointer and returns.
    poison_blk: Block,
    /// This function's poison out-param — passed through to mixed CALLEES (one shared
    /// bail flag for the whole native call chain) and checked after each callee call.
    poison_ptr: ClValue,
    /// The mixed siblings this body may call (all declared before any body is
    /// defined, so a later function can call an earlier one — `escape` → `step`).
    sigs: &'p HashMap<&'p str, Vec<MixedSig>>,
    /// Their codegen identities, keyed by the same names and listed by the same reading
    /// index — parallel to `sigs`, which is id-free so its inference can also run at
    /// bytecode-compile time.
    ids: &'p HashMap<&'p str, Vec<FuncId>>,
    /// The host functions a body may call: the transcendentals and `**`.
    host: &'p HostFns,
}

/// Generate a mixed tail-recursive body as a native loop — [`gen_tail`]'s typed sibling,
/// with the SAME structure (if branches / let bodies recurse; a tail self-call evaluates
/// ALL argument values before rebinding any parameter Variable; a value position stores
/// the result and jumps to the exit) but per-node kinds via [`gen_value_env`] /
/// [`gen_cond_env`], and `let` threading BOTH the Variable map and the kind env.
fn gen_tail_mixed<'a>(
    b: &mut FunctionBuilder,
    e: &'a Expr,
    vars: &mut HashMap<&'a str, Variable>,
    env: &mut HashMap<&'a str, NumKind>,
    module: &mut JITModule,
    tl: &MixedTail,
) {
    match e {
        Expr::If { cond, then_branch, else_branch, .. } => {
            let then_b = b.create_block();
            let else_b = b.create_block();
            let cv = gen_cond_env(b, cond, vars, env, module, tl);
            b.ins().brif(cv, then_b, &[], else_b, &[]);
            b.switch_to_block(then_b);
            b.seal_block(then_b);
            gen_tail_mixed(b, then_branch, vars, env, module, tl);
            b.switch_to_block(else_b);
            b.seal_block(else_b);
            gen_tail_mixed(b, else_branch, vars, env, module, tl);
        }
        Expr::Let { bindings, body, .. } => {
            let mut saved: Vec<(&'a str, Option<Variable>, Option<NumKind>)> = Vec::new();
            for (n, v) in bindings {
                let (vv, vk) = gen_value_env(b, v, vars, env, module, tl);
                let var = b.declare_var(vk.cl_type());
                b.def_var(var, vv);
                saved.push((
                    n.as_str(),
                    vars.insert(n.as_str(), var),
                    env.insert(n.as_str(), vk),
                ));
            }
            gen_tail_mixed(b, body, vars, env, module, tl);
            for (n, old_var, old_kind) in saved.into_iter().rev() {
                match old_var {
                    Some(o) => {
                        vars.insert(n, o);
                    }
                    None => {
                        vars.remove(n);
                    }
                }
                match old_kind {
                    Some(o) => {
                        env.insert(n, o);
                    }
                    None => {
                        env.remove(n);
                    }
                }
            }
        }
        Expr::Call { name, args, .. } if name == tl.self_name => {
            // Evaluate every argument BEFORE rebinding any parameter (same discipline as
            // `gen_tail`); eligibility (`mixed_tail_ret_kind`) proved each arg's kind
            // equals the annotated param kind — re-asserted here so any drift between
            // the two walkers fails fast instead of emitting a wrongly-typed rebind.
            let argv: Vec<ClValue> = args
                .iter()
                .zip(tl.param_kinds)
                .map(|(a, &k)| {
                    let (v, ak) = gen_value_env(b, a, vars, env, module, tl);
                    debug_assert!(ak == k, "tail-call arg kind drifted from the param kind");
                    let _ = k;
                    v
                })
                .collect();
            for (var, v) in tl.params.iter().zip(argv) {
                b.def_var(*var, v);
            }
            b.ins().jump(tl.hdr, &[]);
        }
        other => {
            let (v, _k) = gen_value_env(b, other, vars, env, module, tl);
            b.def_var(tl.ret, v);
            b.ins().jump(tl.exit, &[]);
        }
    }
}

fn gen_value<'a>(
    b: &mut FunctionBuilder,
    e: &'a Expr,
    vars: &mut HashMap<&'a str, Variable>,
    fn_ids: &HashMap<&str, FuncId>,
    module: &mut JITModule,
    kind: NumKind,
) -> ClValue {
    match e {
        Expr::Int(i) => match kind {
            NumKind::Int => b.ins().iconst(I64, *i),
            NumKind::Float => b.ins().f64const(*i as f64),
        },
        Expr::Float(f) => b.ins().f64const(*f),
        Expr::Ident { name, .. } => {
            let var = vars[name.as_str()];
            b.use_var(var)
        }
        Expr::Binary { op, left, right, .. } => {
            let l = gen_value(b, left, vars, fn_ids, module, kind);
            let r = gen_value(b, right, vars, fn_ids, module, kind);
            match (kind, op) {
                (NumKind::Int, BinOp::Add) => b.ins().iadd(l, r),
                (NumKind::Int, BinOp::Sub) => b.ins().isub(l, r),
                (NumKind::Int, BinOp::Mul) => b.ins().imul(l, r),
                (NumKind::Int, BinOp::Mod) => {
                    // `a.rem_euclid(b)` for a positive constant `b` (guaranteed by
                    // `value_eligible`): `r = a % b; if r < 0 { r + b } else { r }`.
                    // `b > 0` also avoids the `srem(i64::MIN, -1)` overflow trap.
                    let rem = b.ins().srem(l, r);
                    let zero = b.ins().iconst(I64, 0);
                    let fixed = b.ins().iadd(rem, r);
                    let is_neg = b.ins().icmp(IntCC::SignedLessThan, rem, zero);
                    b.ins().select(is_neg, fixed, rem)
                }
                (NumKind::Int, BinOp::BitAnd) => b.ins().band(l, r),
                (NumKind::Int, BinOp::BitOr) => b.ins().bor(l, r),
                (NumKind::Int, BinOp::BitXor) => b.ins().bxor(l, r),
                (NumKind::Int, BinOp::Shl) => {
                    // Constant shift in 0..=63 (guaranteed by `value_eligible`); the
                    // immediate form avoids computing a throwaway count value.
                    let n = if let Expr::Int(n) = **right { n } else { unreachable!() };
                    b.ins().ishl_imm_u(l, n)
                }
                (NumKind::Int, BinOp::Shr) => {
                    // `>>` on i64 is arithmetic (sign-extending) in Rust → `sshr`.
                    let n = if let Expr::Int(n) = **right { n } else { unreachable!() };
                    b.ins().sshr_imm_u(l, n)
                }
                (NumKind::Int, BinOp::FloorDiv) => {
                    // `a.div_euclid(d)` for a positive constant `d`: `q = a / d`, then
                    // `q - 1` when the remainder is negative (floor for `d > 0`). A
                    // positive constant `d` keeps `sdiv`/`srem` trap-free.
                    let q = b.ins().sdiv(l, r);
                    let rem = b.ins().srem(l, r);
                    let zero = b.ins().iconst(I64, 0);
                    let is_neg = b.ins().icmp(IntCC::SignedLessThan, rem, zero);
                    let qm1 = b.ins().iadd_imm_s(q, -1);
                    b.ins().select(is_neg, qm1, q)
                }
                (NumKind::Float, BinOp::Add) => b.ins().fadd(l, r),
                (NumKind::Float, BinOp::Sub) => b.ins().fsub(l, r),
                (NumKind::Float, BinOp::Mul) => b.ins().fmul(l, r),
                // `Div` is deliberately not eligible (see `value_eligible`): native
                // `fdiv` returns inf where the interpreter errors on /0.
                _ => unreachable!("ineligible operator reached codegen"),
            }
        }
        Expr::Call { name, args, .. } => {
            // An eligible user function is in `fn_ids` (call it); otherwise eligibility
            // guaranteed a recognized pure scalar builtin (emit it inline). The `fn_ids`
            // lookup is what makes a user function shadowing `min`/`max`/`abs` dispatch to
            // the user's function, never the builtin op.
            if let Some(&fid) = fn_ids.get(name.as_str()) {
                let fref = module.declare_func_in_func(fid, b.func);
                let argv: Vec<ClValue> = args
                    .iter()
                    .map(|a| gen_value(b, a, vars, fn_ids, module, kind))
                    .collect();
                let call = b.ins().call(fref, &argv);
                b.inst_results(call)[0]
            } else if kind == NumKind::Float {
                gen_builtin_f64(b, name, args, vars, fn_ids, module)
            } else {
                gen_builtin_i64(b, name, args, vars, fn_ids, module)
            }
        }
        Expr::If { cond, then_branch, else_branch, .. } => {
            let then_b = b.create_block();
            let else_b = b.create_block();
            let merge_b = b.create_block();

            let cv = gen_cond(b, cond, vars, fn_ids, module, kind, None);
            b.ins().brif(cv, then_b, &[], else_b, &[]);

            let rvar = b.declare_var(kind.cl_type());

            b.switch_to_block(then_b);
            b.seal_block(then_b);
            let tv = gen_value(b, then_branch, vars, fn_ids, module, kind);
            b.def_var(rvar, tv);
            b.ins().jump(merge_b, &[]);

            b.switch_to_block(else_b);
            b.seal_block(else_b);
            let ev = gen_value(b, else_branch, vars, fn_ids, module, kind);
            b.def_var(rvar, ev);
            b.ins().jump(merge_b, &[]);

            b.switch_to_block(merge_b);
            b.seal_block(merge_b);
            b.use_var(rvar)
        }
        Expr::Let { bindings, body, .. } => {
            let mut saved: Vec<(&'a str, Option<Variable>)> = Vec::new();
            for (n, v) in bindings {
                let vv = gen_value(b, v, vars, fn_ids, module, kind);
                let var = b.declare_var(kind.cl_type());
                b.def_var(var, vv);
                saved.push((n.as_str(), vars.insert(n.as_str(), var)));
            }
            let r = gen_value(b, body, vars, fn_ids, module, kind);
            for (n, old) in saved.into_iter().rev() {
                match old {
                    Some(o) => {
                        vars.insert(n, o);
                    }
                    None => {
                        vars.remove(n);
                    }
                }
            }
            r
        }
        // Unary negation: `ineg` wraps like the interpreter's `wrapping_neg`; `fneg`
        // is the exact IEEE sign flip of the interpreter's `-f`.
        Expr::Unary { op: UnOp::Neg, expr, .. } => {
            let v = gen_value(b, expr, vars, fn_ids, module, kind);
            match kind {
                NumKind::Int => b.ins().ineg(v),
                NumKind::Float => b.ins().fneg(v),
            }
        }
        Expr::Match { scrutinee, arms, .. } => gen_match(b, scrutinee, arms, vars, fn_ids, module, kind),
        // `arr[counter]` in a reduce kernel: `recv` is an array capture whose base pointer
        // was loaded into `vars` (an i64 slot holding the pointer), `index` is the i64 loop
        // counter. The VM pre-checked the whole counter range is in bounds, so this raw load
        // is safe. Only the reduce-indexed path admits `Index` (map/filter eligibility rejects
        // it), and that path is always `i64` today, so the element load is `I64` (the f64
        // element variant lands with its own codegen). Address = base + idx*8.
        Expr::Index { recv, index, .. } => {
            let name = match &**recv {
                Expr::Ident { name, .. } => name.as_str(),
                _ => unreachable!("ineligible index receiver reached codegen"),
            };
            let base = b.use_var(vars[name]);
            let idx = gen_value(b, index, vars, fn_ids, module, NumKind::Int);
            let off = b.ins().imul_imm_s(idx, 8);
            let addr = b.ins().iadd(base, off);
            b.ins().load(I64, MemFlagsData::trusted(), addr, 0)
        }
        _ => unreachable!("ineligible node reached codegen"),
    }
}

/// Lower an `i64`-scrutinee `match` to an if/else chain (arms tried in order; the first
/// whose pattern matches *and* guard holds wins). Eligibility (`match_eligible`) guarantees
/// the final arm is an unguarded catch-all (`_`/binder), so some arm always yields a value
/// — the native code is total, matching every reachable case of the interpreter. A `Bind`
/// pattern binds the scrutinee for that arm's guard and body. Guards are pure `i64`
/// conditions, so evaluating one whose pattern didn't match is harmless (same value).
fn gen_match<'a>(
    b: &mut FunctionBuilder,
    scrutinee: &'a Expr,
    arms: &'a [crate::ast::MatchArm],
    vars: &mut HashMap<&'a str, Variable>,
    fn_ids: &HashMap<&str, FuncId>,
    module: &mut JITModule,
    kind: NumKind,
) -> ClValue {
    use crate::ast::Pattern;
    let sv = gen_value(b, scrutinee, vars, fn_ids, module, kind);
    let rvar = b.declare_var(kind.cl_type());
    let merge = b.create_block();
    for arm in arms {
        // A `Bind` introduces its name (= the scrutinee value) for this arm's guard + body.
        let saved = if let Pattern::Bind(name) = &arm.pattern {
            let var = b.declare_var(I64);
            b.def_var(var, sv);
            Some((name.as_str(), vars.insert(name.as_str(), var)))
        } else {
            None
        };
        let unconditional =
            arm.guard.is_none() && matches!(arm.pattern, Pattern::Wildcard | Pattern::Bind(_));
        if unconditional {
            let bv = gen_value(b, &arm.body, vars, fn_ids, module, kind);
            b.def_var(rvar, bv);
            b.ins().jump(merge, &[]);
            if let Some((name, prev)) = saved {
                restore_var(vars, name, prev);
            }
            break; // a catch-all is terminal — later arms are unreachable
        }
        let cond = gen_arm_cond(b, sv, &arm.pattern, &arm.guard, vars, fn_ids, module);
        let take = b.create_block();
        let next = b.create_block();
        b.ins().brif(cond, take, &[], next, &[]);
        b.switch_to_block(take);
        b.seal_block(take);
        let bv = gen_value(b, &arm.body, vars, fn_ids, module, kind);
        b.def_var(rvar, bv);
        b.ins().jump(merge, &[]);
        b.switch_to_block(next);
        b.seal_block(next);
        if let Some((name, prev)) = saved {
            restore_var(vars, name, prev);
        }
    }
    b.switch_to_block(merge);
    b.seal_block(merge);
    b.use_var(rvar)
}

fn restore_var<'a>(vars: &mut HashMap<&'a str, Variable>, name: &'a str, prev: Option<Variable>) {
    match prev {
        Some(p) => {
            vars.insert(name, p);
        }
        None => {
            vars.remove(name);
        }
    }
}

/// The boolean condition for taking a (non-catch-all) match arm: the pattern test ANDed
/// with the guard (if any). `Int(n)` → `sv == n`; `Or([n…])` → the OR of those; a guarded
/// `Bind`/`_` has no pattern test, so the condition is the guard alone.
fn gen_arm_cond<'a>(
    b: &mut FunctionBuilder,
    sv: ClValue,
    pattern: &'a crate::ast::Pattern,
    guard: &'a Option<Expr>,
    vars: &mut HashMap<&'a str, Variable>,
    fn_ids: &HashMap<&str, FuncId>,
    module: &mut JITModule,
) -> ClValue {
    use crate::ast::Pattern;
    let pat = match pattern {
        Pattern::Int(n) => Some(b.ins().icmp_imm_s(IntCC::Equal, sv, *n)),
        Pattern::Or(alts) => {
            let mut acc: Option<ClValue> = None;
            for p in alts {
                if let Pattern::Int(n) = p {
                    let eq = b.ins().icmp_imm_s(IntCC::Equal, sv, *n);
                    acc = Some(match acc {
                        Some(a) => b.ins().bor(a, eq),
                        None => eq,
                    });
                }
            }
            acc
        }
        Pattern::Wildcard | Pattern::Bind(_) => None,
        _ => unreachable!("ineligible match pattern reached codegen"),
    };
    let g = guard.as_ref().map(|g| gen_cond(b, g, vars, fn_ids, module, NumKind::Int, None));
    match (pat, g) {
        (Some(p), Some(g)) => b.ins().band(p, g),
        (Some(p), None) => p,
        (None, Some(g)) => g,
        (None, None) => unreachable!("unconditional arm handled in gen_match"),
    }
}

/// Codegen for a **mixed** map body (`Int` element → `Float` result): returns the value
/// and its `NumKind`. Types each node bottom-up by the interpreter's promotion rule —
/// `Int OP Int` emits the wrapping `i64` op (`iadd/isub/imul`, exactly the pure-`i64`
/// kernel's semantics), and as soon as either side is `Float` both are promoted to `f64`
/// via `fcvt_from_sint` and the `f64` op runs. This reproduces the interpreter's
/// "`i64` arithmetic until a float enters, then `as f64`" behavior bit-for-bit, including
/// an `i64` wrap that happens *before* the float promotion. Only the binder (an `i64`
/// element), int/float literals, and `+ - *` reach here (guaranteed by `mixed_map_eligible`).
/// Everything a map kernel needs in order to CALL a mixed specialization: the signatures to
/// marshal by, their codegen identities, and a stack cell to hand the callee as its poison
/// out-param (the kernel's own poison is a register accumulator, and the mixed ABI wants a
/// pointer). Bundled so the walker's signature stays readable.
struct MixedCallCtx<'c> {
    sigs: &'c MixedSigTable,
    ids: &'c HashMap<&'c str, Vec<FuncId>>,
    poison_cell: cranelift_codegen::ir::StackSlot,
}

/// The two mixed-specialization tables a kernel BUILDER needs in order to hand its codegen a
/// [`MixedCallCtx`]. Separate from that type because the poison cell can only be created once
/// there is a `FunctionBuilder`, which is inside the builder, not at its call site.
struct MixedTables<'c> {
    sigs: &'c MixedSigTable,
    ids: &'c HashMap<&'c str, Vec<FuncId>>,
}

/// Everything [`gen_value_typed`] threads through its recursion unchanged. Bundled for the
/// same reason [`MixedCallCtx`] is: the walker calls itself fourteen times, and repeating
/// seven identical arguments at each one buries the single argument that actually differs.
struct TypedCtx<'a, 'c> {
    /// Kernel-local Cranelift variables, keyed by the name the body uses.
    vars: &'c HashMap<&'a str, Variable>,
    /// The map/filter binder — the element, never a capture.
    binder: &'c str,
    /// The binder's kind: `Int` (an `i64` element — every Int-source family) or `Float` (the
    /// Floats-source typed map, whose element is an `f64`).
    binder_kind: NumKind,
    /// Captures the prologue loaded as `F64`, so the `Ident` arm types them `Float`.
    f64_scalars: &'c HashSet<&'a str>,
    /// Monomorphized user functions this kernel may call directly.
    fn_ids: &'c HashMap<&'a str, FuncId>,
    module: &'c mut JITModule,
    mixed: &'c MixedCallCtx<'c>,
    /// The kernel's poison accumulator (`i64`, 0 = clean). The raising-rounder arm ORs 1 into
    /// it on any out-of-i64-range result; every kernel declares the variable (a non-raising
    /// body just never touches it) so this needs no `Option` plumbing.
    poison: Variable,
    /// The host functions a body may call: the transcendentals and `**`.
    host: &'c HostFns,
}

fn gen_value_typed<'a>(
    b: &mut FunctionBuilder,
    e: &'a Expr,
    cx: &mut TypedCtx<'a, '_>,
) -> (ClValue, NumKind) {
    match e {
        Expr::Int(i) => (b.ins().iconst(I64, *i), NumKind::Int),
        Expr::Float(f) => (b.ins().f64const(*f), NumKind::Float),
        // The twin of `infer_mixed_kind`'s `Neg` arm. `ineg` wraps like the interpreter's
        // `wrapping_neg`; `fneg` is its exact IEEE sign flip, so `-0.0` and a NaN payload
        // behave here as they do everywhere else.
        Expr::Unary { op: UnOp::Neg, expr, .. } => {
            let (v, k) =
                gen_value_typed(b, expr, cx);
            match k {
                NumKind::Int => (b.ins().ineg(v), NumKind::Int),
                NumKind::Float => (b.ins().fneg(v), NumKind::Float),
            }
        }
        Expr::Ident { name, .. } => {
            debug_assert!(
                name == cx.binder || cx.vars.contains_key(name.as_str()),
                "unbound ident reached cx.mixed codegen"
            );
            let var = b.use_var(cx.vars[name.as_str()]);
            // The binder is the element, of the kernel's source kind. A `ScalarValue` cap
            // rides as `f64` in this kernel (SAXPY's coefficient), so its slot IS a float —
            // the prologue loaded it `F64`. Everything else here (an index scalar, an
            // Int-proven capture) is an `i64`.
            if name == cx.binder {
                (var, cx.binder_kind)
            } else if cx.f64_scalars.contains(name.as_str()) {
                (var, NumKind::Float)
            } else {
                (var, NumKind::Int)
            }
        }
        // `a[binder]` / `a[scalar_cap]` reading a captured **f64** array: `vars[recv]` holds
        // the base POINTER (the prologue loads non-Scalar caps as I64 regardless of the
        // kernel's element type), and the VM discharged this access's `IndexBound` before
        // dispatch — see `map_index_caps` — so the raw F64 load is safe. The marshal is the
        // type guard: an `Ints` array declines there, so these 8 bytes are always an `f64`.
        Expr::Index { recv, index, .. } => {
            let name = match &**recv {
                Expr::Ident { name, .. } => name.as_str(),
                _ => unreachable!("ineligible index receiver reached cx.mixed codegen"),
            };
            let base = b.use_var(cx.vars[name]);
            let (idx, ik) = gen_value_typed(b, index, cx);
            debug_assert!(matches!(ik, NumKind::Int), "non-i64 index reached cx.mixed codegen");
            let off = b.ins().imul_imm_s(idx, 8);
            let addr = b.ins().iadd(base, off);
            (b.ins().load(F64, MemFlagsData::trusted(), addr, 0), NumKind::Float)
        }
        Expr::Binary { op, left, right, .. } => {
            let (lv, lk) = gen_value_typed(b, left, cx);
            let (rv, rk) = gen_value_typed(b, right, cx);
            // `/` is ALWAYS float division in Helix (`10 / 2 == 5.0`), so it takes the f64
            // branch even for two `Int` operands.
            if lk == NumKind::Int && rk == NumKind::Int && !matches!(op, BinOp::Div | BinOp::Pow) {
                // Integer subexpression — identical codegen to `gen_value`'s i64 arms (euclidean
                // `%`/`//` by a positive const, bitwise, const shifts), so a mixed body's integer
                // part is bit-exact to the interpreter, same as the i64 map/reduce.
                let v = match op {
                    BinOp::Add => b.ins().iadd(lv, rv),
                    BinOp::Sub => b.ins().isub(lv, rv),
                    BinOp::Mul => b.ins().imul(lv, rv),
                    // By anything but a positive constant: the general euclidean forms of
                    // `gen_value_env`, after `typed_div_guard`.
                    BinOp::Mod if !matches!(**right, Expr::Int(n) if n > 0) => {
                        let rv = typed_div_guard(b, lv, rv, cx.poison);
                        let zero = b.ins().iconst(I64, 0);
                        let rem = b.ins().srem(lv, rv);
                        let neg_r = b.ins().ineg(rv);
                        let r_pos = b.ins().icmp(IntCC::SignedGreaterThan, rv, zero);
                        let abs_r = b.ins().select(r_pos, rv, neg_r);
                        let fixed = b.ins().iadd(rem, abs_r);
                        let is_neg = b.ins().icmp(IntCC::SignedLessThan, rem, zero);
                        b.ins().select(is_neg, fixed, rem)
                    }
                    BinOp::FloorDiv if !matches!(**right, Expr::Int(n) if n > 0) => {
                        let rv = typed_div_guard(b, lv, rv, cx.poison);
                        let zero = b.ins().iconst(I64, 0);
                        let q = b.ins().sdiv(lv, rv);
                        let rem = b.ins().srem(lv, rv);
                        let qm1 = b.ins().iadd_imm_s(q, -1);
                        let qp1 = b.ins().iadd_imm_s(q, 1);
                        let r_pos = b.ins().icmp(IntCC::SignedGreaterThan, rv, zero);
                        let adj = b.ins().select(r_pos, qm1, qp1);
                        let is_neg = b.ins().icmp(IntCC::SignedLessThan, rem, zero);
                        b.ins().select(is_neg, adj, q)
                    }
                    BinOp::Mod => {
                        let rem = b.ins().srem(lv, rv);
                        let zero = b.ins().iconst(I64, 0);
                        let fixed = b.ins().iadd(rem, rv);
                        let is_neg = b.ins().icmp(IntCC::SignedLessThan, rem, zero);
                        b.ins().select(is_neg, fixed, rem)
                    }
                    BinOp::FloorDiv => {
                        let q = b.ins().sdiv(lv, rv);
                        let rem = b.ins().srem(lv, rv);
                        let zero = b.ins().iconst(I64, 0);
                        let is_neg = b.ins().icmp(IntCC::SignedLessThan, rem, zero);
                        let qm1 = b.ins().iadd_imm_s(q, -1);
                        b.ins().select(is_neg, qm1, q)
                    }
                    BinOp::BitAnd => b.ins().band(lv, rv),
                    BinOp::BitOr => b.ins().bor(lv, rv),
                    BinOp::BitXor => b.ins().bxor(lv, rv),
                    BinOp::Shl => {
                        let n = if let Expr::Int(n) = **right { n } else { unreachable!() };
                        b.ins().ishl_imm_u(lv, n)
                    }
                    BinOp::Shr => {
                        let n = if let Expr::Int(n) = **right { n } else { unreachable!() };
                        b.ins().sshr_imm_u(lv, n)
                    }
                    _ => unreachable!("ineligible operator reached cx.mixed codegen"),
                };
                (v, NumKind::Int)
            } else {
                // at least one side is Float → promote the Int side(s) to f64, then fop
                let lf = if lk == NumKind::Int { b.ins().fcvt_from_sint(F64, lv) } else { lv };
                let rf = if rk == NumKind::Int { b.ins().fcvt_from_sint(F64, rv) } else { rv };
                let v = match op {
                    BinOp::Add => b.ins().fadd(lf, rf),
                    BinOp::Sub => b.ins().fsub(lf, rf),
                    BinOp::Mul => b.ins().fmul(lf, rf),
                    // A zero divisor is inf/NaN on every engine (ADR 0048), exactly what
                    // `fdiv` answers: no poison, no re-run.
                    BinOp::Div => b.ins().fdiv(lf, rf),
                    // `**`: the walker's `powi`/`powf` rule, as a host call. Never raises.
                    BinOp::Pow => {
                        let host = cx.host;
                        host.call_pow(cx.module, b, lf, rf)
                    }
                    _ => unreachable!("ineligible operator reached cx.mixed codegen"),
                };
                (v, NumKind::Float)
            }
        }
        // A USER function the `i64` specialization compiled. Tried first, so a user function
        // shadowing a builtin name dispatches to the user's function — the same precedence
        // `gen_value`'s `fn_ids` lookup establishes. `infer_mixed_kind` admitted this only
        // with every argument typed `Int`, which is exactly the contract the callee's i64
        // specialization was compiled under, so the result is an `i64` and types as `Int`:
        // the enclosing expression then promotes it at the first `Float` exactly where the
        // interpreter does.
        // ONE ARM, MERGED IN LOCKSTEP WITH `infer_mixed_kind`'s. These two must decide the
        // same way for the same call, and until now they could not: both were split into an
        // i64 arm and a mixed arm, guarded by set membership, and a function can be in BOTH
        // sets (`fn f(x: Float) -> Float = x * x` has a Float specialization AND an i64-closed
        // body). The analysis fix admits those calls; if codegen still took its i64 arm first
        // it would emit an `i64` call with `f64` arguments.
        //
        // The selection rule is character-for-character the analysis's: all-Int arguments to a
        // function with an i64 specialization take the direct call; anything else takes the
        // mixed one. This file records that admitting a shape the codegen cannot emit is how
        // this area got reverted three times, which is why both halves are in one commit.
        Expr::Call { name, args, .. }
            if cx.fn_ids.contains_key(name.as_str())
                || cx.mixed.sigs.contains_key(name.as_str()) =>
        {
            // Generate every argument once, and observe its kind — the values are identical
            // either way, only the marshalling differs.
            let argv: Vec<(ClValue, NumKind)> =
                args.iter().map(|a| gen_value_typed(b, a, cx)).collect();
            let all_int = argv.iter().all(|(_, k)| *k == NumKind::Int);

            // A USER function the `i64` specialization compiled. Tried first, so a user
            // function shadowing a builtin name dispatches to the user's — the same
            // precedence `gen_value`'s `fn_ids` lookup establishes. The result is an `i64`
            // and types as `Int`: the enclosing expression promotes it at the first `Float`
            // exactly where the interpreter does.
            if all_int && cx.fn_ids.contains_key(name.as_str()) {
                let fid = cx.fn_ids[name.as_str()];
                let fref = cx.module.declare_func_in_func(fid, b.func);
                let vals: Vec<ClValue> = argv.iter().map(|(v, _)| *v).collect();
                let call = b.ins().call(fref, &vals);
                return (b.inst_results(call)[0], NumKind::Int);
            }

            // A user function with a MIXED specialization. Its ABI is all-`i64` BIT slots
            // plus a trailing `*mut i8` poison pointer (see `MixedFn`), so `Float` arguments
            // are bitcast in and a `Float` result bitcast out. We hand it a stack CELL, then
            // fold that cell into this kernel's poison accumulator: a NaN compare or `/0`
            // inside the callee poisons the whole map, and the VM discards the output and
            // re-runs on bytecode for the exact interpreter error — the same contract as a
            // rounder leaving i64 range.
            // The reading compiled for exactly these argument kinds — the one
            // `infer_mixed_kind` / `infer_mixed_kind_indexed` admitted the call by.
            let kinds: Vec<NumKind> = argv.iter().map(|(_, k)| *k).collect();
            let Some((r, ret)) = mixed_reading(cx.mixed.sigs, name, &kinds) else {
                unreachable!("a mixed call with no reading for its argument kinds reached map codegen")
            };
            let fref = cx.module.declare_func_in_func(cx.mixed.ids[name.as_str()][r], b.func);
            // ORDERING CHANGE, AND IT IS SOUND. The cell used to be zeroed BEFORE the
            // arguments were generated; now the arguments come first, because their kinds
            // decide which call this is. There is one `poison_cell` per kernel, so a nested
            // mixed call inside an argument writes the same cell — but it also folds that
            // write into `cx.poison` immediately after its own call, before returning here,
            // so nothing is lost by re-zeroing afterwards.
            //
            // Zero the cell and read it back through its ADDRESS, not via `stack_store`/
            // `stack_load`: the callee writes through the pointer, which the slot-promotion
            // pass cannot see, so slot-relative accesses can be folded away as
            // "loads what was stored" (0). Explicit memory traffic keeps the write visible.
            let cell = cx.mixed.poison_cell;
            let cell_ptr = b.ins().stack_addr(I64, cell, 0);
            let zero8 = b.ins().iconst(I8, 0);
            b.ins().store(MemFlagsData::new(), zero8, cell_ptr, 0);
            let mut vals: Vec<ClValue> = Vec::with_capacity(args.len() + 1);
            for (v, ak) in argv.iter() {
                vals.push(match ak {
                    NumKind::Int => *v,
                    NumKind::Float => b.ins().bitcast(I64, MemFlagsData::new(), *v),
                });
            }
            vals.push(cell_ptr);
            let call = b.ins().call(fref, &vals);
            let raw = b.inst_results(call)[0];
            let flag = b.ins().load(I8, MemFlagsData::new(), cell_ptr, 0);
            let flag64 = b.ins().uextend(I64, flag);
            let pv = b.use_var(cx.poison);
            let npv = b.ins().bor(pv, flag64);
            b.def_var(cx.poison, npv);
            let v = match ret {
                NumKind::Int => raw,
                NumKind::Float => b.ins().bitcast(F64, MemFlagsData::new(), raw),
            };
            (v, ret)
        }
        // The pure builtins (eligibility guaranteed the names + arities, and same-kind
        // `min`/`max`): `sqrt` promotes its arg to f64 (fsqrt → Float); `abs` is `iabs`
        // (Int) / `fabs` (Float); `min`/`max` compare-then-select-original, on `i64`
        // (via f64 compare, as the interpreter) or `f64`.
        Expr::Call { name, args, .. } => match name.as_str() {
            "sqrt" => {
                let (av, ak) = gen_value_typed(b, &args[0], cx);
                let af = if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                (b.ins().sqrt(af), NumKind::Float)
            }
            // `hypot` and `log(x, base)`: a host call on two promoted arguments.
            n if args.len() == 2 && crate::jit::jit_host_binary(n).is_some() => {
                let (av, ak) = gen_value_typed(b, &args[0], cx);
                let af = if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                let (bv, bk) = gen_value_typed(b, &args[1], cx);
                let bf = if bk == NumKind::Int { b.ins().fcvt_from_sint(F64, bv) } else { bv };
                let host = cx.host;
                (host.call_binary(cx.module, b, n, af, bf), NumKind::Float)
            }
            // The transcendentals: a host call to the walker's own function (`HostFns`).
            n if crate::jit::jit_host_unary(n).is_some() => {
                let (av, ak) = gen_value_typed(b, &args[0], cx);
                let af = if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                let host = cx.host;
                (host.call_unary(cx.module, b, n, af), NumKind::Float)
            }
            // `to_float` IS that promotion with nothing applied after it: an `i64` becomes
            // `f64` via `fcvt_from_sint` (the interpreter's `*i as f64`), and an `f64`
            // passes through unchanged.
            "to_float" => {
                let (av, ak) = gen_value_typed(b, &args[0], cx);
                let af = if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                (af, NumKind::Float)
            }
            // The RAISING rounders. Float → rounded → range-check → poison-or-convert:
            //
            //   * `floor`/`ceil`/`trunc` lower to the matching hardware op.
            //   * `round` is HALF-AWAY-FROM-ZERO (`round(2.5) = 3`, `round(-2.5) = -3`) —
            //     Rust's `f64::round`, NOT Cranelift's `nearest` (round-to-nearest-EVEN,
            //     which would be silently wrong on every tie). And the textbook
            //     `trunc(x + copysign(0.5, x))` is wrong too: for x = 0.49999999999999994
            //     (the largest f64 below 0.5) the add rounds UP to 1.0 in f64 arithmetic, so
            //     it returns 1 where `f64::round` returns 0. The exact lowering is
            //     `t = trunc(x); r = |x - t| >= 0.5 ? t + copysign(1, x) : t` — the
            //     subtraction is exact for |x| < 2^52, and above 2^52 every f64 is integral
            //     so the fractional part is exactly 0.
            //   * The range check is the interpreter's `round_to_i64` verbatim: accept iff
            //     rounded ∈ [-(2^63), 2^63), a half-open interval whose comparisons also
            //     reject NaN and ±inf for free. Out of range ORs 1 into the poison
            //     accumulator; the conversion below is `fcvt_to_sint_sat` so the (discarded)
            //     lane value is defined either way — a plain `fcvt_to_sint` would TRAP.
            //   * An `Int` argument is the identity (`floor(2) == 2`), matching the
            //     interpreter, and cannot raise.
            "floor" | "ceil" | "round" | "trunc" => {
                let (av, ak) = gen_value_typed(b, &args[0], cx);
                if ak == NumKind::Int {
                    return (av, NumKind::Int);
                }
                let rounded = match name.as_str() {
                    "floor" => b.ins().floor(av),
                    "ceil" => b.ins().ceil(av),
                    "trunc" => b.ins().trunc(av),
                    _ => {
                        let t = b.ins().trunc(av);
                        let d = b.ins().fsub(av, t);
                        let ad = b.ins().fabs(d);
                        let half = b.ins().f64const(0.5);
                        let ge = b.ins().fcmp(FloatCC::GreaterThanOrEqual, ad, half);
                        let one = b.ins().f64const(1.0);
                        let signed_one = b.ins().fcopysign(one, av);
                        let up = b.ins().fadd(t, signed_one);
                        b.ins().select(ge, up, t)
                    }
                };
                let min_c = b.ins().f64const(-9_223_372_036_854_775_808.0);
                let lim_c = b.ins().f64const(9_223_372_036_854_775_808.0);
                let ge_min = b.ins().fcmp(FloatCC::GreaterThanOrEqual, rounded, min_c);
                let lt_lim = b.ins().fcmp(FloatCC::LessThan, rounded, lim_c);
                let in_range = b.ins().band(ge_min, lt_lim);
                let bad_i8 = b.ins().bxor_imm_u(in_range, 1);
                let bad = b.ins().uextend(I64, bad_i8);
                let pv = b.use_var(cx.poison);
                let npv = b.ins().bor(pv, bad);
                b.def_var(cx.poison, npv);
                (b.ins().fcvt_to_sint_sat(I64, rounded), NumKind::Int)
            }
            "abs" => {
                let (av, ak) = gen_value_typed(b, &args[0], cx);
                match ak {
                    NumKind::Int => (b.ins().iabs(av), NumKind::Int),
                    NumKind::Float => (b.ins().fabs(av), NumKind::Float),
                }
            }
            // `to_int`: saturating float->int, the identity on an `Int`. `fcvt_to_sint_sat`
            // matches the interpreter exactly -- NaN to 0, +-inf to the i64 extremes.
            "to_int" => {
                let (av, ak) = gen_value_typed(b, &args[0], cx);
                match ak {
                    NumKind::Int => (av, NumKind::Int),
                    NumKind::Float => (b.ins().fcvt_to_sint_sat(I64, av), NumKind::Int),
                }
            }
            // `sign`: 1 / -1 / 0. Both comparisons are FALSE for NaN, so the selects fall
            // through to 0 -- which is what the interpreter returns for NaN (it compares
            // rather than using `signum`, which would propagate NaN).
            "sign" => {
                let (av, ak) = gen_value_typed(b, &args[0], cx);
                let one = b.ins().iconst(I64, 1);
                let neg = b.ins().iconst(I64, -1);
                let zero = b.ins().iconst(I64, 0);
                let (gt, lt) = match ak {
                    NumKind::Int => {
                        let z = b.ins().iconst(I64, 0);
                        (
                            b.ins().icmp(IntCC::SignedGreaterThan, av, z),
                            b.ins().icmp(IntCC::SignedLessThan, av, z),
                        )
                    }
                    NumKind::Float => {
                        let z = b.ins().f64const(0.0);
                        (
                            b.ins().fcmp(FloatCC::GreaterThan, av, z),
                            b.ins().fcmp(FloatCC::LessThan, av, z),
                        )
                    }
                };
                let lo = b.ins().select(lt, neg, zero);
                (b.ins().select(gt, one, lo), NumKind::Int)
            }
            // `clamp(x, lo, hi)`, the walker's `a_clamp`: the three compared as `f64` (an `Int`
            // through `fcvt_from_sint`, as `as_f64` does), `lo > hi` poisons (the walker raises
            // there, and the bytecode loop re-runs to raise it), then `lo` where `x < lo`, `hi`
            // where `x > hi`, else `x` — the original value, so an `Int` stays an `Int`. Both
            // comparisons are false for a NaN, which is `x` itself, as in the walker.
            "clamp" => {
                let (xv, xk) = gen_value_typed(b, &args[0], cx);
                let (lov, _) = gen_value_typed(b, &args[1], cx);
                let (hiv, _) = gen_value_typed(b, &args[2], cx);
                let (xf, lof, hif) = match xk {
                    NumKind::Int => (
                        b.ins().fcvt_from_sint(F64, xv),
                        b.ins().fcvt_from_sint(F64, lov),
                        b.ins().fcvt_from_sint(F64, hiv),
                    ),
                    NumKind::Float => (xv, lov, hiv),
                };
                let bad_i8 = b.ins().fcmp(FloatCC::GreaterThan, lof, hif);
                let bad = b.ins().uextend(I64, bad_i8);
                let pv = b.use_var(cx.poison);
                let npv = b.ins().bor(pv, bad);
                b.def_var(cx.poison, npv);
                let below = b.ins().fcmp(FloatCC::LessThan, xf, lof);
                let above = b.ins().fcmp(FloatCC::GreaterThan, xf, hif);
                let upper = b.ins().select(above, hiv, xv);
                (b.ins().select(below, lov, upper), xk)
            }
            "min" | "max" => {
                let (av, ak) = gen_value_typed(b, &args[0], cx);
                let (cv, _ck) = gen_value_typed(b, &args[1], cx);
                let le = name == "min";
                let cc = if le { FloatCC::LessThanOrEqual } else { FloatCC::GreaterThanOrEqual };
                match ak {
                    NumKind::Int => {
                        let af = b.ins().fcvt_from_sint(F64, av);
                        let cf = b.ins().fcvt_from_sint(F64, cv);
                        let keep = b.ins().fcmp(cc, af, cf);
                        (b.ins().select(keep, av, cv), NumKind::Int)
                    }
                    NumKind::Float => {
                        let keep = b.ins().fcmp(cc, av, cv);
                        (b.ins().select(keep, av, cv), NumKind::Float)
                    }
                }
            }
            _ => unreachable!("ineligible call reached cx.mixed codegen"),
        },
        // A conditional: the twin of `infer_mixed_kind`'s `If` arm. Both branches have the
        // SAME kind (the analysis requires it), so one variable of that type merges them —
        // the shape `gen_value`'s monomorphic `If` uses; the else branch's kind is asserted.
        Expr::If { cond, then_branch, else_branch, .. } => {
            let then_b = b.create_block();
            let else_b = b.create_block();
            let merge_b = b.create_block();
            let cv = gen_cond_typed(b, cond, cx);
            b.ins().brif(cv, then_b, &[], else_b, &[]);
            b.switch_to_block(then_b);
            b.seal_block(then_b);
            let (tv, tk) = gen_value_typed(b, then_branch, cx);
            let rvar = b.declare_var(tk.cl_type());
            b.def_var(rvar, tv);
            b.ins().jump(merge_b, &[]);
            b.switch_to_block(else_b);
            b.seal_block(else_b);
            let (ev, ek) = gen_value_typed(b, else_branch, cx);
            debug_assert!(ek == tk, "if-branch kinds drifted between analysis and codegen");
            b.def_var(rvar, ev);
            b.ins().jump(merge_b, &[]);
            b.switch_to_block(merge_b);
            b.seal_block(merge_b);
            (b.use_var(rvar), tk)
        }
        _ => unreachable!("ineligible node reached cx.mixed codegen"),
    }
}

/// A typed body's condition (`typed_cond_ok` / `mixt_cond_ok` admitted it): `and`/`or` as
/// non-short-circuit `band`/`bor` over i1s — exact for i64 comparisons and CONSERVATIVE for
/// Float ones, as in `gen_cond` — and each comparison typed per operand: two `Int`s compare
/// as `i64`, anything else promotes the Int side and compares as `f64`. An ordering
/// comparison on floats ORs `fcmp Unordered` into the kernel's poison accumulator, because
/// the walker RAISES on a NaN there; `==`/`!=` are IEEE in both worlds and need no poison.
fn gen_cond_typed<'a>(
    b: &mut FunctionBuilder,
    e: &'a Expr,
    cx: &mut TypedCtx<'a, '_>,
) -> ClValue {
    match e {
        Expr::Binary { op: BinOp::And, left, right, .. } => {
            let l = gen_cond_typed(b, left, cx);
            let r = gen_cond_typed(b, right, cx);
            b.ins().band(l, r)
        }
        Expr::Binary { op: BinOp::Or, left, right, .. } => {
            let l = gen_cond_typed(b, left, cx);
            let r = gen_cond_typed(b, right, cx);
            b.ins().bor(l, r)
        }
        Expr::Binary { op, left, right, .. } => {
            let (lv, lk) = gen_value_typed(b, left, cx);
            let (rv, rk) = gen_value_typed(b, right, cx);
            if lk == NumKind::Int && rk == NumKind::Int {
                let cc = match op {
                    BinOp::Lt => IntCC::SignedLessThan,
                    BinOp::Gt => IntCC::SignedGreaterThan,
                    BinOp::Le => IntCC::SignedLessThanOrEqual,
                    BinOp::Ge => IntCC::SignedGreaterThanOrEqual,
                    BinOp::Eq => IntCC::Equal,
                    BinOp::Ne => IntCC::NotEqual,
                    _ => unreachable!("only comparisons reach typed cond codegen"),
                };
                b.ins().icmp(cc, lv, rv)
            } else {
                let lf = if lk == NumKind::Int { b.ins().fcvt_from_sint(F64, lv) } else { lv };
                let rf = if rk == NumKind::Int { b.ins().fcvt_from_sint(F64, rv) } else { rv };
                let cc = match op {
                    BinOp::Lt => FloatCC::LessThan,
                    BinOp::Gt => FloatCC::GreaterThan,
                    BinOp::Le => FloatCC::LessThanOrEqual,
                    BinOp::Ge => FloatCC::GreaterThanOrEqual,
                    BinOp::Eq => FloatCC::Equal,
                    BinOp::Ne => FloatCC::NotEqual,
                    _ => unreachable!("only comparisons reach typed cond codegen"),
                };
                if matches!(op, BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge) {
                    let uno = b.ins().fcmp(FloatCC::Unordered, lf, rf);
                    let uno64 = b.ins().uextend(I64, uno);
                    let pv = b.use_var(cx.poison);
                    let npv = b.ins().bor(pv, uno64);
                    b.def_var(cx.poison, npv);
                }
                b.ins().fcmp(cc, lf, rf)
            }
        }
        _ => unreachable!("ineligible condition reached typed cond codegen"),
    }
}

fn gen_cond<'a>(
    b: &mut FunctionBuilder,
    e: &'a Expr,
    vars: &mut HashMap<&'a str, Variable>,
    fn_ids: &HashMap<&str, FuncId>,
    module: &mut JITModule,
    kind: NumKind,
    // The f64 FILTER's NaN accumulator. The interpreter RAISES on a NaN operand in an
    // ordering comparison; a kernel cannot raise, so each Float `<`/`<=`/`>`/`>=` ORs an
    // `fcmp Unordered` (either operand NaN) into this variable, the filter returns -1
    // when it is set, and the dispatch falls back to the bytecode loop for the exact
    // error at the exact element. `==`/`!=` are IEEE in both worlds and need no poison.
    // `None` at the `if`-condition call sites, whose analyses admit no Float comparisons.
    poison: Option<Variable>,
) -> ClValue {
    match e {
        // `and`/`or` combine two i1 conditions. Handled before the comparison arm
        // because a nested `and`/`or` is itself an `Expr::Binary` and would otherwise
        // fall into the comparison `match op` and hit its `unreachable!`. Non-short-
        // circuit `band`/`bor` is exact for i64 comparisons; for the f64 filter it is
        // CONSERVATIVE — a NaN in a branch the interpreter might have short-circuited
        // past still sets the poison, which only costs a fall-back to the bytecode loop
        // (the semantics), never a wrong answer.
        // ...except where the right side holds what may only run where the walker runs it
        // (a loop, `isqrt`, a division by a name: `cond_needs_order`), which the analysis
        // admitted knowing what the left side proves. Then `and`/`or` branch as the walker's do.
        Expr::Binary { op: op @ (BinOp::And | BinOp::Or), left, right, .. }
            if crate::jit::cond_needs_order(right) =>
        {
            let l = gen_cond(b, left, vars, fn_ids, module, kind, poison);
            let rhs = b.create_block();
            let merge = b.create_block();
            let out = b.declare_var(I8);
            b.def_var(out, l);
            if *op == BinOp::And {
                b.ins().brif(l, rhs, &[], merge, &[]);
            } else {
                b.ins().brif(l, merge, &[], rhs, &[]);
            }
            b.switch_to_block(rhs);
            b.seal_block(rhs);
            let r = gen_cond(b, right, vars, fn_ids, module, kind, poison);
            b.def_var(out, r);
            b.ins().jump(merge, &[]);
            b.switch_to_block(merge);
            b.seal_block(merge);
            b.use_var(out)
        }
        Expr::Binary { op: BinOp::And, left, right, .. } => {
            let l = gen_cond(b, left, vars, fn_ids, module, kind, poison);
            let r = gen_cond(b, right, vars, fn_ids, module, kind, poison);
            b.ins().band(l, r)
        }
        Expr::Binary { op: BinOp::Or, left, right, .. } => {
            let l = gen_cond(b, left, vars, fn_ids, module, kind, poison);
            let r = gen_cond(b, right, vars, fn_ids, module, kind, poison);
            b.ins().bor(l, r)
        }
        Expr::Binary { op, left, right, .. } => {
            let l = gen_value(b, left, vars, fn_ids, module, kind);
            let r = gen_value(b, right, vars, fn_ids, module, kind);
            match kind {
                NumKind::Int => {
                    let cc = match op {
                        BinOp::Lt => IntCC::SignedLessThan,
                        BinOp::Gt => IntCC::SignedGreaterThan,
                        BinOp::Le => IntCC::SignedLessThanOrEqual,
                        BinOp::Ge => IntCC::SignedGreaterThanOrEqual,
                        BinOp::Eq => IntCC::Equal,
                        BinOp::Ne => IntCC::NotEqual,
                        _ => unreachable!("only comparisons reach cond codegen"),
                    };
                    b.ins().icmp(cc, l, r)
                }
                NumKind::Float => {
                    let cc = match op {
                        BinOp::Lt => FloatCC::LessThan,
                        BinOp::Gt => FloatCC::GreaterThan,
                        BinOp::Le => FloatCC::LessThanOrEqual,
                        BinOp::Ge => FloatCC::GreaterThanOrEqual,
                        // Ordered equal (NaN == x is false) and unordered-or-unequal
                        // (NaN != x is true) — exactly the interpreter's IEEE `==`/`!=`.
                        BinOp::Eq => FloatCC::Equal,
                        BinOp::Ne => FloatCC::NotEqual,
                        _ => unreachable!("only comparisons reach cond codegen"),
                    };
                    if let Some(pv) = poison
                        && matches!(op, BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge)
                    {
                        let uno = b.ins().fcmp(FloatCC::Unordered, l, r);
                        let uno64 = b.ins().uextend(I64, uno);
                        let old = b.use_var(pv);
                        let np = b.ins().bor(old, uno64);
                        b.def_var(pv, np);
                    }
                    b.ins().fcmp(cc, l, r)
                }
            }
        }
        // `range(a, b).all(d => p)` / `.any(...)` (`cond_eligible_cap_lb`): a loop from `a`
        // that stops at the first `d` deciding it, as the walker's does. The walker raises
        // first when the range would hold over 100 million elements (`int_range`); here that
        // sets the poison and skips the loop, and the kernel returns -1 for the bytecode loop
        // to raise at the same element.
        Expr::Method { recv, name, args, .. } => {
            let Expr::Call { args: rargs, .. } = &**recv else {
                unreachable!("only a range loop reaches cond codegen as a method")
            };
            let Some(pv) = poison else { unreachable!("a loop condition reached a kernel that cannot stop") };
            let all = name == "all";
            let start = gen_value(b, &rargs[0], vars, fn_ids, module, NumKind::Int);
            let end = gen_value(b, &rargs[1], vars, fn_ids, module, NumKind::Int);
            // `end - start > 100_000_000`, read in i128 by the walker: when `end > start` the
            // difference fits a u64, so the wrapped subtraction compared unsigned is exact.
            let ahead = b.ins().icmp(IntCC::SignedGreaterThan, end, start);
            let span = b.ins().isub(end, start);
            let max = b.ins().iconst(I64, crate::jit::RANGE_MAX_LEN);
            let long = b.ins().icmp(IntCC::UnsignedGreaterThan, span, max);
            let too_long = b.ins().band(ahead, long);
            let too_long64 = b.ins().uextend(I64, too_long);
            let old = b.use_var(pv);
            let np = b.ins().bor(old, too_long64);
            b.def_var(pv, np);
            let out = b.declare_var(I8);
            let unanswered = b.ins().iconst(I8, all as i64);
            b.def_var(out, unanswered);
            let i = b.declare_var(I64);
            b.def_var(i, start);
            let header = b.create_block();
            let body = b.create_block();
            let decided = b.create_block();
            let next = b.create_block();
            let done = b.create_block();
            b.ins().brif(too_long, done, &[], header, &[]);
            b.switch_to_block(header);
            let iv = b.use_var(i);
            let more = b.ins().icmp(IntCC::SignedLessThan, iv, end);
            b.ins().brif(more, body, &[], done, &[]);
            b.switch_to_block(body);
            b.seal_block(body);
            // The binder, borrowed from the tree as `vars` needs (`comprehension_params` copies).
            let (d, pred): (&'a str, &'a Expr) = match &args[0] {
                Expr::Lambda { params, body, .. } => (params[0].as_str(), &**body),
                other => ("it", other),
            };
            let shadowed = vars.insert(d, i);
            let p = gen_cond(b, pred, vars, fn_ids, module, kind, poison);
            match shadowed {
                Some(v) => vars.insert(d, v),
                None => vars.remove(d),
            };
            // `all` is decided by a false, `any` by a true.
            if all {
                b.ins().brif(p, next, &[], decided, &[]);
            } else {
                b.ins().brif(p, decided, &[], next, &[]);
            }
            b.switch_to_block(decided);
            b.seal_block(decided);
            let answer = b.ins().iconst(I8, !all as i64);
            b.def_var(out, answer);
            b.ins().jump(done, &[]);
            b.switch_to_block(next);
            b.seal_block(next);
            let iv2 = b.use_var(i);
            let ni = b.ins().iadd_imm_s(iv2, 1);
            b.def_var(i, ni);
            b.ins().jump(header, &[]);
            b.seal_block(header);
            b.switch_to_block(done);
            b.seal_block(done);
            b.use_var(out)
        }
        _ => unreachable!("ineligible condition reached codegen"),
    }
}


/// Typed codegen for a **multi-binder f64** body: each binder maps to its `(Variable, kind)`
/// in `binders`. Integer subexpressions wrap as `i64`, promoting to `f64` at the first float
/// operand — the interpreter's `arith` rule, the N-binder twin of [`gen_reduce_f64_mixed`].
/// Returns the value and its kind; eligibility ([`infer_f64_typed`]) guarantees presence.
/// Everything [`gen_f64_typed`] threads through its recursion unchanged. Bundled for the
/// same reason [`TypedCtx`] is: the walker calls itself thirteen times, and repeating six
/// identical arguments at each one buries the single argument that actually differs.
struct F64Ctx<'a, 'c> {
    /// The kernel's binders — the accumulator, the i64 counter, any scalar captures,
    /// and (scoped, via the `Let` arm's save/restore) any `let` locals. `&mut` and
    /// two-lifetimed exactly like [`TypedCtx`]'s `vars`, for the same reason: a `let`
    /// local's name is borrowed from the BODY being lowered, not from the kernel's
    /// capture tables.
    binders: &'c mut HashMap<&'a str, (Variable, NumKind)>,
    /// `ArrayF64` capture bases, for `arr[counter]` in the dot-product kernel.
    arrays: &'c HashMap<&'a str, Variable>,
    /// The kernel's `i8` poison accumulator, when it carries one.
    poison: Option<Variable>,
    /// Monomorphized `i64` user functions this kernel may call directly.
    fn_ids: &'c HashMap<&'a str, FuncId>,
    module: &'c mut JITModule,
    /// Present only when the kernel carries poison — see the call arm.
    mixed: Option<&'c MixedCallCtx<'c>>,
    /// The host functions a body may call: the transcendentals and `**`.
    host: &'c HostFns,
}

fn gen_f64_typed<'a>(
    b: &mut FunctionBuilder,
    e: &'a Expr,
    cx: &mut F64Ctx<'a, '_>,
) -> (ClValue, NumKind) {
    match e {
        Expr::Int(i) => (b.ins().iconst(I64, *i), NumKind::Int),
        // A `let` scope: inits evaluate left-to-right (each seeing the bindings before
        // it — the walker's sequential semantics), each binds a fresh Cranelift
        // variable of its inferred kind, and the body lowers against the extended
        // binder map. Save/restore makes the extension a true SCOPE: shadowing an
        // outer binder or capture restores it when the scope closes — the same
        // choreography the walker's env uses. The analyses guarantee `pa`/`pb` are
        // never rebound here.
        Expr::Let { bindings, body, .. } => {
            let mut saved: Vec<(&'a str, Option<(Variable, NumKind)>)> =
                Vec::with_capacity(bindings.len());
            for (n, vexpr) in bindings {
                let (val, kind) = gen_f64_typed(b, vexpr, cx);
                let var = b.declare_var(kind.cl_type());
                b.def_var(var, val);
                saved.push((n.as_str(), cx.binders.insert(n.as_str(), (var, kind))));
            }
            let out = gen_f64_typed(b, body, cx);
            for (n, old) in saved.into_iter().rev() {
                match old {
                    Some(prev) => {
                        cx.binders.insert(n, prev);
                    }
                    None => {
                        cx.binders.remove(n);
                    }
                }
            }
            out
        }
        // A USER function call — ONE arm for both specializations, the twin of
        // `gen_value_typed`'s. Merged rather than split for the reason recorded there: `fns`
        // means "i64-closed BODY", not "Int parameters", so a callee can be in both tables and
        // a name-guarded i64 arm would claim the call site and starve the cx.mixed one.
        Expr::Call { name, args, .. }
            if cx.fn_ids.contains_key(name.as_str())
                || cx.mixed.is_some_and(|m| m.sigs.contains_key(name.as_str())) =>
        {
            // Generated once, kinds observed — the values are identical either way, only the
            // marshalling differs.
            let argv: Vec<(ClValue, NumKind)> = args
                .iter()
                .map(|a| gen_f64_typed(b, a, cx))
                .collect();
            let all_int = argv.iter().all(|(_, k)| *k == NumKind::Int);

            // The `i64` specialization. Tried first, so a user function shadowing a builtin
            // name dispatches to the user's. Its arguments are `i64` and its result is an
            // `i64`, typed `Int`; the enclosing expression promotes at the first `Float`
            // exactly where the interpreter does.
            if all_int && cx.fn_ids.contains_key(name.as_str()) {
                let fid = cx.fn_ids[name.as_str()];
                let fref = cx.module.declare_func_in_func(fid, b.func);
                let vals: Vec<ClValue> = argv.iter().map(|(v, _)| *v).collect();
                let call = b.ins().call(fref, &vals);
                return (b.inst_results(call)[0], NumKind::Int);
            }

            // The MIXED specialization. Its ABI is all-`i64` BIT slots plus a trailing
            // `*mut i8` cx.poison pointer (see `MixedFn`), so `Float` arguments bitcast in and a
            // `Float` result bitcasts out. The callee's flag is folded into THIS kernel's
            // cx.poison accumulator, so a `/0` or NaN compare inside the callee bails the whole
            // reduce and the VM re-runs on bytecode for the exact interpreter error — the same
            // contract a rounder leaving i64 range already has.
            //
            // Reaching here with `cx.mixed == None` would be analysis/codegen drift. It cannot
            // happen, and the proof is that all three analyses feeding this codegen exclude it:
            //
            //   * capture-free scalar (`infer_reduce_f64_kind`) — a non-all-`Int` user call is
            //     admitted ONLY via `msigs`, and `body_raises` counts a cx.mixed call, so
            //     `raises` and therefore `needs_poison` and therefore `cx.mixed` are all `Some`.
            //   * captured / dot-product (`infer_f64_indexed`) — admits a user call only with
            //     every argument typed `Int`, so `all_int` is true and the arm returned above.
            //   * tuple (`infer_f64_typed`) — its call arm is guarded `!user_fns.contains`, so
            //     it admits no user call at all.
            //
            // `unreachable!` rather than a returned error because this function is total by
            // construction and has no error channel — the same contract, and the same macro,
            // as the ten sibling arms in it ("ineligible … reached codegen").
            let Some(mx) = cx.mixed else {
                unreachable!("cx.mixed call reached f64 reduce codegen without a cx.poison cell")
            };
            // The reading compiled for exactly these argument kinds — the one
            // `infer_reduce_f64_kind` admitted the call by.
            let kinds: Vec<NumKind> = argv.iter().map(|(_, k)| *k).collect();
            let Some((r, ret)) = mixed_reading(mx.sigs, name, &kinds) else {
                unreachable!("a mixed call with no reading for its argument kinds reached f64 reduce codegen")
            };
            let fref = cx.module.declare_func_in_func(mx.ids[name.as_str()][r], b.func);
            // Zero the cell and read it back through its ADDRESS, not `stack_store`/
            // `stack_load`: the callee writes through the pointer, which slot promotion cannot
            // see, so slot-relative accesses could be folded away as "loads what was stored".
            let cell_ptr = b.ins().stack_addr(I64, mx.poison_cell, 0);
            let zero8 = b.ins().iconst(I8, 0);
            b.ins().store(MemFlagsData::new(), zero8, cell_ptr, 0);
            let mut vals: Vec<ClValue> = Vec::with_capacity(args.len() + 1);
            for (v, ak) in argv.iter() {
                vals.push(match ak {
                    NumKind::Int => *v,
                    NumKind::Float => b.ins().bitcast(I64, MemFlagsData::new(), *v),
                });
            }
            vals.push(cell_ptr);
            let call = b.ins().call(fref, &vals);
            let raw = b.inst_results(call)[0];
            let flag = b.ins().load(I8, MemFlagsData::new(), cell_ptr, 0);
            if let Some(p) = cx.poison {
                let pv = b.use_var(p);
                let npv = b.ins().bor(pv, flag);
                b.def_var(p, npv);
            }
            let v = match ret {
                NumKind::Int => raw,
                NumKind::Float => b.ins().bitcast(F64, MemFlagsData::new(), raw),
            };
            (v, ret)
        }
        Expr::Float(f) => (b.ins().f64const(*f), NumKind::Float),
        // Negation preserves its operand's kind: `ineg` wraps like the walker's
        // `wrapping_neg`, `fneg` is its exact IEEE sign flip (the twin of
        // `infer_f64_typed`'s `Neg` arm).
        Expr::Unary { op: UnOp::Neg, expr, .. } => {
            let (v, k) = gen_f64_typed(b, expr, cx);
            match k {
                NumKind::Int => (b.ins().ineg(v), NumKind::Int),
                NumKind::Float => (b.ins().fneg(v), NumKind::Float),
            }
        }
        Expr::Ident { name, .. } => {
            let (var, kind) = cx.binders[name.as_str()];
            (b.use_var(var), kind)
        }
        // `arr[counter]` reading a captured `f64` array (float dot-product): `recv` is bound in
        // `cx.arrays` to the packed base pointer, `index` is the i64 counter. The VM pre-checked
        // the whole counter range is in bounds, so this raw `f64` load is safe. Only the
        // scalar-with-`ArrayF64`-caps path populates `cx.arrays` (empty for tuple/record reduces).
        Expr::Index { recv, index, .. } => {
            let name = match &**recv {
                Expr::Ident { name, .. } => name.as_str(),
                _ => unreachable!("ineligible f64 index receiver reached codegen"),
            };
            let base = b.use_var(cx.arrays[name]);
            let (idx, _) = gen_f64_typed(b, index, cx);
            let off = b.ins().imul_imm_s(idx, 8);
            let addr = b.ins().iadd(base, off);
            (b.ins().load(F64, MemFlagsData::trusted(), addr, 0), NumKind::Float)
        }
        Expr::Binary { op, left, right, .. } => {
            let (lv, lk) = gen_f64_typed(b, left, cx);
            let (rv, rk) = gen_f64_typed(b, right, cx);
            // `/` is always float division in Helix, so it forces the f64 path even for `Int/Int`
            // (matching the interpreter); `+ - *` stay `i64` when both operands are `Int`.
            if lk == NumKind::Int && rk == NumKind::Int && !matches!(op, BinOp::Div | BinOp::Pow) {
                let v = match op {
                    BinOp::Add => b.ins().iadd(lv, rv),
                    BinOp::Sub => b.ins().isub(lv, rv),
                    BinOp::Mul => b.ins().imul(lv, rv),
                    _ => unreachable!("ineligible operator reached f64 tuple codegen"),
                };
                (v, NumKind::Int)
            } else {
                let lf = if lk == NumKind::Int { b.ins().fcvt_from_sint(F64, lv) } else { lv };
                let rf = if rk == NumKind::Int { b.ins().fcvt_from_sint(F64, rv) } else { rv };
                let v = match op {
                    BinOp::Add => b.ins().fadd(lf, rf),
                    BinOp::Sub => b.ins().fsub(lf, rf),
                    BinOp::Mul => b.ins().fmul(lf, rf),
                    // A zero divisor is inf/NaN on every engine (ADR 0048), exactly what
                    // `fdiv` answers: no poison, no re-run.
                    BinOp::Div => b.ins().fdiv(lf, rf),
                    // `**`: the walker's `powi`/`powf` rule, as a host call. Never raises.
                    BinOp::Pow => {
                        let host = cx.host;
                        host.call_pow(cx.module, b, lf, rf)
                    }
                    _ => unreachable!("ineligible operator reached f64 tuple codegen"),
                };
                (v, NumKind::Float)
            }
        }
        Expr::Call { name, args, .. } => match name.as_str() {
            "sqrt" => {
                let (av, ak) = gen_f64_typed(b, &args[0], cx);
                let af = if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                (b.ins().sqrt(af), NumKind::Float)
            }
            // `hypot` and `log(x, base)`: a host call on two promoted arguments.
            n if args.len() == 2 && crate::jit::jit_host_binary(n).is_some() => {
                let (av, ak) = gen_f64_typed(b, &args[0], cx);
                let af = if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                let (bv, bk) = gen_f64_typed(b, &args[1], cx);
                let bf = if bk == NumKind::Int { b.ins().fcvt_from_sint(F64, bv) } else { bv };
                let host = cx.host;
                (host.call_binary(cx.module, b, n, af, bf), NumKind::Float)
            }
            // The transcendentals: a host call to the walker's own function (`HostFns`).
            n if crate::jit::jit_host_unary(n).is_some() => {
                let (av, ak) = gen_f64_typed(b, &args[0], cx);
                let af = if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                let host = cx.host;
                (host.call_unary(cx.module, b, n, af), NumKind::Float)
            }
            // `to_float` IS that promotion with nothing applied after it: an `i64` becomes
            // `f64` via `fcvt_from_sint` (the interpreter's `*i as f64`), and an `f64`
            // passes through unchanged.
            "to_float" => {
                let (av, ak) = gen_f64_typed(b, &args[0], cx);
                let af = if ak == NumKind::Int { b.ins().fcvt_from_sint(F64, av) } else { av };
                (af, NumKind::Float)
            }
            "abs" => {
                let (av, ak) = gen_f64_typed(b, &args[0], cx);
                match ak {
                    NumKind::Int => (b.ins().iabs(av), NumKind::Int),
                    NumKind::Float => (b.ins().fabs(av), NumKind::Float),
                }
            }
            // `to_int`: saturating float->int, the identity on an `Int`. `fcvt_to_sint_sat`
            // matches the interpreter exactly -- NaN to 0, +-inf to the i64 extremes.
            "to_int" => {
                let (av, ak) = gen_f64_typed(b, &args[0], cx);
                match ak {
                    NumKind::Int => (av, NumKind::Int),
                    NumKind::Float => (b.ins().fcvt_to_sint_sat(I64, av), NumKind::Int),
                }
            }
            // `sign`: 1 / -1 / 0. Both comparisons are FALSE for NaN, so the selects fall
            // through to 0 -- which is what the interpreter returns for NaN (it compares
            // rather than using `signum`, which would propagate NaN).
            "sign" => {
                let (av, ak) = gen_f64_typed(b, &args[0], cx);
                let one = b.ins().iconst(I64, 1);
                let neg = b.ins().iconst(I64, -1);
                let zero = b.ins().iconst(I64, 0);
                let (gt, lt) = match ak {
                    NumKind::Int => {
                        let z = b.ins().iconst(I64, 0);
                        (
                            b.ins().icmp(IntCC::SignedGreaterThan, av, z),
                            b.ins().icmp(IntCC::SignedLessThan, av, z),
                        )
                    }
                    NumKind::Float => {
                        let z = b.ins().f64const(0.0);
                        (
                            b.ins().fcmp(FloatCC::GreaterThan, av, z),
                            b.ins().fcmp(FloatCC::LessThan, av, z),
                        )
                    }
                };
                let lo = b.ins().select(lt, neg, zero);
                (b.ins().select(gt, one, lo), NumKind::Int)
            }
            "min" | "max" => {
                let (av, ak) = gen_f64_typed(b, &args[0], cx);
                let (cv, _ck) = gen_f64_typed(b, &args[1], cx);
                let le = name == "min";
                let cc = if le { FloatCC::LessThanOrEqual } else { FloatCC::GreaterThanOrEqual };
                match ak {
                    NumKind::Int => {
                        let af = b.ins().fcvt_from_sint(F64, av);
                        let cf = b.ins().fcvt_from_sint(F64, cv);
                        let keep = b.ins().fcmp(cc, af, cf);
                        (b.ins().select(keep, av, cv), NumKind::Int)
                    }
                    NumKind::Float => {
                        let keep = b.ins().fcmp(cc, av, cv);
                        (b.ins().select(keep, av, cv), NumKind::Float)
                    }
                }
            }
            _ => unreachable!("ineligible call reached f64 tuple codegen"),
        },
        _ => unreachable!("ineligible node reached f64 tuple codegen"),
    }
}

/// Emit a recognized pure float builtin over `f64` operands (only reached for `Float`-kind
/// codegen). Mirrors the interpreter exactly.
fn gen_builtin_f64<'a>(
    b: &mut FunctionBuilder,
    name: &str,
    args: &'a [Expr],
    vars: &mut HashMap<&'a str, Variable>,
    fn_ids: &HashMap<&str, FuncId>,
    module: &mut JITModule,
) -> ClValue {
        match name {
            "sqrt" => {
                let x = gen_value(b, &args[0], vars, fn_ids, module, NumKind::Float);
                b.ins().sqrt(x)
            }
        // Every value in this kernel is already `f64`, so the conversion is the identity.
        "to_float" => gen_value(b, &args[0], vars, fn_ids, module, NumKind::Float),
        "abs" => {
            let x = gen_value(b, &args[0], vars, fn_ids, module, NumKind::Float);
            b.ins().fabs(x)
        }
        "min" | "max" => {
            let a = gen_value(b, &args[0], vars, fn_ids, module, NumKind::Float);
            let c = gen_value(b, &args[1], vars, fn_ids, module, NumKind::Float);
            // `min` keeps the first iff `a <= b`; `max` iff `a >= b`. An `fcmp` is false
            // when either operand is NaN, so `select` picks the second — matching the
            // interpreter's `a <= b ? a : b` over `f64` (NaN-propagating identically).
            let cc = if name == "min" { FloatCC::LessThanOrEqual } else { FloatCC::GreaterThanOrEqual };
            let keep_a = b.ins().fcmp(cc, a, c);
            b.ins().select(keep_a, a, c)
        }
        _ => unreachable!("unrecognized JIT float builtin `{name}`"),
    }
}

/// Emit a recognized pure scalar builtin over `i64` operands (only reached for `Int`-kind
/// codegen; the `f64` subset excludes calls). Mirrors the interpreter exactly.
fn gen_builtin_i64<'a>(
    b: &mut FunctionBuilder,
    name: &str,
    args: &'a [Expr],
    vars: &mut HashMap<&'a str, Variable>,
    fn_ids: &HashMap<&str, FuncId>,
    module: &mut JITModule,
) -> ClValue {
    match name {
        "abs" => {
            let x = gen_value(b, &args[0], vars, fn_ids, module, NumKind::Int);
            b.ins().iabs(x) // wraps i64::MIN to itself, matching `wrapping_abs`
        }
        // On an `Int` these are trivial: `to_int` is the identity and `sign` is a compare pair.
        "to_int" => gen_value(b, &args[0], vars, fn_ids, module, NumKind::Int),
        "sign" => {
            let x = gen_value(b, &args[0], vars, fn_ids, module, NumKind::Int);
            let z = b.ins().iconst(I64, 0);
            let one = b.ins().iconst(I64, 1);
            let neg = b.ins().iconst(I64, -1);
            let zero = b.ins().iconst(I64, 0);
            let gt = b.ins().icmp(IntCC::SignedGreaterThan, x, z);
            let lt = b.ins().icmp(IntCC::SignedLessThan, x, z);
            let lo = b.ins().select(lt, neg, zero);
            b.ins().select(gt, one, lo)
        }
        "min" | "max" => {
            let a = gen_value(b, &args[0], vars, fn_ids, module, NumKind::Int);
            let c = gen_value(b, &args[1], vars, fn_ids, module, NumKind::Int);
            // The interpreter compares via `as_f64()` and returns the ORIGINAL operand:
            // `min` keeps the first iff `a_f64 <= b_f64`; `max` iff `a_f64 >= b_f64`.
            let af = b.ins().fcvt_from_sint(F64, a);
            let cf = b.ins().fcvt_from_sint(F64, c);
            let cc = if name == "min" { FloatCC::LessThanOrEqual } else { FloatCC::GreaterThanOrEqual };
            let keep_a = b.ins().fcmp(cc, af, cf);
            b.ins().select(keep_a, a, c)
        }
        // Proven at least 0 by the analysis (`value_eligible_cap_lb`), where the walker does not
        // raise; the very function the walker applies, so the same answer by construction.
        "isqrt" => {
            let x = gen_value(b, &args[0], vars, fn_ids, module, NumKind::Int);
            let mut sig = module.make_signature();
            sig.call_conv = c_abi(module);
            sig.params.push(AbiParam::new(I64));
            sig.returns.push(AbiParam::new(I64));
            let id = module
                .declare_function("jit_host_isqrt", Linkage::Import, &sig)
                .expect("`jit_host_isqrt` is only ever declared with this signature");
            let fref = module.declare_func_in_func(id, b.func);
            let call = b.ins().call(fref, &[x]);
            b.inst_results(call)[0]
        }
        _ => unreachable!("unrecognized JIT scalar builtin `{name}`"),
    }
}

impl NumKind {
    /// The Cranelift type for this kind — codegen-side, so the ungated `NumKind`
    /// never names a cranelift type.
    fn cl_type(self) -> Type {
        match self {
            NumKind::Int => I64,
            NumKind::Float => F64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two statements of "where the JIT is on" agree: the public gate, and the table of
    /// what `extern "C"` means per target that `make_module` checks Cranelift against. A
    /// target added to one and not the other would either decline for no reason or — the
    /// case this exists for — generate code under a convention nobody wrote down.
    #[test]
    fn the_target_gate_and_the_convention_table_name_the_same_targets() {
        assert_eq!(crate::jit::target_supported(), extern_c_call_conv().is_some());
    }

    /// On a supported target the module builds, and the convention every function is
    /// declared with is the one `extern "C"` means here — the claim the transmutes in
    /// `jit/ffi.rs` rest on, read back from the module that will be used.
    #[test]
    fn generated_code_uses_this_targets_c_convention() {
        if !crate::jit::target_supported() {
            assert!(build(&[], &[], &[], &[], &[], &[], &[]).is_none());
            return;
        }
        let (module, _) = make_module().expect("the JIT module builds on a supported target");
        assert_eq!(Some(c_abi(&module)), extern_c_call_conv());
        assert_eq!(module.make_signature().call_conv, c_abi(&module));
        // Nothing may bring System V back on a target where it is not the C convention.
        if cfg!(windows) {
            assert_eq!(c_abi(&module), CallConv::WindowsFastcall);
        }
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            assert_eq!(c_abi(&module), CallConv::AppleAarch64);
        }
        // A frame larger than a page must not step over the guard page.
        let flags = module.isa().flags();
        assert!(flags.enable_probestack(), "stack probes are off");
        assert_eq!(flags.probestack_strategy(), settings::ProbestackStrategy::Inline);
        assert!(flags.enable_verifier(), "the Cranelift verifier is off");
    }

    /// The lazy JIT (ADR 0090) compiles exactly what the eager one does, once asked: every
    /// site's specializations, every function's entry points and capture-taking loops. The
    /// VM tests run programs both ways; this checks the shapes on the benchmarks and apps,
    /// where most of what compiles is.
    #[test]
    fn the_lazy_jit_compiles_what_the_eager_one_does() {
        if crate::jit::backend() != crate::jit::Backend::Ready {
            return;
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut paths = Vec::new();
        for dir in ["bench/kernels", "bench/general", "examples/apps"] {
            for entry in std::fs::read_dir(root.join(dir)).expect(dir) {
                let path = entry.unwrap().path();
                if path.extension().is_some_and(|e| e == "helix") {
                    paths.push(path);
                } else if path.join("app.helix").exists() {
                    paths.push(path.join("app.helix"));
                }
            }
        }
        paths.sort();
        let (mut checked, mut fns, mut sites) = (0, 0, 0);
        for path in &paths {
            let Ok(mut loaded) = crate::module::load(path) else { continue };
            let Ok(mut types) = crate::types::check(&loaded.stmts) else { continue };
            if crate::fold::fold_program(&mut loaded.stmts, &mut types).is_err() {
                continue;
            }
            crate::ufcs::resolve_by_type(&mut loaded.stmts, &types);
            let Ok(prog) = crate::bytecode::compile_with_types(&loaded.stmts, Some(types)) else { continue };
            let eager = build(
                &loaded.stmts,
                &prog.reduce_loops,
                &prog.map_kernels,
                &prog.filter_kernels,
                &prog.search_kernels,
                &prog.fused_kernels,
                &prog.scan_loops,
            );
            let tuning = Tuning { background: Some(false), ..Tuning::measured() };
            let lazy = lazy(&loaded.stmts, &prog, tuning);
            // The eager build declines a program it compiles nothing of; the lazy one cannot know
            // that before running it, and must then compile nothing either.
            let Some(lazy) = lazy else {
                assert!(eager.is_none(), "{}: only the lazy JIT declined", path.display());
                continue;
            };
            checked += 1;
            let shape = |nf: &NativeFn| {
                (nf.i64_ptr.is_some(), nf.f64_ptr.is_some(), nf.mixed.map(|m| m.map(|m| m.float_mask)), nf.arity)
            };
            let eager_fns = eager.as_ref().map(|e| e.tables.fns.borrow().clone()).unwrap_or_default();
            let cold: Vec<(String, NativeFn)> =
                lazy.tables.fns.borrow().iter().map(|(n, nf)| (n.clone(), *nf)).collect();
            for (name, mut nf) in cold {
                assert!(nf.heat > 0, "{}: `{name}` starts settled", path.display());
                let mut cap = None;
                while nf.heat != 0 {
                    cap = lazy.warm(&name, &mut nf);
                }
                let want = eager_fns.get(&name).copied().unwrap_or(NativeFn::none(nf.arity));
                assert_eq!(shape(&nf), shape(&want), "{}: `{name}`", path.display());
                let want_cap = eager.as_ref().and_then(|e| e.capture_loop(&name)).map(|(_, g, a)| (g, a));
                assert_eq!(cap.map(|(_, g, a)| (g, a)), want_cap, "{}: `{name}`'s loop", path.display());
                fns += usize::from(!want.is_empty());
            }
            for (name, nf) in &eager_fns {
                assert!(
                    nf.is_empty() || lazy.lookup(name).is_some_and(|l| !l.is_empty()),
                    "{}: `{name}` has no cold entry",
                    path.display()
                );
            }
            for spec in SPECS {
                for i in 0..lazy.tables.slots[spec as usize].len() {
                    let want = eager.as_ref().and_then(|e| e.spec(spec, i));
                    assert_eq!(lazy.spec(spec, i).is_some(), want.is_some(), "{}: {spec:?} site {i}", path.display());
                    sites += usize::from(want.is_some());
                }
            }
        }
        assert!(checked >= 15, "only {checked} programs checked");
        assert!(fns >= 10 && sites >= 10, "only {fns} functions and {sites} sites compiled");
    }
}
