//! The standard library's parse, compiled in (ADR 0070).
//!
//! Every app that imports `std.ui` used to lex and parse its 300 KB of source on every start:
//! a quarter of a small app's first frame, the same work each time, for a result that depends
//! on nothing but the text. This module holds that result, made ahead of time: an IMAGE of
//! each compiled-in module's syntax tree (`src/stdimage/*.img`), which the loader reads back
//! instead of lexing and parsing the text when, and only when, the text it is about to parse
//! is byte for byte the text the image was made from.
//!
//! WHY THIS IS THE SAME PROGRAM. The parse is a pure function of the text: no option, no
//! feature, no environment and nothing the importer does reaches it. Its one effect beyond
//! the tree — the uses of a finished loop's names it notes for the checker (ADR 0066) — is in
//! the image too and noted the same way. So an image read back IS the tree the parser would
//! have built, down to the sharing of lambda bodies, which fold and function equality can
//! see (a body two lambdas share stays shared). Everything after it — the namespacing, the
//! whole-program check, the fold and its specialisations at the app's call sites, the
//! compile — runs exactly as before, on the same input. Those are NOT cached: each depends on
//! the app (ADR 0070 says why), and a cache of them would have to prove it does not.
//!
//! WHY IT CANNOT GO STALE UNNOTICED. An image is used only when three things hold: its text's
//! length and hash are the compiled-in text's (an edited `std/*.helix` parses again, at
//! once, without regenerating anything), its codec key is this build's — a hash of this file,
//! `ast.rs` and `strfmt.rs`, so a change to the tree's shape or to the encoding can never be
//! read with the wrong decoder — and it decodes completely. Anything else, and the loader
//! parses the text as it always did: an image can make a start slower, never different. The
//! tests (`stdimage::tests`, in the gate) hold the committed image to `encode(parse(text))`
//! byte for byte, so a std edit or a parser change that alters the tree fails loudly until
//! the image is regenerated:
//!
//! ```text
//! UPDATE_STD_IMAGE=1 cargo test --lib stdimage
//! ```
//!
//! THE FORMAT. Little-endian, versioned by [`codec_key`]. A header (magic, codec key, the
//! text's length and hash), a table of every distinct string once, the noted loop-local uses,
//! then the statements in prefix order: a tag byte per node, unsigned LEB128 for sizes,
//! columns and string indices, zigzag LEB128 for integers, and each line as the difference
//! from the line before it, so an edit that moves every later line changes a few bytes of
//! the image, not all of them. A lambda body is written once; a body shared with an earlier
//! lambda is a reference back to it.

use std::rc::Rc;

use crate::ast::{BinOp, Expr, ImportNames, InterpPart, MatchArm, Pattern, RecordPart, Stmt, TypeAnn, UnOp};
use crate::strfmt::{Align, FormatSpec};

const MAGIC: &[u8; 4] = b"HXAI";

/// The image of each compiled-in module, keyed as [`crate::module::EMBEDDED`] is. A `static`,
/// so the binary holds one copy, however many places read it.
static IMAGES: &[(&str, &[u8])] = &[
    ("std/ui.helix", include_bytes!("stdimage/ui.img")),
    ("std/model.helix", include_bytes!("stdimage/model.img")),
];

/// What an image's bytes mean: a hash of the tree's definition and of the code that writes
/// and reads it. Computed when Helix is compiled, so it costs a start nothing.
const CODEC_KEY: u64 = {
    let mut h = SEED;
    h = mix(h, include_bytes!("stdimage.rs"));
    h = mix(h, include_bytes!("ast.rs"));
    h = mix(h, include_bytes!("strfmt.rs"));
    h
};

const SEED: u64 = 0xcbf2_9ce4_8422_2325;

/// A 64-bit hash of `bytes` folded into `h`, a word at a time; `const`, for [`CODEC_KEY`]. It
/// guards against an image left behind by an edit, not against an adversary: the image and
/// what it is checked against are all compiled in.
const fn mix(mut h: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i + 8 <= bytes.len() {
        let w = u64::from_le_bytes([
            bytes[i],
            bytes[i + 1],
            bytes[i + 2],
            bytes[i + 3],
            bytes[i + 4],
            bytes[i + 5],
            bytes[i + 6],
            bytes[i + 7],
        ]);
        h = (h ^ w).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
        i += 8;
    }
    while i < bytes.len() {
        h = (h ^ bytes[i] as u64).wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    h ^ bytes.len() as u64
}

/// [`mix`] of a text from the seed, while Helix is compiled: the length and hash of each
/// compiled-in std text ([`crate::module::EMBEDDED`]), which its image's header must name.
pub(crate) const fn const_text_hash(bytes: &[u8]) -> u64 {
    mix(SEED, bytes)
}

/// [`const_text_hash`] at run time, of a text read from disk or an archive: the `const`
/// form's byte-at-a-time indexing costs ten times as much.
pub(crate) fn text_hash_bytes(bytes: &[u8]) -> u64 {
    let (words, rest) = bytes.as_chunks::<8>();
    let mut h = SEED;
    for w in words {
        h = (h ^ u64::from_le_bytes(*w)).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
    }
    for &b in rest {
        h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^ bytes.len() as u64
}

/// The parse of `text`, read from a compiled-in image, when `text` is a compiled-in module's
/// text and its image is current — else `None`, and the caller parses `text`. The noted
/// loop-local uses are noted, as [`crate::parser::parse`] notes them.
///
/// Which file the text came from does not matter, only what it is: the parse depends on
/// nothing else. A copy of `std/ui.helix` found on `HELIX_PATH` or in a built program's
/// archive that is the compiled-in one parses to the same tree, and gets it from the image.
/// A copy is known by its length and hash, the very check that says an image was made from
/// its text ([`mix`] guards against an edit, not an adversary; and a copy that met the
/// check by design would only get the compiled-in library it imitates). The compiled-in text
/// itself is not read for this: it is kept deflated (see [`crate::module::EMBEDDED`]).
pub(crate) fn parse_of(text: &str) -> Option<Vec<Stmt>> {
    parse_embedded(embedded_index(text)?)
}

/// Which compiled-in module `text` is the text of, if any (by length, then hash, as
/// [`parse_of`] knows one).
pub(crate) fn embedded_index(text: &str) -> Option<usize> {
    let embedded = crate::module::EMBEDDED;
    if !embedded.iter().any(|e| e.len == text.len()) {
        return None;
    }
    let hash = text_hash_bytes(text.as_bytes());
    embedded.iter().position(|e| e.len == text.len() && e.hash == hash)
}

/// The parse of compiled-in module `i`, from its image, when the image was made from its
/// text by this build's codec — else `None`, and the caller parses the text.
pub(crate) fn parse_embedded(i: usize) -> Option<Vec<Stmt>> {
    #[cfg(test)]
    if tests::PARSE_STD.with(|c| c.get()) {
        return None;
    }
    let e = crate::module::EMBEDDED.get(i)?;
    let (_, image) = IMAGES.iter().find(|(p, _)| *p == e.key)?;
    if header(image)? != (CODEC_KEY, e.len as u64, e.hash) {
        return None;
    }
    let (stmts, gone) = decode(image)?;
    crate::parser::note_loop_locals(gone);
    Some(stmts)
}

/// The header of an image: its codec key, and the length and hash of its text.
fn header(image: &[u8]) -> Option<(u64, u64, u64)> {
    let rest = image.strip_prefix(MAGIC)?;
    let word = |at: usize| rest.get(at..at + 8).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes);
    Some((word(0)?, word(8)?, word(16)?))
}

/// A noted use of a name a finished loop bound: the name, its line and column, and why it is
/// gone, as [`crate::parser::note_loop_locals`] takes it.
pub(crate) type LoopLocal = (String, usize, usize, u8);

// --- Writing (in the tests, which make the images and hold them to the parse). ----------------

/// The image of `stmts`, the parse of `text`, with the loop-local uses that parse noted.
#[cfg(test)]
pub(crate) fn encode(text: &str, stmts: &[Stmt], gone: &[LoopLocal]) -> Vec<u8> {
    let mut e = Enc::default();
    e.usize(gone.len());
    for (name, line, col, why) in gone {
        e.str(name);
        e.line(*line);
        e.usize(*col);
        e.out.push(*why);
    }
    e.usize(stmts.len());
    for s in stmts {
        e.stmt(s);
    }
    let mut out = Vec::with_capacity(e.out.len() + e.table_bytes + 64);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&CODEC_KEY.to_le_bytes());
    out.extend_from_slice(&(text.len() as u64).to_le_bytes());
    out.extend_from_slice(&text_hash_bytes(text.as_bytes()).to_le_bytes());
    let mut table = Enc::default();
    table.usize(e.table.len());
    for s in &e.table {
        table.usize(s.len());
        table.out.extend_from_slice(s.as_bytes());
    }
    out.extend_from_slice(&table.out);
    out.extend_from_slice(&e.out);
    out
}

#[cfg(test)]
#[derive(Default)]
struct Enc<'a> {
    out: Vec<u8>,
    ids: std::collections::HashMap<&'a str, usize>,
    table: Vec<&'a str>,
    table_bytes: usize,
    last_line: usize,
    /// Lambda bodies written so far, by address, in the order the reader numbers them.
    bodies: std::collections::HashMap<usize, usize>,
}

#[cfg(test)]
impl<'a> Enc<'a> {
    fn usize(&mut self, mut n: usize) {
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                self.out.push(b);
                return;
            }
            self.out.push(b | 0x80);
        }
    }

    fn i64(&mut self, n: i64) {
        self.usize(((n << 1) ^ (n >> 63)) as u64 as usize);
    }

    fn bool(&mut self, b: bool) {
        self.out.push(b as u8);
    }

    fn f64(&mut self, x: f64) {
        self.out.extend_from_slice(&x.to_bits().to_le_bytes());
    }

    fn line(&mut self, line: usize) {
        let delta = line as i64 - self.last_line as i64;
        self.last_line = line;
        self.i64(delta);
    }

    fn pos(&mut self, line: usize, col: usize) {
        self.line(line);
        self.usize(col);
    }

    fn str(&mut self, s: &'a str) {
        let id = match self.ids.get(s) {
            Some(&id) => id,
            None => {
                let id = self.table.len();
                self.ids.insert(s, id);
                self.table.push(s);
                self.table_bytes += s.len() + 4;
                id
            }
        };
        self.usize(id);
    }

    fn opt<T>(&mut self, x: &'a Option<T>, f: impl FnOnce(&mut Self, &'a T)) {
        match x {
            None => self.out.push(0),
            Some(v) => {
                self.out.push(1);
                f(self, v);
            }
        }
    }

    fn ann(&mut self, a: &TypeAnn) {
        self.out.push(match a {
            TypeAnn::Int => 0,
            TypeAnn::Float => 1,
            TypeAnn::Num => 2,
            TypeAnn::String => 3,
            TypeAnn::Bool => 4,
            TypeAnn::Array => 5,
            TypeAnn::Tensor => 6,
            TypeAnn::DataFrame => 7,
            TypeAnn::Dna => 8,
            TypeAnn::Record => 9,
            TypeAnn::Dict => 10,
            TypeAnn::Tuple => 11,
            TypeAnn::Function => 12,
            TypeAnn::Any => 13,
        });
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::Assign { name, mutable, exported, value, line, col } => {
                self.out.push(0);
                self.str(name);
                self.bool(*mutable);
                self.bool(*exported);
                self.pos(*line, *col);
                self.expr(value);
            }
            Stmt::Func { name, params, defaults, ret, exported, body, line, col } => {
                self.out.push(1);
                self.str(name);
                self.usize(params.len());
                for (p, a) in params {
                    self.str(p);
                    self.opt(a, |e, a| e.ann(a));
                }
                self.usize(defaults.len());
                for d in defaults {
                    self.opt(d, |e, d| e.expr(d));
                }
                self.opt(ret, |e, a| e.ann(a));
                self.bool(*exported);
                self.pos(*line, *col);
                self.expr(body);
            }
            Stmt::Import { segments, alias, names, line, col } => {
                self.out.push(2);
                self.strs(segments);
                self.str(alias);
                match names {
                    ImportNames::Module => self.out.push(0),
                    ImportNames::Selected(ns) => {
                        self.out.push(1);
                        self.strs(ns);
                    }
                    ImportNames::Glob { except } => {
                        self.out.push(2);
                        self.strs(except);
                    }
                }
                self.pos(*line, *col);
            }
            Stmt::Expr(e) => {
                self.out.push(3);
                self.expr(e);
            }
        }
    }

    fn strs(&mut self, xs: &'a [String]) {
        self.usize(xs.len());
        for x in xs {
            self.str(x);
        }
    }

    fn exprs(&mut self, xs: &'a [Expr]) {
        self.usize(xs.len());
        for x in xs {
            self.expr(x);
        }
    }

    fn boxed(&mut self, x: &'a Option<Box<Expr>>) {
        self.opt(x, |e, x| e.expr(x));
    }

    fn pattern(&mut self, p: &'a Pattern) {
        match p {
            Pattern::Wildcard => self.out.push(0),
            Pattern::Bind(n) => {
                self.out.push(1);
                self.str(n);
            }
            Pattern::Int(n) => {
                self.out.push(2);
                self.i64(*n);
            }
            Pattern::Float(x) => {
                self.out.push(3);
                self.f64(*x);
            }
            Pattern::Str(s) => {
                self.out.push(4);
                self.str(s);
            }
            Pattern::Bool(b) => {
                self.out.push(5);
                self.bool(*b);
            }
            Pattern::Missing => self.out.push(6),
            Pattern::Tuple(ps) => {
                self.out.push(7);
                self.usize(ps.len());
                for p in ps {
                    self.pattern(p);
                }
            }
            Pattern::Record(fs) => {
                self.out.push(8);
                self.usize(fs.len());
                for (k, p) in fs {
                    self.str(k);
                    self.pattern(p);
                }
            }
            Pattern::Or(ps) => {
                self.out.push(9);
                self.usize(ps.len());
                for p in ps {
                    self.pattern(p);
                }
            }
            Pattern::Range { lo, hi } => {
                self.out.push(10);
                self.f64(*lo);
                self.f64(*hi);
            }
        }
    }

    fn expr(&mut self, x: &'a Expr) {
        match x {
            Expr::Int(n) => {
                self.out.push(0);
                self.i64(*n);
            }
            Expr::Float(f) => {
                self.out.push(1);
                self.f64(*f);
            }
            Expr::Str(s) => {
                self.out.push(2);
                self.str(s);
            }
            Expr::Bool(b) => {
                self.out.push(3);
                self.bool(*b);
            }
            Expr::Interp(parts) => {
                self.out.push(4);
                self.usize(parts.len());
                for p in parts {
                    match p {
                        InterpPart::Lit(s) => {
                            self.out.push(0);
                            self.str(s);
                        }
                        InterpPart::Expr(e, spec) => {
                            self.out.push(1);
                            self.expr(e);
                            self.opt(spec, |e, s| e.spec(s));
                        }
                    }
                }
            }
            Expr::Missing => self.out.push(5),
            Expr::Ident { name, line, col } => {
                self.out.push(6);
                self.str(name);
                self.pos(*line, *col);
            }
            Expr::Column { name, line, col } => {
                self.out.push(7);
                self.str(name);
                self.pos(*line, *col);
            }
            Expr::Array(xs) => {
                self.out.push(8);
                self.exprs(xs);
            }
            Expr::Tuple(xs) => {
                self.out.push(9);
                self.exprs(xs);
            }
            Expr::Record(fs) => {
                self.out.push(10);
                self.usize(fs.len());
                for (k, v) in fs {
                    self.str(k);
                    self.expr(v);
                }
            }
            Expr::RecordUpdate { parts, line, col } => {
                self.out.push(11);
                self.usize(parts.len());
                for p in parts {
                    match p {
                        RecordPart::Spread(e) => {
                            self.out.push(0);
                            self.expr(e);
                        }
                        RecordPart::Field(k, e) => {
                            self.out.push(1);
                            self.str(k);
                            self.expr(e);
                        }
                    }
                }
                self.pos(*line, *col);
            }
            Expr::Field { recv, name, line, col } => {
                self.out.push(12);
                self.expr(recv);
                self.str(name);
                self.pos(*line, *col);
            }
            Expr::FieldOrMissing { recv, name, line, col } => {
                self.out.push(13);
                self.expr(recv);
                self.str(name);
                self.pos(*line, *col);
            }
            Expr::Part { recv, index, names, rest, line, col } => {
                self.out.push(14);
                self.expr(recv);
                self.usize(*index);
                self.usize(*names);
                self.bool(*rest);
                self.pos(*line, *col);
            }
            Expr::Unary { op, expr, line, col } => {
                self.out.push(15);
                self.out.push(match op {
                    UnOp::Neg => 0,
                    UnOp::Not => 1,
                });
                self.expr(expr);
                self.pos(*line, *col);
            }
            Expr::Binary { op, left, right, line, col } => {
                self.out.push(16);
                self.out.push(binop_tag(*op));
                self.expr(left);
                self.expr(right);
                self.pos(*line, *col);
            }
            Expr::Call { name, args, line, col } => {
                self.out.push(17);
                self.str(name);
                self.exprs(args);
                self.pos(*line, *col);
            }
            Expr::Method { recv, name, args, named, ufcs, line, col } => {
                self.out.push(18);
                self.expr(recv);
                self.str(name);
                self.exprs(args);
                self.usize(named.len());
                for (k, v) in named {
                    self.str(k);
                    self.expr(v);
                }
                self.opt(ufcs, |e, u| e.str(u));
                self.pos(*line, *col);
            }
            Expr::CallValue { callee, args, line, col } => {
                self.out.push(19);
                self.expr(callee);
                self.exprs(args);
                self.pos(*line, *col);
            }
            Expr::Index { recv, index, line, col } => {
                self.out.push(20);
                self.expr(recv);
                self.expr(index);
                self.pos(*line, *col);
            }
            Expr::Slice { recv, start, stop, step, line, col } => {
                self.out.push(21);
                self.expr(recv);
                self.boxed(start);
                self.boxed(stop);
                self.boxed(step);
                self.pos(*line, *col);
            }
            Expr::Lambda { params, anns, defaults, body, bound } => {
                self.out.push(22);
                self.strs(params);
                self.usize(anns.len());
                for a in anns {
                    self.opt(a, |e, a| e.ann(a));
                }
                self.exprs(defaults);
                // A body another lambda already holds is written as a reference to it, so
                // the reader shares it as the parser did (see the module's docs).
                let at = Rc::as_ptr(body) as usize;
                match self.bodies.get(&at) {
                    Some(&id) => self.usize(id + 1),
                    None => {
                        self.out.push(0);
                        self.expr(body);
                        let id = self.bodies.len();
                        self.bodies.insert(at, id);
                    }
                }
                self.boxed(bound);
            }
            Expr::Let { bindings, body, from_do } => {
                self.out.push(23);
                self.usize(bindings.len());
                for (k, v) in bindings {
                    self.str(k);
                    self.expr(v);
                }
                self.expr(body);
                self.bool(*from_do);
            }
            Expr::If { cond, then_branch, else_branch, line, col } => {
                self.out.push(24);
                self.expr(cond);
                self.expr(then_branch);
                self.expr(else_branch);
                self.pos(*line, *col);
            }
            Expr::Try { expr, line, col } => {
                self.out.push(25);
                self.expr(expr);
                self.pos(*line, *col);
            }
            Expr::Match { scrutinee, arms, line, col } => {
                self.out.push(26);
                self.expr(scrutinee);
                self.usize(arms.len());
                for MatchArm { pattern, guard, body } in arms {
                    self.pattern(pattern);
                    self.opt(guard, |e, g| e.expr(g));
                    self.expr(body);
                }
                self.pos(*line, *col);
            }
        }
    }

    fn spec(&mut self, s: &FormatSpec) {
        let (align, zero, width, precision, ty) = s.parts();
        self.out.push(match align {
            None => 0,
            Some(Align::Left) => 1,
            Some(Align::Right) => 2,
            Some(Align::Center) => 3,
        });
        self.bool(zero);
        for n in [width, precision] {
            match n {
                None => self.out.push(0),
                Some(n) => {
                    self.out.push(1);
                    self.usize(n);
                }
            }
        }
        match ty {
            None => self.out.push(0),
            Some(c) => {
                self.out.push(1);
                self.usize(c as usize);
            }
        }
    }
}

const BINOPS: [BinOp; 21] = [
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::FloorDiv,
    BinOp::Mod,
    BinOp::Pow,
    BinOp::Eq,
    BinOp::Ne,
    BinOp::Lt,
    BinOp::Gt,
    BinOp::Le,
    BinOp::Ge,
    BinOp::And,
    BinOp::Or,
    BinOp::Coalesce,
    BinOp::BitAnd,
    BinOp::BitOr,
    BinOp::BitXor,
    BinOp::Shl,
    BinOp::Shr,
];

#[cfg(test)]
fn binop_tag(op: BinOp) -> u8 {
    // Exhaustive, so a new operator is a compile error here rather than a missing tag.
    let tag = match op {
        BinOp::Add => 0,
        BinOp::Sub => 1,
        BinOp::Mul => 2,
        BinOp::Div => 3,
        BinOp::FloorDiv => 4,
        BinOp::Mod => 5,
        BinOp::Pow => 6,
        BinOp::Eq => 7,
        BinOp::Ne => 8,
        BinOp::Lt => 9,
        BinOp::Gt => 10,
        BinOp::Le => 11,
        BinOp::Ge => 12,
        BinOp::And => 13,
        BinOp::Or => 14,
        BinOp::Coalesce => 15,
        BinOp::BitAnd => 16,
        BinOp::BitOr => 17,
        BinOp::BitXor => 18,
        BinOp::Shl => 19,
        BinOp::Shr => 20,
    };
    debug_assert_eq!(BINOPS[tag as usize], op);
    tag
}

// --- Reading. ---------------------------------------------------------------------------------

/// The statements and noted loop-local uses an image holds, or `None` for anything but a
/// complete, well-formed image of this build's codec. Never panics on any input.
pub(crate) fn decode(image: &[u8]) -> Option<(Vec<Stmt>, Vec<LoopLocal>)> {
    let (key, _, _) = header(image)?;
    if key != CODEC_KEY {
        return None;
    }
    let mut d = Dec { buf: image, at: MAGIC.len() + 24, strings: Vec::new(), last_line: 0, bodies: Vec::new() };
    let n = d.len()?;
    let mut strings = Vec::with_capacity(n);
    for _ in 0..n {
        let len = d.usize()?;
        let bytes = d.buf.get(d.at..d.at.checked_add(len)?)?;
        d.at += len;
        strings.push(std::str::from_utf8(bytes).ok()?);
    }
    d.strings = strings;
    let n = d.len()?;
    let mut gone = Vec::with_capacity(n);
    for _ in 0..n {
        let name = d.string()?;
        let line = d.line()?;
        let col = d.usize()?;
        gone.push((name, line, col, d.byte()?));
    }
    let n = d.len()?;
    let mut stmts = Vec::with_capacity(n);
    for _ in 0..n {
        stmts.push(d.stmt()?);
    }
    (d.at == image.len()).then_some((stmts, gone))
}

struct Dec<'a> {
    buf: &'a [u8],
    at: usize,
    strings: Vec<&'a str>,
    last_line: usize,
    bodies: Vec<Rc<Expr>>,
}

impl<'a> Dec<'a> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.buf.get(self.at)?;
        self.at += 1;
        Some(b)
    }

    fn usize(&mut self) -> Option<usize> {
        let mut n: u64 = 0;
        let mut shift = 0;
        loop {
            let b = self.byte()?;
            if shift > 63 {
                return None;
            }
            n |= u64::from(b & 0x7f).checked_shl(shift)?;
            if b & 0x80 == 0 {
                return usize::try_from(n).ok();
            }
            shift += 7;
        }
    }

    /// A count of things still to read, each at least a byte: never more than the bytes left,
    /// so a damaged count cannot ask for a huge allocation.
    fn len(&mut self) -> Option<usize> {
        let n = self.usize()?;
        (n <= self.buf.len() - self.at).then_some(n)
    }

    fn i64(&mut self) -> Option<i64> {
        let z = self.usize()? as u64;
        Some(((z >> 1) as i64) ^ -((z & 1) as i64))
    }

    fn bool(&mut self) -> Option<bool> {
        match self.byte()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn f64(&mut self) -> Option<f64> {
        let b = self.buf.get(self.at..self.at + 8)?;
        self.at += 8;
        Some(f64::from_bits(u64::from_le_bytes(b.try_into().ok()?)))
    }

    fn line(&mut self) -> Option<usize> {
        let delta = self.i64()?;
        let line = usize::try_from((self.last_line as i64).checked_add(delta)?).ok()?;
        self.last_line = line;
        Some(line)
    }

    fn pos(&mut self) -> Option<(usize, usize)> {
        let line = self.line()?;
        Some((line, self.usize()?))
    }

    fn string(&mut self) -> Option<String> {
        let i = self.usize()?;
        self.strings.get(i).map(|s| (*s).to_string())
    }

    fn opt<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<Option<T>> {
        match self.byte()? {
            0 => Some(None),
            1 => f(self).map(Some),
            _ => None,
        }
    }

    fn strs(&mut self) -> Option<Vec<String>> {
        let n = self.len()?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.string()?);
        }
        Some(out)
    }

    fn exprs(&mut self) -> Option<Vec<Expr>> {
        let n = self.len()?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.expr()?);
        }
        Some(out)
    }

    fn boxed(&mut self) -> Option<Box<Expr>> {
        self.expr().map(Box::new)
    }

    fn opt_boxed(&mut self) -> Option<Option<Box<Expr>>> {
        self.opt(|d| d.boxed())
    }

    fn ann(&mut self) -> Option<TypeAnn> {
        Some(match self.byte()? {
            0 => TypeAnn::Int,
            1 => TypeAnn::Float,
            2 => TypeAnn::Num,
            3 => TypeAnn::String,
            4 => TypeAnn::Bool,
            5 => TypeAnn::Array,
            6 => TypeAnn::Tensor,
            7 => TypeAnn::DataFrame,
            8 => TypeAnn::Dna,
            9 => TypeAnn::Record,
            10 => TypeAnn::Dict,
            11 => TypeAnn::Tuple,
            12 => TypeAnn::Function,
            13 => TypeAnn::Any,
            _ => return None,
        })
    }

    fn stmt(&mut self) -> Option<Stmt> {
        Some(match self.byte()? {
            0 => {
                let name = self.string()?;
                let mutable = self.bool()?;
                let exported = self.bool()?;
                let (line, col) = self.pos()?;
                Stmt::Assign { name, mutable, exported, value: self.expr()?, line, col }
            }
            1 => {
                let name = self.string()?;
                let n = self.len()?;
                let mut params = Vec::with_capacity(n);
                for _ in 0..n {
                    let p = self.string()?;
                    params.push((p, self.opt(|d| d.ann())?));
                }
                let n = self.len()?;
                let mut defaults = Vec::with_capacity(n);
                for _ in 0..n {
                    defaults.push(self.opt(|d| d.expr())?);
                }
                let ret = self.opt(|d| d.ann())?;
                let exported = self.bool()?;
                let (line, col) = self.pos()?;
                Stmt::Func { name, params, defaults, ret, exported, body: self.expr()?, line, col }
            }
            2 => {
                let segments = self.strs()?;
                let alias = self.string()?;
                let names = match self.byte()? {
                    0 => ImportNames::Module,
                    1 => ImportNames::Selected(self.strs()?),
                    2 => ImportNames::Glob { except: self.strs()? },
                    _ => return None,
                };
                let (line, col) = self.pos()?;
                Stmt::Import { segments, alias, names, line, col }
            }
            3 => Stmt::Expr(self.expr()?),
            _ => return None,
        })
    }

    fn pattern(&mut self) -> Option<Pattern> {
        Some(match self.byte()? {
            0 => Pattern::Wildcard,
            1 => Pattern::Bind(self.string()?),
            2 => Pattern::Int(self.i64()?),
            3 => Pattern::Float(self.f64()?),
            4 => Pattern::Str(self.string()?),
            5 => Pattern::Bool(self.bool()?),
            6 => Pattern::Missing,
            7 => Pattern::Tuple(self.patterns()?),
            8 => {
                let n = self.len()?;
                let mut fs = Vec::with_capacity(n);
                for _ in 0..n {
                    let k = self.string()?;
                    fs.push((k, self.pattern()?));
                }
                Pattern::Record(fs)
            }
            9 => Pattern::Or(self.patterns()?),
            10 => {
                let lo = self.f64()?;
                Pattern::Range { lo, hi: self.f64()? }
            }
            _ => return None,
        })
    }

    fn patterns(&mut self) -> Option<Vec<Pattern>> {
        let n = self.len()?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.pattern()?);
        }
        Some(out)
    }

    fn named(&mut self) -> Option<Vec<(String, Expr)>> {
        let n = self.len()?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let k = self.string()?;
            out.push((k, self.expr()?));
        }
        Some(out)
    }

    fn expr(&mut self) -> Option<Expr> {
        Some(match self.byte()? {
            0 => Expr::Int(self.i64()?),
            1 => Expr::Float(self.f64()?),
            2 => Expr::Str(self.string()?),
            3 => Expr::Bool(self.bool()?),
            4 => {
                let n = self.len()?;
                let mut parts = Vec::with_capacity(n);
                for _ in 0..n {
                    parts.push(match self.byte()? {
                        0 => InterpPart::Lit(self.string()?),
                        1 => {
                            let e = self.boxed()?;
                            InterpPart::Expr(e, self.opt(|d| d.spec())?)
                        }
                        _ => return None,
                    });
                }
                Expr::Interp(parts)
            }
            5 => Expr::Missing,
            6 => {
                let name = self.string()?;
                let (line, col) = self.pos()?;
                Expr::Ident { name, line, col }
            }
            7 => {
                let name = self.string()?;
                let (line, col) = self.pos()?;
                Expr::Column { name, line, col }
            }
            8 => Expr::Array(self.exprs()?),
            9 => Expr::Tuple(self.exprs()?),
            10 => Expr::Record(self.named()?),
            11 => {
                let n = self.len()?;
                let mut parts = Vec::with_capacity(n);
                for _ in 0..n {
                    parts.push(match self.byte()? {
                        0 => RecordPart::Spread(self.expr()?),
                        1 => {
                            let k = self.string()?;
                            RecordPart::Field(k, self.expr()?)
                        }
                        _ => return None,
                    });
                }
                let (line, col) = self.pos()?;
                Expr::RecordUpdate { parts, line, col }
            }
            12 => {
                let recv = self.boxed()?;
                let name = self.string()?;
                let (line, col) = self.pos()?;
                Expr::Field { recv, name, line, col }
            }
            13 => {
                let recv = self.boxed()?;
                let name = self.string()?;
                let (line, col) = self.pos()?;
                Expr::FieldOrMissing { recv, name, line, col }
            }
            14 => {
                let recv = self.boxed()?;
                let index = self.usize()?;
                let names = self.usize()?;
                let rest = self.bool()?;
                let (line, col) = self.pos()?;
                Expr::Part { recv, index, names, rest, line, col }
            }
            15 => {
                let op = match self.byte()? {
                    0 => UnOp::Neg,
                    1 => UnOp::Not,
                    _ => return None,
                };
                let expr = self.boxed()?;
                let (line, col) = self.pos()?;
                Expr::Unary { op, expr, line, col }
            }
            16 => {
                let op = *BINOPS.get(self.byte()? as usize)?;
                let left = self.boxed()?;
                let right = self.boxed()?;
                let (line, col) = self.pos()?;
                Expr::Binary { op, left, right, line, col }
            }
            17 => {
                let name = self.string()?;
                let args = self.exprs()?;
                let (line, col) = self.pos()?;
                Expr::Call { name, args, line, col }
            }
            18 => {
                let recv = self.boxed()?;
                let name = self.string()?;
                let args = self.exprs()?;
                let named = self.named()?;
                let ufcs = self.opt(|d| d.string())?;
                let (line, col) = self.pos()?;
                Expr::Method { recv, name, args, named, ufcs, line, col }
            }
            19 => {
                let callee = self.boxed()?;
                let args = self.exprs()?;
                let (line, col) = self.pos()?;
                Expr::CallValue { callee, args, line, col }
            }
            20 => {
                let recv = self.boxed()?;
                let index = self.boxed()?;
                let (line, col) = self.pos()?;
                Expr::Index { recv, index, line, col }
            }
            21 => {
                let recv = self.boxed()?;
                let start = self.opt_boxed()?;
                let stop = self.opt_boxed()?;
                let step = self.opt_boxed()?;
                let (line, col) = self.pos()?;
                Expr::Slice { recv, start, stop, step, line, col }
            }
            22 => {
                let params = self.strs()?;
                let n = self.len()?;
                let mut anns = Vec::with_capacity(n);
                for _ in 0..n {
                    anns.push(self.opt(|d| d.ann())?);
                }
                let defaults = self.exprs()?;
                let body = match self.usize()? {
                    0 => {
                        let body = Rc::new(self.expr()?);
                        self.bodies.push(Rc::clone(&body));
                        body
                    }
                    k => Rc::clone(self.bodies.get(k - 1)?),
                };
                let bound = self.opt_boxed()?;
                Expr::Lambda { params, anns, defaults, body, bound }
            }
            23 => {
                let bindings = self.named()?;
                let body = self.boxed()?;
                Expr::Let { bindings, body, from_do: self.bool()? }
            }
            24 => {
                let cond = self.boxed()?;
                let then_branch = self.boxed()?;
                let else_branch = self.boxed()?;
                let (line, col) = self.pos()?;
                Expr::If { cond, then_branch, else_branch, line, col }
            }
            25 => {
                let expr = self.boxed()?;
                let (line, col) = self.pos()?;
                Expr::Try { expr, line, col }
            }
            26 => {
                let scrutinee = self.boxed()?;
                let n = self.len()?;
                let mut arms = Vec::with_capacity(n);
                for _ in 0..n {
                    let pattern = self.pattern()?;
                    let guard = self.opt(|d| d.expr())?;
                    arms.push(MatchArm { pattern, guard, body: self.expr()? });
                }
                let (line, col) = self.pos()?;
                Expr::Match { scrutinee, arms, line, col }
            }
            _ => return None,
        })
    }

    fn spec(&mut self) -> Option<FormatSpec> {
        let align = match self.byte()? {
            0 => None,
            1 => Some(Align::Left),
            2 => Some(Align::Right),
            3 => Some(Align::Center),
            _ => return None,
        };
        let zero = self.bool()?;
        let width = self.opt(|d| d.usize())?;
        let precision = self.opt(|d| d.usize())?;
        let ty = self.opt(|d| d.usize().and_then(|c| u32::try_from(c).ok()).and_then(char::from_u32))?;
        Some(FormatSpec::from_parts((align, zero, width, precision, ty)))
    }
}

pub(crate) mod front;

#[cfg(test)]
mod tests;
