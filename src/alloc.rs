//! The global allocator for a process that runs Helix: mimalloc, called the way std's `System`
//! calls malloc. The `helix` executable installs it, and so does a host that links the library
//! (`#[global_allocator] static A: helix::Allocator = helix::Allocator;`), so a phone runs the
//! allocator the benchmarks measure.
//!
//! Why not `mimalloc::MiMalloc`: it sends every allocation, of any alignment, to
//! `mi_malloc_aligned`. In mimalloc v3 that call's fast path needs a free block in the size
//! class's current page; when there is none, it allocates a block of the next size up
//! (`size + align - 1`) unless the block size is a power of two, and never collects the blocks
//! the page got back, so every later allocation of that size misses again, until something
//! calls the plain path for it. An ordinary `String` or `Vec` paid that: on a loop that makes
//! and drops objects of 24 to 96 bytes, an eighth of the allocations took the slow path and the
//! allocator cost 39% more than through `mi_malloc`, and how many size classes were in that
//! state at an event depended on what the process had allocated before it, so the same event
//! measured two ways (the arm64 gallery's tab switch, ADR 0079).
//!
//! The rule is `System`'s: an alignment of at most 16 that is no larger than the size is what a
//! plain allocation already gives. In mimalloc v3, `MI_MAX_ALIGN_SIZE` is 16 on every target
//! (`sizeof(max_align_t)`), and the size bins are rounded so that every block of at least 16
//! bytes is 16-aligned and every smaller one is aligned to the largest power of two not above
//! its size, on 64-bit (`MI_ALIGN2W`: bins of 8, 16, 32, 48, ...) and 32-bit targets
//! (`MI_ALIGN4W`: 4, 8, 16, 32, ...) alike: `page-queue.c`, `mi_bin`. Anything else goes to the
//! aligned calls.

use std::alloc::{GlobalAlloc, Layout};
use std::ffi::c_void;

use libmimalloc_sys as mi;

/// The largest alignment a plain `mi_malloc` of at least that many bytes always has.
const PLAIN_ALIGN: usize = 16;

/// Whether a plain allocation of `size` bytes is aligned to `align`.
#[inline(always)]
fn plain(size: usize, align: usize) -> bool {
    align <= PLAIN_ALIGN && align <= size
}

/// The aligned calls, out of the way of the plain path: most layouts are plain, and a call
/// site whose layout is known folds the branch away, so each site inlines one plain call.
#[cold]
#[inline(never)]
fn aligned(size: usize, align: usize, zero: bool) -> *mut u8 {
    if zero {
        // SAFETY: an alignment from a `Layout` is a non-zero power of two, which is what
        // `mi_zalloc_aligned` requires; it returns null or a zeroed block aligned to it.
        unsafe { mi::mi_zalloc_aligned(size, align).cast() }
    } else {
        // SAFETY: as above, for `mi_malloc_aligned`.
        unsafe { mi::mi_malloc_aligned(size, align).cast() }
    }
}

/// `realloc` to a layout the plain call does not align.
#[cold]
#[inline(never)]
fn realloc_aligned(ptr: *mut u8, new_size: usize, align: usize) -> *mut u8 {
    // SAFETY: `ptr` is a live block from this allocator (`GlobalAlloc::realloc`'s contract,
    // passed on by its only caller); `mi_realloc_aligned` takes a block from any mimalloc call,
    // keeps its contents up to the smaller size, aligns the new block, and leaves the old one
    // as it was when it returns null.
    unsafe { mi::mi_realloc_aligned(ptr.cast::<c_void>(), new_size, align).cast() }
}

/// mimalloc as the global allocator (see the module's notes).
pub struct Allocator;

// SAFETY: every method returns memory from mimalloc that is valid for the layout it was asked
// for (the plain calls only where their blocks are aligned to it, `plain`), or null when
// mimalloc has none; `dealloc` and `realloc` receive only pointers this allocator returned,
// which mimalloc frees and resizes whichever call made them.
unsafe impl GlobalAlloc for Allocator {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if plain(layout.size(), layout.align()) {
            // SAFETY: `mi_malloc` takes any size and returns null or a block of at least that
            // many bytes, aligned to `layout.align()` because `plain` holds.
            unsafe { mi::mi_malloc(layout.size()).cast() }
        } else {
            aligned(layout.size(), layout.align(), false)
        }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if plain(layout.size(), layout.align()) {
            // SAFETY: as `mi_malloc` in `alloc`, and the block is zeroed.
            unsafe { mi::mi_zalloc(layout.size()).cast() }
        } else {
            aligned(layout.size(), layout.align(), true)
        }
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        // SAFETY: the caller passes a pointer this allocator returned and has not freed; every
        // mimalloc block is freed by `mi_free`, an aligned one included.
        unsafe { mi::mi_free(ptr.cast::<c_void>()) }
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if plain(new_size, layout.align()) {
            // SAFETY: `ptr` is a live block from this allocator (the caller's contract); the
            // new block, if any, holds the old contents up to the smaller size and is aligned
            // to `layout.align()` because `plain` holds for the new size; on null the old block
            // is left as it was.
            unsafe { mi::mi_realloc(ptr.cast::<c_void>(), new_size).cast() }
        } else {
            realloc_aligned(ptr, new_size, layout.align())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every alignment up to 4096, at sizes around each boundary: the pointer is aligned, a
    /// zeroed block is zero, and a resize keeps the contents and the alignment, across the
    /// plain rule in both directions.
    #[test]
    fn aligned_zeroed_and_resized() {
        let a = Allocator;
        let mut align: usize = 1;
        while align <= 4096 {
            let mut sizes = vec![1, 2, 3, 7, 8, 9, 15, 16, 17, 24, 31, 32, 33, 48, 64, 100, 1000, 4096, 70_000];
            sizes.extend([align.saturating_sub(1), align, align + 1, 2 * align, 3 * align + 5]);
            for &size in sizes.iter().filter(|&&s| s > 0) {
                let layout = Layout::from_size_align(size, align).unwrap();
                // SAFETY: the layout has a non-zero size; each block is used within its size
                // and freed once, with the layout it was made with.
                unsafe {
                    let p = a.alloc(layout);
                    assert!(!p.is_null());
                    assert_eq!(p as usize % align, 0, "alloc {size} bytes at {align}");
                    for i in 0..size {
                        *p.add(i) = (i % 251) as u8;
                    }
                    // Smaller and larger, across `plain` both ways (a size below the alignment
                    // takes the aligned path, one at or above it may not).
                    let mut cur = size;
                    let mut q = p;
                    for new in [size / 2 + 1, align.max(1), size * 3 + 17, 1] {
                        q = a.realloc(q, Layout::from_size_align(cur, align).unwrap(), new);
                        assert!(!q.is_null());
                        assert_eq!(q as usize % align, 0, "realloc {cur} -> {new} at {align}");
                        for i in 0..cur.min(new) {
                            assert_eq!(*q.add(i), (i % 251) as u8, "realloc {cur} -> {new} at {align}: byte {i}");
                        }
                        for i in cur.min(new)..new {
                            *q.add(i) = (i % 251) as u8;
                        }
                        cur = new;
                    }
                    a.dealloc(q, Layout::from_size_align(cur, align).unwrap());

                    let z = a.alloc_zeroed(layout);
                    assert!(!z.is_null());
                    assert_eq!(z as usize % align, 0, "alloc_zeroed {size} bytes at {align}");
                    assert!((0..size).all(|i| *z.add(i) == 0), "alloc_zeroed {size} at {align} is not zero");
                    a.dealloc(z, layout);
                }
            }
            align *= 2;
        }
    }

    /// Blocks made on one thread and freed on another, of plain and aligned layouts, while every
    /// thread keeps allocating: what a host does with a frame the runtime's thread made.
    #[test]
    fn freed_on_other_threads() {
        use std::sync::mpsc::channel;
        const THREADS: usize = 4;
        const ROUNDS: usize = 20_000;
        let (txs, rxs): (Vec<_>, Vec<_>) = (0..THREADS).map(|_| channel::<(usize, usize, usize)>()).unzip();
        let handles: Vec<_> = rxs
            .into_iter()
            .enumerate()
            .map(|(t, rx)| {
                let next = txs[(t + 1) % THREADS].clone();
                std::thread::spawn(move || {
                    let a = Allocator;
                    let mut kept = Vec::new();
                    for r in 0..ROUNDS {
                        let size = 1 + (r * 7 + t * 13) % 300;
                        let align = 1 << ((r + t) % 8);
                        let layout = Layout::from_size_align(size, align).unwrap();
                        // SAFETY: a non-zero size; the block is filled within it and handed on
                        // whole, to be checked and freed exactly once by the next thread.
                        let p = unsafe { a.alloc(layout) };
                        assert!(!p.is_null() && p as usize % align == 0);
                        // SAFETY: as above.
                        unsafe { std::ptr::write_bytes(p, (t + 1) as u8, size) };
                        if r % 3 == 0 {
                            kept.push((p as usize, size, align));
                        } else {
                            next.send((p as usize, size, align)).unwrap();
                        }
                        while let Ok((q, size, align)) = rx.try_recv() {
                            let q = q as *mut u8;
                            let from = if t == 0 { THREADS } else { t } as u8;
                            // SAFETY: the previous thread made this block with this layout,
                            // filled it, and gave it up when it sent it.
                            unsafe {
                                assert!((0..size).all(|i| *q.add(i) == from));
                                a.dealloc(q, Layout::from_size_align(size, align).unwrap());
                            }
                        }
                    }
                    for (q, size, align) in kept {
                        // SAFETY: this thread's own block, freed once, with its layout.
                        unsafe { a.dealloc(q as *mut u8, Layout::from_size_align(size, align).unwrap()) };
                    }
                    rx
                })
            })
            .collect();
        drop(txs);
        let a = Allocator;
        // Every thread first, since each sends to the next until it stops.
        let rxs: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        for (t, rx) in rxs.into_iter().enumerate() {
            // What arrived after the thread stopped looking: freed here, on yet another thread.
            for (q, size, align) in rx.try_iter() {
                let from = if t == 0 { THREADS } else { t } as u8;
                let q = q as *mut u8;
                // SAFETY: as in the loop above.
                unsafe {
                    assert!((0..size).all(|i| *q.add(i) == from));
                    a.dealloc(q, Layout::from_size_align(size, align).unwrap());
                }
            }
        }
    }
}
