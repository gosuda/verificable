//! A function that never stops allocating must end as a failure and not take
//! all memory of the computer. Miri has its own allocator, which finds more
//! mistakes than this one, and only repeats inputs that passed with it.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

/// A buffer with a length of `u32::MAX` bytes still fits.
const MOST: u64 = (4 << 30) + (64 << 20);
static USED: AtomicU64 = AtomicU64::new(0);

/// Refuses a request as if the computer had no more memory.
struct Limited;

fn take(size: usize, allocate: impl FnOnce() -> *mut u8) -> *mut u8 {
    let size = size as u64;
    if USED.fetch_add(size, Relaxed).saturating_add(size) > MOST {
        USED.fetch_sub(size, Relaxed);
        return std::ptr::null_mut();
    }
    let place = allocate();
    if place.is_null() {
        USED.fetch_sub(size, Relaxed);
    }
    place
}

unsafe impl GlobalAlloc for Limited {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        take(layout.size(), || unsafe { System.alloc(layout) })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        take(layout.size(), || unsafe { System.alloc_zeroed(layout) })
    }

    unsafe fn dealloc(&self, place: *mut u8, layout: Layout) {
        unsafe { System.dealloc(place, layout) };
        USED.fetch_sub(layout.size() as u64, Relaxed);
    }

    unsafe fn realloc(&self, place: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let more = size.saturating_sub(layout.size());
        let moved = take(more, || unsafe { System.realloc(place, layout, size) });
        if !moved.is_null() {
            USED.fetch_sub(layout.size().saturating_sub(size) as u64, Relaxed);
        }
        moved
    }
}

#[cfg(not(miri))]
#[global_allocator]
static ALLOCATOR: Limited = Limited;
