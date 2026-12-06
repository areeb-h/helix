//! Helix — a modern scientific programming language, as a library.
//!
//! This crate's library target owns the language and its runtime: the lexer, parser, type
//! checker and fold, the three engines (tree-walker, bytecode VM, JIT), the standard library
//! and `std.ui`, the DataFrame backends, the module loader and package manager, the
//! capability gate and the black box. The `helix` executable (`src/main.rs`) is a client of
//! it (ADR 0069 D2): it owns the process — the global allocator, the panic hook, the SIGPIPE
//! disposition, the size of rayon's pool — and the command line, and calls the commands here.
//!
//! # The public surface
//!
//! [`embed`] is the library's API: how a host — a native shell on Android or iOS, or any Rust
//! program — runs one Helix app in its own process, with frames out and events in, the
//! authority it grants and nothing else, and the black box (ADR 0069 D3, D4, D6, D7). Its
//! guide is `docs/embedding.md`.
//!
//! `cli` is public too, and hidden from the documentation: the commands of the `helix`
//! command line, each a function of the arguments `helix` was given that returns the process's
//! exit code. It is public because the executable is another crate, and for no other reason: it
//! is not an API, it may change in any release, and **a host must never call it** — least of
//! all `cli::enter`, which makes the process the command line, whose environment is read as
//! authority and code, and in which no embedded app can start.
//!
//! Every other module is private to the crate (a `mod` at the crate root is `pub(crate)`),
//! so the interpreter's internals are not a contract, and no signature of [`embed`] names one.
//!
//! A library sets nothing process-wide that a host chooses for itself: no global allocator
//! (it offers one, [`Allocator`] with the `mimalloc` feature, which the executable installs
//! and a host may), no panic hook, no signal
//! disposition, no thread-pool size. Nor does it read the process it runs in: its environment,
//! its executable's path and its arguments reach Helix only when the executable hands them over
//! with `cli::enter`, so a host's are never read as authority, as code or as a place to write
//! (ADR 0069 D4, `src/launch.rs`).

#[doc(hidden)]
pub mod cli;
mod align;
mod ast;
mod autodiff;
mod backend;
mod bed;
#[cfg(feature = "bio")]
mod bio;
/// The engine-less twin (ADR 0032): same names, same signatures, the clean
/// "rebuild with --features bio" error. The registry, checker, and describe
/// never notice the difference.
#[cfg(not(feature = "bio"))]
mod bio {
    use crate::error::HelixError;
    use crate::value::Value;

    pub fn read_fasta(_path: &str, line: usize, col: usize) -> Result<Value, HelixError> {
        Err(crate::bioio::no_bio(line, col))
    }

    pub fn read_fastq(_path: &str, line: usize, col: usize) -> Result<Value, HelixError> {
        Err(crate::bioio::no_bio(line, col))
    }
}
mod bioio;
mod bundle;
mod bytecode;
mod capability;
mod chart;
mod dataframe;
mod docs;
mod effects;
mod fold;
mod predicate;
mod visit;
mod doctest;
mod error;
mod filelock;
mod fmt;
mod framefmt;
#[cfg(feature = "bio")]
mod gff;
#[cfg(not(feature = "bio"))]
mod gff {
    use crate::backend::Df;
    use crate::error::HelixError;

    pub fn read_gff(_path: &str, line: usize, col: usize) -> Result<Df, HelixError> {
        Err(crate::bioio::no_bio(line, col))
    }
}
mod hbc;
#[cfg_attr(not(feature = "http"), allow(dead_code))]
mod cookiejar;
mod http;
mod interp;
mod jit;
mod apisearch;
mod syntaxdocs;
mod envdocs;
mod regexes;
mod climain;
mod subprocess;
mod db;
mod deep;
mod pg;
mod jitexplain;
mod launch;
mod json;
mod lattice;
mod lexer;
mod localnet;
mod tape;
mod appbuild;
mod emit_rust;
mod markup;
mod ufcs;
mod managed;
mod module;
mod msglint;
mod namespace;
mod net;
mod parser;
mod pathshow;
mod pkg;
mod python;
mod registry;
mod render;
mod report;
mod rng;
#[cfg(feature = "bio")]
mod sam;
#[cfg(not(feature = "bio"))]
mod sam {
    use crate::backend::Df;
    use crate::error::HelixError;

    pub fn read_sam(_path: &str, line: usize, col: usize) -> Result<Df, HelixError> {
        Err(crate::bioio::no_bio(line, col))
    }

    pub fn read_bam(_path: &str, line: usize, col: usize) -> Result<Df, HelixError> {
        Err(crate::bioio::no_bio(line, col))
    }

    pub fn read_bam_region(
        _path: &str,
        _region: &str,
        line: usize,
        col: usize,
    ) -> Result<Df, HelixError> {
        Err(crate::bioio::no_bio(line, col))
    }
}
mod serve;
mod shadow;
mod simd;
mod stats;
mod view;
mod uidocs;
mod style;
mod style_palette;
mod devwatch;
mod desktop;
pub mod embed;
#[cfg(feature = "mimalloc")]
mod alloc;
#[cfg(feature = "mimalloc")]
pub use alloc::Allocator;
mod stdimage;
mod strfmt;
mod suggest;
mod symbol;
mod tensor;
mod token;
mod types;
mod value;
#[cfg(feature = "bio")]
mod vcf;
#[cfg(not(feature = "bio"))]
mod vcf {
    use crate::backend::Df;
    use crate::error::HelixError;

    pub fn read_vcf(_path: &str, line: usize, col: usize) -> Result<Df, HelixError> {
        Err(crate::bioio::no_bio(line, col))
    }

    pub fn read_bcf(_path: &str, line: usize, col: usize) -> Result<Df, HelixError> {
        Err(crate::bioio::no_bio(line, col))
    }

    pub fn read_vcf_region(
        _path: &str,
        _region: &str,
        line: usize,
        col: usize,
    ) -> Result<Df, HelixError> {
        Err(crate::bioio::no_bio(line, col))
    }
}
mod vm;
mod writers;
mod run;
