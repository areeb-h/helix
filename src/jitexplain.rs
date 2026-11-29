//! `helix jit-explain <script>` — which numeric kernels the JIT compiled, and where.
//!
//! **The footgun this answers.** `AGENTS.md` lists it: falling off a JIT kernel is
//! *silent*. The answer stays correct and the program gets much slower, so the only
//! symptom is a wall-clock number the reader has nothing to compare against. Until now
//! there was no way to ask whether a hot loop had been compiled at all — the language
//! offered a large speedup, declined to give it, and said nothing.
//!
//! **Two families, not one.** The JIT compiles *kernel sites* — a `map`/`filter`/
//! `reduce`/`scan` body, reached through a `TryJit*` op — and it also compiles whole
//! *functions*, entered by name (`Jit::lookup` / `capture_loop`), which is how a
//! tail-recursive numeric function becomes a native loop. Reporting only the first was
//! this module's own first bug: `bench/fib.helix`, the project's canonical JIT
//! benchmark, answered "0 kernel sites offered" while its whole point is that `fib` is
//! compiled — and the message went on to list tail-recursive functions among the shapes
//! it covers. A report that contradicts itself in its own second paragraph is worse than
//! no report.
//!
//! **What this reports, and what it deliberately does not.** For a kernel site,
//! compilation happens in two stages, and only the second is observable here:
//!
//! 1. the **compiler** decides a comprehension's shape is eligible and emits a
//!    `TryJit*` op for it (`Program::{reduce_loops, map_kernels, …}`);
//! 2. the **JIT** either generates native code for that site or declines, leaving the
//!    slot `None` so the indices stay aligned with the compiler's.
//!
//! Every site that reached stage 1 is listed with its source position and its stage-2
//! outcome. A comprehension whose line is **absent** from the listing never reached
//! stage 1 — which is itself the answer a reader needs, and the output says so rather
//! than leaving it to be inferred.
//!
//! It does **not** say *why* a shape was refused. The 23 eligibility predicates in
//! `jit::analysis` answer `bool`, not a reason; inventing a plausible-sounding cause
//! from the outside would be worse than admitting the gap, because a wrong explanation
//! sends the reader to rewrite the wrong thing. That is a real follow-up, not a
//! pretended feature.

use crate::bytecode::{Op, Program};
use crate::jit::Jit;

/// One site the compiler offered to the JIT, and what the JIT did with it.
pub struct Site {
    /// Which kernel family — the vocabulary a reader can act on.
    pub family: &'static str,
    /// The site's index within its family (its `kernel_idx` / `loop_idx`).
    pub idx: u32,
    pub line: u32,
    pub col: u32,
    /// Did native code get generated for this site?
    pub compiled: bool,
    /// Which specializations hold code, for a `map` site — the reader's real question is
    /// not "did it compile" but "will MY source run native", and a site with an Int-source
    /// build and no Float-source one read "compiled" while a Float array ran the bytecode
    /// loop (field build, 1.32). Empty for the other families.
    pub specs: Vec<&'static str>,
}

/// The specializations a `map` site holds, by name. Int-source builds: `i64`, `mixed`
/// (Float out), `mixed-int`, `mixed-value` and `mixed-int-value` (value-scalar captures),
/// `mixed-fcaps` and `mixed-int-fcaps` (Float-proven captures). Float-source builds:
/// `f64` (the monomorphic `+ - *` kernel), `f64-typed` / `f64-typed-int` and their
/// `-value` twins (the per-node typed kernels, Float or Int out).
fn map_specs(jit: &Jit, i: usize) -> Vec<&'static str> {
    let mut v = Vec::new();
    if jit.map_kernel(i).is_some() {
        v.push("i64");
    }
    if jit.map_kernel_mixed(i).is_some() {
        v.push("mixed");
    }
    if jit.map_kernel_mixed_int(i).is_some() {
        v.push("mixed-int");
    }
    if jit.map_kernel_mixed_value(i).is_some() {
        v.push("mixed-value");
    }
    if jit.map_kernel_mixed_int_value(i).is_some() {
        v.push("mixed-int-value");
    }
    if jit.map_kernel_f64(i).is_some() {
        v.push("f64");
    }
    match jit.map_kernel_fsrc(i) {
        Some((_, crate::jit::NumKind::Float)) => v.push("f64-typed"),
        Some((_, crate::jit::NumKind::Int)) => v.push("f64-typed-int"),
        None => {}
    }
    match jit.map_kernel_fsrc_value(i) {
        Some((_, crate::jit::NumKind::Float)) => v.push("f64-typed-value"),
        Some((_, crate::jit::NumKind::Int)) => v.push("f64-typed-int-value"),
        None => {}
    }
    match jit.map_kernel_mixed_fcaps(i) {
        Some((_, crate::jit::NumKind::Float)) => v.push("mixed-fcaps"),
        Some((_, crate::jit::NumKind::Int)) => v.push("mixed-int-fcaps"),
        None => {}
    }
    match jit.map_kernel_fsrc_fcaps(i) {
        Some((_, crate::jit::NumKind::Float)) => v.push("f64-typed-fcaps"),
        Some((_, crate::jit::NumKind::Int)) => v.push("f64-typed-int-fcaps"),
        None => {}
    }
    v
}

/// Which source kinds a `map` site's specializations serve.
fn serves(specs: &[&str]) -> (bool, bool) {
    let int_src = specs
        .iter()
        .any(|s| matches!(*s, "i64" | "mixed" | "mixed-int" | "mixed-value" | "mixed-int-value" | "mixed-fcaps" | "mixed-int-fcaps"));
    let float_src = specs.iter().any(|s| s.starts_with("f64"));
    (int_src, float_src)
}

/// Whether a `map` site compiled, across every specialization.
///
/// A map kernel has nine: plain `i64`, `f64`, three mixed forms and four Floats-source
/// typed forms, picked by the receiver's element type and its captures at run time. The
/// question a reader is asking is "did this site get native code", so ANY specialization
/// counts — reporting "declined" because the `f64` variant is absent would be false for
/// an Int array. The listing then NAMES them, and says which source kind has none.
fn map_compiled(jit: &Jit, i: usize) -> bool {
    !map_specs(jit, i).is_empty()
}

/// Every site the compiler offered, in source order per chunk.
///
/// `jit` is `None` for three different reasons — no `jit` feature, `HELIX_NOJIT=1`, or
/// simply nothing to build — so the caller passes availability separately rather than
/// inferring it from this. Conflating them made a program with no numeric kernels report
/// "no JIT in this run", which was false.
pub fn sites(prog: &Program, jit: Option<&Jit>) -> Vec<Site> {
    let mut out = Vec::new();
    for chunk in &prog.funcs {
        for (pc, op) in chunk.code.iter().enumerate() {
            // The position side-table is parallel to `code`; a missing entry would mean
            // a compiler bug, so fall back to 0 rather than panicking in a diagnostic.
            let (line, col) = chunk.pos.get(pc).copied().unwrap_or((0, 0));
            let mut specs: Vec<&'static str> = Vec::new();
            let (family, idx, compiled) = match op {
                Op::TryJitReduce { loop_idx, .. } => (
                    "reduce",
                    *loop_idx,
                    jit.is_some_and(|j| j.reduce_loop(*loop_idx as usize).is_some()),
                ),
                // A nested reduce indexes the SAME reduce table by its inner loop.
                Op::TryJitNestedReduce { inner_loop_idx, .. } => (
                    "nested-reduce",
                    *inner_loop_idx,
                    jit.is_some_and(|j| j.reduce_loop(*inner_loop_idx as usize).is_some()),
                ),
                Op::TryJitMap { kernel_idx, .. } => {
                    if let Some(j) = jit {
                        specs = map_specs(j, *kernel_idx as usize);
                    }
                    (
                        "map",
                        *kernel_idx,
                        jit.is_some_and(|j| map_compiled(j, *kernel_idx as usize)),
                    )
                }
                Op::TryJitSearch { kernel_idx, want, .. } => (
                    if *want { "any" } else { "all" },
                    *kernel_idx,
                    jit.is_some_and(|j| {
                        j.search_kernel(*kernel_idx as usize).is_some()
                            || j.search_kernel_f64(*kernel_idx as usize).is_some()
                    }),
                ),
                Op::TryJitFilter { kernel_idx, .. } => (
                    "filter",
                    *kernel_idx,
                    jit.is_some_and(|j| {
                        j.filter_kernel(*kernel_idx as usize).is_some()
                            || j.filter_kernel_f64(*kernel_idx as usize).is_some()
                    }),
                ),
                Op::TryJitFused { kernel_idx, .. } => {
                    // A scalar f64 fold has two builds — the f64-source kernel and its
                    // Int-source twin — and "compiled" alone hid which array it would serve.
                    let idx = *kernel_idx as usize;
                    if let Some(j) = jit
                        && matches!(prog.fused_kernels[idx].sink, crate::bytecode::FusionSink::Reduce { float: true, .. })
                    {
                        if j.fused_kernel(idx).is_some() {
                            specs.push("f64-source");
                        }
                        if j.fused_kernel_int_src(idx).is_some() {
                            specs.push("int-source");
                        }
                    }
                    (
                        "fused",
                        idx as u32,
                        jit.is_some_and(|j| j.fused_kernel(idx).is_some() || j.fused_kernel_int_src(idx).is_some()),
                    )
                }
                Op::TryJitScan { loop_idx, .. } => (
                    "scan",
                    *loop_idx,
                    jit.is_some_and(|j| j.scan_loop(*loop_idx as usize).is_some()),
                ),
                _ => continue,
            };
            out.push(Site { family, idx, line, col, compiled, specs });
        }
    }
    out.sort_by_key(|s| (s.line, s.col, s.family));
    out
}

/// A user function the JIT compiled whole — the family a `TryJit*` walk cannot see.
pub struct CompiledFn {
    pub name: String,
    /// Compiled in the form that takes its captured globals as trailing parameters.
    /// The VM declines this entry point when a capture is not an `Int` at call time, so
    /// it is worth distinguishing: it is compiled, and still conditional.
    pub captures: bool,
    /// The parameter-kind patterns its MIXED specializations take, as `(Int, Float) -> Float`.
    /// A call runs native only when its arguments have exactly one of these patterns (or all
    /// `Int`/all `Float` for the plain specializations), so this is what answers "why did my
    /// Int call not compile" — the reading it needed is absent from the list.
    pub readings: Vec<String>,
}

/// `(Int, Float) -> Float` for a mixed specialization's mask and result.
fn reading_text(m: &crate::jit::MixedFn, arity: usize) -> String {
    let kinds: Vec<&str> =
        (0..arity).map(|j| if m.float_mask >> j & 1 == 1 { "Float" } else { "Int" }).collect();
    format!("({}) -> {}", kinds.join(", "), if m.ret_float { "Float" } else { "Int" })
}

/// Every user function the JIT holds native code for.
///
/// Asked by name against `Program::func_names`, because the JIT's tables are keyed by
/// name and hold no list of their own. Names carry the multi-module rewrite's `m<N>$`
/// prefix, which is stripped for display exactly as every other diagnostic does.
pub fn functions(prog: &Program, jit: Option<&Jit>) -> Vec<CompiledFn> {
    let Some(j) = jit else { return Vec::new() };
    prog.func_names
        .iter()
        .filter_map(|n| {
            let captures = j.capture_loop(n).is_some();
            let nf = j.lookup(n);
            let readings = nf
                .map(|nf| nf.mixed.iter().flatten().map(|m| reading_text(m, nf.arity)).collect())
                .unwrap_or_default();
            (nf.is_some() || captures)
                .then(|| CompiledFn { name: crate::strip_mangling(n), captures, readings })
        })
        .collect()
}

/// Why a site has no native code, when the reason is not about the site at all.
///
/// Three states have to stay distinct or the report blames the wrong thing:
///
/// - the JIT is **switched off** (`HELIX_NOJIT=1`, or a build without the feature);
/// - the JIT is in the build but **cannot produce native code in this process** — a target
///   outside `jit::target_supported`, an operating system that refused executable memory
///   (a hardened-runtime macOS app), an AArch64 Linux kernel or sandbox without
///   `membarrier`. Saying "DECLINED" there would tell the reader their loops are shaped
///   wrong, when the truth is that nothing could have compiled;
/// - the JIT is able, and refused **this** site — the only case where the shape is the
///   answer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    /// `HELIX_NOJIT=1`, or no `jit` feature.
    Off,
    /// In the build, but no native code can exist here; the payload says why (never
    /// `Backend::Ready` or `Backend::FeatureOff`).
    Unavailable(crate::jit::Backend),
    /// Able, and it compiled nothing: no eligible site, or every offered one declined.
    NothingBuilt,
    /// On, and it produced native code for at least one site.
    Live,
}

impl Engine {
    /// The state of this run: the switch first, then what the backend says about itself
    /// AFTER the build was attempted (a refusal of executable memory is only known then).
    pub fn of(nojit: bool, built: bool) -> Engine {
        use crate::jit::Backend;
        if nojit {
            return Engine::Off;
        }
        match crate::jit::backend() {
            Backend::FeatureOff => Engine::Off,
            Backend::Ready if built => Engine::Live,
            Backend::Ready => Engine::NothingBuilt,
            why => Engine::Unavailable(why),
        }
    }
}

/// This build's target as `arch-os` (`aarch64-macos`), for the report.
fn target_name() -> String {
    format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
}

/// One paragraph on why nothing could compile, in terms the reader can act on.
fn unavailable_text(why: crate::jit::Backend) -> String {
    use crate::jit::Backend;
    match why {
        Backend::UnsupportedTarget => format!(
            "\nThis build has no native code generation for its target ({}): the JIT \
             compiles on x86-64 and AArch64 Linux and macOS and on x86-64 Windows. Every \
             site below runs its bytecode loop for that reason — same answers, slower — \
             and not because of its shape.\n",
            target_name()
        ),
        Backend::OsRefusedExecutableMemory => "\nThe operating system refused to make \
             generated code executable in this process, so nothing was compiled and \
             everything runs on the bytecode VM — same answers, slower. That is a policy \
             of the system, and Helix does not ask to be exempted from it: on macOS, an \
             app signed with the hardened runtime and no entitlement for unsigned \
             executable memory; on Linux, SELinux `execmem` or a service or sandbox that \
             denies write-then-execute memory; on Windows, a process that prohibits \
             dynamic code. No site below is marked declined: the shapes were never the \
             reason.\n"
            .to_string(),
        Backend::NoCodePublication => "\nThis machine cannot publish JIT code safely: on \
             AArch64 Linux that needs the `membarrier` system call, which this kernel or \
             sandbox does not provide. Nothing was compiled and everything runs on the \
             bytecode VM — same answers, slower. No site below is marked declined.\n"
            .to_string(),
        _ => "\nThe JIT could not be set up on this machine, so nothing was compiled and \
             everything runs on the bytecode VM — same answers, slower. No site below is \
             marked declined. Please report this with the output of `helix version`.\n"
            .to_string(),
    }
}

/// Where a site actually is, in terms a reader can act on.
///
/// **The line a site carries is a position in the MERGED module space** — every imported
/// file concatenated — which for a multi-module program is a position in no file anyone
/// has open. A field report caught it exactly: `app.helix` is 298 lines and this tool
/// reported compiled sites at 1539, 2179 and 2345. Those are real positions in the
/// 2,443-line merged program of `app` + `ui/` + `web/`, and useless to someone trying to
/// find the loop. For a tool whose stated job is "which kernels compiled, AND WHERE",
/// that was the job half done.
///
/// A single-file program keeps the bare `line:col`: the file is the argument the reader
/// just typed, so repeating it on every row is noise. That is the same rule error
/// rendering already applies — `multi_module` is exactly the flag `render_err` uses to
/// decide whether module context is worth showing.
fn site_where(spans: &[crate::module::Span], multi: bool, line: u32, col: u32) -> String {
    if !multi {
        return format!("{line}:{col}");
    }
    let (_, filename, local) = crate::module::locate(spans, line as usize);
    format!("{}:{local}:{col}", display_path(filename))
}

/// A loaded module's path as short as it can be without becoming ambiguous: relative to
/// the working directory when it is under it (`ui/render.helix`), absolute otherwise. The
/// loader canonicalizes every path, so the raw value is an absolute one that would wrap
/// the terminal on every row.
fn display_path(abs: &str) -> String {
    let p = std::path::Path::new(abs);
    std::env::current_dir()
        .ok()
        .and_then(|cwd| p.strip_prefix(&cwd).ok().map(|r| r.display().to_string()))
        .unwrap_or_else(|| abs.to_string())
}

/// The human report. `file` is shown as the reader typed it.
pub fn render(
    file: &str,
    sites: &[Site],
    fns: &[CompiledFn],
    engine: Engine,
    spans: &[crate::module::Span],
    multi: bool,
) -> String {
    let mut s = String::new();
    let built = sites.iter().filter(|x| x.compiled).count();
    s.push_str(&format!(
        "{file}: {} kernel site(s) offered to the JIT, {built} compiled; \
         {} function(s) compiled whole\n",
        sites.len(),
        fns.len()
    ));
    match engine {
        Engine::Off => s.push_str(
            "\nNo JIT in this run — the binary was built without the `jit` feature, or \
             `HELIX_NOJIT=1` is set. Nothing below could compile: that is the switch, not \
             the shapes, so no site is marked declined.\n",
        ),
        // Only worth saying when there WAS something to compile.
        Engine::Unavailable(why) if !sites.is_empty() => s.push_str(&unavailable_text(why)),
        _ => {}
    }
    if !fns.is_empty() {
        s.push_str("\nfunctions compiled whole (entered by name, not through a kernel site):\n");
        for f in fns {
            let readings = if f.readings.is_empty() {
                String::new()
            } else {
                format!("   mixed: {}", f.readings.join(", "))
            };
            s.push_str(&format!(
                "  {}{}{}\n",
                f.name,
                readings,
                if f.captures { "   (takes captured globals; the VM declines a non-Int capture)" } else { "" }
            ));
        }
    }
    if sites.is_empty() {
        // Only say "nothing here" when nothing here is TRUE. `bench/fib.helix` compiles
        // one function and offers no kernel site; claiming it offered nothing at all,
        // then listing tail-recursive functions among the covered shapes, was this
        // module's first bug.
        if fns.is_empty() {
            s.push_str(
                "\nNothing in this program was compiled. Numeric `map`/`filter`/`reduce`/\
                 `scan` over packed arrays and tail-recursive numeric functions are the \
                 shapes the JIT takes; a comprehension over records, strings or a \
                 DataFrame is not one.\n",
            );
        } else {
            s.push_str(
                "\nNo kernel sites — this program's native code is in the function(s) \
                 above.\n",
            );
        }
        return s;
    }
    s.push('\n');
    // One pass to size the location column, so a multi-module listing lines up instead of
    // ragged-edging on every differently-named file.
    let wheres: Vec<String> =
        sites.iter().map(|x| site_where(spans, multi, x.line, x.col)).collect();
    let w = wheres.iter().map(|t| t.len()).max().unwrap_or(0);
    for (x, at) in sites.iter().zip(&wheres) {
        // "DECLINED" names a decision the JIT made about THIS shape. With the JIT
        // switched off it made no decision, and printing the word anyway would send a
        // reader to rewrite a loop that was never looked at.
        // The same goes for a backend that could not have compiled anything. But when the
        // JIT was able and built nothing at all, every site WAS looked at and refused, and
        // saying so is the answer (it used to read "no codegen" there, which on a machine
        // with a working JIT was false).
        let verdict = match (engine, x.compiled) {
            (Engine::Off, _) => "not built (no JIT)",
            (Engine::Unavailable(_), _) => "not built (no codegen)",
            (Engine::Live | Engine::NothingBuilt, true) => "compiled",
            (Engine::Live | Engine::NothingBuilt, false) => "DECLINED",
        };
        // A `map` site names what it holds, and which source kind it cannot serve — the
        // difference between "compiled" and "runs native for the array you have".
        let detail = if x.compiled && !x.specs.is_empty() {
            let (int_src, float_src) = serves(&x.specs);
            let mut d = format!(" ({})", x.specs.join(", "));
            if !float_src {
                d.push_str(" — a Float source runs the bytecode loop");
            } else if !int_src {
                d.push_str(" — an Int source runs the bytecode loop");
            }
            d
        } else {
            String::new()
        };
        s.push_str(&format!("  {at:<w$}  {:<14} {verdict}{detail}\n", x.family));
    }
    s.push_str(
        "\nA comprehension whose line is not listed was never offered to the JIT: the \
         compiler ruled its shape out before codegen. This reports what the JIT was asked \
         and what it answered — not yet WHY a shape was refused.\n",
    );
    s
}

/// The same report as data.
pub fn to_json(
    file: &str,
    sites: &[Site],
    fns: &[CompiledFn],
    engine: Engine,
    spans: &[crate::module::Span],
    multi: bool,
) -> serde_json::Value {
    let locate = |line: u32| -> (String, usize) {
        if multi {
            let (_, filename, local) = crate::module::locate(spans, line as usize);
            (display_path(filename), local)
        } else {
            (file.to_string(), line as usize)
        }
    };
    serde_json::json!({
        "file": file,
        "engine": match engine {
            Engine::Off => "off",
            Engine::Unavailable(_) => "unavailable",
            Engine::NothingBuilt => "nothing-built",
            Engine::Live => "live",
        },
        // Why nothing could compile, when the engine is `unavailable`: `unsupported-target`,
        // `os-refused-executable-memory`, `no-membarrier` or `setup-failed`. Null otherwise.
        "unavailable_reason": match engine {
            Engine::Unavailable(why) => serde_json::Value::from(why.id()),
            _ => serde_json::Value::Null,
        },
        // True only when native code CAN be generated in this run. It used to be "the
        // switch is not off", which answered true on every target with no codegen.
        "jit_available": matches!(engine, Engine::Live | Engine::NothingBuilt),
        // The build's target, and whether the JIT generates code for it at all.
        "target": target_name(),
        "target_supported": crate::jit::target_supported(),
        "offered": sites.len(),
        "compiled": sites.iter().filter(|x| x.compiled).count(),
        "functions": fns.iter().map(|f| serde_json::json!({
            "name": f.name,
            "captures_globals": f.captures,
            "mixed_readings": f.readings,
        })).collect::<Vec<_>>(),
        "sites": sites.iter().map(|x| {
            let (f, local) = locate(x.line);
            serde_json::json!({
                "family": x.family,
                "index": x.idx,
                // The file and the line WITHIN it — what a reader or an editor can open.
                "file": f,
                "line": local,
                // The merged-module position, kept because it is what the compiler and
                // the bytecode actually carry: dropping it would make this report
                // impossible to correlate with anything downstream.
                "merged_line": x.line,
                "col": x.col,
                "compiled": x.compiled,
                // The specializations a map site holds (empty for other families), and
                // which source kinds they serve.
                "specializations": x.specs,
                "serves_int_source": serves(&x.specs).0,
                "serves_float_source": serves(&x.specs).1,
            })
        }).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::Backend;

    fn site(compiled: bool) -> Site {
        Site { family: "map", idx: 0, line: 3, col: 7, compiled, specs: Vec::new() }
    }

    /// Each reason nothing could compile is named, and none of them marks a site DECLINED:
    /// that word is a statement about the loop's shape, and here the shape was never asked.
    #[test]
    fn a_backend_that_cannot_compile_is_not_a_declined_shape() {
        for (why, needle, id) in [
            (Backend::UnsupportedTarget, "no native code generation for its target", "unsupported-target"),
            (Backend::OsRefusedExecutableMemory, "refused to make generated code executable", "os-refused-executable-memory"),
            (Backend::NoCodePublication, "membarrier", "no-membarrier"),
            (Backend::SetupFailed, "could not be set up", "setup-failed"),
        ] {
            let engine = Engine::Unavailable(why);
            let text = render("p.helix", &[site(false)], &[], engine, &[], false);
            assert!(text.contains(needle), "{why:?}: {text}");
            assert!(text.contains("not built (no codegen)"), "{why:?}: {text}");
            assert!(!text.contains("DECLINED"), "{why:?}: {text}");
            assert!(text.contains("same answers, slower"), "{why:?}: {text}");
            let json = to_json("p.helix", &[site(false)], &[], engine, &[], false);
            assert_eq!(json["engine"], "unavailable");
            assert_eq!(json["unavailable_reason"], id);
            assert_eq!(json["jit_available"], false);
            assert_eq!(json["compiled"], 0);
        }
    }

    /// The other direction: the JIT was able and compiled nothing, so every site WAS looked
    /// at and refused. `build` returns nothing in that case too, and the report used to
    /// answer "not built (no codegen)" — the message for a machine without a JIT.
    #[test]
    fn an_able_jit_that_built_nothing_declined_the_shapes() {
        let text = render("p.helix", &[site(false)], &[], Engine::NothingBuilt, &[], false);
        assert!(text.contains("DECLINED"), "{text}");
        assert!(!text.contains("no codegen"), "{text}");
        let json = to_json("p.helix", &[site(false)], &[], Engine::NothingBuilt, &[], false);
        assert_eq!(json["engine"], "nothing-built");
        assert_eq!(json["jit_available"], true);
        assert_eq!(json["unavailable_reason"], serde_json::Value::Null);
        assert_eq!(json["target_supported"], crate::jit::target_supported());
        assert_eq!(json["target"], format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS));
    }

    /// The switch outranks everything, and the state follows the backend, not a guess.
    #[test]
    fn the_engine_state_follows_the_switch_then_the_backend() {
        assert!(Engine::of(true, false) == Engine::Off);
        assert!(Engine::of(true, true) == Engine::Off);
        match crate::jit::backend() {
            Backend::Ready => {
                assert!(Engine::of(false, true) == Engine::Live);
                assert!(Engine::of(false, false) == Engine::NothingBuilt);
            }
            Backend::FeatureOff => assert!(Engine::of(false, false) == Engine::Off),
            why => assert!(Engine::of(false, false) == Engine::Unavailable(why)),
        }
    }
}

