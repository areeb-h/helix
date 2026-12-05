//! The checker's state where std's statements end, written into std's front-end image and
//! read back from it (src/stdimage/front.rs, ADR 0089).
//!
//! Everything the check of the app's statements reads of std's: the type of every name,
//! the name sets, the specializations memoised, the receiver types recorded for std's nodes
//! (by their place in a preorder walk, since the map is keyed by address), and which
//! statement holds each function's body. Std's maps are read back in another order than
//! the check filled them; nothing reads them in order but the suggestion for an unknown
//! name, which sorts them first.

use super::{Body, Checker};
#[cfg(test)]
use super::Type;
use crate::ast::{Expr, Stmt};
use crate::stdimage::front::Reader;
use rustc_hash::{FxHashMap, FxHashSet};

impl<'p> Checker<'p> {
    /// The checker after `std`'s statements, the first module of a program, read back from
    /// the image `r` (positioned at its state). `None` if the image does not read completely
    /// or names a statement that is not a `fn` of `std`.
    pub(crate) fn from_image(r: &mut Reader<'_>, std: &'p [Stmt]) -> Option<Self> {
        let n = r.usize()?;
        let mut env = FxHashMap::with_capacity_and_hasher(n, Default::default());
        for _ in 0..n {
            let name = r.str()?.to_string();
            env.insert(name, r.ty()?);
        }
        let mut sets: [FxHashSet<String>; 6] = Default::default();
        for set in &mut sets {
            let n = r.usize()?;
            set.reserve(n);
            for _ in 0..n {
                set.insert(r.str()?.to_string());
            }
        }
        let [mut_globals, fn_decls, value_globals, deferred_globals, fn_globals, literal_temps] = sets;
        let n = r.usize()?;
        let mut fn_bodies = FxHashMap::with_capacity_and_hasher(n, Default::default());
        for _ in 0..n {
            let name = r.str()?.to_string();
            let s = std.get(r.usize()?)?;
            if !matches!(s, Stmt::Func { .. }) {
                return None;
            }
            fn_bodies.insert(name, Body::In(s));
        }
        let n = r.usize()?;
        let mut specialized = FxHashMap::with_capacity_and_hasher(n, Default::default());
        for _ in 0..n {
            let key = r.str()?.to_string();
            let t = if r.bool()? { Some(r.ty()?) } else { None };
            specialized.insert(key, t);
        }
        let specializations = r.usize()?;
        // The receiver types: (place in the walk, type), places ascending.
        let n = r.usize()?;
        let mut wanted = Vec::with_capacity(n);
        let mut at = 0usize;
        for _ in 0..n {
            at = at.checked_add(r.usize()?)?;
            wanted.push((at, r.ty()?));
        }
        if !r.done() {
            return None;
        }
        let mut types = FxHashMap::with_capacity_and_hasher(n, Default::default());
        let mut next = wanted.into_iter().peekable();
        let mut place = 0usize;
        for s in std {
            if next.peek().is_none() {
                break;
            }
            crate::visit::walk_stmt(s, &mut |e: &Expr| {
                while let Some((p, _)) = next.peek() {
                    if *p != place {
                        break;
                    }
                    if let Some((_, t)) = next.next() {
                        types.insert(e as *const Expr, t);
                    }
                }
                place += 1;
            });
        }
        if next.peek().is_some() {
            return None;
        }
        Some(Checker {
            env,
            types,
            mut_globals,
            fn_decls,
            value_globals,
            deferred_globals,
            fn_globals,
            fn_bodies,
            specialized,
            specializing: FxHashSet::default(),
            specializations,
            recording: true,
            literal_temps,
        })
    }

    /// Write the checker's state after checking `std`, a whole program on its own, for
    /// [`Checker::from_image`]. Panics on anything the image cannot hold: a body that is not
    /// one of `std`'s statements, a receiver type for a node outside them, a check in progress.
    #[cfg(test)]
    pub(crate) fn write_image(&self, w: &mut crate::stdimage::front::Writer, std: &[Stmt]) {
        assert!(self.specializing.is_empty() && self.recording, "a check in progress");
        let mut env: Vec<(&String, &Type)> = self.env.iter().collect();
        env.sort_by(|a, b| a.0.cmp(b.0));
        w.usize(env.len());
        for (name, t) in env {
            w.str(name);
            w.ty(t);
        }
        for set in [
            &self.mut_globals,
            &self.fn_decls,
            &self.value_globals,
            &self.deferred_globals,
            &self.fn_globals,
            &self.literal_temps,
        ] {
            let mut names: Vec<&String> = set.iter().collect();
            names.sort();
            w.usize(names.len());
            for n in names {
                w.str(n);
            }
        }
        let mut bodies: Vec<(&String, usize)> = self
            .fn_bodies
            .iter()
            .map(|(name, b)| {
                let at = match b {
                    Body::In(s) => std.iter().position(|x| std::ptr::eq(x, *s)),
                    Body::Kept(_) => None,
                };
                (name, at.unwrap_or_else(|| panic!("`{name}`'s body is not a statement of std's")))
            })
            .collect();
        bodies.sort();
        w.usize(bodies.len());
        for (name, at) in bodies {
            w.str(name);
            w.usize(at);
        }
        let mut memo: Vec<(&String, &Option<Type>)> = self.specialized.iter().collect();
        memo.sort_by(|a, b| a.0.cmp(b.0));
        w.usize(memo.len());
        for (key, t) in memo {
            w.str(key);
            match t {
                Some(t) => {
                    w.bool(true);
                    w.ty(t);
                }
                None => w.bool(false),
            }
        }
        w.usize(self.specializations);
        // Each receiver's place in the walk `from_image` makes. A node reached twice (a
        // lambda body two lambdas share) is the same node: its first place names it.
        let mut place_of: FxHashMap<*const Expr, usize> = FxHashMap::default();
        let mut place = 0usize;
        for s in std {
            crate::visit::walk_stmt(s, &mut |e: &Expr| {
                place_of.entry(e as *const Expr).or_insert(place);
                place += 1;
            });
        }
        let mut recv: Vec<(usize, &Type)> = self
            .types
            .iter()
            .map(|(p, t)| (*place_of.get(p).expect("a receiver type for a node of std's"), t))
            .collect();
        recv.sort_by_key(|(p, _)| *p);
        w.usize(recv.len());
        let mut last = 0;
        for (p, t) in recv {
            w.usize(p - last);
            last = p;
            w.ty(t);
        }
    }
}
