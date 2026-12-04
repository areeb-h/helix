//! Running a program: load it, bind its command line to `fn main`, type-check, fold, and run
//! it on the engine it asks for, returning its error rendered against its own source.
//!
//! The runtime's half of what was `main.rs` (ADR 0069 D2): `helix run`, `helix eval`, a
//! `helix build` artifact, `helix test` and a shard worker of `listen(port, shards)`
//! (`serve.rs`) all run a program through here, so none of them has a front end of its own.

use std::process::ExitCode;

use crate::error::HelixError;
use crate::interp::Interp;
use crate::{ast, bytecode, climain, fold, jit, lexer, module, parser, serve, shadow, tape, types, ufcs, vm};

/// Lex, parse, type-check and run a single source string under `filename` (used by
/// both `helix eval` and a `helix build` standalone artifact). Errors render against
/// `filename`. Must be called on the big stack (the front-end recurses over the AST).
pub(crate) fn run_source(code: &str, filename: &str) -> ExitCode {
    // Record how to re-run this program, so a sharded `listen(port, shards)` can launch
    // identical worker interpreters (no-op after the first call / on shard workers).
    serve::set_rerun(serve::Rerun::Source(code.to_string(), filename.to_string()));
    let tokens = match lexer::lex(code) {
        Ok(t) => t,
        Err(e) => {
            eprint!("{}", e.render(code, filename));
            return ExitCode::FAILURE;
        }
    };
    let mut program = match parser::parse(tokens) {
        Ok(p) => p,
        Err(e) => {
            eprint!("{}", e.render(code, filename));
            return ExitCode::FAILURE;
        }
    };
    let spans = vec![module::Span {
        start_line: 1,
        source: code.to_string(),
        filename: filename.to_string(),
        // `helix eval` has no file and no project, so it has no place in an archive
        // either -- this program is never bundled. The name is what a bundle WOULD call
        // it, kept honest rather than left blank.
        key: filename.to_string(),
    }];
    match run_program(&mut program, &spans, false) {
        Ok(()) => ExitCode::SUCCESS,
        Err(rendered) => {
            eprint!("{}", rendered);
            ExitCode::FAILURE
        }
    }
}

/// Load, namespace-resolve, type-check and run a file, returning the rendered (already
/// caret-annotated) error instead of printing it. Must be called on the big stack. The
/// shared core of `helix run` and `helix test`.
pub(crate) fn run_file_capture(path: &std::path::Path) -> Result<(), String> {
    run_file_capture_args(Entry::File(path), &[], "tool")
}

/// What the run pipeline was handed. See `run_file_capture_args`.
pub(crate) enum Entry<'a> {
    File(&'a std::path::Path),
    /// `(modules, entry index)`, as read from this executable's own overlay.
    Archive(Vec<(String, String)>, usize),
    /// `(name, source)`: a program an embedding host handed over as text (`module::load_alone`).
    Source(String, String),
}

/// Run a program built into this executable.
///
/// A shard worker re-enters here rather than re-reading a file, because a bundled
/// program has no file to re-read.
pub(crate) fn run_archive_capture(modules: Vec<(String, String)>, entry: usize) -> Result<(), String> {
    run_file_capture_args(Entry::Archive(modules, entry), &[], "tool")
}

/// The run pipeline, with the script's own arguments bound to its `fn main` (ADR 0037).
///
/// Binding is a DESUGAR: argv becomes literal expressions and a `main(…)` call is appended
/// to the statement list, so the type checker validates the call like any other and all
/// three engines run identical code. No new evaluator path means no new axis to keep in
/// agreement — the failure this project keeps paying for elsewhere.
pub(crate) fn run_file_capture_args(
    entry: Entry<'_>,
    argv: &[String],
    tool: &str,
) -> Result<(), String> {
    run_entry(entry, argv, tool, &mut || {})
}

/// [`run_file_capture_args`], calling `ready` once the program is loaded, bound to its
/// arguments, checked and compiled, just before any of it runs: an embedded runtime's `start`
/// returns there (ADR 0069 D3: a program that fails to load is `start`'s error, one that fails
/// running is its `Exit`). Not called when nothing runs (`--help`, or a failure before).
pub(crate) fn run_entry(
    entry: Entry<'_>,
    argv: &[String],
    tool: &str,
    ready: &mut dyn FnMut(),
) -> Result<(), String> {
    // The module loader reads, lexes, parses, and namespaces the entry file plus
    // everything it imports into one statement list. (A single file passes through
    // unchanged.) Lex/parse/resolve errors come back already rendered.
    // A file on disk and a built program's archive go through the SAME pipeline from
    // here: the same loader, the same `fn main` binding, the same `--help` answered from
    // the declaration, the same `run_program`. A bundled program with its own front end
    // would be free to drift from the one every test exercises.
    let file_path = match &entry {
        Entry::File(p) => Some(p.to_path_buf()),
        Entry::Archive(..) | Entry::Source(..) => None,
    };
    let (loaded, archive_src) = match entry {
        Entry::File(p) => (module::load(p)?, None),
        Entry::Archive(modules, i) => {
            let src = modules[i].1.clone();
            (module::load_archive(modules, i).map_err(|d| d.rendered)?, Some(src))
        }
        Entry::Source(name, src) => (module::load_alone(&src, &name).map_err(|d| d.rendered)?, Some(src)),
    };
    // An embedded app runs under the ceiling its program declares, or none, exactly: a second
    // app in one process is refused one that differs from the first's (ADR 0069 D4). Before any
    // of it runs. (The command line installed it while loading, `module::project_context`.)
    if crate::launch::is_embedded() {
        crate::capability::install_ceiling_exactly(loaded.ceiling.clone())?;
    }
    let entry_prefix = loaded.entry_prefix.clone();
    let mut stmts = loaded.stmts;
    // The borrow of `stmts` ends with this match, so the call it produces can be pushed
    // afterwards. (`drop(sig)` to release it early is what clippy's `drop_non_drop`
    // catches, correctly: `MainSig` has no destructor and dropping it means nothing.)
    // A doc example (`helix test`) is the file plus the example: the file's `main` is its own
    // business, and calling it would fail every example of a tool whose main takes arguments.
    let doc_example = crate::launch::var_os("HELIX_DOC_EXAMPLE").is_some();
    let appended = match climain::find(&stmts, entry_prefix.as_deref()).filter(|_| !doc_example) {
        Some(sig) => {
            // `--help` is answered from the DECLARATION, without running anything. A
            // script's top level is its program, so running it to print help would run
            // the tool — which is exactly what someone asking for help has not asked for.
            if argv.iter().any(|a| a == "--help" || a == "-h") {
                let src = match (&archive_src, &file_path) {
                    (Some(s), _) => s.clone(),
                    (None, Some(p)) => std::fs::read_to_string(p).unwrap_or_default(),
                    (None, None) => String::new(),
                };
                let help = climain::help(&sig, &src, tool);
                if !crate::interp::out_text(&help) {
                    print!("{help}");
                }
                return Ok(());
            }

            let args = climain::bind(&sig, argv)
                .map_err(|e| render_err(e, &loaded.spans, loaded.multi_module))?;
            Some(climain::call(sig.name, args, sig.line, sig.col))
        }
        // No `fn main`: arguments are REFUSED rather than discarded. Silently ignoring
        // them is what this whole change exists to end, and a program that cannot accept
        // an argument must say so instead of appearing to have accepted it.
        None if !argv.is_empty() => {
            return Err(format!(
                "error: this program takes no arguments, but {} {} given\n\
                 help: declare `fn main(…)` to accept a command line; its parameters \
                 become the arguments (ADR 0037).\n",
                argv.len(),
                if argv.len() == 1 { "was" } else { "were" }
            ));
        }
        None => None,
    };
    if let Some(call) = appended {
        stmts.push(call);
    }
    // The black box (ADR 0063 D2) tapes the whole program, not only an app's `update` and
    // `view`: `main`'s own setup reads and writes too (src/tape.rs).
    tape::begin_program(&loaded.spans, argv);
    // Errors render against the spans the loader produced, so a cross-module error
    // points at the dependency's own source and line (not the entry file).
    let ran = run_program_prefixed(&mut stmts, &loaded.spans, loaded.multi_module, loaded.std_prefix, ready);
    if ran.is_ok() && tape::replay_never_started() {
        // Nothing was compared, so nothing may be reported as matching (a corpus would count
        // the session as passing).
        return Err("error: the session was not replayed: this program finished without starting an app (`ui.app`)\n\
                    help: `helix replay` replays a session of an app; run the app's own file, the one that was recorded\n"
            .to_string());
    }
    ran.map_err(|e| match tape::divergence() {
        // The replay left the recording before the app was running: the app's own error is a
        // consequence of reading something that was never read when it was recorded.
        Some(why) => format!(
            "error: the replay went another way before the app started: {why}\n\
             help: replay with the command line the session was recorded with (`helix replay` \
             uses it), or record the session again\n\
             then the app failed:\n{e}"
        ),
        None => e,
    })
}

/// Strip internal module prefixes (`m<N>$`) from a rendered error so users never
/// see namespacing artifacts. A no-op for single-file programs (no such prefixes).
pub(crate) fn strip_mangling(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == 'm' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < chars.len() && chars[j] == '$' {
                i = j + 1; // skip `m<digits>$`
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Type-check and run an already-loaded program. On failure returns the rendered,
/// caret-annotated error (with namespacing prefixes stripped for multi-file runs).
pub(crate) fn run_program(program: &mut Vec<ast::Stmt>, spans: &[module::Span], multi: bool) -> Result<(), String> {
    run_program_then(program, spans, multi, &mut || {})
}

/// [`run_program`], calling `ready` after the checks and the compile, just before the engine
/// runs the program (see [`run_entry`]).
pub(crate) fn run_program_then(
    program: &mut Vec<ast::Stmt>,
    spans: &[module::Span],
    multi: bool,
    ready: &mut dyn FnMut(),
) -> Result<(), String> {
    run_program_prefixed(program, spans, multi, None, ready)
}

/// Where the front end over a compiled-in std module, run on its own, is done and the
/// app's begins (ADR 0076's prototype): a cut point for the benchmark, which measures what
/// is left once std's half would come ready-made.
#[inline(never)]
pub fn std_prefix_ready(n: usize) -> usize {
    std::hint::black_box(n)
}

/// Whether a program with a compiled-in std module first has its front end run a module at
/// a time (ADR 0076's prototype). `HELIX_STD_WHOLE=1` runs it whole, for an A/B.
fn split_front_end() -> bool {
    crate::launch::var_os("HELIX_STD_WHOLE").is_none()
}

/// What the front end hands the engines.
enum FrontEnd {
    /// The walker runs the program itself.
    Walker,
    Compiled(Box<bytecode::Program>),
}

/// What the split front end built over std and keeps until the program has run: a
/// ready-made std would not have built it, so the prototype does not count its drop.
type Kept = (types::Checker, fold::Folder);

/// The front end with the first `k` statements — a compiled-in std module — taken first and
/// on their own: checked, folded (with the clones they make), receiver-rewritten and compiled,
/// then the rest from where they left each pass (ADR 0076).
fn front_end_split(program: &mut Vec<ast::Stmt>, k: usize, walker: bool) -> Result<(FrontEnd, Kept), crate::error::HelixError> {
    let app = program.split_off(k);
    let mut checker = match types::check_first(program) {
        Ok(c) => c,
        Err(e) => {
            crate::parser::forget_loop_locals();
            return Err(e);
        }
    };
    checker.own_bodies();
    let nofold = crate::launch::var_os("HELIX_NOFOLD").is_some();
    let specialize = crate::launch::var_os("HELIX_NOSPECIALIZE").is_none();
    let mut folder = fold::Folder::new(program, checker.take_types(), specialize, None);
    if !nofold {
        folder.fold_module(program, 0, fold::Clones::Deferred)?;
    }
    folder.place_hoisted(program);
    ufcs::resolve_by_type_from(program, 0, folder.types());
    let mut compiling = if walker {
        None
    } else {
        let mut c = bytecode::Compiling::begin_first(program, Some(folder.types().clone()))
            .map_err(|_| crate::error::HelixError::new("internal error: the compiler could not lower std", 0, 0))?;
        c.compile_from(program, 0)
            .map_err(|_| crate::error::HelixError::new("internal error: the compiler could not lower std", 0, 0))?;
        Some(c)
    };
    // Everything above is a function of std's text alone: what an image would hold.
    let base = std_prefix_ready(program.len());
    folder.append(program, app);
    let app_types = checker.check_rest(&program[base..])?;
    folder.add_module(program, base, app_types);
    if !nofold {
        folder.fold_module(program, base, fold::Clones::AfterDeferred)?;
    }
    let types = folder.finish_keeping(program);
    ufcs::resolve_by_type_from(program, base, &types);
    let front = match compiling {
        None => FrontEnd::Walker,
        Some(ref mut c) => {
            c.set_types(types);
            c.compile_from(program, base)
                .map_err(|_| crate::error::HelixError::new("internal error: the compiler could not lower a type-checked program (please report)", 0, 0))?;
            FrontEnd::Compiled(Box::new(compiling.take().unwrap().finish(program).map_err(|_| {
                crate::error::HelixError::new("internal error: the compiler could not lower a type-checked program (please report)", 0, 0)
            })?))
        }
    };
    Ok((front, (checker, folder)))
}

/// [`run_program_then`], told how many leading statements are a compiled-in std module.
pub(crate) fn run_program_prefixed(
    program: &mut Vec<ast::Stmt>,
    spans: &[module::Span],
    multi: bool,
    std_prefix: Option<usize>,
    ready: &mut dyn FnMut(),
) -> Result<(), String> {
    // Publish "which file is this line in?" for `source_path`, which a builtin cannot work
    // out for itself: it is dispatched by name and receives only its call position.
    module::set_file_lines(
        spans.iter().map(|s| (s.start_line, s.filename.clone())).collect(),
    );
    if let Some(k) = std_prefix.filter(|_| split_front_end()) {
        let walker = crate::launch::var_os("HELIX_NOVM").is_some();
        let (front, kept) = front_end_split(program, k, walker).map_err(|e| render_err(e, spans, multi))?;
        // The front end's state is not needed to run, and the run's heap is the whole path's.
        drop(kept);
        let ran = match front {
            FrontEnd::Walker => {
                let mut interp = Interp::new();
                ready();
                interp.run(program).map_err(|e| render_err(e, spans, multi))
            }
            FrontEnd::Compiled(prog) => {
                let jit = if crate::launch::var_os("HELIX_NOJIT").is_some() {
                    None
                } else {
                    jit::build(
                        program,
                        &prog.reduce_loops,
                        &prog.map_kernels,
                        &prog.filter_kernels,
                        &prog.search_kernels,
                        &prog.fused_kernels,
                        &prog.scan_loops,
                    )
                };
                ready();
                vm::run(&prog, jit.as_ref()).map(|_| ()).map_err(|e| render_err(e, spans, multi))
            }
        };
        return ran;
    }
    // The inferred receiver types feed the compiler so it can route
    // receiver-polymorphic methods (DataFrame/Tensor column-verbs) correctly.
    let mut types = types::check(program).map_err(|e| render_err(e, spans, multi))?;
    // A pure call with literal arguments is evaluated now, once, and replaced by its value
    // (ADR 0050), and a call is specialized for what its site knows (ADR 0051) — after the
    // checker, so it typed the call the programmer wrote and a type error outranks a raise
    // the fold would report; before the receiver-directed rewrite, which needs the types the
    // fold gives the nodes it makes; before the engines, so all three run the one program
    // the fold produced.
    fold::fold_program(program, &mut types).map_err(|e| render_err(e, spans, multi))?;
    // The receiver decides where it is known (src/ufcs.rs); every engine below runs
    // the same rewritten program, the JIT included.
    ufcs::resolve_by_type(program, &types);

    // The tree-walker now runs only under `HELIX_NOVM=1` (A/B benchmarking and the
    // engine-agreement oracle). `try` used to force the whole program here — and with
    // it lose the VM/JIT/memoization and the heap-recursion depth limit — but error
    // recovery is now native in the VM (`Op::TryBegin`/`TryOk`/`TryErr` + the handler
    // unwind), so a `try` anywhere no longer demotes the program.
    if crate::launch::var_os("HELIX_NOVM").is_some() {
        // Already on the 2 GiB-stack thread (every caller wraps the pipeline in
        // `run_on_big_stack`), so the tree-walker's native-stack recursion has
        // headroom; run it directly rather than nesting another big-stack thread.
        let mut interp = Interp::new();
        ready();
        return interp.run(program).map_err(|e| render_err(e, spans, multi));
    }

    // The VM is the sole automatic engine: the compiler is *total* for any
    // type-checked program (no `Unsupported` fallback), so there is no silent
    // tree-walker path. The VM recurses on the heap, so it runs on the main thread.
    match bytecode::compile_with_types(program, Some(types)) {
        Ok(prog) => {
            // `HELIX_NOJIT=1` disables native compilation (keeps the VM) for A/B.
            let jit = if crate::launch::var_os("HELIX_NOJIT").is_some() {
                None
            } else {
                jit::build(
                    program,
                    &prog.reduce_loops,
                    &prog.map_kernels,
                    &prog.filter_kernels,
                    &prog.search_kernels,
                    &prog.fused_kernels,
                    &prog.scan_loops,
                )
            };
            ready();
            vm::run(&prog, jit.as_ref()).map_err(|e| render_err(e, spans, multi))?
        }
        // Unreachable for a type-checked program (the compiler is total). Surface it
        // as an internal error rather than silently falling back to the tree-walker.
        Err(_) => {
            return Err(
                "internal error: the compiler could not lower a type-checked program (please report)\n"
                    .to_string(),
            )
        }
    }
    Ok(())
}

/// Render a runtime/type error against the file it came from. The error's (global)
/// line is mapped back to its owning module's source and local line, so a cross-module
/// error shows the right file and caret. Module-namespacing prefixes are stripped for
/// multi-file programs so users never see the internal `m<N>$` names.
pub(crate) fn render_err(mut e: HelixError, spans: &[module::Span], multi: bool) -> String {
    let (src, filename, local_line) = module::locate(spans, e.line);
    e.line = local_line;
    // Every engine's error, and the checker's, passes through here, so naming a shadow in a
    // "… is not a function" hint keeps all three byte-identical.
    shadow::refine_not_callable(&mut e, src);
    let r = e.render(src, filename);
    if multi { strip_mangling(&r) } else { r }
}
