//! std's front-end image is std's front end (ADR 0089).
//!
//! - The committed images are what this build makes of the committed std, byte for byte
//!   (`UPDATE_STD_IMAGE=1 cargo test --lib stdimage` writes them), and making one
//!   twice makes the same bytes.
//! - Every program in the tree that imports std is the same program either way: the check's
//!   answer (the receiver types of every node, or the rendered error), and after the fold and
//!   the compile, the folded tree and the bytecode every engine runs.
//! - A damaged image is refused, never trusted.

use super::*;
use crate::ast::Expr;

thread_local! {
    /// Set by a test that wants std's front end run from source, the oracle.
    pub(super) static FROM_SOURCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `f` with std's front end from source (`true`) or from its image (`false`).
fn with_source<T>(from_source: bool, f: impl FnOnce() -> T) -> T {
    FROM_SOURCE.with(|c| c.set(from_source));
    let out = f();
    FROM_SOURCE.with(|c| c.set(false));
    out
}

/// Run `f` on a stack the size evaluation gets: std.ui's front end recurses deeper than a
/// test thread's default allows in an unoptimised build.
fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(crate::serve::eval_stack_size())
        .spawn(f)
        .expect("spawn the test on an evaluation-sized stack")
        .join()
        .expect("the test body panicked")
}

/// The import that makes compiled-in module `i` a program's module 0.
fn importer(i: usize) -> String {
    let key = crate::module::EMBEDDED[i].key;
    let name = key.strip_prefix("std/").and_then(|k| k.strip_suffix(".helix")).expect("a std module");
    format!("import std.{name}\nprint(1)\n")
}

fn file_of(key: &str) -> std::path::PathBuf {
    let name = key.strip_prefix("std/").and_then(|n| n.strip_suffix(".helix")).expect("a std module");
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/stdimage").join(format!("{name}.front"))
}

/// The parse image this build makes of `text` (src/stdimage.rs).
fn parse_image_of(text: &str) -> Vec<u8> {
    crate::parser::forget_loop_locals();
    let stmts = crate::parser::parse(crate::lexer::lex(text).expect("lexes")).expect("parses");
    let gone = crate::parser::noted_loop_locals();
    crate::parser::forget_loop_locals();
    super::super::encode(text, &stmts, &gone)
}

/// The image this build makes of compiled-in module `i`: of its text as this build parses
/// it, over the parse image this build makes of it — not over the compiled-in parse image,
/// which may be one this run is making again.
fn make(i: usize) -> Vec<u8> {
    let parsed = |f: &mut dyn FnMut() -> Vec<u8>| {
        super::super::tests::PARSE_STD.with(|c| c.set(true));
        let out = f();
        super::super::tests::PARSE_STD.with(|c| c.set(false));
        out
    };
    parsed(&mut || {
        let loaded = crate::module::load_alone(&importer(i), "app.helix").expect("loads");
        let prefix = loaded.std_prefix.expect("std is module 0");
        assert_eq!(prefix.module, i);
        let std = &loaded.stmts[..prefix.len];
        let mut w = Writer::default();
        crate::types::write_std_image(std, &mut w).unwrap_or_else(|e| panic!("std checks: {}", e.message));
        let text = crate::module::embedded_text(i).expect("inflates");
        w.finish(text, &parse_image_of(text), prefix.len)
    })
}

#[test]
fn the_images_are_what_this_build_makes() {
    on_big_stack(|| {
        let update = std::env::var_os("UPDATE_STD_IMAGE").is_some();
        let mut stale = Vec::new();
        for (i, e) in crate::module::EMBEDDED.iter().enumerate() {
            let want = make(i);
            assert_eq!(make(i), want, "{}: making the image twice makes the same bytes", e.key);
            assert!(reads(i, &want), "{}: the image this build makes reads back", e.key);
            let (_, have, _) = IMAGES.iter().find(|(p, _, _)| *p == e.key).expect("every compiled-in module has an image");
            if update {
                std::fs::write(file_of(e.key), &want).expect("write the image");
            } else if *have != want.as_slice() {
                stale.push(e.key);
            }
        }
        assert!(
            stale.is_empty(),
            "std's front-end image of {stale:?} is not what this build makes: std, or Helix's source, \
             changed since it was made (src/stdimage/front.rs, ADR 0089). Helix still runs correctly (it \
             checks std from source), but every app starts slower. Make the images again with\n\n    \
             UPDATE_STD_IMAGE=1 cargo test --lib stdimage\n\nand commit src/stdimage/*.front."
        );
    });
}

/// Every `.helix` file in the tree that imports a compiled-in std module.
fn std_programs() -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') || name == "target" {
                continue;
            }
            if p.is_dir() {
                walk(&p, out);
            } else if name.ends_with(".helix")
                && std::fs::read_to_string(&p).is_ok_and(|s| s.lines().any(|l| l.starts_with("import std.")))
            {
                out.push(p);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    for dir in ["examples", "tests", "bench", "scripts", "docs"] {
        walk(&root.join(dir), &mut out);
    }
    out
}

/// What the front end makes of `path`, as text: the check's receiver types for every node,
/// by place in a preorder walk of the program; then the folded tree and the bytecode every
/// engine runs; or the rendered error that stopped it. With whether std's image was read.
/// `None` when it does not load.
fn front_end(path: &std::path::Path) -> Option<(bool, String)> {
    let loaded = crate::module::load(path).ok()?;
    let prefix = loaded.std_prefix;
    let used = prefix.is_some_and(|p| image(p).is_some());
    let render = |e| crate::run::render_err(e, &loaded.spans, loaded.multi_module);
    let mut types = match crate::types::check_prefixed(&loaded.stmts, prefix) {
        Ok(t) => t,
        Err(e) => return Some((used, format!("check error:\n{}", render(e)))),
    };
    let mut out = String::new();
    let mut place = 0usize;
    let mut seen = std::collections::HashSet::new();
    let mut found = 0;
    for s in &loaded.stmts {
        crate::visit::walk_stmt(s, &mut |e: &Expr| {
            if seen.insert(e as *const Expr)
                && let Some(t) = types.get(&(e as *const Expr))
            {
                found += 1;
                out += &format!("{place}: {t:?}\n");
            }
            place += 1;
        });
    }
    assert_eq!(found, types.len(), "{}: every receiver type is of a node of the program", path.display());
    let mut stmts = loaded.stmts.clone();
    if let Err(e) = crate::fold::fold_program(&mut stmts, &mut types) {
        return Some((used, out + "fold error:\n" + &render(e)));
    }
    crate::ufcs::resolve_by_type(&mut stmts, &types);
    out += &format!("folded:\n{stmts:?}\n");
    out += &match crate::bytecode::compile_with_types(&stmts, Some(types)) {
        Ok(prog) => format!("compiled:\n{prog:?}\n"),
        Err(e) => format!("compile error: {e:?}\n"),
    };
    Some((used, out))
}

#[test]
fn every_program_importing_std_is_the_same_program_either_way() {
    on_big_stack(|| {
        let programs = std_programs();
        assert!(programs.len() >= 30, "found {} programs", programs.len());
        let (mut imaged, mut compared) = (0, 0);
        for p in &programs {
            let Some((_, source)) = with_source(true, || front_end(p)) else { continue };
            let (used, image) = with_source(false, || front_end(p)).expect("loads the second time too");
            compared += 1;
            imaged += used as usize;
            assert!(source == image, "{}: the front end differs with std's image", p.display());
        }
        assert!(imaged >= 25, "{imaged} of {compared} programs read std's image");
        eprintln!("{imaged} of {compared} programs importing std read its image; all the same either way");
    });
}

/// Whether `bytes`, an image of compiled-in module `i`, reads completely into a checker.
fn reads(i: usize, bytes: &[u8]) -> bool {
    let loaded = crate::module::load_alone(&importer(i), "app.helix").expect("loads");
    let prefix = loaded.std_prefix.expect("std is module 0");
    let std = &loaded.stmts[..prefix.len];
    let Some(rest) = bytes.strip_prefix(MAGIC) else { return false };
    let mut r = Reader::new(rest);
    let header = r.u64().is_some() && r.u64().is_some() && r.u64().is_some() && r.u64().is_some() && r.usize().is_some();
    header && r.tables().is_some() && crate::types::Checker::from_image(&mut r, std).is_some()
}

/// A damaged image is refused whole: a truncation anywhere, or a byte past the end, reads as
/// no image.
#[test]
fn a_damaged_image_is_refused() {
    on_big_stack(|| {
        let bytes = make(0);
        assert!(reads(0, &bytes), "the image reads");
        for cut in [0, 3, 4, 20, 40, bytes.len() / 3, bytes.len() / 2, bytes.len() - 1] {
            assert!(!reads(0, &bytes[..cut]), "a cut at {cut} is refused");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(!reads(0, &longer), "a byte past the end is refused");
    });
}

/// Each front-end image names the compiled-in parse image it describes by that image's own
/// hash, computed when Helix is compiled.
#[test]
fn the_parse_images_are_named_by_their_hash() {
    for (key, _, parse) in IMAGES {
        let (_, bytes) = super::super::IMAGES.iter().find(|(p, _)| p == key).expect("a parse image");
        assert_eq!(*parse, super::super::text_hash_bytes(bytes), "{key}");
    }
}
