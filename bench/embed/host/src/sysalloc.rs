//! `embed-bench-sysalloc`: `embed-bench` on the system allocator, for DHAT (valgrind sees only
//! malloc and free, not mimalloc's own pages).

#![forbid(unsafe_code)]

#[path = "bench.rs"]
mod bench;
#[path = "common.rs"]
mod common;

fn main() {
    bench::run();
}
