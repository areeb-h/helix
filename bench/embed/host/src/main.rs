//! `embed-bench`: a host that runs one Helix app through `helix::embed` and measures it, as a
//! phone shell would run it. Every measurement is one JSON object per line on stdout; `run.py`
//! reads them. See bench/embed/README.md.

#![forbid(unsafe_code)]

#[cfg(feature = "host-mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[path = "bench.rs"]
mod bench;
#[path = "common.rs"]
mod common;

fn main() {
    bench::run();
}
