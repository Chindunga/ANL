//! Prints where its regions landed: code, data, stack, grown heap, mapping area and clock page.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
static mut DATA: u64 = 1;
fn main() -> i32 {
    let local = 0u64;
    let heap = mem_grow(1).map(|p| p as u64).unwrap_or(0);
    let map = mmap_anon(4096, true, false).map(|p| p as u64).unwrap_or(0);
    let clock = syscall(sysabi::SYS_GETID, sysabi::ID_TIME_PAGE, 0);
    Line::new().s("aslrkid: code ").hex(main as *const () as u64).s(" data ").hex(core::ptr::addr_of!(DATA) as u64)
        .s(" stack ").hex(core::hint::black_box(&local) as *const u64 as u64).s(" heap ").hex(heap).s(" mmap ").hex(map)
        .s(" clock ").hex(clock).say();
    0
}
