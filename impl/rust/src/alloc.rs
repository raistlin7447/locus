//! A small-object allocator for the VM's many short-lived values (`Some(x)`, Pairs, short Lists).
//!
//! The Windows process heap takes about 50 ns to allocate and free a small block, and a Locus program
//! makes millions (AoC day 4 part 2 builds half a million `Some`s). Here each thread keeps a free list
//! per 16-byte size class up to 256 bytes and carves new blocks from 256 KB chunks: an allocation or a
//! free is a few instructions on a thread-local list. Freed blocks are reused, never returned to the
//! system, which suits a process that runs one program and exits. A block freed on another thread
//! joins that thread's list, which is still sound: chunks live for the whole process.
//!
//! Blocks up to 4 MB (a List of a puzzle's lines, a row of a grid) come from the system rounded up to
//! a size class, four per power of two, and a freed one is kept on its class's list while the kept
//! blocks total at most 32 MB. The process heap decommits a large freed block, so without this every
//! List of a few thousand elements page-faults its memory back in when it is built again. Larger
//! blocks go to the system allocator as they are.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;

const GRAIN: usize = 16;
const CLASSES: usize = 16;
const MAX_SMALL: usize = GRAIN * CLASSES;
const CHUNK: usize = 256 * 1024;
/// The largest block that is rounded to a size class and kept when freed.
const MAX_MID: usize = 4 << 20;
/// Size classes from MAX_SMALL to MAX_MID: four per power of two from 2^8 to 2^22.
const MID_CLASSES: usize = 4 * (22 - 8);
/// The most bytes kept in freed mid-size blocks.
const MAX_KEPT: usize = 32 << 20;

struct Cache {
    free: [*mut u8; CLASSES],
    bump: *mut u8,
    end: *mut u8,
    mid: [*mut u8; MID_CLASSES],
    kept: usize,
}

thread_local! {
    // No destructor, so the cache can be used for as long as the thread runs.
    static CACHE: UnsafeCell<Cache> = const {
        UnsafeCell::new(Cache {
            free: [null_mut(); CLASSES],
            bump: null_mut(),
            end: null_mut(),
            mid: [null_mut(); MID_CLASSES],
            kept: 0,
        })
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

#[inline]
fn mid(size: usize, align: usize) -> bool {
    size > MAX_SMALL && size <= MAX_MID && align <= GRAIN
}

/// The mid-size class of size (MAX_SMALL < size <= MAX_MID) and that class's block size.
#[inline]
fn mid_class(size: usize) -> (usize, usize) {
    let s = size - 1;
    let k = (usize::BITS - 1 - s.leading_zeros()) as usize; // 2^k <= s < 2^(k+1), k >= 8
    let q = (s >> (k - 2)) & 3;
    ((k - 8) * 4 + q, (1 << k) + ((q + 1) << (k - 2)))
}

unsafe impl GlobalAlloc for Small {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !small(l.size(), l.align()) {
            if mid(l.size(), l.align()) {
                return unsafe { alloc_mid(l.size()) };
            }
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
            if mid(l.size(), l.align()) {
                return unsafe { dealloc_mid(p, l.size()) };
            }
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
        let a = l.align();
        let (was, is) = (small(l.size(), a), small(new_size, a));
        let (was_mid, is_mid) = (mid(l.size(), a), mid(new_size, a));
        if !was && !is && !was_mid && !is_mid {
            return unsafe { System.realloc(p, l, new_size) };
        }
        if was && is && class(l.size()) == class(new_size) {
            return p;
        }
        if was_mid && is_mid && mid_class(l.size()).0 == mid_class(new_size).0 {
            return p;
        }
        // SAFETY: the caller guarantees new_size is a valid size for l's alignment.
        let nl = unsafe { Layout::from_size_align_unchecked(new_size, a) };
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

/// A block of size's mid-size class: a kept one, or a new one from the system.
unsafe fn alloc_mid(size: usize) -> *mut u8 {
    let (c, sz) = mid_class(size);
    let p = CACHE.with(|cache| {
        // SAFETY: the cache is this thread's own.
        let cache = unsafe { &mut *cache.get() };
        let p = cache.mid[c];
        if !p.is_null() {
            cache.mid[c] = unsafe { *(p as *mut *mut u8) };
            cache.kept -= sz;
        }
        p
    });
    if !p.is_null() {
        return p;
    }
    // SAFETY: sz is a nonzero multiple of GRAIN.
    unsafe { System.alloc(Layout::from_size_align_unchecked(sz, GRAIN)) }
}

/// Frees p, a block of size's mid-size class: kept for reuse while the kept blocks fit MAX_KEPT.
unsafe fn dealloc_mid(p: *mut u8, size: usize) {
    let (c, sz) = mid_class(size);
    let kept = CACHE.with(|cache| {
        // SAFETY: the cache is this thread's own; p is a block of class c, now unused.
        let cache = unsafe { &mut *cache.get() };
        if cache.kept + sz > MAX_KEPT {
            return false;
        }
        unsafe { *(p as *mut *mut u8) = cache.mid[c] };
        cache.mid[c] = p;
        cache.kept += sz;
        true
    });
    if !kept {
        // SAFETY: alloc_mid took p from the system with this layout.
        unsafe { System.dealloc(p, Layout::from_size_align_unchecked(sz, GRAIN)) }
    }
}
