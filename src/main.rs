//! Helix — a modern scientific programming language.
//!
//! The `helix` executable: a client of the `helix` library (ADR 0069 D2). What is here is
//! what belongs to a process and its command line, never to a library a host links: the
//! global allocator and mimalloc's options, the SIGPIPE disposition, the panic hook, the size
//! of rayon's pool, the last flush of stdout, which command the arguments name, and the help
//! text — and the process itself: its environment, executable and arguments reach the library
//! only through `helix::cli::enter`. Every command is a function of `helix::cli`.
//!
//! Usage:
//!     helix path/to/script.helix      run a file
//!     helix                           start the REPL

// Process-wide allocator. mimalloc replaces the system allocator (glibc/musl/system
// malloc) for every Rust allocation — a pure runtime win on Helix's allocation-heavy
// paths (Polars/Arrow buffers, AST nodes, `Value` clones, parsing) and the documented
// fix for musl's slow default allocator, so the static musl build stays glibc-fast
// (ADR 0009 §8, ADR 0016). It is `GlobalAlloc`-only — it does NOT interpose libc
// `malloc` or CPython's allocators, so it composes safely with the embedded-CPython
// `python` feature. Gated on the default-on `mimalloc` feature so an allocator-
// debugging build (`--no-default-features`) falls back to the system allocator.
#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::process::ExitCode;

use helix::cli::{
    Process, check_engine_selection, cli_describe, cli_doc, cli_jit_explain, cli_search, cli_test,
    enter, install_authority_from_env, repl, run_add, run_build, run_built_program, run_check,
    run_effects, run_emit_hbc, run_emit_rust, run_eval, run_file_with_args, run_fmt, run_lsp, run_new,
    run_on_big_stack, run_python_cli, run_replay, run_sync, run_verify, run_watch,
};

use std::io::IsTerminal;

fn main() -> ExitCode {
    let code = run_cli();
    // THE LAST LINE A PROGRAM PRINTS MUST REACH THE DEVICE, OR THE PROGRAM FAILED.
    //
    // Rust flushes stdout as the process exits and DISCARDS the result, so a program
    // whose output never landed still exited 0. `helix run prog.helix > /dev/full`
    // printing one line reported success while writing nothing: the line sat in the
    // line buffer, the exit-time flush failed, and nobody asked. Enough output to
    // overflow the buffer DID fail correctly, which is the worst shape for a bug --
    // it works on the big case and lies on the small one.
    //
    // Flushing here, rather than in `print`, keeps `print` free of a per-call flush:
    // stdout is line-buffered, so the flush is usually a no-op, and a sink that must
    // stream (`emit`, `write`) still flushes on its own for latency, not correctness.
    if let Err(e) = std::io::Write::flush(&mut std::io::stdout()) {
        eprintln!("error: could not write to stdout: {e}");
        return ExitCode::from(1);
    }
    code
}

fn run_cli() -> ExitCode {
    // THIS PROCESS IS THE COMMAND LINE, AND ONLY IT SAYS SO. The library reads nothing of a
    // process -- no environment variable, not the executable's path, not the arguments --
    // except what is handed to it here (ADR 0069 D4), so a host that links Helix is never read
    // as authority (`HELIX_CAP`), as code (`HELIX_PATH`, a `std/` beside its executable, a
    // `helix build` trailer) or as where to write a session (`HELIX_RECORD`). These are the
    // standard library's own functions, called when the library asks, as it called them itself.
    if let Err(msg) = enter(Process {
        var_os: |name| std::env::var_os(name),
        current_exe: std::env::current_exe,
        args: std::env::args,
    }) {
        eprint!("{msg}");
        return ExitCode::from(2);
    }
    install_robustness_hooks();
    // Before any work: a DataFrame engine this build does not have is an error, not
    // a silently different answer (see `backend::check_engine_selection`).
    if let Some(msg) = check_engine_selection() {
        eprintln!("error: {msg}");
        return ExitCode::FAILURE;
    }
    // Return freed memory to the OS after ONE millisecond (mimalloc `purge_delay = 1`)
    // instead of its default ~10 ms hold — or the immediate purge this used to be. Helix
    // processes are typically short-lived (CLI, serverless), so a 10 ms hold outlives most
    // of them and stacks freed pages under the next phase's allocations: measured, a CSV
    // read followed by a group-by peaks 12 MB higher at 10 ms than at 0 (the first setting
    // measured VCF read 1.48x->1.08x, group-by 1.77x->1.46x against the system allocator).
    // But an IMMEDIATE purge charges every reuse: mimalloc allows transparent huge pages,
    // so a page reset the moment it is freed is re-faulted as a 2 MiB huge page — two
    // megabytes zeroed, half a millisecond on this box — the next time that memory is
    // touched, which in an allocation-heavy program is the very next iteration. One
    // millisecond is the grace that lets the next phase of the same computation reuse the
    // pages and lets nothing else keep them. Measured on one box, interleaved, min of 5,
    // `purge_delay` 0 → 1 → 10 (2026-09-07):
    //
    //     map-chains 200k x 200        66.3 ms   58.5   61.0     RSS  47.0 MB  47.0  47.1
    //     group-by, 2M rows           127.1 ms  123.9  123.1     RSS 176.7 MB 176.6 176.8
    //     CSV 29 MB read + group-by   112.6 ms  109.0  108.0     RSS 224.7 MB 220.5 237.0
    //     CSV read x 3                159.2 ms  155.3  155.3     RSS 301.0 MB 282.8 292.8
    //     large array 20M              23.3 ms   24.0   23.6     RSS 190.4 MB 190.5 190.4
    //     `helix check` x 93 (corpus)   432 ms    409    395
    //
    // `15` is `mi_option_purge_delay` in mimalloc v3 (the version the crate builds);
    // the enum's `deprecated_*` placeholders keep that index stable across v3 releases.
    // …but PURGE BY RESET, NOT BY DECOMMIT. `purge_delay` above says WHEN to return pages;
    // `purge_decommits = 1` (the default) says "and unmap them", so every freed
    // buffer over mimalloc's large-object threshold costs a full page-fault storm the next
    // time that memory is touched. Together they made ordinary allocation-heavy code 2.7x
    // slower and produced an undocumented ~10x cliff at exactly 65,536 i64 elements — 512 KiB,
    // the threshold — which nothing in the language explains and which a library author would
    // read as their own bug:
    //
    // Two binaries differing only by this option, runs INTERLEAVED, min of 9, on a box at load
    // average 0.48 — because a first attempt at these numbers was taken at load 9.3 and read
    // 0.57 s and 0.18 s for the same case in two runs:
    //
    //                             decommit      reset            peak RSS
    //     append 80k               4.710 s      0.470 s   10.0x   20.2 -> 24.6 MB
    //     append 65k (below cliff) 0.230 s      0.240 s    0.96x  (the cliff is this option)
    //     map-chains 200k x2000    3.030 s      1.040 s    2.9x   32.2 -> 34.9 MB
    //     200 sorts of a 100k      0.250 s      0.170 s    1.47x  31.0 -> 29.6 MB
    //     large array 20M          0.030 s      0.020 s          190.8 -> 191.0 MB
    //
    // Reset keeps the RSS win this pair was added for, because the pages are still returned —
    // they are just madvised rather than unmapped. THE LAST ROW IS THE ONE THAT MATTERS: the
    // large-array data workloads are why a prompt purge is here, and their peak RSS is
    // unchanged. The cost is ~4 MB on small programs, which is not a trade, it is a rounding
    // error.
    #[cfg(feature = "mimalloc")]
    // SAFETY: `mi_option_set` takes two plain integers and returns without writing for an
    // out-of-range option; 15 is `mi_option_purge_delay` and 5 `mi_option_purge_decommits` in the
    // v3 enum the crate builds (no `v2` feature), and 1 and 0 are valid values for them. It stores
    // into mimalloc's global option table without atomics, so it must not race another thread's
    // allocator reads: it runs before `configure_thread_pool()` below starts any worker, while
    // the process has only this thread.
    unsafe {
        libmimalloc_sys::mi_option_set(15, 1);
        libmimalloc_sys::mi_option_set(5, 0);
    }
    // Only now may other threads exist (HELIX_THREADS starts rayon's workers).
    configure_thread_pool();
    // The bytecode VM — the default engine — recurses on the *heap* (frames in a
    // `Vec`), so it runs on the ordinary main-thread stack. Only the tree-walker
    // recurses on the native stack, and it is now reached just as a rare
    // compile-fallback or under `HELIX_NOVM` / the REPL; those paths spawn a
    // big-stack thread on demand (see `run_on_big_stack`). So the process no longer
    // reserves 2 GiB up front for every invocation.
    run()
}

/// `HELIX_THREADS` — cap the worker threads Helix may use, or `1` to run fully serial.
///
/// Helix parallelizes array work past `PAR_MATH_THRESHOLD` (src/interp.rs), which is a
/// WALL-CLOCK-FOR-CPU TRADE and not always the one a caller wants. Measured on the k1 dot
/// product (50M elements): the default uses ~2.8 cores to finish in 0.18 s, while one thread
/// takes 0.26 s — so parallelism buys 1.44× wall for ~2× the CPU time. On a laptop, a shared
/// box, or a machine running several jobs, that is the wrong trade, and until now there was no
/// documented way to decline it: the pool's size could only be changed through rayon's own
/// `RAYON_NUM_THREADS`, which is an implementation detail a Helix user has no reason to know.
///
/// Results do NOT depend on this value. Parallel `map`/`filter` are elementwise, so chunking
/// cannot reorder anything; float reductions are never reassociated (that would change the last
/// bits and break the three-engine oracle); and the parallel nested reduce partitions over
/// independent outer indices and collects in order. `HELIX_THREADS=1` is therefore a pure
/// CPU/latency control, which the test
/// `cli::thread_count_changes_cpu_not_results` pins.
///
/// Invalid or absent values leave rayon's default (one worker per core). Set before any parallel
/// work runs, and failure to install is ignored — a pool already built is not an error worth
/// aborting a program over.
fn configure_thread_pool() {
    let Ok(raw) = std::env::var("HELIX_THREADS") else { return };
    let Ok(n) = raw.trim().parse::<usize>() else { return };
    if n == 0 {
        return; // 0 would mean "rayon picks"; say nothing rather than surprise the caller
    }
    let _ = rayon::ThreadPoolBuilder::new().num_threads(n).build_global();
}

/// Process-wide robustness: never crash on a broken pipe, and present any unexpected
/// internal panic as a clean message instead of a raw Rust backtrace.
fn install_robustness_hooks() {
    // Rust ignores SIGPIPE, so writing to a closed stdout (`helix … | head`) returns
    // EPIPE and the stdlib panics. Restoring the default action terminates the process
    // cleanly via the signal instead — the normal behaviour of any Unix tool.
    #[cfg(unix)]
    // SAFETY: `SIGPIPE` is a valid signal number and `SIG_DFL` is the default disposition, not a
    // Rust handler, so no code of ours ever runs in signal context; this is the first thing
    // `run_cli` does, before any thread exists, and the ignored return value only reports the
    // previous disposition.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    // A panic is always a bug — no user input should reach one. But if one ever slips
    // through, print a concise, friendly line rather than a backtrace. (The build uses
    // panic=abort, so this runs just before the abort: a clean message and a defined
    // non-zero exit, not recovery.)
    std::panic::set_hook(Box::new(|info| {
        let loc = info
            .location()
            .map(|l| format!(" ({}:{})", l.file(), l.line()))
            .unwrap_or_default();
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unexpected internal error".to_string());
        eprintln!("error: internal error{loc}: {msg}");
        eprintln!("help: this is a bug in Helix; please report it with the program that triggered it.");
    }));
}

fn run() -> ExitCode {
    // Install the capability authority before anything runs (ADR 0021). Phase 1 defaults to
    // `Off` (no checks) unless `HELIX_CAP=audit|enforce` is set, so this is a no-op for every
    // existing program; a bundled exe will later carry its baked grant here instead of env.
    // A malformed `HELIX_CAP` is refused here rather than silently meaning `off` — see
    // `install_from_env`. Exit 2 is "the invocation is wrong", matching the CLI's other
    // usage failures.
    if let Err(msg) = install_authority_from_env() {
        eprint!("{msg}");
        return ExitCode::from(2);
    }
    // A standalone executable built with `helix build` carries its program appended to
    // this binary. If we are such an artifact, run the embedded program and ignore the
    // command line entirely (the args belong to the user's program, not to `helix`).
    // A plain `helix` binary has no overlay, so this returns `None` and the CLI runs.
    if let Some(code) = run_built_program() {
        return code;
    }
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        // NO ARGS WITH NO TERMINAL IS NOT A REPL REQUEST. A session with nothing to read
        // from cannot do anything, and starting one has two costs a user actually paid: a
        // pipeline or a script invocation HANGS waiting on a terminal that will never
        // arrive, and — the case that prompted this — a `helix build` artifact that has been
        // `strip`ped silently becomes an interactive session with EXIT CODE 0.
        //
        // That last one is the important half. The program is appended after the executable
        // image with a magic trailer, and `strip` rewrites the file and discards everything
        // past it, so the bundle loses its payload and falls back to plain `helix`. Exiting
        // 0 from a REPL nobody asked for turns "your program is gone" into "your program
        // printed nothing", which is the harder failure to diagnose by an order of magnitude.
        //
        // EXPLICIT `helix repl` STILL WORKS WITHOUT A TERMINAL, because feeding it lines is
        // a real thing to do. Only the implicit form refuses.
        None if !std::io::stdin().is_terminal() => {
            eprintln!(
                "error: `helix` with no arguments starts an interactive session, and there \
                 is no terminal here.\n\
                 \n\
                 help: to run a program, name it: `helix run <script>`.\n\
                 help: to read lines from a pipe deliberately, ask for it: `helix repl`.\n\
                 help: to find your way around: `helix help`, `helix doc [Type]`, \
                 `helix describe <name>`.\n\
                 help: IF THIS BINARY WAS BUILT WITH `helix build`, it has been stripped — \
                 the program is appended after the executable image and `strip` discards it. \
                 Rebuild and do not strip.\n"
            );
            ExitCode::from(2)
        }
        // No args (or `repl`) → interactive session. The REPL drives the
        // tree-walker line by line, so give it the big stack.
        None | Some("repl") => run_on_big_stack(repl),
        Some("--version") | Some("-V") | Some("version") => {
            println!("helix {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help") | Some("-h") | Some("help") => {
            print_help();
            ExitCode::SUCCESS
        }
        // `helix run <script>` — the explicit form.
        // `helix run --watch <script>` — rerun on save, keeping an app's state (ADR 0055).
        Some("run") if args.get(2).map(String::as_str) == Some("--watch") => match args.get(3) {
            Some(path) => run_watch(path, &args[4..]),
            None => {
                eprintln!("error: `helix run --watch` needs a script path, e.g. `helix run --watch app.helix`");
                ExitCode::FAILURE
            }
        },
        Some("run") => match args.get(2) {
            Some(path) => run_file_with_args(path, &args[3..]),
            None => {
                eprintln!("error: `helix run` needs a script path, e.g. `helix run main.helix`");
                ExitCode::FAILURE
            }
        },
        // `helix eval "<code>"` — run a one-liner.
        Some("eval") | Some("-e") => match args.get(2) {
            Some(code) => run_eval(code),
            None => {
                eprintln!("error: `helix eval` needs code, e.g. `helix eval \"print(1 + 2)\"`");
                ExitCode::FAILURE
            }
        },
        // `helix replay <app> <session> [--engines]` — reproduce a recorded app session
        // (the black box, ADR 0063 D2).
        Some("replay") => run_replay(&args),
        // `helix check <script>…` — load + type-check, produce nothing, run nothing.
        Some("check") => run_check(&args),
        // `helix effects <script> [--json]` — the authority and reproducibility closure of
        // every function, over the call graph.
        Some("effects") => run_effects(&args),
        // `helix fmt <script>… [--check]` — normalize whitespace; never change a token.
        Some("fmt") => run_fmt(&args),
        // `helix build <script> [-o name]` — bundle a program into a standalone exe.
        Some("build") => run_build(&args),
        // `helix emit-hbc <script> [--entry NAME] [-o out.hbc]` — compile to a `.hbc`
        // Helix Bytecode Container for ctype's ring-0 `hvm` (ADR 0023).
        Some("emit-hbc") => run_emit_hbc(&args),
        // `helix emit rust <rule.helix> [-o out.rs]` — a rule as plain Rust (ADR 0065).
        Some("emit") if args.get(2).map(String::as_str) == Some("rust") => run_emit_rust(&args),
        // `helix python <…>` — manage CPython runtimes for interop.
        Some("python") => run_python_cli(&args),
        // `helix new <name>` — initialize a `helix.toml`.
        Some("new") => match args.get(2) {
            Some(name) => run_new(name),
            None => {
                eprintln!("error: `helix new` needs a package name, e.g. `helix new mylib`");
                ExitCode::FAILURE
            }
        },
        // `helix add <name> --path <dir> | --url <tarball> [--sha256 <hash>]`.
        Some("add") => run_add(&args),
        // `helix sync` — resolve dependencies and (re)write the hash-pinned `helix.lock`.
        Some("sync") => run_sync(),
        // `helix verify` — check the project matches helix.lock (CI gate; no build/run).
        Some("verify") => run_verify(),
        // `helix test [path]` — run `*_test.helix` files and report pass/fail.
        Some("test") => cli_test(&args),
        // `helix doc [Type]` — list the methods on a type (API discovery).
        Some("doc") => cli_doc(&args),
        // `helix describe` — the whole API as JSON (machine-readable, for LLMs/agents/tools).
        Some("describe") => cli_describe(&args),
        // `helix jit-explain <script>` — which numeric kernels the JIT compiled.
        Some("jit-explain") => cli_jit_explain(&args),
        // `helix search <term>` — find a capability by what it does.
        Some("search") => cli_search(&args),
        // `helix lsp` — the language server, over stdin and stdout (ADR 0078).
        Some("lsp") => run_lsp(std::io::stdin(), std::io::stdout()),
        // Shorthand: `helix script.helix [args…]` runs a file directly, arguments and all.
        Some(path) => run_file_with_args(path, &args[2..]),
    }
}

fn print_help() {
    println!(
        "Helix {} — a scientific programming language\n\n\
         USAGE:\n    \
         helix <script>           run a script (shorthand; `.helix` optional)\n    \
         helix run <script>       run a script (`.helix` optional: `helix run main`)\n    \
         helix run --watch <app>  rerun on save, keeping an app's state (hot reload)\n    \
         helix eval \"<code>\"       run a one-liner\n    \
         helix check <script>…    type-check without running (`--json` for tools)\n    \
         helix effects <script>   what each function reaches (authority + reproducibility)\n    \
         helix fmt <script>…      format (no options; `--check` reports instead of writing)\n    \
         helix build <script>     bundle a program + its runtime into one executable\n    \
         helix build <app> --app  a native app whose permissions are inferred from its code\n    \
         helix replay <app> <s>   reproduce a recorded app session exactly\n    \
         helix emit rust <rule>   a rule as plain Rust, checked against the Helix (ADR 0065)\n    \
         helix emit-hbc <script>  compile to a .hbc bytecode container (for ctype's hvm)\n    \
         helix repl               start an interactive session\n    \
         helix new <name>         create a helix.toml in the current directory\n    \
         helix add <name> ...     add a dependency (--path <dir> | --url <tarball>)\n    \
         helix sync               resolve dependencies and write helix.lock\n    \
         helix verify             check the project matches helix.lock (no build)\n    \
         helix test [path]        run *_test.helix files (`--engines` cross-checks all 3)\n    \
         helix doc [Type]         list a type's methods (Array/String/Dna/…) or `builtins`\n    \
         helix search <term>      find a capability by what it does (names, docs, notes)\n    \
         helix describe [what]    the API as JSON — a name, a Type, or everything\n    \
         helix jit-explain <s>    which numeric kernels the JIT compiled, and where\n    \
         helix lsp                the language server, for an editor (LSP over stdio)\n    \
         helix version            show the version\n    \
         helix help               show this help\n\n\
         The default `helix` is a self-contained binary. A build with the `python`\n\
         feature adds CPython interop (see docs/python-interop.md).\n\n\
         `helix build` EMBEDS YOUR SOURCE beside the interpreter; it does not compile it\n\
         and does not obfuscate it, so `strings` recovers the program from the artifact.\n\
         That is what makes it one file to copy with nothing installed, and it is worth\n\
         knowing before shipping one to someone. `helix emit-hbc` is the compiling path.",
        env!("CARGO_PKG_VERSION")
    );
}
