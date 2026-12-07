//! A small-object allocator for the VM's many short-lived values (`Some(x)`, Pairs, short Lists).
//!
//! The Windows process heap takes about 50 ns to allocate and free a small block, and a Locus program
//! makes millions (AoC day 4 part 2 builds half a million `Some`s). Here each thread keeps a free list
//! per 16-byte size class up to 256 bytes and carves new blocks from 256 KB chunks: an allocation or a
//! free is a few instructions on a thread-local list. Freed blocks are reused, never returned to the
//! system, which suits a process that runs one program and exits. Larger blocks go to the system
//! allocator. A block freed on another thread joins that thread's list, which is still sound: chunks
//! live for the whole process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;

const GRAIN: usize = 16;
const CLASSES: usize = 16;
const MAX_SMALL: usize = GRAIN * CLASSES;
const CHUNK: usize = 256 * 1024;

struct Cache {
    free: [*mut u8; CLASSES],
    bump: *mut u8,
    end: *mut u8,
}

thread_local! {
    // No destructor, so the cache can be used for as long as the thread runs.
    static CACHE: UnsafeCell<Cache> = const {
        UnsafeCell::new(Cache { free: [null_mut(); CLASSES], bump: null_mut(), end: null_mut() })
    };
}

pub struct Small;

#[inline]
fn small(size: usize, align: usize) -> bool {
    size <= MAX_SMALL && align <= GRAIN
}

#[inline]
fn class(size: usize) -> usize {
    (size.max(1) - 1) / GRAIN
}

unsafe impl GlobalAlloc for Small {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !small(l.size(), l.align()) {
            return unsafe { System.alloc(l) };
        }
        let c = class(l.size());
        CACHE.with(|cache| {
            // SAFETY: the cache is this thread's own, and nothing here re-enters the allocator except
            // System.alloc, which does not touch it.
            let cache = unsafe { &mut *cache.get() };
            let p = cache.free[c];
            if !p.is_null() {
                cache.free[c] = unsafe { *(p as *mut *mut u8) };
                return p;
            }
            let sz = (c + 1) * GRAIN;
            if cache.bump.is_null() || (cache.end as usize - cache.bump as usize) < sz {
                let chunk = unsafe { System.alloc(Layout::from_size_align_unchecked(CHUNK, GRAIN)) };
                if chunk.is_null() {
                    return chunk;
                }
                cache.bump = chunk;
                cache.end = unsafe { chunk.add(CHUNK) };
            }
            let p = cache.bump;
            cache.bump = unsafe { p.add(sz) };
            p
        })
    }

    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if !small(l.size(), l.align()) {
            return unsafe { System.dealloc(p, l) };
        }
        let c = class(l.size());
        CACHE.with(|cache| {
            // SAFETY: as in alloc; p is a block of this size class, now unused.
            let cache = unsafe { &mut *cache.get() };
            unsafe { *(p as *mut *mut u8) = cache.free[c] };
            cache.free[c] = p;
        })
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
        let (was, is) = (small(l.size(), l.align()), small(new_size, l.align()));
        if !was && !is {
            return unsafe { System.realloc(p, l, new_size) };
        }
        if was && is && class(l.size()) == class(new_size) {
            return p;
        }
        // SAFETY: the caller guarantees new_size is a valid size for l's alignment.
        let nl = unsafe { Layout::from_size_align_unchecked(new_size, l.align()) };
        let np = unsafe { self.alloc(nl) };
        if !np.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(p, np, l.size().min(new_size));
                self.dealloc(p, l);
            }
        }
        np
    }
}
