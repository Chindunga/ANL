//! Aurora's own page tables. Replaces the firmware's tables after boot:
//! identity-maps physical memory with 2 MiB pages (cacheable for RAM,
//! uncached for device memory), maps MMIO on demand, and builds per-process
//! address spaces whose user half (PML4 slot 128, 0x4000_0000_0000) is private.
use alloc::alloc::{alloc_zeroed, Layout};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::PhysFrame;
use x86_64::PhysAddr;

pub const P: u64 = 1;
pub const RW: u64 = 2;
pub const US: u64 = 4;
const PWT: u64 = 8;
const PCD: u64 = 16;
const PS: u64 = 0x80;
/// No-execute bit, or 0 when the CPU has no NX (the bit is reserved then).
static NXBIT: AtomicU64 = AtomicU64::new(0);
pub fn set_nx(on: bool) { NXBIT.store(if on { 1 << 63 } else { 0 }, Ordering::SeqCst); }
#[allow(non_snake_case)]
fn NX() -> u64 { NXBIT.load(Ordering::Relaxed) }
const ADDR: u64 = 0x000F_FFFF_FFFF_F000 & !(1 << 63);
pub const USER_SLOT: usize = 128;
pub const USER_BASE: u64 = (USER_SLOT as u64) << 39;

static KPML4: AtomicU64 = AtomicU64::new(0);
/// 2 MiB identity pages left executable (low memory + kernel image).
pub static EXEC_PAGES: AtomicU64 = AtomicU64::new(0);
static RAM: spin::Mutex<Vec<(u64, u64)>> = spin::Mutex::new(Vec::new());
pub static TABLE_PAGES: AtomicU64 = AtomicU64::new(0);

/// A zeroed 4 KiB frame. The heap is identity mapped, so virt == phys.
pub fn frame() -> u64 {
    TABLE_PAGES.fetch_add(1, Ordering::Relaxed);
    unsafe { alloc_zeroed(Layout::from_size_align(4096, 4096).unwrap()) as u64 }
}
pub fn free_frame(f: u64) {
    unsafe { alloc::alloc::dealloc(f as *mut u8, Layout::from_size_align(4096, 4096).unwrap()) }
}
fn table(a: u64) -> &'static mut [u64; 512] { unsafe { &mut *((a & ADDR) as *mut [u64; 512]) } }

fn is_ram(a: u64) -> bool { RAM.lock().iter().any(|&(s, e)| a < e && a + (2 << 20) > s) }

fn next(t: &mut [u64; 512], i: usize, flags: u64) -> &'static mut [u64; 512] {
    if t[i] & P == 0 { t[i] = frame() | P | RW | flags; } else { t[i] |= flags; }
    table(t[i])
}

/// Builds the kernel tables and switches CR3. `ram` = usable/loaded ranges
/// from the UEFI memory map; `top` = highest physical address to map;
/// `image` = the kernel image's physical range. Every 2 MiB page is mapped
/// no-execute except the first (real-mode trampolines for APs and S3 wake)
/// and those holding the kernel image, so heap, stacks, MMIO and the
/// framebuffer can never run code.
pub fn init(ram: Vec<(u64, u64)>, top: u64, image: (u64, u64)) -> u64 {
    *RAM.lock() = ram;
    let pml4 = frame();
    let gib = ((top.max(4 << 30) + (1 << 30) - 1) >> 30).min(512);
    for g in 0..gib {
        let pdpt = next(table(pml4), 0, 0);
        let pd = next(pdpt, g as usize, 0);
        for i in 0..512u64 {
            let a = (g << 30) | (i << 21);
            let exec = a == 0 || (a < image.1 && a + (2 << 20) > image.0);
            if exec { EXEC_PAGES.fetch_add(1, Ordering::Relaxed); }
            pd[i as usize] = a | P | RW | PS | if is_ram(a) { 0 } else { PCD | PWT } | if exec { 0 } else { NX() };
        }
    }
    KPML4.store(pml4, Ordering::SeqCst);
    unsafe { Cr3::write(PhysFrame::containing_address(PhysAddr::new(pml4)), Cr3Flags::empty()) };
    gib
}

pub fn kernel_root() -> u64 { KPML4.load(Ordering::SeqCst) }

/// Identity-maps device memory (uncached), e.g. 64-bit PCI BARs.
pub fn map_mmio(phys: u64, len: u64) {
    let root = kernel_root();
    let mut a = phys & !((2 << 20) - 1);
    while a < phys + len {
        let pdpt = next(table(root), ((a >> 39) & 511) as usize, 0);
        let pd = next(pdpt, ((a >> 30) & 511) as usize, 0);
        let i = ((a >> 21) & 511) as usize;
        if pd[i] & P == 0 || pd[i] & PS == 0 || pd[i] & ADDR != a & ADDR { pd[i] = a | P | RW | PS | PCD | PWT | NX(); }
        x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(a));
        a += 2 << 20;
    }
}

/// A process address space: kernel half shared (supervisor-only), user slot private.
pub struct Space { pub root: u64, pages: Vec<u64>, tables: Vec<u64>, dma: Vec<(u64, usize)>, pub dma_bytes: usize }

impl Space {
    pub fn new() -> Space {
        let root = frame();
        let k = table(kernel_root());
        let r = table(root);
        for i in 0..512 { if i != USER_SLOT { r[i] = k[i] & !US; } }
        Space { root, pages: Vec::new(), tables: Vec::new(), dma: Vec::new(), dma_bytes: 0 }
    }
    /// Maps a fresh zeroed user page at `va`, returning its kernel-visible
    /// address. Pages are no-execute unless `exec`; a page shared by two
    /// segments gets the union of their permissions.
    pub fn map_user(&mut self, va: u64, writable: bool, exec: bool) -> u64 {
        let r = table(self.root);
        let mut t = r;
        for shift in [39u64, 30, 21] {
            let i = ((va >> shift) & 511) as usize;
            if t[i] & P == 0 { let f = frame(); self.tables.push(f); t[i] = f | P | RW | US; }
            t = table(t[i]);
        }
        let i = ((va >> 12) & 511) as usize;
        if t[i] & P != 0 {
            if writable { t[i] |= RW; }
            if exec { t[i] &= !NX(); }
            return t[i] & ADDR;
        }
        let f = frame();
        self.pages.push(f);
        t[i] = f | P | US | if writable { RW } else { 0 } | if exec { 0 } else { NX() };
        f
    }
    fn leaf(&mut self, va: u64) -> &'static mut u64 {
        let mut t = table(self.root);
        for shift in [39u64, 30, 21] {
            let i = ((va >> shift) & 511) as usize;
            if t[i] & P == 0 { let f = frame(); self.tables.push(f); t[i] = f | P | RW | US; }
            t = table(t[i]);
        }
        &mut t[((va >> 12) & 511) as usize]
    }
    /// Maps device memory (a PCI BAR granted to a user-mode driver) at `va`:
    /// user, writable, uncached, never executable. The frames are not owned.
    pub fn map_device(&mut self, va: u64, phys: u64, len: u64) {
        let mut o = 0;
        while o < len {
            *self.leaf(va + o) = ((phys + o) & ADDR) | P | RW | US | PCD | PWT | NX();
            o += 4096;
        }
    }
    /// Maps memory the kernel shares with a driver (the screen buffer):
    /// user, writable, cached, never executable, not owned.
    pub fn map_shared(&mut self, va: u64, phys: u64, len: u64) {
        let mut o = 0;
        while o < len {
            *self.leaf(va + o) = ((phys + o) & ADDR) | P | RW | US | NX();
            o += 4096;
        }
    }
    /// Physically contiguous zeroed memory for device DMA, mapped at `va`.
    /// Returns its physical address; freed with the address space.
    pub fn map_dma(&mut self, va: u64, pages: usize) -> Option<u64> {
        let size = pages * 4096;
        let p = unsafe { alloc_zeroed(Layout::from_size_align(size, 4096).ok()?) } as u64;
        if p == 0 { return None; }
        self.dma.push((p, size));
        self.dma_bytes += size;
        self.map_shared(va, p, size as u64);
        Some(p)
    }
    /// Kernel address of a mapped, user-writable byte.
    pub fn translate_w(&self, va: u64) -> Option<u64> {
        let mut t = table(self.root);
        for shift in [39u64, 30, 21, 12] {
            let e = t[((va >> shift) & 511) as usize];
            if e & P == 0 || e & US == 0 || e & RW == 0 { return None; }
            if shift == 12 { return Some((e & ADDR) | (va & 0xFFF)); }
            t = table(e);
        }
        None
    }
    /// Kernel address of a mapped user byte, if mapped and user-accessible.
    pub fn translate(&self, va: u64) -> Option<u64> {
        let mut t = table(self.root);
        for shift in [39u64, 30, 21, 12] {
            let e = t[((va >> shift) & 511) as usize];
            if e & P == 0 || e & US == 0 { return None; }
            if shift == 12 { return Some((e & ADDR) | (va & 0xFFF)); }
            t = table(e);
        }
        None
    }
    pub fn pages(&self) -> usize { self.pages.len() }
}

impl Drop for Space {
    fn drop(&mut self) {
        for f in self.pages.drain(..).chain(self.tables.drain(..)) { free_frame(f); }
        for (p, size) in self.dma.drain(..) { unsafe { alloc::alloc::dealloc(p as *mut u8, Layout::from_size_align(size, 4096).unwrap()) } }
        free_frame(self.root);
    }
}
