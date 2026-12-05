//! std's front end, done when Helix is built (ADR 0089).
//!
//! An app that imports `std.ui` first has std.ui as its module 0: its statements come first,
//! under the prefix `m0$`, at line offset 0, whatever the app is (ADR 0076). The check runs
//! in program order and std's statements can name nothing of the app's, so what the check
//! knows when it reaches the app's first statement is a function of std's text and of this
//! build alone. This module holds that state, made ahead of time: a FRONT-END IMAGE per
//! compiled-in module (`src/stdimage/*.front`), which a check reads back instead of checking
//! std's statements, and goes on from to check the app's.
//!
//! WHY THIS IS THE SAME CHECK. std's half is checked by the same code, on the same
//! statements, before anything of the app's is read: the image is what that check leaves —
//! every global's type, the name sets, the specializations memoised, the receiver types it
//! recorded (by place in a preorder walk, since the map is keyed by address) and which
//! statement holds each function's body. The app's half then runs exactly as before. The
//! tests check every program in the tree that imports std both ways and compare the answers
//! (`stdimage::front::tests`).
//!
//! WHY IT CANNOT GO STALE. An image is read only when its key is this build's — a hash of
//! every source Helix is compiled from (`build.rs`), so an edit anywhere in `src/` or `std/`
//! makes every image unreadable until it is made again — when its text's length and hash
//! are the compiled-in text's, when the module was read from the compiled-in parse image the
//! front-end image names by hash (the tree it describes by position), and when it decodes
//! completely. Anything else and std is checked from source, as it always could be: an image
//! can make a start slower, never different. The test that makes the images, with the parse
//! images, holds the committed ones to what this build makes, byte for byte:
//!
//! ```text
//! UPDATE_STD_IMAGE=1 cargo test --lib stdimage
//! ```
//!
//! THE FORMAT. Little-endian; unsigned LEB128 for sizes and indices. A header (magic, the
//! key, the text's length and hash, the parse image's hash, how many statements the module
//! is), a table of every distinct string once, a table of every distinct type once (each in
//! terms of earlier ones, and built only where it is read), then the checker's state
//! (`types::image`).

use crate::types::Type;

const MAGIC: &[u8; 4] = b"HXFE";

/// The image of each compiled-in module, keyed as [`crate::module::EMBEDDED`] is, with the
/// hash of the parse image (src/stdimage/*.img) it was made over: the tree it describes by
/// position. Computed when Helix is compiled; the parse image's bytes are not kept for it.
static IMAGES: &[(&str, &[u8], u64)] = &[
    ("std/ui.helix", include_bytes!("ui.front"), super::const_text_hash(include_bytes!("ui.img"))),
    ("std/model.helix", include_bytes!("model.front"), super::const_text_hash(include_bytes!("model.img"))),
];

/// This build's key (see `build.rs`).
const KEY: u64 = hex(env!("HELIX_FRONT_KEY"));

const fn hex(s: &str) -> u64 {
    let b = s.as_bytes();
    let mut i = 0;
    let mut n = 0u64;
    while i < b.len() {
        let d = match b[i] {
            c @ b'0'..=b'9' => c - b'0',
            c @ b'a'..=b'f' => c - b'a' + 10,
            _ => panic!("HELIX_FRONT_KEY is not lower-case hex"),
        };
        n = (n << 4) | d as u64;
        i += 1;
    }
    n
}

/// Where a program's first module is a compiled-in std module, and how many of the
/// program's statements are that module's (see [`crate::module::Loaded::std_prefix`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StdPrefix {
    /// Its index in [`crate::module::EMBEDDED`].
    pub module: usize,
    /// How many of the program's first statements are its.
    pub len: usize,
    /// Whether its statements are the compiled-in parse image's (ADR 0070), which a
    /// front-end image describes; not when the parse image was refused and the text parsed.
    pub from_image: bool,
}

/// The image of std's front end for `prefix`, past its header, when there is one made by
/// this build, from this text, over the parse image the module was read from, for a module
/// of this many statements — else `None`, and the caller runs std's front end from source.
pub(crate) fn image(prefix: StdPrefix) -> Option<Reader<'static>> {
    #[cfg(test)]
    if tests::FROM_SOURCE.with(|c| c.get()) {
        return None;
    }
    if !prefix.from_image {
        return None;
    }
    let e = crate::module::EMBEDDED.get(prefix.module)?;
    let (_, bytes, parse) = IMAGES.iter().find(|(p, _, _)| *p == e.key)?;
    let mut r = Reader::new(bytes.strip_prefix(MAGIC)?);
    if r.u64()? != KEY
        || r.u64()? != e.len as u64
        || r.u64()? != e.hash
        || r.u64()? != *parse
        || r.usize()? != prefix.len
    {
        return None;
    }
    r.tables()?;
    Some(r)
}

// --- Reading. -------------------------------------------------------------------------------

/// A cursor over an image: total — a short or malformed image reads as `None`, never a panic.
pub(crate) struct Reader<'a> {
    b: &'a [u8],
    at: usize,
    strs: Vec<&'a str>,
    /// Where each entry of the type table starts. A type is built where it is read, from its
    /// entry, so the table itself is never built (or dropped) whole.
    types: Vec<usize>,
}

/// How deep a type's entry may nest: far past any type std has, and a bound on the
/// reader's recursion whatever the bytes say.
const MAX_TYPE_DEPTH: usize = 256;

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Reader { b, at: 0, strs: Vec::new(), types: Vec::new() }
    }

    fn byte_at(&self, at: &mut usize) -> Option<u8> {
        let x = *self.b.get(*at)?;
        *at += 1;
        Some(x)
    }

    fn usize_at(&self, at: &mut usize) -> Option<usize> {
        let mut n: usize = 0;
        let mut shift = 0u32;
        loop {
            let b = self.byte_at(at)?;
            if shift >= usize::BITS || (shift > 0 && (b & 0x7f) as usize > (usize::MAX >> shift)) {
                return None;
            }
            n |= ((b & 0x7f) as usize) << shift;
            if b & 0x80 == 0 {
                return Some(n);
            }
            shift += 7;
        }
    }

    pub(crate) fn usize(&mut self) -> Option<usize> {
        let mut at = self.at;
        let n = self.usize_at(&mut at)?;
        self.at = at;
        Some(n)
    }

    fn u64(&mut self) -> Option<u64> {
        let w = self.b.get(self.at..self.at.checked_add(8)?)?;
        self.at += 8;
        Some(u64::from_le_bytes(w.try_into().ok()?))
    }

    pub(crate) fn bool(&mut self) -> Option<bool> {
        let mut at = self.at;
        let b = match self.byte_at(&mut at)? {
            0 => false,
            1 => true,
            _ => return None,
        };
        self.at = at;
        Some(b)
    }

    /// A string of the table.
    pub(crate) fn str(&mut self) -> Option<&'a str> {
        let i = self.usize()?;
        self.strs.get(i).copied()
    }

    /// A type of the table.
    pub(crate) fn ty(&mut self) -> Option<Type> {
        let i = self.usize()?;
        self.type_of(i, 0)
    }

    /// Whether every byte has been read.
    pub(crate) fn done(&self) -> bool {
        self.at == self.b.len()
    }

    /// The string and type tables: the strings read, each type entry checked (its tag, its
    /// strings, its parts all earlier entries) and its start noted.
    fn tables(&mut self) -> Option<()> {
        let n = self.usize()?;
        self.strs.reserve(n.min(self.b.len()));
        for _ in 0..n {
            let len = self.usize()?;
            let bytes = self.b.get(self.at..self.at.checked_add(len)?)?;
            self.at += len;
            self.strs.push(std::str::from_utf8(bytes).ok()?);
        }
        let n = self.usize()?;
        self.types.reserve(n.min(self.b.len()));
        for i in 0..n {
            let start = self.at;
            let mut at = self.at;
            self.walk_entry(&mut at, i)?;
            self.at = at;
            self.types.push(start);
        }
        Some(())
    }

    /// Step over type entry `i` at `at`, checking it.
    fn walk_entry(&self, at: &mut usize, i: usize) -> Option<()> {
        let part = |r: &Self, at: &mut usize| -> Option<()> { (r.usize_at(at)? < i).then_some(()) };
        match self.byte_at(at)? {
            0..=4 | 8..=11 | 13..=20 => {}
            5 => part(self, at)?,
            6 => {
                for _ in 0..self.usize_at(at)? {
                    part(self, at)?;
                }
            }
            7 => {
                for _ in 0..self.usize_at(at)? {
                    (self.usize_at(at)? < self.strs.len()).then_some(())?;
                    part(self, at)?;
                }
            }
            12 => {
                for _ in 0..self.usize_at(at)? {
                    part(self, at)?;
                }
                part(self, at)?;
                self.usize_at(at)?;
                match self.byte_at(at)? {
                    0 => {}
                    1 => (self.usize_at(at)? < self.strs.len()).then_some(())?,
                    _ => return None,
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// Type entry `i`, built.
    fn type_of(&self, i: usize, depth: usize) -> Option<Type> {
        if depth > MAX_TYPE_DEPTH {
            return None;
        }
        let mut at = *self.types.get(i)?;
        let at = &mut at;
        let part = |at: &mut usize| -> Option<Type> { self.type_of(self.usize_at(at)?, depth + 1) };
        Some(match self.byte_at(at)? {
            0 => Type::Int,
            1 => Type::Float,
            2 => Type::Num,
            3 => Type::String,
            4 => Type::Bool,
            5 => Type::Array(Box::new(part(at)?)),
            6 => {
                let n = self.usize_at(at)?;
                let mut ts = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    ts.push(part(at)?);
                }
                Type::Tuple(ts)
            }
            7 => {
                let n = self.usize_at(at)?;
                let mut fs = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    let name = self.strs.get(self.usize_at(at)?)?.to_string();
                    fs.push((name, part(at)?));
                }
                Type::Record(fs)
            }
            8 => Type::Tensor,
            9 => Type::DataFrame,
            10 => Type::GroupBy,
            11 => Type::Dna,
            12 => {
                let n = self.usize_at(at)?;
                let mut params = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    params.push(part(at)?);
                }
                let ret = Box::new(part(at)?);
                let required = self.usize_at(at)?;
                let origin = match self.byte_at(at)? {
                    0 => None,
                    1 => Some(std::rc::Rc::from(*self.strs.get(self.usize_at(at)?)?)),
                    _ => return None,
                };
                Type::Function { params, ret, required, origin }
            }
            13 => Type::AnyRecord,
            14 => Type::Dict,
            15 => Type::AnyTuple,
            16 => Type::AnyFunction,
            17 => Type::Unit,
            18 => Type::Missing,
            19 => Type::Unknown,
            20 => Type::Never,
            _ => return None,
        })
    }
}

// --- Writing (in the tests, which make the images and hold them to the source). --------------

/// An image being written: its sections, and the strings and types they name, each once.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Writer {
    out: Vec<u8>,
    ids: std::collections::HashMap<String, usize>,
    table: Vec<String>,
    tids: std::collections::HashMap<String, usize>,
    ttable: Vec<u8>,
    tcount: usize,
}

#[cfg(test)]
impl Writer {
    pub(crate) fn usize(&mut self, n: usize) {
        leb(&mut self.out, n);
    }

    pub(crate) fn bool(&mut self, b: bool) {
        self.out.push(b as u8);
    }

    fn str_id(&mut self, s: &str) -> usize {
        if let Some(&id) = self.ids.get(s) {
            return id;
        }
        let id = self.table.len();
        self.ids.insert(s.to_string(), id);
        self.table.push(s.to_string());
        id
    }

    pub(crate) fn str(&mut self, s: &str) {
        let id = self.str_id(s);
        self.usize(id);
    }

    pub(crate) fn ty(&mut self, t: &Type) {
        let id = self.type_id(t);
        self.usize(id);
    }

    /// `t`'s entry in the type table, written (after its parts') if it is not there yet.
    fn type_id(&mut self, t: &Type) -> usize {
        let key = format!("{t:?}");
        if let Some(&id) = self.tids.get(&key) {
            return id;
        }
        let mut e = Vec::new();
        match t {
            Type::Int => e.push(0),
            Type::Float => e.push(1),
            Type::Num => e.push(2),
            Type::String => e.push(3),
            Type::Bool => e.push(4),
            Type::Array(x) => {
                let x = self.type_id(x);
                e.push(5);
                leb(&mut e, x);
            }
            Type::Tuple(ts) => {
                let ids: Vec<usize> = ts.iter().map(|x| self.type_id(x)).collect();
                e.push(6);
                leb(&mut e, ids.len());
                ids.into_iter().for_each(|x| leb(&mut e, x));
            }
            Type::Record(fs) => {
                let ids: Vec<(usize, usize)> = fs.iter().map(|(n, x)| (self.str_id(n), self.type_id(x))).collect();
                e.push(7);
                leb(&mut e, ids.len());
                for (n, x) in ids {
                    leb(&mut e, n);
                    leb(&mut e, x);
                }
            }
            Type::Tensor => e.push(8),
            Type::DataFrame => e.push(9),
            Type::GroupBy => e.push(10),
            Type::Dna => e.push(11),
            Type::Function { params, ret, required, origin } => {
                let ps: Vec<usize> = params.iter().map(|x| self.type_id(x)).collect();
                let r = self.type_id(ret);
                let o = origin.as_ref().map(|o| self.str_id(o));
                e.push(12);
                leb(&mut e, ps.len());
                ps.into_iter().for_each(|x| leb(&mut e, x));
                leb(&mut e, r);
                leb(&mut e, *required);
                match o {
                    Some(o) => {
                        e.push(1);
                        leb(&mut e, o);
                    }
                    None => e.push(0),
                }
            }
            Type::AnyRecord => e.push(13),
            Type::Dict => e.push(14),
            Type::AnyTuple => e.push(15),
            Type::AnyFunction => e.push(16),
            Type::Unit => e.push(17),
            Type::Missing => e.push(18),
            Type::Unknown => e.push(19),
            Type::Never => e.push(20),
        }
        let id = self.tcount;
        self.tcount += 1;
        self.ttable.extend_from_slice(&e);
        self.tids.insert(key, id);
        id
    }

    /// The image: header, tables, sections.
    pub(crate) fn finish(self, text: &str, parse_image: &[u8], stmts: usize) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&KEY.to_le_bytes());
        out.extend_from_slice(&(text.len() as u64).to_le_bytes());
        out.extend_from_slice(&super::text_hash_bytes(text.as_bytes()).to_le_bytes());
        out.extend_from_slice(&super::text_hash_bytes(parse_image).to_le_bytes());
        leb(&mut out, stmts);
        leb(&mut out, self.table.len());
        for s in &self.table {
            leb(&mut out, s.len());
            out.extend_from_slice(s.as_bytes());
        }
        leb(&mut out, self.tcount);
        out.extend_from_slice(&self.ttable);
        out.extend_from_slice(&self.out);
        out
    }
}

#[cfg(test)]
fn leb(out: &mut Vec<u8>, mut n: usize) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

#[cfg(test)]
mod tests;
