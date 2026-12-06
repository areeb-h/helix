//! Maps keyed by a program's names, whose key comparison costs the same wherever the two
//! strings sit in memory.
//!
//! A `HashMap<String, V>` compares a probed key with `==` on `str`, which is libc's `memcmp`.
//! For a short string, glibc's AVX2 `memcmp` first asks whether a 32-byte load from EITHER
//! pointer could cross a page (`(a | b) & 4095 > 4064`), and takes a slower path when it might.
//! The two pointers are heap strings — a name in the program's tree and the map's own copy — so
//! how often the slow path is taken depends on where earlier allocations left them: a change to
//! the front end that allocates differently moved the walker's `bench/general/nested` by 0.21%
//! with no change to the walker (ADR 0089). The program's names are compared here by length and
//! then eight bytes at a time, in safe code, so the cost is a function of the names alone.
//!
//! The hash is the one these maps had: Fx over the name's bytes. The keys are names from the
//! program being run (identifiers, fields), which the checker, the compiler and the VM already
//! hash with Fx; nothing an outside party sends reaches these tables.
use std::hash::BuildHasher;

use hashbrown::HashTable;
use rustc_hash::FxBuildHasher;

/// The hash of `name`: what an `FxHashMap<String, _>` computed for it.
#[inline]
pub(crate) fn hash(name: &str) -> u64 {
    FxBuildHasher.hash_one(name)
}

/// `a == b`, by length and then a word at a time: no call to `memcmp`, so no dependence on the
/// strings' addresses.
#[inline]
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let (wa, ra) = a.as_chunks::<8>();
    let (wb, rb) = b.as_chunks::<8>();
    for (x, y) in wa.iter().zip(wb) {
        if u64::from_ne_bytes(*x) != u64::from_ne_bytes(*y) {
            return false;
        }
    }
    tail(ra) == tail(rb)
}

/// The last 0–7 bytes as one word (the lengths are equal, so the packing cannot collide).
#[inline]
fn tail(r: &[u8]) -> u64 {
    r.iter().fold(0u64, |w, &b| (w << 8) | u64::from(b))
}

/// A map from names to `V`: the subset of `HashMap<String, V>` the interpreter uses, with
/// [`same_name`] as its key equality.
#[derive(Clone)]
pub(crate) struct NameMap<V> {
    table: HashTable<(String, V)>,
}

impl<V> Default for NameMap<V> {
    fn default() -> Self {
        NameMap { table: HashTable::new() }
    }
}

impl<V> NameMap<V> {
    #[inline]
    pub(crate) fn get(&self, name: &str) -> Option<&V> {
        self.table.find(hash(name), |(k, _)| same_name(k, name)).map(|(_, v)| v)
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, name: &str) -> Option<&mut V> {
        self.table.find_mut(hash(name), |(k, _)| same_name(k, name)).map(|(_, v)| v)
    }

    #[inline]
    pub(crate) fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Bind `name` to `value`, returning what it was bound to before.
    #[inline]
    pub(crate) fn insert(&mut self, name: String, value: V) -> Option<V> {
        let h = hash(&name);
        match self.table.find_mut(h, |(k, _)| same_name(k, &name)) {
            Some((_, v)) => Some(std::mem::replace(v, value)),
            None => {
                self.table.insert_unique(h, (name, value), |(k, _)| hash(k));
                None
            }
        }
    }

    #[inline]
    pub(crate) fn remove(&mut self, name: &str) -> Option<V> {
        match self.table.find_entry(hash(name), |(k, _)| same_name(k, name)) {
            Ok(e) => Some(e.remove().0.1),
            Err(_) => None,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.table.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.table.len()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.table.iter().map(|(k, v)| (k, v))
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &String> {
        self.table.iter().map(|(k, _)| k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_name_is_string_equality() {
        let words = ["", "a", "ab", "abcdefg", "abcdefgh", "abcdefghi", "pos", "pot", "meta", "owner", "x\u{e9}", "x\u{e8}",
                     "a_rather_long_identifier_name", "a_rather_long_identifier_namf"];
        for a in words {
            for b in words {
                assert_eq!(same_name(a, b), a == b, "{a:?} vs {b:?}");
            }
        }
        // A shared prefix that differs only in the tail, at every tail length.
        for n in 0..24 {
            let a = "z".repeat(n) + "q";
            let b = "z".repeat(n) + "r";
            assert!(!same_name(&a, &b));
            assert!(same_name(&a, &a.clone()));
        }
    }

    #[test]
    fn a_name_map_behaves_as_a_hash_map() {
        let mut m: NameMap<i32> = NameMap::default();
        let mut s: std::collections::HashMap<String, i32> = std::collections::HashMap::new();
        for (i, name) in ["x", "y", "x", "longer_name", "y", "z"].iter().enumerate() {
            assert_eq!(m.insert(name.to_string(), i as i32), s.insert(name.to_string(), i as i32));
        }
        assert_eq!(m.len(), s.len());
        for name in ["x", "y", "z", "longer_name", "w"] {
            assert_eq!(m.get(name), s.get(name));
            assert_eq!(m.contains_key(name), s.contains_key(name));
        }
        if let Some(v) = m.get_mut("z") {
            *v = 40;
        }
        assert_eq!(m.get("z"), Some(&40));
        assert_eq!(m.remove("x"), s.remove("x"));
        assert_eq!(m.remove("x"), None);
        let mut keys: Vec<&String> = m.keys().collect();
        keys.sort();
        assert_eq!(keys, ["longer_name", "y", "z"]);
        m.clear();
        assert_eq!(m.len(), 0);
    }

    /// The hash is the one `FxHashMap<String, _>` uses, so the tables' layout and probing are
    /// what they were.
    #[test]
    fn the_hash_is_fx_over_the_name() {
        for name in ["", "pos", "a_rather_long_identifier_name"] {
            assert_eq!(hash(name), FxBuildHasher.hash_one(name.to_string()));
        }
    }
}
