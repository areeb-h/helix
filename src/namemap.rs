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
/// strings' addresses. The bytes past the last whole word are compared as one more word that
/// ends where the strings end (it overlaps bytes already compared, which are equal), so a name
/// of any length takes at most `len / 8 + 1` comparisons and no loop over single bytes.
#[inline]
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let n = a.len();
    if n != b.len() {
        return false;
    }
    if n >= 8 {
        let (wa, _) = a.as_chunks::<8>();
        let (wb, _) = b.as_chunks::<8>();
        for (x, y) in wa.iter().zip(wb) {
            if u64::from_ne_bytes(*x) != u64::from_ne_bytes(*y) {
                return false;
            }
        }
        a.last_chunk::<8>().map(|w| u64::from_ne_bytes(*w)) == b.last_chunk::<8>().map(|w| u64::from_ne_bytes(*w))
    } else if n >= 4 {
        // The first four bytes and the last four cover all of them.
        a.first_chunk::<4>().map(|w| u32::from_ne_bytes(*w)) == b.first_chunk::<4>().map(|w| u32::from_ne_bytes(*w))
            && a.last_chunk::<4>().map(|w| u32::from_ne_bytes(*w)) == b.last_chunk::<4>().map(|w| u32::from_ne_bytes(*w))
    } else {
        // 0 to 3 bytes: the first, the middle and the last cover all of them.
        n == 0 || (a[0] == b[0] && a[n / 2] == b[n / 2] && a[n - 1] == b[n - 1])
    }
}

/// `a.cmp(b)` for byte strings: the first byte that differs decides, and a string that is a
/// prefix of the other comes first (what `str`'s `Ord` does). Like [`same_name`], it reads a
/// word at a time and never calls `memcmp`, so its cost does not depend on where the strings
/// sit. Words are read big-endian, so comparing two words as integers compares their bytes in
/// order; the bytes past the last whole word are compared as one more word ending at the
/// shorter length (it overlaps bytes already found equal, so its first difference is the
/// strings' first difference).
#[inline]
pub(crate) fn byte_order(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let n = a.len().min(b.len());
    let (x, y) = (&a[..n], &b[..n]);
    let bytes = if n >= 8 {
        let (wa, _) = x.as_chunks::<8>();
        let (wb, _) = y.as_chunks::<8>();
        let mut o = std::cmp::Ordering::Equal;
        for (p, q) in wa.iter().zip(wb) {
            o = u64::from_be_bytes(*p).cmp(&u64::from_be_bytes(*q));
            if o.is_ne() {
                break;
            }
        }
        o.then_with(|| x.last_chunk::<8>().map(|w| u64::from_be_bytes(*w)).cmp(&y.last_chunk::<8>().map(|w| u64::from_be_bytes(*w))))
    } else if n >= 4 {
        (x.first_chunk::<4>().map(|w| u32::from_be_bytes(*w)).cmp(&y.first_chunk::<4>().map(|w| u32::from_be_bytes(*w))))
            .then_with(|| x.last_chunk::<4>().map(|w| u32::from_be_bytes(*w)).cmp(&y.last_chunk::<4>().map(|w| u32::from_be_bytes(*w))))
    } else {
        // 0 to 3 bytes, in order.
        x.iter().cmp(y.iter())
    };
    bytes.then(a.len().cmp(&b.len()))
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
        // Every length to three words, with one byte different at every position: the whole
        // words, the overlapping last word, and the 4-byte and 1-byte cases each see it.
        for n in 0..25 {
            let a = "z".repeat(n);
            assert!(same_name(&a, &a.clone()));
            for i in 0..n {
                let mut b = a.clone().into_bytes();
                b[i] = b'q';
                let b = String::from_utf8(b).unwrap_or_default();
                assert!(!same_name(&a, &b), "length {n}, position {i}");
                assert!(!same_name(&b, &a), "length {n}, position {i}");
            }
        }
    }

    #[test]
    fn a_name_map_behaves_as_a_hash_map() {
        let mut m: NameMap<i32> = NameMap::default();
        let mut s: std::collections::HashMap<String, i32> = std::collections::HashMap::new();
        for (i, name) in ["x", "y", "x", "longer_name", "y", "z"].iter().enumerate() {
            assert_eq!(m.insert(name.to_string(), i as i32), s.insert(name.to_string(), i as i32));
        }
        assert_eq!(m.iter().count(), s.len());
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
        assert_eq!(m.iter().count(), 0);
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
