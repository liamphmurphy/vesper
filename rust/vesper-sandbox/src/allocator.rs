use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Exit code emitted by [`CappedAllocator`] when a script exceeds its heap limit.
/// The parent Go process maps this exit code to `codemode.StatusLimitExceeded`.
pub const OOM_EXIT_CODE: i32 = 42;

/// Global counting allocator backed by the system allocator.
///
/// While `limit_bytes` is `0`, allocations are tracked without a hard ceiling
/// (used during startup before the sandbox records its baseline). Once
/// [`arm_memory_limit`] is called, any allocation that would push live bytes
/// past `limit_bytes` terminates the sandbox child immediately via `libc::_exit`
/// (async-signal-safe, zero allocations) so the parent Go daemon is never
/// threatened by runaway script allocations.
pub struct CappedAllocator {
    allocated: AtomicUsize,
    limit: AtomicUsize,
}

impl CappedAllocator {
    pub const fn new() -> Self {
        Self {
            allocated: AtomicUsize::new(0),
            limit: AtomicUsize::new(0),
        }
    }

    /// Arms the hard ceiling at `current_bytes + budget_bytes`.
    pub fn arm_budget(&self, budget_bytes: usize) {
        if budget_bytes == 0 {
            return;
        }
        let baseline = self.allocated.load(Ordering::Relaxed);
        let ceiling = baseline.saturating_add(budget_bytes);
        self.limit.store(ceiling, Ordering::Release);
    }

    #[inline]
    fn check_and_add(&self, delta: usize) {
        let prev = self.allocated.fetch_add(delta, Ordering::Relaxed);
        let limit = self.limit.load(Ordering::Acquire);
        if limit != 0 && prev.saturating_add(delta) > limit {
            // SAFETY: `_exit` performs no heap allocations or stdio locking.
            unsafe {
                libc::_exit(OOM_EXIT_CODE);
            }
        }
    }

    #[inline]
    fn sub(&self, delta: usize) {
        self.allocated.fetch_sub(delta, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for CappedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.check_and_add(layout.size());
        let ptr = unsafe { System.alloc(layout) };
        if ptr.is_null() {
            self.sub(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        self.check_and_add(layout.size());
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if ptr.is_null() {
            self.sub(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        self.sub(layout.size());
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let old_size = layout.size();
        if new_size > old_size {
            self.check_and_add(new_size - old_size);
        }
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if new_ptr.is_null() {
            if new_size > old_size {
                self.sub(new_size - old_size);
            }
        } else if new_size < old_size {
            self.sub(old_size - new_size);
        }
        new_ptr
    }
}
