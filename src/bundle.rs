//! Standalone-executable packaging (`helix build`).
//!
//! A Helix program is normally `.helix` source plus an installed `helix`. That is a
//! poor distribution story for a language whose whole pitch is "single binary, no
//! dependency hell" — a collaborator needs the toolchain *and* your source tree to
//! run anything. `helix build script.helix -o tool` closes that gap: it produces one
//! native executable that runs with nothing installed.
//!
//! The mechanism is the **self-append overlay** (the same trick `deno compile` and
//! PyInstaller use): copy the running interpreter, then append the program — its
//! source, its filename, two length words and a magic marker — to the end of the
//! file. The OS loader ignores bytes past the executable image, so the copy still
//! runs as `helix`; on startup [`embedded`] reads the trailer back and runs the
//! attached program instead of parsing the command line. No compiler or toolchain is
//! needed at build time — the runtime *is* the stub.
//!
//! The overlay is an ARCHIVE of `(key, source)` pairs, so a program and everything it
//! imports travel together. v1 held exactly one source string, which is the only reason
//! `helix build` used to refuse any program with an import -- and that refusal is what
//! pushed a field user into inlining modules by hand, where they reimplemented Helix's
//! lexer and got the `{{` doubling convention wrong.
//!
//! A bundled program is loaded by the SAME resolver an interpreted one uses
//! ([`crate::module::load_archive`]); only the store beneath it changes. So an import
//! cannot resolve one way from source and another way from a bundle.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::error::HelixError;

/// Trailer marker — version-stamped so a future payload format can be told apart from
/// this one (an older `helix` reading a newer overlay simply sees a non-matching magic
/// and treats the file as un-bundled rather than misparsing it).
const MAGIC: &[u8; 8] = b"HLXBND01";

/// The fixed-size tail of a v1 overlay: `[name_len: u32][src_len: u64][MAGIC: 8]`.
const TRAILER_LEN: u64 = 4 + 8 + 8;

/// v3: the payload is an ARCHIVE of modules, plus the program's DECLARED CEILING.
///
/// v1 could hold exactly one file, which is the only reason `helix build` refused any
/// program with an import -- and that refusal is what pushed a field user into inlining
/// modules by hand, where they reimplemented Helix's lexer and got the `{{` doubling
/// convention wrong. Nothing about the design required one file.
///
/// v1 is still READ. `--runtime` lets a bundle be built against a different `helix`
/// binary, so the reader and the writer are not always the same version, and an old
/// runtime handed a new overlay must recognise it rather than misparse it.
/// A bundled program loads through [`crate::module::load_archive`], which has no manifest
/// to read — so a `[capabilities]` block governed `helix run` and evaporated at
/// `helix build`, leaving "ship to production" and "declared authority" as two features
/// instead of one. v3 carries it.
///
/// The MAGIC is bumped rather than v2's payload quietly redefined, which is what a version
/// stamp is for: an artifact written by a v2 builder is not reinterpreted under v3 rules.
/// v2 existed only within one unreleased cycle and so is not read back; v1 shipped, and is.
const MAGIC_V3: &[u8; 8] = b"HLXBND03";

/// `[payload_len: u64][MAGIC_V3: 8]`.
const TRAILER_V3_LEN: u64 = 8 + 8;

/// A built program's embedded source: every module it needs, and which one to run.
pub struct Embedded {
    /// `key -> source`, keys being project-root-relative and `/`-separated, exactly as
    /// [`crate::module::Span::key`] recorded them at resolution time.
    pub modules: Vec<(String, String)>,
    /// Index into `modules` of the entry file.
    pub entry: usize,
    /// The authority ceiling the program declared when it was built, if any.
    pub capabilities: Option<crate::pkg::Capabilities>,
    /// Set when it was built with `helix build --app` (ADR 0063): a windowed app whose
    /// ceiling was inferred from its code.
    pub app: Option<AppInfo>,
}

/// What `helix build --app` records about the app beside its ceiling.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppInfo {
    pub name: String,
}

/// The ceiling block of an app: the inferred ceiling and the app's identity. A plain build
/// writes a bare `Capabilities`, and both shapes are read back.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AppCeiling {
    capabilities: crate::pkg::Capabilities,
    app: AppInfo,
}

fn read_u32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

fn read_u64(b: &[u8], at: usize) -> Option<usize> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?) as usize)
}

/// Parse a v3 payload: `[n u32][entry u32][caps_len u32][caps json]` then `n` x
/// `[key_len u32][src_len u64][key][src]`.
fn parse_v3(b: &[u8]) -> Option<Embedded> {
    let n = read_u32(b, 0)?;
    let entry = read_u32(b, 4)?;
    let caps_len = read_u32(b, 8)?;
    let mut at: usize = 12;
    // A zero-length block means the program declared nothing, which is different from
    // declaring an empty ceiling: the first leaves the artifact unconfined (today's
    // behaviour), the second would deny everything.
    let (capabilities, app) = if caps_len == 0 {
        (None, None)
    } else {
        let raw = b.get(at..at.checked_add(caps_len)?)?;
        at += caps_len;
        match serde_json::from_slice::<crate::pkg::Capabilities>(raw) {
            Ok(c) => (Some(c), None),
            Err(_) => {
                let w: AppCeiling = serde_json::from_slice(raw).ok()?;
                (Some(w.capabilities), Some(w.app))
            }
        }
    };
    let mut modules = Vec::with_capacity(n);
    for _ in 0..n {
        let key_len = read_u32(b, at)?;
        let src_len = read_u64(b, at + 4)?;
        at += 12;
        let key = String::from_utf8(b.get(at..at.checked_add(key_len)?)?.to_vec()).ok()?;
        at += key_len;
        let src = String::from_utf8(b.get(at..at.checked_add(src_len)?)?.to_vec()).ok()?;
        at += src_len;
        modules.push((key, src));
    }
    if entry >= modules.len() {
        return None;
    }
    Some(Embedded { modules, entry, capabilities, app })
}

/// If the executable at `exe` carries an embedded program (it was produced by
/// `helix build`), return its `(source, filename)`. A plain `helix` binary — whose
/// final bytes are not the magic — returns `None`, so the normal CLI runs.
///
/// This is checked once at process start, before argument parsing, so it must be
/// cheap and infallible-by-falling-back: any I/O hiccup or malformed tail yields
/// `None` (run as the ordinary interpreter) rather than an error.
///
/// `exe` is the running `helix` executable, which only the command line can name
/// (`launch::current_exe`, ADR 0069 D4): a host's own executable is never read here.
pub fn embedded(exe: &std::path::Path) -> Option<Embedded> {
    let mut f = std::fs::File::open(exe).ok()?;
    let total = f.metadata().ok()?.len();
    if total < TRAILER_V3_LEN {
        return None;
    }
    // Magic occupies the final 8 bytes.
    f.seek(SeekFrom::End(-8)).ok()?;
    let mut magic = [0u8; 8];
    f.read_exact(&mut magic).ok()?;
    if &magic == MAGIC_V3 {
        f.seek(SeekFrom::End(-(TRAILER_V3_LEN as i64))).ok()?;
        let mut len_bytes = [0u8; 8];
        f.read_exact(&mut len_bytes).ok()?;
        let payload_len = u64::from_le_bytes(len_bytes);
        let whole = payload_len.checked_add(TRAILER_V3_LEN)?;
        if whole > total {
            return None;
        }
        f.seek(SeekFrom::Start(total - whole)).ok()?;
        let mut body = vec![0u8; payload_len as usize];
        f.read_exact(&mut body).ok()?;
        return parse_v3(&body);
    }
    if &magic != MAGIC {
        return None;
    }
    if total < TRAILER_LEN {
        return None;
    }
    // The two length words precede the magic.
    f.seek(SeekFrom::End(-(TRAILER_LEN as i64))).ok()?;
    let mut sizes = [0u8; 12];
    f.read_exact(&mut sizes).ok()?;
    let name_len = u32::from_le_bytes(sizes[0..4].try_into().ok()?) as u64;
    let src_len = u64::from_le_bytes(sizes[4..12].try_into().ok()?);
    // The payload body (name + source) sits just before the trailer. A corrupt length
    // that would run past the file is rejected (return None → run as plain helix).
    let body = name_len.checked_add(src_len)?;
    let payload = body.checked_add(TRAILER_LEN)?;
    if payload > total {
        return None;
    }
    f.seek(SeekFrom::Start(total - payload)).ok()?;
    let mut name = vec![0u8; name_len as usize];
    f.read_exact(&mut name).ok()?;
    let mut src = vec![0u8; src_len as usize];
    f.read_exact(&mut src).ok()?;
    // v1 held exactly one module and no import graph.
    Some(Embedded {
        modules: vec![(String::from_utf8(name).ok()?, String::from_utf8(src).ok()?)],
        entry: 0,
        capabilities: None,
        app: None,
    })
}

/// `helix build <entry> [-o out]` — bundle a program and every module it imports into a
/// standalone executable. Validates that the program loads and type-checks (so a broken
/// program fails the *build*, not every later run of the artifact), then writes the
/// runtime + overlay to `out` (default: the entry's filename stem). Returns the output
/// path.
///
/// Must run on the big stack — `module::load` and `types::check` recurse over the AST.
/// What a built program needs from its runtime.
pub struct Built {
    pub path: PathBuf,
    /// The ceiling baked into the artifact, if the project declared one.
    pub capabilities: Option<crate::pkg::Capabilities>,
    /// The optional Cargo features this program's code actually reaches, sorted.
    pub features: Vec<&'static str>,
    pub bytes: u64,
    /// How many modules travelled inside the artifact.
    pub modules: usize,
    /// The runtime that was copied: a `--runtime` path, or `None` for this interpreter.
    pub runtime: Option<String>,
    /// True when the embedded runtime is a DEBUG build of this interpreter.
    ///
    /// Known exactly rather than guessed at: with no `--runtime`, the runtime IS this
    /// binary, so `cfg!(debug_assertions)` is the answer. A size threshold would be a
    /// heuristic that misfires on a legitimately large release build.
    pub debug_runtime: bool,
}

/// The optional features a program's own code requires.
///
/// This walks the loaded program with [`crate::visit::walk_stmt`], whose exhaustive match
/// means a new `Expr` variant fails compilation there rather than being silently skipped
/// here.
///
/// It can OVER-report: a user function named `read_csv` shadows the builtin, and this
/// counts the name either way. That is the safe direction -- over-reporting leaves
/// someone on a larger runtime that works, where under-reporting hands them an artifact
/// that dies on its first frame.
fn features_used(stmts: &[crate::ast::Stmt]) -> Vec<&'static str> {
    use crate::ast::Expr;
    let mut set = std::collections::BTreeSet::new();
    for s in stmts {
        crate::visit::walk_stmt(s, &mut |e| {
            let name = match e {
                Expr::Call { name, .. } | Expr::Method { name, .. } => name.as_str(),
                _ => return,
            };
            if let Some(f) = crate::registry::feature_of(name) {
                set.insert(f);
            }
        });
    }
    set.into_iter().collect()
}

pub fn build(
    entry: &Path,
    out: Option<&Path>,
    runtime: Option<&Path>,
) -> Result<Built, HelixError> {
    build_with(entry, out, runtime, None).map(|(b, _)| b)
}

/// `helix build --app`: the same artifact, with its ceiling INFERRED from the code and the
/// app's identity recorded, then laid out as the platform's app bundle under `out_dir`.
pub fn build_app(
    entry: &Path,
    out_dir: &Path,
    runtime: Option<&Path>,
    display: &str,
) -> Result<(Built, crate::appbuild::Inferred, Vec<PathBuf>), HelixError> {
    let tmp = out_dir.join(format!(".{}.helix-build", crate::appbuild::slug(display)));
    std::fs::create_dir_all(out_dir).map_err(|e| HelixError::new(format!("cannot create `{}`: {e}", out_dir.display()), 0, 0))?;
    let (built, inferred) = build_with(entry, Some(&tmp), runtime, Some(display))?;
    let Some(inferred) = inferred else { return Err(HelixError::new("internal: an app build inferred no ceiling", 0, 0)) };
    let exe = std::fs::read(&tmp).map_err(|e| HelixError::new(format!("cannot read `{}`: {e}", tmp.display()), 0, 0))?;
    let _ = std::fs::remove_file(&tmp);
    let version = "1.0.0".to_string();
    let mut written = Vec::new();
    for e in crate::appbuild::layout(crate::appbuild::host_os(), display, exe, &inferred, &version) {
        let path = out_dir.join(&e.path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|err| HelixError::new(format!("cannot create `{}`: {err}", dir.display()), 0, 0))?;
        }
        std::fs::write(&path, &e.bytes).map_err(|err| HelixError::new(format!("cannot write `{}`: {err}", path.display()), 0, 0))?;
        #[cfg(unix)]
        if e.executable {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
        }
        written.push(path);
    }
    Ok((built, inferred, written))
}

fn build_with(
    entry: &Path,
    out: Option<&Path>,
    runtime: Option<&Path>,
    app: Option<&str>,
) -> Result<(Built, Option<crate::appbuild::Inferred>), HelixError> {
    let mkerr = |m: String| HelixError::new(m, 0, 0);

    // Load the import graph. A single file comes back un-mangled; more than one is
    // namespaced into one statement list, and every module's source is kept in `spans`.
    let mut loaded = crate::module::load(entry).map_err(|rendered| {
        // `module::load` returns an already-rendered (caret-annotated) error string;
        // surface it as the message so the user sees exactly what failed.
        mkerr(rendered.trim_end().to_string())
    })?;

    // Type-check up front: a standalone exe that only fails when run would be a trap.
    let mut types = crate::types::check(&loaded.stmts).map_err(|mut e| {
        let (src, filename, local) = crate::module::locate(&loaded.spans, e.line);
        e.line = local;
        crate::shadow::refine_not_callable(&mut e, src);
        mkerr(format!("the program does not type-check:\n{}", e.render(src, filename)))
    })?;
    // And evaluate what a run evaluates before it starts (ADR 0050): a raise a pure call
    // with literal arguments meets unconditionally at the top level fails the build, as it
    // fails `check` — the same trap, caught the same way.
    crate::fold::fold_program(&mut loaded.stmts, &mut types).map_err(|mut e| {
        let (src, filename, local) = crate::module::locate(&loaded.spans, e.line);
        e.line = local;
        crate::shadow::refine_not_callable(&mut e, src);
        mkerr(format!("the program raises before it runs:\n{}", e.render(src, filename)))
    })?;

    // THE ARCHIVE. `module::load` already collected every module's source, and each span
    // carries the project-root-relative key the resolver assigned it, so a bundled program
    // and an interpreted one name their modules identically.
    //
    // A DUPLICATE KEY IS REFUSED, not resolved by arrival order. Two different files CAN
    // claim one key -- a package dependency outranks the project root in the resolution
    // ladder, so a dep's `mathlib/go.helix` and a project file of that path reached from
    // elsewhere collide -- and silently keeping whichever landed last is the same shape of
    // bug as the supply-chain hazard `module.rs` documents at length: exit 0, `helix check`
    // ok, all three engines agreeing because all three are equally wrong.
    let mut archive: Vec<(String, String)> = Vec::with_capacity(loaded.spans.len());
    let mut seen: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for sp in &loaded.spans {
        if let Some(prev) = seen.insert(sp.key.as_str(), sp.filename.as_str()) {
            return Err(mkerr(format!(
                "two modules would be stored under the same name `{}` in the bundle:\n  {}\n  {}",
                sp.key,
                crate::pathshow::shown_str(prev),
                crate::pathshow::shown_str(&sp.filename)
            ))
            .hint(
                "a package dependency and a project file resolved to the same import path. \
                 Rename one, or move it, so each module has a distinct path relative to the \
                 project root.",
            ));
        }
        archive.push((sp.key.clone(), sp.source.clone()));
    }
    // Modules come back in post-order with the entry LAST (see `module::load_diag`); a
    // single-file program has exactly one span, so this is index 0 there.
    let entry_idx = archive.len().saturating_sub(1);

    // WHICH RUNTIME GETS EMBEDDED. By default the running interpreter — when `helix build`
    // is invoked, the current exe is a plain `helix` with no overlay, exactly the clean
    // runtime we want.
    //
    // `--runtime` exists because that default is a size decision made by accident. A field
    // report shipped a 120 MB web server: the invoking binary was the GATE build, so the
    // artifact carried polars, six genomics crates, the Cranelift backend and debug symbols
    // for a program that calls none of them. The same program on a `--no-default-features`
    // release runtime is 6.7 MB — smaller than the equivalent Go binary, and it still serves
    // HTTP, renders templates and reads files. The size was always a choice; there was no
    // way to make it.
    //
    // A runtime that is itself a bundle is REFUSED rather than nested: the result would carry
    // two payloads and run the inner one, which is a confusing way to ship the wrong program.
    let me = match runtime {
        Some(p) => p.to_path_buf(),
        None => crate::launch::current_exe()
            .map_err(|e| mkerr(format!("cannot locate the running `helix` binary: {e}")))?,
    };
    let mut image = std::fs::read(&me)
        .map_err(|e| mkerr(format!("cannot read the `helix` binary at `{}`: {e}", me.display())))?;
    let tail = |m: &[u8; 8]| image.len() >= 8 && &image[image.len() - 8..] == m;
    if tail(MAGIC) || tail(MAGIC_V3) {
        return Err(mkerr(format!(
            "`{}` is already a built program, not a runtime",
            me.display()
        ))
        .hint(
            "point `--runtime` at a plain `helix` binary. Embedding one bundle inside another \
             would carry two programs and run the inner one.",
        ));
    }

    // Append the v3 overlay: [payload][payload_len u64][MAGIC_V3], the payload being
    // [n u32][entry u32][caps_len u32][caps json] then n x [key_len u32][src_len u64][key][src].
    //
    // The ceiling comes from `module::load` above, which installed whatever the project's
    // manifest declared — so the artifact enforces exactly what `helix run` enforced, and
    // the declaration cannot drift from the thing it is supposed to govern.
    let declared = crate::capability::declared_ceiling();
    // AN APP'S CEILING IS WHAT ITS CODE REACHES (ADR 0063 D3). A project that also declared a
    // ceiling keeps it as an upper bound: code that reaches past it fails the build, here,
    // rather than the app failing in a user's hands.
    let mut inferred = app.map(|_| crate::appbuild::infer(&loaded.stmts, &loaded.spans));
    if let Some(inf) = &mut inferred {
        // The app's own purpose for each device family it requests (ADR 0071 D4): the
        // platform shows it when it asks, so it is the app's to write, never a generic one.
        inf.caps.purpose = declared.as_ref().and_then(|d| d.purpose.clone()).map(|p| p.into_iter().filter(|(f, _)| inf.caps.family_on(f)).collect()).filter(|p: &std::collections::BTreeMap<String, String>| !p.is_empty());
        let missing = crate::appbuild::missing_purposes(inf);
        if let Some(f) = missing.first() {
            return Err(mkerr(format!("the app requests the `{f}` family of its host, and says nowhere why: the system shows the person the app's reason when it asks"))
                .hint(format!("give it in helix.toml, in a sentence the person will read: `{f} = \"on\"` under [capabilities], and `{f} = \"To …\"` under [capabilities.purpose]")));
        }
        if let Some((_, path)) = inf.refused.first() {
            return Err(mkerr(format!("this app reads environment variables (`{}`), which a built app is never granted", path.join(" -> ")))
                .hint("pass what it needs as `fn main` arguments, or read a settings file."));
        }
        if let Some(d) = &declared {
            let over = [
                (inf.caps.fs_read() && !d.fs_read(), "read files", "fs"),
                (inf.caps.fs_write() && !d.fs_write(), "write files", "fs"),
                (inf.caps.net_on() && !d.net_on(), "use the network", "net"),
                (inf.caps.process_on() && !d.process_on(), "run programs", "process"),
                (inf.caps.db_write() && !d.db_write(), "write to databases", "db"),
            ];
            if let Some((_, what, key)) = over.iter().find(|(o, _, _)| *o) {
                return Err(mkerr(format!("the app's code needs to {what}, which helix.toml's [capabilities] does not allow"))
                    .hint(format!("allow it with `{key} = …` under [capabilities], or remove the code that needs it (`helix effects` shows where).")));
            }
            // A host request's family (ADR 0071 D4) is held to the ceiling the same way.
            if let Some(f) = crate::capability::FAMILIES.iter().find(|f| inf.caps.family_on(f) && !d.family_on(f)) {
                return Err(mkerr(format!("the app's code requests the `{f}` family of its host, which helix.toml's [capabilities] does not allow"))
                    .hint(format!("allow it with `{f} = \"on\"` under [capabilities], or remove the `ui.request` that needs it (`helix effects` shows where).")));
            }
        }
    }
    let caps = match &inferred {
        Some(inf) => Some(inf.caps.clone()),
        None => declared,
    };
    let caps_json = match (&caps, app) {
        (Some(c), Some(name)) => serde_json::to_vec(&AppCeiling { capabilities: c.clone(), app: AppInfo { name: name.to_string() } }).unwrap_or_default(),
        (Some(c), None) => serde_json::to_vec(c).unwrap_or_default(),
        (None, _) => Vec::new(),
    };
    let mut payload = Vec::new();
    payload.extend_from_slice(&(archive.len() as u32).to_le_bytes());
    payload.extend_from_slice(&(entry_idx as u32).to_le_bytes());
    payload.extend_from_slice(&(caps_json.len() as u32).to_le_bytes());
    payload.extend_from_slice(&caps_json);
    for (k, src) in &archive {
        payload.extend_from_slice(&(k.len() as u32).to_le_bytes());
        payload.extend_from_slice(&(src.len() as u64).to_le_bytes());
        payload.extend_from_slice(k.as_bytes());
        payload.extend_from_slice(src.as_bytes());
    }
    let payload_len = payload.len() as u64;
    image.extend_from_slice(&payload);
    image.extend_from_slice(&payload_len.to_le_bytes());
    image.extend_from_slice(MAGIC_V3);

    let out_path = out.map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(entry.file_stem().map(|s| s.to_os_string()).unwrap_or_else(|| "program".into()))
    });
    std::fs::write(&out_path, &image)
        .map_err(|e| mkerr(format!("cannot write `{}`: {e}", out_path.display())))?;

    // Mark it executable (a copied-then-rewritten file does not inherit the mode bits).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&out_path) {
            let mut perm = meta.permissions();
            perm.set_mode(perm.mode() | 0o111);
            let _ = std::fs::set_permissions(&out_path, perm);
        }
    }
    Ok((
        Built {
            debug_runtime: runtime.is_none() && cfg!(debug_assertions),
            capabilities: caps,
            features: features_used(&loaded.stmts),
            bytes: image.len() as u64,
            modules: archive.len(),
            runtime: runtime.map(|p| p.display().to_string()),
            path: out_path,
        },
        inferred,
    ))
}
