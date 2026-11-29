use linked_list_allocator::LockedHeap;

#[global_allocator]
static ALLOC: LockedHeap = LockedHeap::empty();

pub unsafe fn init(start: *mut u8, size: usize) {
    unsafe { ALLOC.lock().init(start, size) };
}

/// (used, total) bytes of the kernel heap.
pub fn stats() -> (usize, usize) {
    x86_64::instructions::interrupts::without_interrupts(|| { let h = ALLOC.lock(); (h.used(), h.size()) })
}
