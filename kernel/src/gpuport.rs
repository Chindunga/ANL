//! The GPU's port: what the display driver lends to the GPU workers (`gpud`; `abi/gpubox.rs`, docs/AGX.md).
//!
//! The driver of a device that takes Vulkan calls offers DMA memory for messages and says where in the device's memory the
//! window is that both sides see. The kernel checks that against the device it granted, and gives each worker one slot of
//! both, for as long as that lives. It passes on wake-ups, and nothing else: it knows of no message.
use crate::owned::Block;
use crate::proc::{self, sysabi::Errno};
use crate::{drivers::mmio, serial, shm};
use alloc::format;
use alloc::sync::Arc;
use core::mem::{offset_of, size_of};

#[path = "../../abi/gpubox.rs"]
#[allow(dead_code)]
pub mod gpubox;
use gpubox::{Row, SLOTS, SLOT_BYTES, WINDOW_BYTES};

pub const GPU_UID: u32 = 914;
/// What a worker maps of it.
pub const MAPS: u64 = SLOT_BYTES as u64 + WINDOW_BYTES;

/// A slot: the worker that has it (0: none), the driver it is of, and the objects through which it maps its box and its window. They are kept after
/// it has ended, until nobody has them mapped any more.
#[derive(Clone, Copy)]
struct Slot { worker: u32, of: u32, boxed: u32, window: u32 }
const FREE: Slot = Slot { worker: 0, of: 0, boxed: 0, window: 0 };
/// The lock rule: a leaf (docs/KERNEL-INVARIANTS.md §1), taken with interrupts off, as system calls take it under the scheduler
/// lock. Only the kernel task changes it.
struct Port { driver: u32, block: Option<Arc<Block>>, window: u64, on: bool, slots: [Slot; SLOTS], last: u32 }
static PORT: crate::klock::Mutex<Port> = crate::klock::Mutex::new(Port { driver: 0, block: None, window: 0, on: false, slots: [FREE; SLOTS], last: 0 });
fn with<R>(f: impl FnOnce(&mut Port) -> R) -> R { x86_64::instructions::interrupts::without_interrupts(|| f(&mut PORT.lock())) }

const WANTED: usize = offset_of!(Row, wanted);
const HELD: usize = offset_of!(Row, held);
fn row(block: &Block, i: usize) -> u64 { block.at() + (i * size_of::<Row>()) as u64 }

/// The display driver `pid` takes Vulkan calls: `block` is for the messages, `window` where its device's window begins. The
/// caller has checked that it is the device's, and that all slots fit into it.
pub fn offer(pid: u32, block: Arc<Block>, window: u64) -> bool {
    if block.size() < gpubox::BYTES || window % 4096 != 0 { return false; }
    let same = with(|p| p.driver == pid && p.block.as_ref().is_some_and(|b| Arc::ptr_eq(b, &block)));
    // A new driver knows of no worker, and the device it has is a new one.
    if !same { mmio::clear(block.at(), gpubox::TABLE_BYTES); }
    let old = with(|p| { (p.driver, p.window, p.on) = (pid, window, true); p.block.replace(block) });
    drop(old);
    true
}
/// It takes none any more, or none for now.
pub fn withdraw(pid: u32) { with(|p| if p.driver == pid { p.on = false; }) }

/// A slot for a worker that is about to start: the numbers of its box and its window; (0, 0) if there is none to be had.
pub fn claim(worker: u32) -> (u32, u32) {
    tidy();
    let (driver, block, window, on, slots) = with(|p| (p.driver, p.block.clone(), p.window, p.on, p.slots));
    let Some(block) = block.filter(|_| on && proc::alive(driver)) else { return (0, 0) };
    let free = |i: &usize| {
        let s = slots[*i];
        s.worker == 0 && !shm::there(s.boxed) && !shm::there(s.window) && mmio::rd32(row(&block, *i), WANTED) == 0 && mmio::rd32(row(&block, *i), HELD) == 0
    };
    let Some(i) = (0..SLOTS).find(free) else { return (0, 0) };
    let at = gpubox::slot_at(i);
    // Nothing of what the last one said is left for this one.
    mmio::clear(block.at() + at as u64, SLOT_BYTES);
    let boxed = shm::lend_to(shm::Lent::Block(block.clone(), at, SLOT_BYTES / 4096), GPU_UID, worker);
    let window = shm::lend_to(shm::Lent::Device(window + i as u64 * WINDOW_BYTES, (WINDOW_BYTES / 4096) as usize), GPU_UID, worker);
    let (Some(boxed), Some(window)) = (boxed, window) else { for id in [boxed, window].into_iter().flatten() { shm::detach(id); } return (0, 0) };
    let nr = with(|p| { p.last = p.last.wrapping_add(1).max(1); p.slots[i] = Slot { worker, of: driver, boxed, window }; p.last });
    mmio::wr32(row(&block, i), WANTED, nr);
    (boxed, window)
}

/// Takes back the slots of workers that have ended.
pub fn tidy() {
    let (driver, slots) = with(|p| (p.driver, p.slots));
    for (i, s) in slots.iter().enumerate().filter(|(_, s)| s.worker != 0 && !proc::alive(s.worker)) {
        let block = with(|p| { p.slots[i].worker = 0; p.block.clone() });
        shm::detach(s.boxed);
        shm::detach(s.window);
        if let Some(b) = block { mmio::wr32(row(&b, i), WANTED, 0); }
        proc::nudge(driver);
        if crate::TEST_SERIAL { serial::write_line(&format!("gpu: slot {} is given back (pid {} ended)", i, s.worker)); }
    }
    if driver != 0 && !proc::alive(driver) {
        let old = with(|p| { p.driver = 0; p.on = false; p.block.take() });
        drop(old);
    }
}

/// `gpu_kick()` from the process `pid`: the driver to wake. Under the scheduler lock.
pub fn driver_of(pid: u32) -> Result<u32, Errno> {
    with(|p| match p.slots.iter().find(|s| s.worker == pid && pid != 0) { None => Err(Errno::Perm), Some(s) if p.driver == 0 || s.of != p.driver => Err(Errno::Srch), Some(s) => Ok(s.of) })
}
/// The driver `pid` has done something in slot `i`: the worker to wake. Under the scheduler lock.
pub fn worker_at(pid: u32, i: u64) -> Option<u32> {
    with(|p| if p.driver == pid && pid != 0 { p.slots.get(usize::try_from(i).ok()?).filter(|s| s.of == pid).map(|s| s.worker).filter(|w| *w != 0) } else { None })
}

/// For `services`: how many slots are in use; None if the device takes no Vulkan calls.
pub fn summary() -> Option<(usize, usize)> { with(|p| p.on.then(|| (p.slots.iter().filter(|s| s.worker != 0).count(), SLOTS))) }
