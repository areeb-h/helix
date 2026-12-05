//! The key of std's front-end images (src/stdimage/front.rs, ADR 0089): a hash of every source
//! Helix is compiled from (`src/` and `std/`, and `Cargo.toml`, which says which features
//! and dependencies there are). An image is made by running Helix's own check, fold and
//! compile over std, so any change to any of them may change it; an image whose key is not
//! this build's is never read (the front end runs from source, as it always could), and the
//! test that makes the images fails until they are made again. So an image left behind by
//! an edit cannot be used, which is what a hash of the sources is for: it reads files and
//! compiles nothing.
//!
//! The images themselves are not hashed: a front-end image (`src/stdimage/*.front`) holds
//! the key it was made under, and the parse images and deflated texts (`*.img`, `*.z`) are
//! made from the hashed sources by the same tests, each held to them by a key of its own
//! (src/stdimage.rs), so they change only when something hashed did.

use std::path::{Path, PathBuf};

fn main() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "std"] {
        collect(&root.join(dir), &mut files);
        println!("cargo:rerun-if-changed={dir}");
    }
    println!("cargo:rerun-if-changed=Cargo.toml");
    files.push(root.join("Cargo.toml"));
    // By path relative to the root, `/`-separated, so the key is the same wherever the tree
    // is checked out and on every host.
    let mut named: Vec<(String, PathBuf)> = files
        .into_iter()
        .filter(|p| p.extension().is_none_or(|e| !matches!(e.to_str(), Some("front" | "img" | "z"))))
        .map(|p| {
            let rel = p.strip_prefix(&root).expect("under the root");
            (rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"), p)
        })
        .collect();
    named.sort();
    let mut h = Fnv::default();
    for (name, path) in &named {
        let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        h.write(name.as_bytes());
        h.write(&(bytes.len() as u64).to_le_bytes());
        h.write(&bytes);
    }
    println!("cargo:rustc-env=HELIX_FRONT_KEY={:016x}", h.0);
}

/// Every file under `dir`.
fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|e| e.expect("a directory entry").path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// FNV-1a, 64-bit: a guard against an image left behind by an edit, not against an
/// adversary (the images and the key are both compiled in).
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}
