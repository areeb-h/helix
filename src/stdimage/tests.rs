//! The compiled-in parse of the standard library is the parse (ADR 0070).
//!
//! - The committed images are `encode(parse(text))` of the committed text, byte for byte, so a
//!   std edit or a parser change that alters the tree fails here until the image is made again
//!   (`UPDATE_STD_IMAGE=1 cargo test --lib stdimage` writes them).
//! - An image reads back as the parse: every node, name, number and position (the `Debug`
//!   text), the loop-local notes, and the sharing of lambda bodies (reading and writing again
//!   gives the same bytes).
//! - A program importing std is the same program either way: the loaded statements, and after
//!   the check, the fold and the compile, the folded tree and the bytecode — what all three
//!   engines run — and the errors that point into std, file, line, caret and help.
//! - Only the exact text is answered from an image; a damaged image is refused, never trusted.

use super::*;
use crate::module::EMBEDDED;

/// The texts the compiled-in modules are made from, as the source tree has them, in
/// [`EMBEDDED`]'s order. The binary holds them deflated; a test build reads them plain.
const TEXTS: &[(&str, &str)] =
    &[("std/ui.helix", include_str!("../../std/ui.helix")), ("std/model.helix", include_str!("../../std/model.helix"))];

/// The deflated copy of `text`, as `src/stdimage/*.helix.z` holds it.
fn deflated(text: &str) -> Vec<u8> {
    use std::io::Write;
    let mut out = crate::module::Z_MAGIC.to_vec();
    out.extend_from_slice(&(text.len() as u64).to_le_bytes());
    out.extend_from_slice(&text_hash_bytes(text.as_bytes()).to_le_bytes());
    let mut z = flate2::write::DeflateEncoder::new(out, flate2::Compression::best());
    z.write_all(text.as_bytes()).expect("deflate in memory");
    z.finish().expect("deflate in memory")
}

fn z_file_of(path: &str) -> std::path::PathBuf {
    let name = path.strip_prefix("std/").expect("a std module");
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/stdimage").join(format!("{name}.z"))
}

/// Every reader of std's text — the loader's spans, so every error that points into std,
/// `helix doc`, a recording's program hash, a built program's archive — reads it through
/// [`crate::module::embedded_text`]: so this is what holds them all to the text.
#[test]
fn the_compiled_in_texts_are_the_sources() {
    let update = std::env::var_os("UPDATE_STD_IMAGE").is_some();
    assert_eq!(EMBEDDED.len(), TEXTS.len());
    for (i, &(path, text)) in TEXTS.iter().enumerate() {
        if update {
            std::fs::write(z_file_of(path), deflated(text)).expect("write the deflated text");
            continue;
        }
        let e = &EMBEDDED[i];
        assert_eq!(e.key, path);
        assert_eq!((e.len, e.hash), (text.len(), text_hash_bytes(text.as_bytes())), "{path}");
        assert_eq!(crate::module::Source::Std(i).line_count(), text.lines().count(), "{path}");
        assert!(
            e.is_deflated(),
            "{path}: src/stdimage/{path}.z was made from another text, so the text is compiled in plain. \
             Make it again with\n\n    UPDATE_STD_IMAGE=1 cargo test --lib stdimage\n"
        );
        assert_eq!(crate::module::embedded_text(i).expect("inflates"), text, "{path}");
        assert_eq!(crate::module::Source::Std(i).as_str(), text, "{path}");
    }
}

/// A damaged deflated text is refused with an error, never a panic and never a wrong text.
#[test]
fn a_damaged_deflated_text_is_refused() {
    let (_, text) = TEXTS[1];
    let good = deflated(text);
    let (len, hash) = (text.len(), text_hash_bytes(text.as_bytes()));
    assert_eq!(crate::module::inflate_text(&good, len, hash).as_deref(), Ok(text));
    assert!(crate::module::inflate_text(&good[..good.len() / 2], len, hash).is_err());
    assert!(crate::module::inflate_text(&good[..10], len, hash).is_err());
    assert!(crate::module::inflate_text(b"", len, hash).is_err());
    assert!(crate::module::inflate_text(&good, len, hash ^ 1).is_err());
    assert!(crate::module::inflate_text(&good, len + 1, hash).is_err());
    for at in [20, 40, good.len() / 2, good.len() - 1] {
        let mut bad = good.clone();
        bad[at] ^= 0x55;
        assert!(crate::module::inflate_text(&bad, len, hash) != Ok(text.to_string()) || bad == good);
        assert_ne!(crate::module::inflate_text(&bad, len, hash).as_deref().ok(), Some("not the text"));
    }
}

/// Run `f` on a stack the size evaluation gets (`main`'s): std.ui's parse and the pipeline
/// recurse deeper than a test thread's default 2 MiB allows in an unoptimised build.
fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(crate::serve::eval_stack_size())
        .spawn(f)
        .expect("spawn the test on an evaluation-sized stack")
        .join()
        .expect("the test body panicked")
}

/// What the parser makes of `text`, with the loop-local uses it notes.
fn parse(text: &str) -> (Vec<Stmt>, Vec<LoopLocal>) {
    crate::parser::forget_loop_locals();
    let stmts = crate::parser::parse(crate::lexer::lex(text).expect("lexes")).expect("parses");
    let gone = crate::parser::noted_loop_locals();
    crate::parser::forget_loop_locals();
    (stmts, gone)
}

fn image_of(path: &str) -> &'static [u8] {
    IMAGES.iter().find(|(p, _)| *p == path).map(|(_, b)| *b).expect("every compiled-in module has an image")
}

fn file_of(path: &str) -> std::path::PathBuf {
    let name = path.strip_prefix("std/").and_then(|n| n.strip_suffix(".helix")).expect("a std module");
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/stdimage").join(format!("{name}.img"))
}

#[test]
fn the_images_are_what_the_sources_parse_to() {
    on_big_stack(|| {
        let update = std::env::var_os("UPDATE_STD_IMAGE").is_some();
        let mut stale = Vec::new();
        for &(path, text) in TEXTS {
            let (stmts, gone) = parse(text);
            let want = encode(text, &stmts, &gone);
            if update {
                std::fs::write(file_of(path), &want).expect("write the image");
            } else if image_of(path) != want.as_slice() {
                stale.push(path);
            }
        }
        assert!(
            stale.is_empty(),
            "the compiled-in parse of {stale:?} is not what the source parses to now: std changed, or the \
             parser did, since the image was made (src/stdimage.rs, ADR 0070). Helix still runs correctly \
             (it parses the text instead), but every app starts slower. Make the images again with\n\n    \
             UPDATE_STD_IMAGE=1 cargo test --lib stdimage\n\nand commit src/stdimage/*.img."
        );
    });
}

#[test]
fn the_text_hash_is_the_const_one() {
    for text in ["", "a", "1234567", "12345678", "123456789", "a longer text, with more than a word in it\n"] {
        assert_eq!(text_hash_bytes(text.as_bytes()), mix(SEED, text.as_bytes()), "{text:?}");
    }
    let (_, ui) = TEXTS[0];
    assert_eq!(text_hash_bytes(ui.as_bytes()), mix(SEED, ui.as_bytes()));
    assert_eq!(EMBEDDED[0].hash, const_text_hash(ui.as_bytes()));
}

#[test]
fn the_images_are_current_and_used() {
    on_big_stack(|| {
        for (i, &(path, text)) in TEXTS.iter().enumerate() {
            assert!(parse_embedded(i).is_some(), "{path}: the image is not current (see the_images_are_what_the_sources_parse_to)");
            crate::parser::forget_loop_locals();
            assert!(parse_of(text).is_some(), "{path}: the loader would parse the text, not read the image");
            crate::parser::forget_loop_locals();
        }
    });
}

#[test]
fn an_image_reads_back_as_the_parse() {
    on_big_stack(|| {
        for &(path, text) in TEXTS {
            let (parsed, gone) = parse(text);
            let image = image_of(path);
            let (read, read_gone) = decode(image).expect("the image decodes");
            assert_eq!(format!("{read:#?}"), format!("{parsed:#?}"), "{path}: the image's tree is not the parse");
            assert_eq!(read_gone, gone, "{path}: the loop-local notes differ");
            // Written again, the tree read back is the same image: its lambda bodies are shared
            // exactly as the parse shared them (a reference back is a different byte from a
            // body written out).
            assert_eq!(encode(text, &read, &read_gone), image, "{path}: reading and writing again changed the image");
        }
    });
}

/// Every kind of node, written, read back and compared — the standard library need not use
/// each one for the codec to be held to it.
#[test]
fn every_kind_of_node_reads_back() {
    let src = r#"
import std.model as m
import a.b.{x, y}
import c.*
import d.* except {z}
mut counter = 0
export K = -9223372036854775807 - 1
F = [1.5, -0.0, 1e300, 0.1 + 0.2]
fn f(a: Int, b: Float = 2.0, c: Num = 1, d: String = "s", e: Bool = true, g: Array = [], h: Tensor = missing, i: DataFrame = missing, j: Dna = missing, k: Record = missing, l: Dict = missing, n: Tuple = missing, o: Function = missing, p: Any = missing) -> Int = a
fn g(r) = do {
  s = "{r.name:>8} {r.x:08.3f} {r.y:^5} {r.z:<3x} {r.w:%} {r.v:e} {r.u:g} {r.t:X} {r.q:b} {r.o:o} {r.d:d} {r.s:s} plain"
  t = (1, "two", 3.0)
  u = {...r, a: 1, ...{b: 2}}
  v = r.items[1:-1:2] + r.items[:2] + r.items[::-1] + r.items[1:]
  w = match r.kind {
    0 => "zero",
    1 | 2 => "small",
    3..10 => "range",
    1.5 => "float",
    "s" => "str",
    true => "bool",
    missing => "missing",
    (a, _) => "tuple {a}",
    {ok: true, value: val} if val > 0 => "record",
    other => "bind {other}",
  }
  x = (r.handler)(1, 2)
  y = try r.risky()
  z = if not r.flag and -r.n < 0 or r.a ?? r.b then 1 // 2 % 3 ** 4 else 5 & 6 | 7 ^ 8 << 1 >> 2
  q = r.xs.map((n, k = 10) => n * k).filter(it > 0).reduce(0, (acc, n) => acc + n)
  ys = r.xs.map(f)
  let {a, b} = r in a + b
  let [p, q2, ...rest] = r.xs in p
  df = r.frame.where(@age >= 18 and @name != "x")
  total = 0
  for i in range(3) { total = total + i }
  s + t[0] + u.a + v + w + x + y.value + z + q + ys + df + r[0] + r.get("k") + (1 == 2) + (1 != 2) + (1 <= 2) + (1 >= 2) + (1 > 2) + (1 - 2) + (1 / 2)
}
print(g({name: "n"}))
"#;
    on_big_stack(move || {
        let (parsed, gone) = parse(src);
        let image = encode(src, &parsed, &gone);
        let (read, read_gone) = decode(&image).expect("decodes");
        assert_eq!(format!("{read:#?}"), format!("{parsed:#?}"));
        assert_eq!(read_gone, gone);
        assert_eq!(encode(src, &read, &read_gone), image);
    });
}

/// A use of a name a finished loop bound is noted by the parse, and by reading its image the
/// same way, so the checker's error names why the name is gone (ADR 0066).
#[test]
fn loop_local_notes_survive_the_image() {
    on_big_stack(|| {
        let src = "fn f(xs) = do {\n  for x in xs {\n    y = x\n  }\n  y + x\n}\n";
        let (parsed, gone) = parse(src);
        assert_eq!(gone.len(), 2, "the parse notes both uses: {gone:?}");
        let image = encode(src, &parsed, &gone);
        let (read, read_gone) = decode(&image).expect("decodes");
        assert_eq!(read_gone, gone);
        crate::parser::forget_loop_locals();
        crate::parser::note_loop_locals(read_gone);
        assert_eq!(crate::parser::noted_loop_locals(), gone);
        crate::parser::forget_loop_locals();
        assert_eq!(format!("{read:?}"), format!("{parsed:?}"));
    });
}

/// Two lambdas that hold one body hold one body after the image, as after the parse: fold
/// rewrites a body in place only where it is its only owner, and two closures over one body
/// are equal functions.
#[test]
fn a_shared_lambda_body_stays_shared() {
    let body = Rc::new(Expr::Ident { name: "it".into(), line: 3, col: 7 });
    let lambda = |b: &Rc<Expr>| Expr::Lambda { params: vec!["it".into()], anns: vec![], defaults: vec![], body: Rc::clone(b), bound: None };
    let other = Rc::new(Expr::Int(1));
    let stmts = vec![Stmt::Expr(Expr::Array(vec![lambda(&body), lambda(&other), lambda(&body)]))];
    let (read, _) = decode(&encode("", &stmts, &[])).expect("decodes");
    let Stmt::Expr(Expr::Array(xs)) = &read[0] else { panic!("an array: {read:?}") };
    let bodies: Vec<&Rc<Expr>> = xs
        .iter()
        .map(|x| match x {
            Expr::Lambda { body, .. } => body,
            other => panic!("a lambda: {other:?}"),
        })
        .collect();
    assert!(Rc::ptr_eq(bodies[0], bodies[2]), "the shared body is shared again");
    assert!(!Rc::ptr_eq(bodies[0], bodies[1]), "a body of its own stays its own");
    assert_eq!(Rc::strong_count(bodies[0]), 2);
    assert_eq!(format!("{read:?}"), format!("{stmts:?}"));
}

/// Only a text that is exactly a compiled-in module's is answered from an image: a byte more,
/// a byte less or a byte changed, and it is parsed.
#[test]
fn only_the_exact_text_is_read_from_an_image() {
    on_big_stack(|| {
        let (_, ui) = TEXTS[0];
        assert!(parse_of(ui).is_some());
        crate::parser::forget_loop_locals();
        let mut longer = ui.to_string();
        longer.push('\n');
        assert!(parse_of(&longer).is_none());
        assert!(parse_of(&ui[..ui.len() - 1]).is_none());
        let changed = ui.replacen("export fn every(", "export fn evrey(", 1);
        assert_eq!(changed.len(), ui.len());
        assert!(parse_of(&changed).is_none());
        assert!(parse_of("").is_none());
        assert!(parse_of("print(1)\n").is_none());
    });
}

/// A damaged image is refused (and the text parsed), never read as a different tree and never
/// a panic: every truncation, and a byte changed at every position of a small one.
#[test]
fn a_damaged_image_is_refused() {
    let src = "fn f(x) = x.map((n) => n + 1)\nK = {a: [1, 2.5, \"s\"], b: f([3])}\n";
    let image = on_big_stack(move || {
        let (stmts, gone) = parse(src);
        encode(src, &stmts, &gone)
    });
    assert!(decode(&image).is_some());
    for k in 0..image.len() {
        assert!(decode(&image[..k]).is_none(), "a truncation at {k} of {} was read", image.len());
    }
    let mut longer = image.clone();
    longer.push(0);
    assert!(decode(&longer).is_none(), "trailing bytes were read");
    for i in 0..image.len() {
        for flip in [0x01u8, 0x80, 0xff] {
            let mut bad = image.clone();
            bad[i] ^= flip;
            let _ = decode(&bad); // decoded or refused; it must not panic
        }
    }
    // Another codec's image is refused outright.
    let mut other = image.clone();
    other[MAGIC.len()] ^= 1;
    assert!(decode(&other).is_none());
}

// --- The same program either way. -----------------------------------------------------------

thread_local! {
    /// Set by these tests: `parse_of` answers `None`, so the loader parses std's text.
    pub(super) static PARSE_STD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `f` with the image (`false`) or with std's text parsed (`true`).
fn with_parse<T>(parse_std: bool, f: impl FnOnce() -> T) -> T {
    PARSE_STD.with(|c| c.set(parse_std));
    let out = f();
    PARSE_STD.with(|c| c.set(false));
    out
}

/// What a program is after the whole front end, as text: the loaded statements, then the
/// folded tree and the bytecode every engine runs; or the rendered error that stopped it.
fn front_end(name: &str, src: &str) -> String {
    let loaded = match crate::module::load_alone(src, name) {
        Ok(l) => l,
        Err(d) => return format!("load error:\n{}", d.rendered),
    };
    let mut out = format!("loaded:\n{:?}\n", loaded.stmts);
    let mut stmts = loaded.stmts;
    let render = |e| crate::run::render_err(e, &loaded.spans, loaded.multi_module);
    let mut types = match crate::types::check(&stmts) {
        Ok(t) => t,
        Err(e) => return out + "check error:\n" + &render(e),
    };
    if let Err(e) = crate::fold::fold_program(&mut stmts, &mut types) {
        return out + "fold error:\n" + &render(e);
    }
    crate::ufcs::resolve_by_type(&mut stmts, &types);
    out += &format!("folded:\n{stmts:?}\n");
    match crate::bytecode::compile_with_types(&stmts, Some(types)) {
        Ok(prog) => out + &format!("compiled:\n{prog:?}\n"),
        Err(e) => out + &format!("compile error: {e:?}\n"),
    }
}

fn both_ways(name: &'static str, src: String) -> (String, String) {
    on_big_stack(move || {
        let parsed = with_parse(true, || front_end(name, &src));
        let imaged = with_parse(false, || front_end(name, &src));
        (parsed, imaged)
    })
}

#[test]
fn an_app_is_the_same_program_either_way() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let model = "import std.model\nfn step(s, i) = {state: s + i, out: missing}\nfn check(before, i, after, out) = if after > 6 then \"past six\" else \"\"\nprint(model.explain(model.explore(0, [1, 2], step, check, limit: 500).failure))\n";
    for app in ["examples/apps/stopwatch.helix", "examples/apps/gallery.helix", "bench/embed/apps/clock.helix", "std.model"] {
        let src = if app == "std.model" { model.to_string() } else { std::fs::read_to_string(root.join(app)).expect("read the app") };
        let (parsed, imaged) = both_ways("app.helix", src);
        assert!(parsed.contains("compiled:"), "{app} went through the front end: {}", &parsed[..parsed.len().min(2000)]);
        assert!(parsed == imaged, "{app}: the program differs with std's image");
    }
}

/// Errors that point into std, and errors about std at the app's own lines, are the same text
/// — file, line, column, caret, message and help.
#[test]
fn errors_into_std_are_the_same_either_way() {
    let cases = [
        // A raise inside std.ui at run time is not a front-end error; at fold time it is,
        // with the call's literal arguments.
        "import std.ui\nx = ui.every(-1, \"tick\")\nprint(x)\n",
        "import std.ui\nprint(ui.icon(\"no-such-icon\"))\n",
        // The app's own mistakes about std.
        "import std.ui\nx = ui.every(1)\n",
        "import std.ui\nx = ui.evry(1000, \"tick\")\n",
        "import std.ui\nx = ui.every(\"soon\", 5) + 1\n",
        "import std.model\nx = model.nothing_here()\n",
        // A raise inside std.model, at fold time.
        "import std.model\nfn step(s, i) = {state: s + i, out: missing}\nfn check(before, i, after, out) = \"\"\nprint(model.explain(model.explore(0, [1], step, check, limit: 5)))\n",
    ];
    for src in cases {
        let (parsed, imaged) = both_ways("app.helix", src.to_string());
        assert!(parsed.contains("error"), "{src:?} fails somewhere: {}", &parsed[..parsed.len().min(600)]);
        assert!(parsed == imaged, "{src:?}: differs with std's image:\n--- parsed\n{}\n--- image\n{}", tail(&parsed), tail(&imaged));
    }
    // The one that raises inside std names std's own file and line.
    let (parsed, _) = both_ways("app.helix", cases[0].to_string());
    assert!(parsed.contains("<helix>/std/ui.helix"), "{}", tail(&parsed));
    quotes_std(&parsed);
}

/// The same at run time, on the engine the pipeline picks: an error raised inside std renders
/// against std's text.
#[test]
fn a_run_time_error_inside_std_is_the_same_either_way() {
    let src = "import std.ui\nmut p = 0 - 1\nfn timer() = ui.every(p, \"tick\")\nprint(timer())\n";
    let run = |parse_std: bool| {
        on_big_stack(move || {
            with_parse(parse_std, || {
                crate::run::run_entry(crate::run::Entry::Source("app.helix".into(), src.into()), &[], "app", &mut || {})
            })
        })
    };
    let parsed = run(true).expect_err("raises");
    let imaged = run(false).expect_err("raises");
    assert_eq!(parsed, imaged);
    assert!(parsed.contains("<helix>/std/ui.helix"), "{parsed}");
    assert!(parsed.contains("a timer's period is a positive number of milliseconds"), "{parsed}");
    quotes_std(&parsed);
}

/// An error that points into std quotes std's line, as the source tree has it, under the
/// position it names: the text is read from the deflated copy (see `EMBEDDED`).
fn quotes_std(rendered: &str) {
    let at = rendered.find("<helix>/std/ui.helix:").expect("names a place in std.ui") + "<helix>/std/ui.helix:".len();
    let line: usize = rendered[at..].split(':').next().and_then(|n| n.parse().ok()).expect("a line number");
    let want = TEXTS[0].1.lines().nth(line - 1).expect("a line of std.ui");
    assert!(
        rendered.lines().any(|l| l.split_once(" | ").is_some_and(|(n, text)| n.trim() == line.to_string() && text == want)),
        "line {line} of std.ui is not quoted as the source has it:\n{rendered}"
    );
}

/// `helix doc`'s list of std.ui's functions reads the compiled-in text: every `export fn`
/// of the source, in order.
#[test]
fn helix_doc_reads_std_ui_as_the_source_has_it() {
    let names: Vec<String> = crate::uidocs::functions().into_iter().map(|f| f.name).collect();
    let want: Vec<&str> = TEXTS[0]
        .1
        .lines()
        .filter_map(|l| l.strip_prefix("export fn "))
        .filter_map(|r| r.find('(').map(|o| r[..o].trim()))
        .collect();
    assert!(!want.is_empty());
    assert_eq!(names, want);
}

fn tail(s: &str) -> &str {
    let at = s.rfind("error").map(|i| i.saturating_sub(100)).unwrap_or(0);
    let at = (0..=at).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0);
    &s[at..]
}

/// What every reader of a loaded program's sources reads — a built program's archive
/// (`bundle.rs`), a recording's program hash (`tape.rs`), the lints' sources (`cli.rs`), the
/// error renderer (`module::locate`) — is the span's source: for std, its text as the source
/// tree has it, and its line count is the text's.
#[test]
fn every_span_of_std_reads_as_its_source() {
    on_big_stack(|| {
        let loaded = crate::module::load_alone("import std.ui\nprint(1)\n", "app.helix").map_err(|d| d.rendered).expect("loads");
        crate::parser::forget_loop_locals();
        let std = loaded.spans.iter().find(|s| s.filename.starts_with(crate::module::EMBED_ROOT)).expect("std.ui is a span");
        assert_eq!(std.source.as_str(), TEXTS[0].1);
        assert_eq!(std.source.to_string(), TEXTS[0].1);
        let app = loaded.spans.last().expect("the app is a span");
        assert_eq!(app.start_line, std.start_line + TEXTS[0].1.lines().count());
        let (text, file, line) = crate::module::locate(&loaded.spans, std.start_line + 9);
        assert_eq!((text, line), (TEXTS[0].1, 10));
        assert!(file.ends_with("std/ui.helix"));
    });
}
