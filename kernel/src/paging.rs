//! Aurora's own page tables. Replaces the firmware's tables after boot:
//! identity-maps physical memory with mostly 2 MiB pages (cacheable for RAM,
//! uncached for device memory), maps MMIO on demand, and builds per-process
//! address spaces whose user half (PML4 slot 128, 0x4000_0000_0000) is private.
use alloc::alloc::{alloc_zeroed, Layout};
use alloc::vec::Vec;
use crate::backing::Backing;
use crate::filemap::HeldFile;
use crate::proc::DMA_BASE;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::PhysFrame;
use x86_64::PhysAddr;
use crate::arch::pe::{Image, Page};
use alloc::collections::BTreeMap;
use crate::swap::{self, Slot};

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
pub const USER_END: u64 = USER_BASE + (1 << 39);
/// Page tables a program may have besides one for each 2 MiB it may map.
const MAX_TABLES: usize = 160;
use crate::proc::sysabi::{self, Errno};
use crate::frameset::{Note, Notes};
use crate::owned::{Block, Frame, Frames};

/// The kernel maps no more of the machine's memory than this.
const MAPPED_MAX: u64 = 512 << 30;
static KPML4: AtomicU64 = AtomicU64::new(0);
static RAM: crate::klock::Mutex<Vec<(u64, u64)>> = crate::klock::Mutex::new(Vec::new());
pub static TABLE_PAGES: AtomicU64 = AtomicU64::new(0);

/// RAM the firmware left free, outside the kernel heap and the kernel image: page tables, user pages and shared
/// memory are taken from here first, so programs' memory no longer comes out of the kernel's 128 MiB heap. Every
/// frame is identity mapped (virt == phys). Freed frames go on a list threaded through the frames themselves. New ones
/// are taken from the highest range down, so memory above 4 GiB comes first.
struct RamFrames { at: usize, cursor: u64, free: u64, free_n: u64, total: u64, used: u64 }
static FRAMES: crate::klock::Mutex<RamFrames> = crate::klock::Mutex::new(RamFrames { at: 0, cursor: 0, free: 0, free_n: 0, total: 0, used: 0 });

/// A range of the pool, with a note for each frame (`frameset`). The notes stand before the range's first frame.
struct Range { start: u64, end: u64, notes: &'static [Note] }
/// The ranges by address, set once.
static RANGES: spin::Once<Vec<Range>> = spin::Once::new();
/// The range the frame at `f` is in, and its place there.
fn range_of(f: u64) -> Option<(&'static Range, usize)> {
    let all = RANGES.get()?;
    let r = &all[all.partition_point(|r| r.start <= f).checked_sub(1)?];
    (f < r.end).then(|| (r, ((f - r.start) / 4096) as usize))
}
/// The notes of the pool's frames, by frame number.
pub struct FrameNotes;
impl Notes for FrameNotes { fn of(&self, frame: u32) -> Option<&Note> { range_of((frame as u64) << 12).map(|(r, i)| &r.notes[i]) } }

impl RamFrames {
    fn take(&mut self) -> Option<u64> {
        let f = if self.free != 0 {
            let f = self.free;
            // SAFETY: a free frame of the pool, whose first word links to the next one.
            self.free = unsafe { core::ptr::read_volatile(f as *const u64) };
            self.free_n -= 1;
            f
        } else {
            loop {
                let all = RANGES.get()?;
                let r = &all[all.len().checked_sub(self.at + 1)?];
                if self.cursor < r.start { self.cursor = r.start; }
                if self.cursor + 4096 <= r.end { let f = self.cursor; self.cursor += 4096; break f; }
                (self.at, self.cursor) = (self.at + 1, 0);
            }
        };
        self.used += 1;
        Some(f)
    }
    fn give(&mut self, f: u64) {
        // SAFETY: the frame is the pool's again; nothing maps it (callers free after the shootdown).
        unsafe { core::ptr::write_volatile(f as *mut u64, self.free) };
        self.free = f;
        self.free_n += 1;
        self.used -= 1;
    }
}

/// Hands the frame pool the free RAM ranges `[start, end)` (from the firmware's memory map, after boot services).
/// Whole pages from 1 MiB up are used, as far as the kernel maps memory. (Devices write to none of them: buffers for
/// them are `Block`s of the kernel's heap, which is below 4 GiB.) Called once, after `init`. Returns the pool's size in bytes.
pub fn add_ram(ranges: &[(u64, u64)]) -> u64 {
    let mut all: Vec<Range> = Vec::new();
    for &(s, e) in ranges {
        let (s, e) = (((s.max(1 << 20)) + 4095) & !4095, e.min(MAPPED_MAX) & !4095);
        let frames = e.saturating_sub(s) / 4096;
        let noted = (frames * size_of::<Note>() as u64).div_ceil(4096);
        if frames <= noted { continue; }
        // SAFETY: free memory of the machine that nothing else was given, identity mapped, long enough and aligned; all
        // zero is what a `Note` is at first. It stays the notes' for good.
        let notes = unsafe {
            core::ptr::write_bytes(s as *mut u8, 0, (noted * 4096) as usize);
            core::slice::from_raw_parts(s as *const Note, (frames - noted) as usize)
        };
        all.push(Range { start: s + noted * 4096, end: e, notes });
    }
    all.sort_unstable_by_key(|r| r.start);
    let total = all.iter().map(|r| (r.end - r.start) / 4096).sum();
    RANGES.call_once(|| all);
    without_interrupts(|| FRAMES.lock().total = total);
    total * 4096
}
/// (used, total) bytes of the RAM frame pool.
pub fn ram_frames() -> (u64, u64) { without_interrupts(|| { let r = FRAMES.lock(); (r.used * 4096, r.total * 4096) }) }

/// `size` zeroed bytes of the kernel heap at a multiple of `align`, for memory handed out by address (page frames,
/// huge pages, DMA buffers, IOMMU tables): physically contiguous, since the heap is identity mapped.
pub(crate) fn alloc_block(size: usize, align: usize) -> Option<u64> {
    let l = Layout::from_size_align(size, align).ok().filter(|_| size > 0)?;
    // SAFETY: the layout is valid and its size is not zero.
    let p = unsafe { alloc_zeroed(l) } as u64;
    (p != 0).then_some(p)
}
/// Gives back a block of `alloc_block` made with the same size and alignment. Called only when a `Block` (or a frame
/// that came from the heap) is dropped, which is after the last mapping of it is gone from the CPUs (`later_*`) and
/// the IOMMU.
pub(crate) fn free_block(p: u64, size: usize, align: usize) {
    let l = Layout::from_size_align(size, align).expect("a block's layout was checked when it was made");
    // SAFETY: as above; the heap checks nothing for blocks of this alignment, so the ownership rule is what counts.
    unsafe { alloc::alloc::dealloc(p as *mut u8, l) }
}

/// The bytes of a frame that only the caller has a use for now: one just taken from the pool and not mapped yet, or
/// one unmapped everywhere.
fn frame_bytes<'a>(f: u64) -> &'a mut [u8] {
    // SAFETY: frames are identity mapped, page aligned and always initialised; the caller has the only access.
    unsafe { core::slice::from_raw_parts_mut(f as *mut u8, 4096) }
}
/// Copies out of a frame a program may be writing at the same time: the copy may be torn, never a reference.
pub fn read_frame(f: u64, off: usize, out: &mut [u8]) {
    assert!(off <= 4096 && out.len() <= 4096 - off);
    // SAFETY: inside one identity-mapped frame (just checked), which the caller's object keeps allocated.
    unsafe { core::ptr::copy_nonoverlapping((f as *const u8).add(off), out.as_mut_ptr(), out.len()) }
}
/// As `read_frame`, the other way round.
pub fn write_frame(f: u64, off: usize, data: &[u8]) {
    assert!(off <= 4096 && data.len() <= 4096 - off);
    // SAFETY: as `read_frame`.
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), (f as *mut u8).add(off), data.len()) }
}

fn zero(f: u64) -> u64 {
    // SAFETY: `f` is a frame just taken from the pool, so nothing else uses it.
    unsafe { core::ptr::write_bytes(f as *mut u8, 0, 4096) };
    f
}

/// A zeroed 4 KiB frame, identity mapped (virt == phys).
fn frame() -> Frame {
    any_frame().expect("kernel page-table allocation")
}
/// As `frame`, for callers that handle failure (and so may be made to fail by fault injection).
pub(crate) fn try_frame() -> Option<Frame> {
    if crate::faultinj::fail(crate::faultinj::Point::Frame) { return None; }
    any_frame()
}
fn any_frame() -> Option<Frame> {
    let address = match without_interrupts(|| FRAMES.lock().take()) {
        Some(f) => zero(f),
        None => alloc_block(4096, 4096)?,
    };
    TABLE_PAGES.fetch_add(1, Ordering::Relaxed);
    Some(Frame::own(address))
}
/// A frame for a page of a program: from the pool only.
pub(crate) fn program_frame() -> Option<Frame> {
    if crate::faultinj::fail(crate::faultinj::Point::Frame) { return None; }
    let f = without_interrupts(|| FRAMES.lock().take())?;
    TABLE_PAGES.fetch_add(1, Ordering::Relaxed);
    Some(Frame::own(zero(f)))
}
/// As `program_frame`, for paths that must not wait for a lock (a page fault on a CPU whose kernel task may hold it).
fn frame_nowait() -> Option<Frame> {
    if crate::faultinj::fail(crate::faultinj::Point::Frame) { return None; }
    let f = FRAMES.try_lock().and_then(|mut r| r.take())?;
    Some(Frame::own(zero(f)))
}
/// Gives back a frame: only when a `Frame` is dropped.
pub(crate) fn free_frame(f: u64) {
    if range_of(f).is_some() { without_interrupts(|| FRAMES.lock().give(f)) } else { free_block(f, 4096, 4096) }
}
/// The page table at `a`: a frame of a space's `tables` (or the kernel's), changed only under the lock that owns the
/// space, one level at a time.
fn table(a: u64) -> &'static mut [u64; 512] {
    // SAFETY: table frames are identity mapped, page aligned, and live as long as their space; see above for access.
    unsafe { &mut *((a & ADDR) as *mut [u64; 512]) }
}
/// A page-table entry as an atomic, because the CPUs set its accessed and dirty bits on their own.
fn entry(slot: &mut u64) -> &core::sync::atomic::AtomicU64 {
    // SAFETY: an aligned u64 borrowed for as long as the result.
    unsafe { core::sync::atomic::AtomicU64::from_ptr(slot) }
}

fn is_ram(a: u64) -> bool { RAM.lock().iter().any(|&(s, e)| a < e && a + (2 << 20) > s) }

fn next(t: &mut [u64; 512], i: usize, flags: u64) -> &'static mut [u64; 512] {
    if t[i] & P == 0 { t[i] = frame().keep() | P | RW | flags; } else { t[i] |= flags; }
    table(t[i])
}

/// Builds the kernel tables and switches CR3. `ram` = usable/loaded ranges
/// from the UEFI memory map; `top` = highest physical address to map.
/// Split the image and trampoline regions into 4 KiB pages. Only the
/// explicitly reserved AP and S3 trampoline pages retain temporary-code
/// permissions (writable and executable until their lifecycle is redesigned).
pub fn init(ram: Vec<(u64, u64)>, top: u64, image: &Image<'_>, trampolines: &[u64]) -> u64 {
    *RAM.lock() = ram;
    let pml4 = frame().keep();
    let gib = (top.max(4 << 30) + (1 << 30) - 1).min(MAPPED_MAX) >> 30;
    for g in 0..gib {
        let pdpt = next(table(pml4), 0, 0);
        let pd = next(pdpt, g as usize, 0);
        for i in 0..512u64 {
            let a = (g << 30) | (i << 21);
            let end = a + (2 << 20);
            if (a < image.end && end > image.base) || trampolines.iter().any(|&p| (a..end).contains(&p)) {
                let pt = next(pd, i as usize, 0);
                for (j, pte) in pt.iter_mut().enumerate() {
                    let p = a + (j as u64) * 4096;
                    let flags = if (image.base..image.end).contains(&p) {
                        match image.page(p) {
                            Page::Executable => 0,
                            Page::ReadOnly => NX(),
                            Page::Writable => RW | NX(),
                        }
                    } else if trampolines.contains(&p) { RW } else { RW | NX() };
                    let cache = if RAM.lock().iter().any(|&(s, e)| (s..e).contains(&p)) { 0 } else { PCD | PWT };
                    *pte = p | P | flags | cache;
                }
            } else {
                pd[i as usize] = a | P | RW | PS | NX() | if is_ram(a) { 0 } else { PCD | PWT };
            }
        }
    }
    KPML4.store(pml4, Ordering::SeqCst);
    // SAFETY: the new root maps the kernel's code, stack and heap where they are now (built just above).
    unsafe { Cr3::write(PhysFrame::containing_address(PhysAddr::new(pml4)), Cr3Flags::empty()) };
    gib
}

pub fn kernel_root() -> u64 { KPML4.load(Ordering::SeqCst) }

/// Check the active CR3 mapping, not just the PE header, before device init.
pub fn image_permissions_match(image: &Image<'_>) -> bool {
    let (root, _) = Cr3::read();
    if root.start_address().as_u64() != kernel_root() { return false; }
    (image.base..image.end).step_by(4096).all(|addr| {
        let mut t = table(kernel_root());
        for shift in [39u64, 30, 21] {
            let entry = t[((addr >> shift) & 511) as usize];
            if entry & (P | US | PS | NX() | RW) != (P | RW) { return false; }
            t = table(entry);
        }
        let entry = t[((addr >> 12) & 511) as usize];
        let perm = match image.page(addr) {
            Page::Executable => 0,
            Page::ReadOnly => NX(),
            Page::Writable => RW | NX(),
        };
        entry & (ADDR | P | US | RW | NX()) == addr | P | perm
    })
}

/// Identity-maps device memory (uncached), e.g. 64-bit PCI BARs.
pub fn map_mmio(phys: u64, len: u64) {
    if len == 0 { return; }
    let Some(raw_end) = phys.checked_add(len) else { return; };
    if raw_end > (1u64 << 52) { return; }
    let Some(end) = raw_end.checked_add((2 << 20) - 1).map(|v| v & !((2 << 20) - 1)) else { return; };
    let root = kernel_root();
    let mut a = phys & !((2 << 20) - 1);
    while a < end {
        let pdpt = next(table(root), ((a >> 39) & 511) as usize, 0);
        let pd = next(pdpt, ((a >> 30) & 511) as usize, 0);
        let i = ((a >> 21) & 511) as usize;
        // Never replace a present split page table with a writable large page.
        if pd[i] & P == 0 { pd[i] = a | P | RW | PS | PCD | PWT | NX(); }
        x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(a));
        a += 2 << 20;
    }
}

/// Explicit msync authorization follows the original mapping, not whichever file later uses its name.
#[derive(Clone)]
pub struct Writeback {
    pub start: u64,
    pub len: u64,
    pub binding: vfs::MappingBinding,
    pub shared_id: Option<u32>,
}
impl Writeback {
    pub fn live(&self) -> bool {
        self.binding.live() && self.shared_id.is_none_or(|id| crate::shm::file_mapping_live(id, self.binding.path()))
    }
}

/// A process address space: kernel half shared (supervisor-only), user slot private.
pub struct Space { pub root: u64,
    /// What the space owns. Fields are dropped in this order, after `Drop` has let go of shared objects and swap; the
    /// last CPU left the space before it is dropped (`release_quarantine` holds a driver's until its DMA stopped).
    pages: Frames, tables: Vec<Frame>, top: Frame,
    /// DMA buffers, each with the address it is mapped at.
    dma: Vec<(Arc<Block>, u64)>, pub dma_bytes: usize, pub dma_next: usize, vmas: Vec<Vma>, pub mapped: u64, pub mmap_base: u64, huge: Vec<Block>, swapped: BTreeMap<u64, Slot>,
    /// Where the last search for pages to swap out stopped (`sweep`).
    hand: u64,
    /// While set (other threads may be running), frames and huge pages that leave the space are kept in `later` until a TLB shootdown has been done.
    pub defer: bool, later: Vec<Frame>, later_blocks: Vec<Arc<Block>>, later_shm: Vec<u32>,
    /// Private pages that come from files.
    back: Backing<Arc<HeldFile>>,
    /// File mappings that `msync` can write back, tied to their original pathname incarnation.
    pub files: Vec<Writeback>,
    /// Where the clock page is mapped (0: not mapped).
    pub time_page: u64,
    /// Pages `mmap` may map in all (`proc::program_limit` unless the kernel set another for a program it started).
    pub map_limit: u64,
    /// Pages the program's image, its first stack and what `mem_grow` added may take in all (`apppkg::size`), and those they take
    /// (`map_user`; what `mmap` maps counts in `mapped`).
    pub image_limit: usize, image_pages: usize }

/// What a region of the mmap area holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Anon, Shm(u32), Guard, Huge }
/// One mapped region: pages are filled on first touch (anonymous), or mapped at once (shared objects).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Vma { pub start: u64, pub pages: u64, pub write: bool, pub kind: Kind, pub cow: bool, pub exec: bool,
    /// A shared file its process may only read: `mprotect` cannot make it writable.
    pub readonly: bool }
impl Vma { fn end(&self) -> u64 { self.start + self.pages * 4096 } }
/// What to read for a page a program waits for: `len` bytes from `off` on of `file`, for the pages from `va` on.
pub struct FileWant { pub va: u64, pub file: Arc<HeldFile>, pub off: u64, pub len: usize }

/// Leaf permission bits for a user page: writable or executable, never both (W^X).
fn user_bits(write: bool, exec: bool) -> u64 { if write { RW | NX() } else if exec { 0 } else { NX() } }

pub const MMAP_START: u64 = USER_BASE + 0x18_0000_0000;
pub const MMAP_LIMIT: u64 = USER_BASE + 0x1F_0000_0000;
const POOL_SIZE: usize = 256;
const HUGE_BYTES: u64 = 2 << 20;
const SWAPBIT: u64 = 0x200;
/// Memory of a device, lent to this program (`shm::Lent::Device`): the kernel does not read or write there, so an address in it
/// is refused as a buffer of a system call.
pub const DEVICE: u64 = 0x400;
/// Where physical addresses end.
pub const PHYS_END: u64 = 1 << 52;
/// Set by the CPU in a page-table entry when the page is written.
const ACCESSED: u64 = 1 << 5;
const DIRTY: u64 = 1 << 6;
pub static SWAP_INS: AtomicU64 = AtomicU64::new(0);
/// Zeroed frames kept ready so a page fault never has to allocate.
static POOL: crate::klock::Mutex<([Option<Frame>; POOL_SIZE], usize)> = crate::klock::Mutex::new(([const { None }; POOL_SIZE], 0));
pub static FAULTS: AtomicU64 = AtomicU64::new(0);
pub fn pool_refill() {
    loop {
        if POOL.lock().1 >= POOL_SIZE { return; }
        let Some(f) = program_frame() else { return };
        let mut p = POOL.lock();
        if p.1 >= POOL_SIZE { return; } // (`f` goes back after the lock: it was taken first)
        let n = p.1; p.0[n] = Some(f); p.1 += 1;
    }
}
/// Adds up to `n` frames to the pool for a page fault that found it empty. Waits for no lock: interrupt paths never
/// allocate in the ordinary way (the kernel task may hold the heap lock on this CPU), so it stops when the heap or
/// the pool is busy and the fault waits for the kernel task as before.
pub fn pool_refill_nowait(n: usize) {
    let Some(mut p) = POOL.try_lock() else { return };
    for _ in 0..n {
        if p.1 >= POOL_SIZE { return; }
        let Some(f) = frame_nowait() else { return };
        let k = p.1; p.0[k] = Some(f); p.1 += 1;
        TABLE_PAGES.fetch_add(1, Ordering::Relaxed);
    }
}
fn pool_take() -> Option<Frame> { let mut p = POOL.lock(); if p.1 == 0 { None } else { p.1 -= 1; let k = p.1; p.0[k].take() } }
/// Outcome of a page fault inside the mmap area.
#[derive(PartialEq, Eq, Debug)]
pub enum Fault { Mapped, NoFrame, Segv, Guard, Wait }

impl Space {
    pub fn new() -> Option<Space> {
        let top = try_frame()?;
        let root = top.at();
        let k = table(kernel_root());
        let r = table(root);
        for i in 0..512 { if i != USER_SLOT { r[i] = k[i] & !US; } }
        Some(Space { root, pages: Frames::new(), tables: Vec::new(), top, dma: Vec::new(), dma_bytes: 0, dma_next: 0, vmas: Vec::new(), mapped: 0, mmap_base: MMAP_START, huge: Vec::new(), swapped: BTreeMap::new(), hand: 0, defer: false, later: Vec::new(), later_blocks: Vec::new(), later_shm: Vec::new(), back: Backing::new(), files: Vec::new(), time_page: 0, map_limit: crate::proc::program_limit(), image_limit: apppkg::size::PAGES, image_pages: 0 })
    }
    /// Maps a fresh zeroed user page at `va`, returning its kernel-visible
    /// address. Pages are no-execute unless `exec`; a page shared by two
    /// segments gets the union of their permissions.
    pub fn map_user(&mut self, va: u64, writable: bool, exec: bool) -> Result<(), &'static str> {
        if !(USER_BASE..USER_END).contains(&va) || va & 0xFFF != 0 { return Err("invalid program page"); }
        if writable && exec { return Err("writable executable program page"); }
        let r = table(self.root);
        let mut t = r;
        for shift in [39u64, 30, 21] {
            let i = ((va >> shift) & 511) as usize;
            if t[i] & P == 0 {
                if self.tables.len() >= self.tables_max() { return Err("program page-table quota exceeded"); }
                self.tables.try_reserve(1).map_err(|_| "program table allocation failed")?;
                let f = try_frame().ok_or("program table allocation failed")?;
                t[i] = f.at() | P | RW | US;
                self.tables.push(f);
            }
            t = table(t[i]);
        }
        let i = ((va >> 12) & 511) as usize;
        if t[i] & P != 0 {
            if (writable || t[i] & RW != 0) && (exec || t[i] & NX() == 0) {
                return Err("overlapping segments would create a writable executable page");
            }
            if writable { t[i] |= RW; }
            if exec { t[i] &= !NX(); }
            return Ok(());
        }
        if self.image_pages >= self.image_limit { return Err("program memory quota exceeded"); }
        let f = Frame::for_program().ok_or("program memory allocation failed")?;
        t[i] = f.at() | P | US | if writable { RW } else { 0 } | if exec { 0 } else { NX() };
        self.pages.push(f);
        self.image_pages += 1;
        Ok(())
    }
    /// Unmaps a page of the image or the heap (`map_user`) and gives its frame back. While another thread of the program may
    /// run (`defer`) that is after the next confirmed shootdown, as with munmap. Returns false if none was mapped.
    pub fn unmap_user(&mut self, va: u64) -> bool {
        if !(USER_BASE..USER_END).contains(&va) || va & 0xFFF != 0 { return false; }
        let mut t = table(self.root);
        for shift in [39u64, 30, 21] {
            let e = t[((va >> shift) & 511) as usize];
            if e & P == 0 { return false; }
            t = table(e);
        }
        let slot = &mut t[((va >> 12) & 511) as usize];
        if *slot & P == 0 { return false; }
        let f = *slot & ADDR;
        let Some(owned) = self.pages.take(f) else { return false; };
        entry(slot).swap(0, Ordering::SeqCst);
        x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(va));
        self.release(owned);
        self.image_pages -= 1;
        true
    }
    fn leaf(&mut self, va: u64) -> &'static mut u64 {
        let mut t = table(self.root);
        for shift in [39u64, 30, 21] {
            let i = ((va >> shift) & 511) as usize;
            if t[i] & P == 0 { let f = frame(); t[i] = f.at() | P | RW | US; self.tables.push(f); }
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
    /// Maps the kernel's clock page at `va`: user, read-only, never executable, not owned (never freed or
    /// swapped with the space, and outside every region so `munmap`, `mprotect` and reclaim leave it alone).
    pub fn map_time_page(&mut self, va: u64, phys: u64) {
        *self.leaf(va) = (phys & ADDR) | P | US | NX();
        self.time_page = va;
    }
    /// Physically contiguous zeroed memory for device DMA, mapped at `va`.
    /// Returns its physical address; freed with the address space.
    pub fn map_dma(&mut self, va: u64, pages: usize) -> Option<u64> {
        if pages == 0 || va & 0xFFF != 0 || va < DMA_BASE { return None; }
        let size = pages.checked_mul(4096)?;
        let len = u64::try_from(size).ok()?;
        let end = va.checked_add(len)?;
        if end > USER_END { return None; }
        let next_offset = usize::try_from(end - DMA_BASE).ok()?;
        let new_total = self.dma_bytes.checked_add(size)?;
        self.dma.try_reserve(1).ok()?;
        let b = Arc::new(Block::new(size, 4096)?);
        let p = b.at();
        let mut mapped = 0usize;
        while mapped < pages {
            // `end` was checked above, so every page VA in this loop is representable.
            let page_va = va + mapped as u64 * 4096;
            let slot = match self.leaf_slot(page_va, true) {
                Ok(Some(slot)) if *slot & P == 0 => slot,
                _ => {
                    let mut rollback_ok = true;
                    for i in 0..mapped {
                        match self.leaf_slot(va + i as u64 * 4096, false) {
                            Ok(Some(slot)) => *slot = 0,
                            Ok(None) => {},
                            Err(_) => rollback_ok = false,
                        }
                    }
                    if !rollback_ok {
                        // A corrupt/unwalkable page-table path must never make backing pages reusable.
                        self.dma.push((b, va));
                        self.dma_bytes = new_total;
                        self.dma_next = self.dma_next.max(next_offset);
                    }
                    return None;
                }
            };
            *slot = (p + mapped as u64 * 4096) | P | RW | US | NX();
            mapped += 1;
        }
        self.dma.push((b, va));
        self.dma_bytes = new_total;
        self.dma_next = next_offset;
        Some(p)
    }
    /// True only when the complete requested range belongs to one live DMA allocation.
    pub fn dma_contains(&self, va: u64, len: u64) -> bool {
        if len == 0 { return false; }
        let Some(end) = va.checked_add(len) else { return false; };
        self.dma.iter().any(|(b, start)| {
            let Some(allocation_end) = start.checked_add(b.size() as u64) else { return false; };
            va >= *start && end <= allocation_end
        })
    }
    /// The DMA allocation that starts at `va`, to be lent to another program. It is kept until both have let go of it.
    pub fn dma_share(&self, va: u64) -> Option<Arc<Block>> { self.dma.iter().find(|(_, start)| *start == va).map(|(b, _)| b.clone()) }
    /// Removes a DMA allocation only after its IOMMU mapping has been revoked and invalidated.
    pub fn unmap_dma(&mut self, va: u64) -> bool {
        let Some(i) = self.dma.iter().position(|(_, mapped_va)| *mapped_va == va) else { return false; };
        if self.defer && self.later_blocks.try_reserve(1).is_err() { return false; }
        let (b, _) = self.dma.swap_remove(i);
        let size = b.size();
        let pages = size / 4096;
        let mut cleared = true;
        for n in 0..pages {
            let page_va = va + n as u64 * 4096;
            match self.leaf_slot(page_va, false) {
                Ok(Some(slot)) => *slot = 0,
                Ok(None) => {},
                Err(_) => cleared = false,
            }
            x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(page_va));
        }
        if !cleared {
            // The IOMMU grant is already revoked, but an uncertain CPU mapping still pins the pages.
            self.dma.push((b, va));
            return false;
        }
        self.dma_bytes = self.dma_bytes.saturating_sub(size);
        // Other CPUs may still have translations; release the backing pages after their shootdown.
        if self.defer { self.later_blocks.push(b); }
        true
    }
    /// Kernel address of a mapped, user-writable byte. Private: other code uses the copies below, so no kernel
    /// address of a program's memory leaves this file except through `word`, `dma_address` and `mailbox`.
    fn translate_w(&self, va: u64) -> Option<u64> {
        if !(USER_BASE..USER_END).contains(&va) { return None; }
        let mut t = table(self.root);
        for shift in [39u64, 30, 21, 12] {
            let e = t[((va >> shift) & 511) as usize];
            if e & P == 0 || e & US == 0 || e & RW == 0 || shift == 12 && e & DEVICE != 0 { return None; }
            if shift == 21 && e & PS != 0 { return Some((e & ADDR & !0x1F_FFFF) | (va & 0x1F_FFFF)); }
            if shift == 12 { return Some((e & ADDR) | (va & 0xFFF)); }
            t = table(e);
        }
        None
    }
    /// Every present user page, in address order: (address, kernel address, writable, executable). For a core
    /// file; pages swapped out are left out, and so is device memory (uncached, or outside RAM), which reading
    /// could disturb. Stops after `max` pages.
    pub fn user_pages(&self, max: usize) -> Vec<(u64, u64, bool, bool)> {
        let mut out = Vec::new();
        let nx = NX();
        let ram = RAM.lock().clone();
        let plain = |e: u64, phys: u64| e & (PCD | PWT) == 0 && ram.iter().any(|&(s, end)| (s..end).contains(&phys));
        let top = table(self.root);
        let l4 = ((USER_BASE >> 39) & 511) as usize;
        let e4 = top[l4];
        if e4 & P == 0 || e4 & US == 0 { return out; }
        let t3 = table(e4);
        for (i3, &e3) in t3.iter().enumerate() {
            if e3 & P == 0 || e3 & US == 0 { continue; }
            let t2 = table(e3);
            for (i2, &e2) in t2.iter().enumerate() {
                if e2 & P == 0 || e2 & US == 0 { continue; }
                let base = USER_BASE | (i3 as u64) << 30 | (i2 as u64) << 21;
                if e2 & PS != 0 {
                    let phys = e2 & ADDR & !0x1F_FFFF;
                    if !plain(e2, phys) { continue; }
                    for k in 0..512u64 {
                        if out.len() >= max { return out; }
                        out.push((base + k * 4096, phys + k * 4096, e2 & RW != 0, nx == 0 || e2 & nx == 0));
                    }
                    continue;
                }
                let t1 = table(e2);
                for (i1, &e1) in t1.iter().enumerate() {
                    if e1 & P == 0 || e1 & US == 0 || !plain(e1, e1 & ADDR) { continue; }
                    if out.len() >= max { return out; }
                    out.push((base | (i1 as u64) << 12, e1 & ADDR, e1 & RW != 0, nx == 0 || e1 & nx == 0));
                }
            }
        }
        out
    }
    /// Kernel address of a mapped user byte, if mapped and user-accessible.
    fn translate(&self, va: u64) -> Option<u64> {
        if !(USER_BASE..USER_END).contains(&va) { return None; }
        let mut t = table(self.root);
        for shift in [39u64, 30, 21, 12] {
            let e = t[((va >> shift) & 511) as usize];
            if e & P == 0 || e & US == 0 || shift == 12 && e & DEVICE != 0 { return None; }
            if shift == 21 && e & PS != 0 { return Some((e & ADDR & !0x1F_FFFF) | (va & 0x1F_FFFF)); }
            if shift == 12 { return Some((e & ADDR) | (va & 0xFFF)); }
            t = table(e);
        }
        None
    }
    // Copies between the kernel and a program's memory. Every one translates page by page and checks the user bit
    // (and for writes the writable bit) at every level; none makes a reference to a program's memory, whose bytes
    // its other threads may change at any moment. The caller holds the scheduler lock, so no page of the space
    // is unmapped or freed during a copy.

    /// Copies from the program's memory at `va` into `out`; returns the bytes copied before the first page that is
    /// not mapped.
    pub fn read(&self, va: u64, out: &mut [u8]) -> usize {
        let mut done = 0;
        while done < out.len() {
            let Some(at) = va.checked_add(done as u64) else { break };
            let Some(pa) = self.translate(at) else { break };
            let n = ((4096 - (at & 0xFFF)) as usize).min(out.len() - done);
            // SAFETY: `pa` is a present page of this space (kept by the scheduler lock) and `n` stays inside it;
            // `out` is the kernel's own and cannot overlap a user page.
            unsafe { core::ptr::copy_nonoverlapping(pa as *const u8, out[done..].as_mut_ptr(), n) };
            done += n;
        }
        done
    }
    /// `read` that is all or nothing.
    pub fn read_all(&self, va: u64, out: &mut [u8]) -> bool { self.read(va, out) == out.len() }
    /// Up to `len` bytes at `va` as a vector, cut at the first page that is not mapped.
    pub fn read_vec(&self, va: u64, len: usize) -> Option<Vec<u8>> {
        let mut v = Vec::new();
        v.try_reserve_exact(len).ok()?;
        v.resize(len, 0);
        let n = self.read(va, &mut v);
        v.truncate(n);
        Some(v)
    }
    /// Copies `data` into the program's memory at `va`, only where the program itself may write; returns the bytes
    /// copied before the first page where it may not.
    pub fn write(&self, va: u64, data: &[u8]) -> usize {
        let mut done = 0;
        while done < data.len() {
            let Some(at) = va.checked_add(done as u64) else { break };
            let Some(pa) = self.translate_w(at) else { break };
            let n = ((4096 - (at & 0xFFF)) as usize).min(data.len() - done);
            // SAFETY: as in `read`, and the page is writable for the program, so it is not shared read-only.
            unsafe { core::ptr::copy_nonoverlapping(data[done..].as_ptr(), pa as *mut u8, n) };
            done += n;
        }
        done
    }
    /// `write` that must reach the end (what fitted before a refused page stays written).
    pub fn write_all(&self, va: u64, data: &[u8]) -> bool { self.write(va, data) == data.len() }
    /// Copies at most `len` bytes from `va` of this space to `dst_va` of `dst`, up to the next page end of either;
    /// returns the bytes copied, 0 when a page is not mapped (or not writable for `dst`).
    pub fn copy_page_to(&self, va: u64, dst: &Space, dst_va: u64, len: usize) -> usize {
        let (Some(from), Some(to)) = (self.translate(va), dst.translate_w(dst_va)) else { return 0 };
        let n = ((4096 - (va & 0xFFF)) as usize).min((4096 - (dst_va & 0xFFF)) as usize).min(len);
        // SAFETY: both pages are present and kept by the scheduler lock and `n` stays inside both. The two may be
        // one shared page, so this is the copy that allows overlap.
        unsafe { core::ptr::copy(from as *const u8, to as *mut u8, n) };
        n
    }
    /// Fills a new program's pages before it first runs. The one copy that does not ask for the writable bit: code
    /// pages are never mapped writable, and nothing in a new space is shared or chosen by a running program.
    pub fn load(&mut self, va: u64, data: &[u8]) -> Result<(), &'static str> {
        let mut done = 0;
        while done < data.len() {
            let at = va.checked_add(done as u64).ok_or("segment address overflow")?;
            let pa = self.translate(at).ok_or("segment not mapped")?;
            let n = ((4096 - (at & 0xFFF)) as usize).min(data.len() - done);
            // SAFETY: a present page of this space, which has not run yet, so nothing else uses it; `n` stays inside.
            unsafe { core::ptr::copy_nonoverlapping(data[done..].as_ptr(), pa as *mut u8, n) };
            done += n;
        }
        Ok(())
    }
    /// The aligned 32-bit word at `va` as an atomic, for futexes. With `write` the program must be able to write it.
    /// The reference lives no longer than the borrow of the space, so no longer than the scheduler lock is held.
    pub fn word(&self, va: u64, write: bool) -> Option<&core::sync::atomic::AtomicU32> {
        if va & 3 != 0 { return None; }
        let pa = if write { self.translate_w(va) } else { self.translate(va) }?;
        // SAFETY: aligned, inside one present page, which stays while the space is borrowed. The kernel touches the
        // word only through atomics.
        Some(unsafe { core::sync::atomic::AtomicU32::from_ptr(pa as *mut u32) })
    }
    /// Whether the byte at `va` is mapped for the program.
    pub fn mapped_at(&self, va: u64) -> bool { self.translate(va).is_some() }
    /// Physical address of a byte of the program's DMA memory or its device's memory (the caller checks the range).
    pub fn dma_address(&self, va: u64) -> Option<u64> { self.translate(va) }
    /// Kernel address of a mailbox a driver offers: `bytes` at `va`, page-aligned, inside one of its DMA buffers,
    /// writable for it and physically contiguous.
    pub fn mailbox(&self, va: u64, bytes: usize) -> Option<u64> {
        if va % 4096 != 0 || bytes == 0 || !self.dma_contains(va, bytes as u64) { return None; }
        let base = self.translate_w(va)?;
        (1..bytes.div_ceil(4096) as u64).all(|i| self.translate_w(va + i * 4096) == Some(base + i * 4096)).then_some(base)
    }
    /// Makes sure the program's memory at `[ptr, ptr + len)` can be used by a system call (`write`: written), filling
    /// in and bringing back pages where needed. False: refuse the call.
    pub fn user_buffer(&mut self, ptr: u64, len: u64, write: bool) -> bool {
        if len == 0 { return true; }
        let Some(last) = ptr.checked_add(len - 1) else { return false; };
        if ptr < USER_BASE || last >= USER_END { return false; }
        // Pages of an mmap region the program has not touched yet are filled in now, so a system call
        // can use a fresh buffer. Callers hold the scheduler lock, which serialises this with faults.
        if !self.vmas.is_empty() && (MMAP_START..MMAP_LIMIT).contains(&ptr) {
            // The scheduler lock (held by every caller) serialises this with all other users of the space.
            let mut p = ptr & !0xFFF;
            // Stop at the first page that cannot be filled: the buffer is refused anyway, and a huge length
            // must not keep every CPU waiting on this lock while millions of pages are tried.
            while p <= last {
                if !matches!(self.fault_in(p, write, false), Fault::Mapped) { break; }
                p += 4096;
            }
        }
        // Pages swapped out meanwhile come back: from memory now, from disk through the kernel task (the page is
        // then wanted, and the call fails with Fault and restarts once it is in).
        if !self.swapped.is_empty() {
            // Only the swapped pages are looked at: stepping through a huge length page by page would keep every
            // CPU waiting on the scheduler lock.
            let out: Vec<u64> = self.swapped.range(ptr & !0xFFF..=last).map(|(va, _)| *va).collect();
            for p in out { if !matches!(self.fault_in(p, write, false), Fault::Mapped) { return false; } }
        }
        let translate = |p| if write { self.translate_w(p) } else { self.translate(p) };
        if translate(ptr).is_none() { return false; }
        ((ptr & !0xFFF) + 4096..=last).step_by(4096).all(|page| translate(page).is_some())
    }
    pub fn pages(&self) -> usize { self.pages.len() + self.huge.len() * 512 }
    pub fn huge_pages(&self) -> u64 { self.huge.len() as u64 * 512 }
    pub fn swapped_pages(&self) -> u64 { self.swapped.len() as u64 }
}


/// The most pages that are unmapped, protected, filled or looked at in one hold of the scheduler's lock, which every
/// processor needs to switch tasks: 8 MiB. (On whole 2 MiB, as huge pages are not split.)
pub const SLICE: u64 = 2048;
/// Regions, guard pages and pieces of regions a program may have. (Each `mprotect` or `munmap` in the middle of one makes two more.)
const VMAS_MAX: usize = 1024;
/// Adds a region to a sorted list, as part of the last one if it goes on from there and is alike.
fn join(all: &mut Vec<Vma>, v: Vma) {
    match all.last_mut() {
        Some(a) if v.kind == Kind::Anon && a.end() == v.start && Vma { start: a.start, pages: a.pages, ..v } == *a => a.pages += v.pages,
        _ => all.push(v),
    }
}
/// Pages one search for some to swap out looks at in one program.
const SWEEP_MAX: u64 = 8 * SLICE;

impl Space {
    /// Page tables the program may have.
    fn tables_max(&self) -> usize { MAX_TABLES + (self.map_limit / 512) as usize }
    /// Page-table slot for `va`; with `create`, missing tables are allocated (within the quota).
    fn leaf_slot(&mut self, va: u64, create: bool) -> Result<Option<&'static mut u64>, Errno> {
        if !(USER_BASE..USER_END).contains(&va) { return Err(Errno::Fault); }
        let mut t = table(self.root);
        for shift in [39u64, 30, 21] {
            let i = ((va >> shift) & 511) as usize;
            if t[i] & P == 0 {
                if !create { return Ok(None); }
                if self.tables.len() >= self.tables_max() { return Err(Errno::NoMem); }
                self.tables.try_reserve(1).map_err(|_| Errno::NoMem)?;
                let f = try_frame().ok_or(Errno::NoMem)?;
                t[i] = f.at() | P | RW | US;
                self.tables.push(f);
            }
            t = table(t[i]);
        }
        Ok(Some(&mut t[((va >> 12) & 511) as usize]))
    }
    /// (`vmas` is sorted by address, and none lies over another.)
    fn vma_at(&self, va: u64) -> Option<Vma> { self.vmas.get(self.vmas.partition_point(|v| v.start <= va).checked_sub(1)?).filter(|v| va < v.end()).copied() }
    pub fn regions(&self) -> usize { self.vmas.iter().filter(|v| v.kind != Kind::Guard).count() }
    /// Marks one unmapped page as a stack guard so a fault there is reported as an overflow.
    pub fn add_guard(&mut self, va: u64) {
        if self.vmas.try_reserve(1).is_ok() { self.vmas.push(Vma { start: va, pages: 1, write: false, kind: Kind::Guard, cow: false, exec: false, readonly: false }); self.vmas.sort_unstable_by_key(|v| v.start); }
    }
    pub fn is_guard(&self, va: u64) -> bool { self.vma_at(va).is_some_and(|v| v.kind == Kind::Guard) }
    fn find_gap(&self, total: u64) -> Option<u64> {
        let size = total.checked_mul(4096)?;
        let mut cand = self.mmap_base;
        for v in &self.vmas {
            if v.end() <= cand { continue; }
            if v.start >= cand.checked_add(size)? { break; }
            cand = v.end();
        }
        if cand.checked_add(size)? > MMAP_LIMIT { None } else { Some(cand) }
    }
    /// Maps a new region of `pages` pages with an unmapped guard page on each side. Anonymous pages are
    /// zero-filled on first touch (or now with `populate`); `frames` are shared-object frames, already
    /// referenced for this space. Returns the address of the first page.
    /// `at` (not 0) asks for that address: page aligned, inside the mmap area, and free together with its guard
    /// pages; an occupied range is refused with `Exist`, never replaced.
    pub fn mmap_region(&mut self, pages: u64, write: bool, kind: Kind, cow: bool, populate: bool, frames: Vec<u64>, at: u64) -> Result<u64, Errno> {
        let fail = |k: Kind, e: Errno| { if let Kind::Shm(id) = k { crate::shm::detach(id); } Err(e) };
        let Some(new_mapped) = self.mapped.checked_add(pages) else { return fail(kind, Errno::NoMem) };
        let Some(guarded_pages) = pages.checked_add(2) else { return fail(kind, Errno::Inval) };
        let Some(guarded_bytes) = guarded_pages.checked_mul(4096) else { return fail(kind, Errno::Inval) };
        let Some(region_bytes) = pages.checked_mul(4096) else { return fail(kind, Errno::Inval) };
        if pages == 0 || new_mapped > self.map_limit || self.regions() >= sysabi::MMAP_MAX_REGIONS { return fail(kind, Errno::NoMem); }
        if let Kind::Shm(_) = &kind {
            if u64::try_from(frames.len()).ok() != Some(pages) { return fail(kind, Errno::Inval); }
        }
        let start = if at != 0 {
            let Some(lo) = at.checked_sub(4096) else { return fail(kind, Errno::Inval) };
            let Some(hi) = lo.checked_add(guarded_bytes) else { return fail(kind, Errno::Inval) };
            if at & 0xFFF != 0 || at < MMAP_START + 4096 || hi > MMAP_LIMIT { return fail(kind, Errno::Inval); }
            if self.vmas.iter().any(|v| v.start < hi && v.end() > lo) { return fail(kind, Errno::Exist); }
            lo
        } else {
            let Some(start) = self.find_gap(guarded_pages) else { return fail(kind, Errno::NoMem) };
            start
        };
        let Some(va) = start.checked_add(4096) else { return fail(kind, Errno::Inval) };
        let Some(region_end) = va.checked_add(region_bytes) else { return fail(kind, Errno::Inval) };
        if self.vmas.try_reserve(3).is_err() { return fail(kind, Errno::NoMem); }
        // The tables for all of it now (one for each 2 MiB), so that a page fault needs none.
        let mut p = va;
        while p < region_end { if let Err(e) = self.leaf_slot(p, true) { return fail(kind, e); } p = (p | (HUGE_BYTES - 1)) + 1; }
        let mk = |start, pages, kind, write, cow| Vma { start, pages, write, kind, cow, exec: false, readonly: false };
        self.vmas.push(mk(start, 1, Kind::Guard, false, false));
        self.vmas.push(mk(va, pages, kind, write, cow));
        self.vmas.push(mk(region_end, 1, Kind::Guard, false, false));
        self.vmas.sort_unstable_by_key(|v| v.start);
        self.mapped = new_mapped;
        if let Kind::Shm(_) = kind {
            for (i, f) in frames.iter().enumerate() {
                let Some(page_va) = u64::try_from(i).ok().and_then(|n| n.checked_mul(4096)).and_then(|o| va.checked_add(o)) else { return Err(Errno::Inval) };
                *self.leaf_slot(page_va, false).ok().flatten().unwrap() = f | P | US | NX() | if write && !cow { RW } else { 0 };
            }
        } else if populate {
            if !self.fill(va, pages) {
                // Another thread may have found the address and touched a page already: the frames are kept until the next flush.
                let defer = core::mem::replace(&mut self.defer, true);
                let _ = self.munmap(va, region_bytes);
                self.defer = defer;
                return Err(Errno::NoMem);
            }
        }
        Ok(va)
    }
    /// Gives `pages` pages from `va` on their memory now, those that have none yet. False if there is not enough, or if
    /// something else is there by now.
    pub fn fill(&mut self, va: u64, pages: u64) -> bool {
        (0..pages).all(|i| {
            let p = va + i * 4096;
            let Some(v) = self.vma_at(p).filter(|v| v.kind == Kind::Anon) else { return false };
            let Some(slot) = self.leaf_slot(p, false).ok().flatten() else { return false };
            if *slot != 0 { return true; }
            let Some(f) = Frame::for_program() else { return false };
            *slot = f.at() | P | US | user_bits(v.write, v.exec);
            self.pages.push(f);
            true
        })
    }
    /// Maps the first `pages` pages of `file`, private to the space. Each is read when it is touched.
    pub fn mmap_file(&mut self, pages: u64, write: bool, file: Arc<HeldFile>) -> Result<u64, Errno> {
        if self.back.parts() >= sysabi::MMAP_MAX_FILES || !self.back.reserve() { return Err(Errno::NoMem); }
        let va = self.mmap_region(pages, write, Kind::Anon, false, false, Vec::new(), 0)?;
        self.back.add(va, pages, file, !write);
        Ok(va)
    }
    /// Whether some of the space's memory needs no place in the swap.
    pub fn droppable(&self) -> bool { self.back.clean().next().is_some() }
    /// Whether the page at `va` comes from a file and is not there yet.
    pub fn file_missing(&mut self, va: u64) -> bool { self.back.has(va) && self.absent(va) }
    /// Neither there nor swapped out.
    fn absent(&mut self, va: u64) -> bool { self.leaf_slot(va, false).ok().flatten().is_some_and(|s| *s & (P | SWAPBIT) == 0) }
    /// What to read for the page at `va`, if it comes from a file and is not there yet; `room` is for pages the
    /// program did not ask for (`Backing::want`).
    pub fn file_want(&mut self, va: u64, room: u64) -> Option<FileWant> {
        if !self.file_missing(va) { return None; }
        let mut back = core::mem::replace(&mut self.back, Backing::new()); // `absent` needs the rest of the space
        let got = back.want(va, room, |p| self.absent(p));
        self.back = back;
        let (file, off, pages) = got?;
        let len = (pages * 4096).min(file.size().saturating_sub(off)) as usize;
        Some(FileWant { va, file, off, len })
    }
    /// Puts in `data`, a page or less that was read for `w`, `at` bytes on from its beginning. `NoFrame`: try again.
    pub fn install_file(&mut self, w: &FileWant, at: u64, data: &[u8]) -> Fault {
        let va = w.va + at;
        // Another thread may have unmapped it, or mapped something else there.
        if !self.back.from(va).is_some_and(|(f, off)| Arc::ptr_eq(f, &w.file) && off == w.off + at) { return Fault::Segv; }
        let (Some(v), Some(slot)) = (self.vma_at(va), self.leaf_slot(va, false).ok().flatten()) else { return Fault::Segv };
        if *slot & (P | SWAPBIT) != 0 { return Fault::Mapped; }
        let Some(f) = Frame::for_program() else { return Fault::NoFrame };
        // What follows the end of the file is zero, as the frame is.
        frame_bytes(f.at())[..data.len()].copy_from_slice(data);
        *slot = f.at() | P | US | ACCESSED | user_bits(v.write, v.exec);
        self.pages.push(f);
        FAULTS.fetch_add(1, Ordering::Relaxed);
        Fault::Mapped
    }
    /// The page at `va` cannot be read: touching it ends the program.
    pub fn lose_file_page(&mut self, w: &FileWant) {
        // An I/O error for an old mapping must not poison a newer mapping at the same address.
        if !self.back.from(w.va).is_some_and(|(f, off)| Arc::ptr_eq(f, &w.file) && off == w.off) { return; }
        if let Some(slot) = self.leaf_slot(w.va, false).ok().flatten() { if *slot & P == 0 { *slot = SWAPBIT; } }
    }
    /// Marks the region starting at `va` as one that can never become writable (its file was opened for reading).
    pub fn hold_readonly(&mut self, va: u64) { if let Some(v) = self.vmas.iter_mut().find(|v| v.start == va) { v.readonly = true; } }
    /// Checks that `[addr, end)` lies in mmap regions (never guards) and covers shared regions whole.
    fn range_ok(&self, addr: u64, end: u64) -> bool {
        let mut p = addr;
        while p < end {
            let Some(v) = self.vma_at(p) else { return false };
            if v.kind == Kind::Guard { return false; }
            if matches!(v.kind, Kind::Shm(_) | Kind::Huge) && !(addr <= v.start && end >= v.end()) { return false; }
            p = v.end().min(end);
        }
        true
    }
    /// The regions once those at `addr` and `end` are cut and what is between has another protection (`prot`: write, execute,
    /// and whether rights are only taken away) or is taken out. Pieces of one region that are alike again become one. `NoMem` if
    /// that made too many: it is made before any page table entry or shared object is touched.
    fn split_plan(&self, addr: u64, end: u64, prot: Option<(bool, bool, bool)>) -> Result<Vec<Vma>, Errno> {
        let mut out: Vec<Vma> = Vec::new();
        out.try_reserve(self.vmas.len() + 2).map_err(|_| Errno::NoMem)?;
        for &v in &self.vmas {
            if v.end() <= addr || v.start >= end || v.kind == Kind::Guard { join(&mut out, v); continue; }
            let (lo, hi) = (v.start.max(addr), v.end().min(end));
            if v.start < lo { join(&mut out, Vma { pages: (lo - v.start) / 4096, ..v }); }
            match prot {
                Some((w, x, revoke_only)) => join(&mut out, Vma {
                    start: lo, pages: (hi - lo) / 4096,
                    write: w && (!revoke_only || v.write),
                    exec: x && (!revoke_only || v.exec), ..v
                }),
                None => {} // shared references are released after the page tables no longer map them
            }
            if v.end() > hi { join(&mut out, Vma { start: hi, pages: (v.end() - hi) / 4096, ..v }); }
        }
        if out.len() > VMAS_MAX && out.len() > self.vmas.len() { return Err(Errno::NoMem); }
        Ok(out)
    }
    /// Gives a frame back now, or after the next shootdown when other CPUs may still hold a translation.
    fn release(&mut self, f: Frame) { if self.defer { self.later.push(f); } }
    /// Frees what `defer` held back. Call after a TLB shootdown.
    pub fn flush_later(&mut self) {
        self.later.clear();
        self.later_blocks.clear();
        // Shared-object references dropped by `munmap`: the object may free its frames now that no CPU maps them.
        for id in self.later_shm.drain(..) { crate::shm::detach(id); }
    }
    /// How many bytes of `[addr, addr + len)` one hold of the scheduler's lock may change: no more than a slice, and shared
    /// objects and huge pages whole. The range is checked as a whole (`range_ok`), so nothing is done of one that is wrong.
    pub fn slice(&self, addr: u64, len: u64) -> Result<u64, Errno> {
        if addr & 0xFFF != 0 || len == 0 || len > (1 << 38) { return Err(Errno::Inval); }
        let end = addr.checked_add(len.div_ceil(4096) * 4096).ok_or(Errno::Inval)?;
        if !self.range_ok(addr, end) { return Err(Errno::Inval); }
        let cut = addr + SLICE * 4096;
        if cut >= end { return Ok(len); }
        let cut = match self.vma_at(cut) { Some(v) if matches!(v.kind, Kind::Shm(_) | Kind::Huge) => if v.start > addr { v.start } else { v.end() }, _ => cut };
        Ok(if cut >= end { len } else { cut - addr })
    }
    /// Unmaps whole pages in `[addr, addr + len)` of mmap regions. The caller makes sure no other
    /// thread of this space is running.
    pub fn munmap(&mut self, addr: u64, len: u64) -> Result<(), Errno> {
        if addr & 0xFFF != 0 || len == 0 || len > (1 << 38) { return Err(Errno::Inval); }
        let rounded = len.div_ceil(4096).checked_mul(4096).ok_or(Errno::Inval)?;
        let end = addr.checked_add(rounded).ok_or(Errno::Inval)?;
        if !self.range_ok(addr, end) { return Err(Errno::Inval); }
        if !self.back.reserve() { return Err(Errno::NoMem); }
        let next_vmas = self.split_plan(addr, end, None)?;
        // Shared pages written through this mapping are noted before their entries go.
        let shared: Vec<(u32, u64, u64)> = self.vmas.iter().filter_map(|v| match v.kind { Kind::Shm(id) if v.start < end && v.end() > addr => Some((id, v.start.max(addr), v.end().min(end))), _ => None }).collect();
        if self.defer { self.later_shm.try_reserve(shared.len()).map_err(|_| Errno::NoMem)?; }
        for &(id, lo, hi) in &shared { self.note_dirty(id, lo, hi); }
        let mut removed = 0;
        let mut p = addr;
        while p < end {
            if self.vma_at(p).is_some_and(|v| v.kind == Kind::Huge) {
                if p & (HUGE_BYTES - 1) == 0 { self.release_huge(p); }
                removed += 1;
                p += 4096;
                continue;
            }
            if let Ok(Some(slot)) = self.leaf_slot(p, false) {
                if *slot & P != 0 {
                    let f = *slot & ADDR;
                    *slot = 0;
                    x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(p));
                    if let Some(f) = self.pages.take(f) { self.release(f); }
                } else if *slot & SWAPBIT != 0 {
                    *slot = 0;
                    if let Some(mut sl) = self.swapped.remove(&p) { if let Some(f) = sl.take_limbo() { self.release(f); } }
                }
            }
            removed += 1;
            p += 4096;
        }
        self.vmas = next_vmas;
        // range_ok requires shared objects to be covered whole: one detach per removed region.
        for (id, _, _) in shared { if self.defer { self.later_shm.push(id); } else { crate::shm::detach(id); } }
        self.back.cut(addr, end);
        // A file mapping that loses pages can no longer be written back.
        self.files.retain(|f| f.start + f.len.div_ceil(4096) * 4096 <= addr || f.start >= end);
        self.mapped = self.mapped.saturating_sub(removed);
        // Guard pages with no region next to them are not needed any more.
        let beside = |a: Option<&Vma>, at: u64| a.is_some_and(|a| a.kind != Kind::Guard && (a.end() == at || a.start == at));
        let all = core::mem::take(&mut self.vmas);
        let stays = |i: usize, v: &Vma| v.kind != Kind::Guard || !(MMAP_START..MMAP_LIMIT).contains(&v.start)
            || beside(i.checked_sub(1).and_then(|k| all.get(k)), v.start) || beside(all.get(i + 1), v.end());
        self.vmas = all.iter().enumerate().filter(|(i, v)| stays(*i, v)).map(|(_, v)| *v).collect();
        Ok(())
    }
    /// Changes read/write protection of mmap pages. Shared copy-on-write pages stay read-only until written.
    pub fn mprotect(&mut self, addr: u64, len: u64, write: bool) -> Result<(), Errno> { self.protect(addr, len, write, false) }
    /// Makes mapped program pages in `addr..addr + len` read-only for good (RELRO: the GOT and other data the
    /// loader relocated). Pages outside the mapping area only; nothing can make them writable again.
    pub fn seal_readonly(&mut self, addr: u64, len: u64) {
        let mut p = addr & !0xFFF;
        let end = addr.saturating_add(len);
        while p < end {
            if !(MMAP_START..MMAP_LIMIT).contains(&p) {
                if let Ok(Some(slot)) = self.leaf_slot(p, false) {
                    if *slot & P != 0 { *slot &= !RW; x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(p)); }
                }
            }
            p += 4096;
        }
    }
    /// Like `mprotect`, and `exec` makes private anonymous pages executable (and read-only: W^X).
    pub fn protect(&mut self, addr: u64, len: u64, write: bool, exec: bool) -> Result<(), Errno> {
        self.protect_inner(addr, len, write, exec, false)
    }
    /// Before changing permissions in a shared address space, remove permissions that the target
    /// disallows, but grant nothing new. The caller must wait for a global TLB acknowledgement
    /// before calling `protect` to publish the requested permissions.
    pub fn prepare_protect(&mut self, addr: u64, len: u64, write: bool, exec: bool) -> Result<(), Errno> {
        self.protect_inner(addr, len, write, exec, true)
    }
    /// Whether `[addr, addr + len)` may get this protection; answers its end.
    pub fn may_protect(&self, addr: u64, len: u64, write: bool, exec: bool) -> Result<u64, Errno> {
        if addr & 0xFFF != 0 || len == 0 || len > (1 << 38) || (write && exec) { return Err(Errno::Inval); }
        let rounded = len.div_ceil(4096).checked_mul(4096).ok_or(Errno::Inval)?;
        let end = addr.checked_add(rounded).ok_or(Errno::Inval)?;
        if !self.range_ok(addr, end) { return Err(Errno::Inval); }
        if write && self.vmas.iter().any(|v| v.readonly && v.start < end && v.end() > addr) { return Err(Errno::Acces); }
        if exec {
            let mut p = addr;
            while p < end { let v = self.vma_at(p).unwrap(); if v.kind != Kind::Anon || v.cow { return Err(Errno::Inval); } p = v.end().min(end); }
        }
        Ok(end)
    }
    fn protect_inner(&mut self, addr: u64, len: u64, write: bool, exec: bool, revoke_only: bool) -> Result<(), Errno> {
        let end = self.may_protect(addr, len, write, exec)?;
        self.vmas = self.split_plan(addr, end, Some((write, exec, revoke_only)))?;
        if write && !revoke_only { self.back.writable(addr, end); }
        let mut p = addr;
        while p < end {
            let v = self.vma_at(p).unwrap();
            if v.kind == Kind::Huge {
                if p & (HUGE_BYTES - 1) == 0 { if let Some(pd) = self.pd_slot(p, false) { let rw = v.write && (!revoke_only || *pd & RW != 0); *pd = (*pd & !RW) | if rw { RW } else { 0 }; x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(p)); } }
                p += 4096;
                continue;
            }
            if let Ok(Some(slot)) = self.leaf_slot(p, false) {
                if *slot & P != 0 {
                    let f = *slot & ADDR;
                    let owned = self.pages.has(f);
                    let rw = v.write && (!v.cow || owned) && (!revoke_only || *slot & RW != 0);
                    let x = v.exec && (!revoke_only || *slot & NX() == 0);
                    *slot = (*slot & !(RW | NX())) | user_bits(rw, x);
                    x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(p));
                }
            }
            p += 4096;
        }
        Ok(())
    }
    /// Page-fault service for the mmap area, without allocating: fills a missing anonymous page from the
    /// frame pool, or breaks copy-on-write. Present pages are left alone (a stale translation is refreshed).
    pub fn fault_in(&mut self, va: u64, write: bool, exec: bool) -> Fault {
        let va = va & !0xFFF;
        let Some(v) = self.vma_at(va) else { return Fault::Segv };
        if v.kind == Kind::Guard { return Fault::Guard; }
        if (exec && !v.exec) || (write && !v.write) { return Fault::Segv; }
        if v.kind == Kind::Huge { return Fault::Mapped; }
        let Some(slot) = self.leaf_slot(va, false).ok().flatten() else { return Fault::Segv };
        let e = *slot;
        if e & P == 0 {
            if v.kind != Kind::Anon { return Fault::Segv; }
            if e & SWAPBIT != 0 {
                // The page was swapped out. In memory it is unpacked now; on disk the kernel task must fetch it first.
                match self.swapped.get(&va) {
                    None => return Fault::Segv,
                    Some(Slot::Disk { .. }) | Some(Slot::Limbo(..)) => { swap::want(va); return Fault::Wait; }
                    Some(Slot::Ram(_)) => {}
                }
                let Some(f) = pool_take() else { return Fault::NoFrame };
                let Some(mut sw) = self.swapped.remove(&va) else { return Fault::Segv };
                let Some(data) = sw.take_ram() else { return Fault::Segv };
                if !unpack(&data, frame_bytes(f.at())) { return Fault::Segv; }
                *slot = f.at() | P | US | user_bits(v.write, v.exec);
                self.pages.push(f);
                SWAP_INS.fetch_add(1, Ordering::Relaxed);
                FAULTS.fetch_add(1, Ordering::Relaxed);
                return Fault::Mapped;
            }
            // It comes from a file: the kernel task reads it first.
            if self.back.has(va) { swap::want(va); return Fault::Wait; }
            let Some(f) = pool_take() else { return Fault::NoFrame };
            *slot = f.at() | P | US | user_bits(v.write, v.exec);
            self.pages.push(f);
            FAULTS.fetch_add(1, Ordering::Relaxed);
            return Fault::Mapped;
        }
        if write && e & RW == 0 {
            let old = e & ADDR;
            if v.cow && !self.pages.has(old) {
                let Some(f) = pool_take() else { return Fault::NoFrame };
                read_frame(old, 0, frame_bytes(f.at()));
                *slot = f.at() | P | US | RW | NX();
                self.pages.push(f);
                FAULTS.fetch_add(1, Ordering::Relaxed);
            } else {
                *slot |= RW;
            }
            x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(va));
        }
        Fault::Mapped
    }
    /// Page-directory slot (2 MiB granularity) for `va`; with `create`, the upper tables are allocated.
    fn pd_slot(&mut self, va: u64, create: bool) -> Option<&'static mut u64> {
        let mut t = table(self.root);
        for shift in [39u64, 30] {
            let i = ((va >> shift) & 511) as usize;
            if t[i] & P == 0 {
                if !create || self.tables.len() >= self.tables_max() || self.tables.try_reserve(1).is_err() { return None; }
                let f = try_frame()?;
                t[i] = f.at() | P | RW | US;
                self.tables.push(f);
            }
            t = table(t[i]);
        }
        Some(&mut t[((va >> 21) & 511) as usize])
    }
    fn release_huge(&mut self, va: u64) {
        let Some(pd) = self.pd_slot(va, false) else { return };
        if *pd & P == 0 { return; }
        let f = *pd & ADDR & !0x1F_FFFF;
        *pd = 0;
        x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(va));
        if let Some(i) = self.huge.iter().position(|h| h.at() == f) {
            let b = self.huge.swap_remove(i);
            if self.defer { self.later_blocks.push(Arc::new(b)); }
        }
    }
    /// Maps `count` 2 MiB pages of zeroed anonymous memory, 2 MiB aligned, allocated at once.
    pub fn mmap_huge(&mut self, count: u64, write: bool) -> Result<u64, Errno> {
        let pages = count.checked_mul(sysabi::HUGE_PAGES).ok_or(Errno::Inval)?;
        let mapped = self.mapped.checked_add(pages).ok_or(Errno::NoMem)?;
        let gap_pages = pages.checked_add(2).and_then(|n| n.checked_add(sysabi::HUGE_PAGES)).ok_or(Errno::Inval)?;
        // Huge pages are parts of the kernel's heap: no more of them than every program could always have.
        if count == 0 || mapped > self.map_limit || self.huge_pages().saturating_add(pages) > sysabi::MMAP_MAX_PAGES || self.regions() >= sysabi::MMAP_MAX_REGIONS { return Err(Errno::NoMem); }
        let start = self.find_gap(gap_pages).ok_or(Errno::NoMem)?;
        let va = start.checked_add(4096).and_then(|n| n.checked_add(HUGE_BYTES - 1)).ok_or(Errno::Inval)? & !(HUGE_BYTES - 1);
        let huge_bytes = count.checked_mul(HUGE_BYTES).ok_or(Errno::Inval)?;
        let region_end = va.checked_add(huge_bytes).ok_or(Errno::Inval)?;
        self.vmas.try_reserve(3).map_err(|_| Errno::NoMem)?;
        self.huge.try_reserve(usize::try_from(count).map_err(|_| Errno::NoMem)?).map_err(|_| Errno::NoMem)?;
        for i in 0..count { let p = va.checked_add(i.checked_mul(HUGE_BYTES).ok_or(Errno::Inval)?).ok_or(Errno::Inval)?; self.pd_slot(p, true).ok_or(Errno::NoMem)?; }
        let mut got: Vec<Block> = Vec::new();
        got.try_reserve(usize::try_from(count).map_err(|_| Errno::NoMem)?).map_err(|_| Errno::NoMem)?;
        for _ in 0..count {
            got.push(Block::new(HUGE_BYTES as usize, HUGE_BYTES as usize).ok_or(Errno::NoMem)?);
        }
        for (i, f) in got.into_iter().enumerate() {
            *self.pd_slot(va.checked_add(u64::try_from(i).map_err(|_| Errno::Inval)?.checked_mul(HUGE_BYTES).ok_or(Errno::Inval)?).ok_or(Errno::Inval)?, false).unwrap() = f.at() | P | US | PS | NX() | if write { RW } else { 0 };
            self.huge.push(f);
        }
        let mk = |start, pages, kind, write| Vma { start, pages, write, kind, cow: false, exec: false, readonly: false };
        self.vmas.push(mk(va - 4096, 1, Kind::Guard, false));
        self.vmas.push(mk(va, pages, Kind::Huge, write));
        self.vmas.push(mk(region_end, 1, Kind::Guard, false));
        self.vmas.sort_unstable_by_key(|v| v.start);
        self.mapped = mapped;
        Ok(va)
    }
    /// Moves one present, owned page into the in-memory swap. Without `raw`, a page that does not shrink by a
    /// quarter stays resident; with it, such a page is kept uncompressed (to be written to disk later).
    fn swap_out(&mut self, p: u64, slot: &mut u64, raw: bool) -> bool {
        let e = *slot;
        let f = e & ADDR;
        if e & P == 0 || !self.pages.has(f) { return false; }
        if self.back.clean_at(p) {
            // It is in its file: read again when it is touched.
            *slot = 0;
            x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(p));
            drop(self.pages.take(f)); // as below
            return true;
        }
        if !swap::room(1) { return false; }
        let page = frame_bytes(f);
        let mut data = lz4_flex::block::compress(page);
        if data.len() > 3072 { if !raw { return false; } data = page.to_vec(); }
        self.swapped.insert(p, Slot::ram(data));
        *slot = SWAPBIT;
        x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(p));
        drop(self.pages.take(f)); // no other CPU runs this space, and this one flushed the entry
        true
    }
    /// Swaps out the caller's own pages in `[addr, addr + len)` (`raw`: also those that do not compress).
    /// The caller makes sure no other thread of this space is running.
    pub fn pageout(&mut self, addr: u64, len: u64, raw: bool) -> Result<u64, Errno> {
        if addr & 0xFFF != 0 || len == 0 || len > (1 << 38) { return Err(Errno::Inval); }
        let rounded = len.div_ceil(4096).checked_mul(4096).ok_or(Errno::Inval)?;
        let end = addr.checked_add(rounded).ok_or(Errno::Inval)?;
        if !self.range_ok(addr, end) { return Err(Errno::Inval); }
        let mut p = addr;
        let mut moved = 0;
        while p < end {
            if self.vma_at(p).is_some_and(|v| v.kind == Kind::Anon) {
                if let Ok(Some(slot)) = self.leaf_slot(p, false) { if self.swap_out(p, slot, raw) { moved += 1; } }
            }
            p += 4096;
        }
        Ok(moved)
    }
    /// `pageout` for a space with other running threads: the pages go to limbo (see `reclaim_limbo`) and the
    /// caller finishes with a shootdown and `finish_limbo`. Pages that do not compress are moved as well.
    pub fn pageout_limbo(&mut self, addr: u64, len: u64) -> Result<u64, Errno> {
        if addr & 0xFFF != 0 || len == 0 || len > (1 << 38) { return Err(Errno::Inval); }
        let rounded = len.div_ceil(4096).checked_mul(4096).ok_or(Errno::Inval)?;
        let end = addr.checked_add(rounded).ok_or(Errno::Inval)?;
        if !self.range_ok(addr, end) { return Err(Errno::Inval); }
        let mut moved = 0;
        let mut p = addr;
        while p < end {
            if self.vma_at(p).is_some_and(|v| v.kind == Kind::Anon) {
                if let Ok(Some(slot)) = self.leaf_slot(p, false) {
                    let a = entry(slot);
                    let e = a.load(Ordering::SeqCst);
                    if e & P == 0 { p += 4096; continue; }
                    if let Some(f) = self.pages.take(e & ADDR) {
                        a.swap(SWAPBIT, Ordering::SeqCst);
                        self.swapped.insert(p, Slot::limbo(f));
                        moved += 1;
                    }
                }
            }
            p += 4096;
        }
        Ok(moved)
    }
    /// Looks for up to `want` anonymous pages to swap out, on from where the last search stopped and once around, and has
    /// `take` move each. Pages touched since the last round (accessed bit) get a second chance unless `any`. With the
    /// swap full only pages that can be read from their file again go. Answers how many were taken.
    fn sweep(&mut self, want: u64, any: bool, pins: &[(u64, u64)], mut take: impl FnMut(&mut Self, u64, &mut u64) -> bool) -> u64 {
        let full = !swap::room(1);
        let mut regions: Vec<(u64, u64)> = if full { self.back.clean().collect() }
            else { self.vmas.iter().filter(|v| v.kind == Kind::Anon).map(|v| (v.start, v.end())).collect() };
        regions.sort_unstable();
        let (mut got, mut seen) = (0, 0);
        let hand = crate::pressure::around(self.hand, |i| regions.get(i).copied(), |p| {
            // (A program in need waits for this, and everybody else for the lock: no more than so many are looked at.)
            if got >= want || seen >= SWEEP_MAX || (!full && !swap::room(1)) { return None; }
            seen += 1;
            // No table there: nothing in the whole 2 MiB.
            let Ok(Some(slot)) = self.leaf_slot(p, false) else { return Some((p | (HUGE_BYTES - 1)) + 1) };
            let next = Some(p + 4096);
            let a = entry(slot);
            let e = a.load(Ordering::SeqCst);
            if e & P == 0 || pinned(pins, p) { return next; }
            if !any && e & ACCESSED != 0 { a.fetch_and(!ACCESSED, Ordering::SeqCst); return next; }
            if take(self, p, slot) { got += 1; }
            next
        });
        self.hand = hand;
        got
    }
    /// Memory pressure: swaps out up to `want` pages (see `sweep`). The caller makes sure no other CPU runs this space.
    pub fn reclaim(&mut self, want: u64, any: bool, pins: &[(u64, u64)]) -> u64 { self.sweep(want, any, pins, |sp, p, slot| sp.swap_out(p, slot, true)) }
    /// Like `reclaim`, for a space that may be running on other CPUs: the entries are cleared atomically and the
    /// frames are kept (as limbo slots) until `finish_limbo`, which the caller runs after a TLB shootdown.
    pub fn reclaim_limbo(&mut self, want: u64, any: bool, pins: &[(u64, u64)]) -> u64 {
        self.sweep(want, any, pins, |sp, p, slot| {
            let a = entry(slot);
            let Some(f) = sp.pages.take(a.load(Ordering::SeqCst) & ADDR) else { return false };
            a.swap(SWAPBIT, Ordering::SeqCst);
            sp.swapped.insert(p, Slot::limbo(f));
            true
        })
    }
    /// Completes `reclaim_limbo` once no CPU holds a translation of these pages: compresses them and frees the frames.
    pub fn finish_limbo(&mut self, through: u64) -> u64 {
        let vas: Vec<u64> = self.swapped.iter().filter(|(_, s)| s.ready_after(through)).map(|(v, _)| *v).collect();
        let mut done = 0;
        for va in vas {
            let Some(f) = self.swapped.get_mut(&va).and_then(|s| s.take_limbo()) else { continue };
            if self.back.clean_at(va) {
                // It is in its file: read again when it is touched.
                if let Some(slot) = self.leaf_slot(va, false).ok().flatten() { *slot = 0; }
                self.swapped.remove(&va);
                drop(f); // every CPU has flushed (see above)
                done += 1;
                continue;
            }
            let page = frame_bytes(f.at());
            let mut data = lz4_flex::block::compress(page);
            if data.len() > 3072 { data = page.to_vec(); }
            if swap::RAM_BYTES.load(Ordering::Relaxed) + data.len() as u64 > sysabi::SWAP_MAX_BYTES {
                // No room in the swap: map the page again as it was.
                let (w, x) = self.vma_at(va).map_or((false, false), |v| (v.write, v.exec));
                if let Some(slot) = self.leaf_slot(va, false).ok().flatten() { *slot = f.at() | P | US | user_bits(w, x); self.pages.push(f); self.swapped.remove(&va); }
                continue;
            }
            self.swapped.insert(va, Slot::ram(data));
            drop(f); // every CPU has flushed (see above)
            done += 1;
        }
        done
    }
    /// The disk location of the swapped page at `va`, if it is on disk.
    pub fn disk_slot(&self, va: u64) -> Option<(u32, u16)> {
        match self.swapped.get(&va) { Some(Slot::Disk { cluster, idx }) => Some((*cluster, *idx)), _ => None }
    }
    /// The next pages after `va` that lie in cluster `cluster`, nearest first, at most `max`.
    pub fn cluster_after(&self, va: u64, cluster: u32, max: usize) -> Vec<(u64, u16)> {
        self.swapped.range(va + 1..).take(2 * swap::CLUSTER_PAGES)
            .filter_map(|(v, s)| match s { Slot::Disk { cluster: c, idx } if *c == cluster => Some((*v, *idx)), _ => None }).take(max).collect()
    }
    /// In-memory swapped pages (address, data), at most `max`, for writing to disk.
    pub fn ram_entries(&self, max: usize) -> Vec<(u64, Vec<u8>)> {
        let mut out = Vec::new();
        for (va, s) in &self.swapped {
            if out.len() >= max { break; }
            if let Slot::Ram(d) = s { out.push((*va, d.clone())); }
        }
        out
    }
    /// True if the page at `va` is still the same in-memory entry (`data`).
    pub fn ram_matches(&self, va: u64, data: &[u8]) -> bool { matches!(self.swapped.get(&va), Some(Slot::Ram(d)) if d.as_slice() == data) }
    /// Replaces an in-memory entry by its place on disk. The cluster must be registered already.
    pub fn mark_disk(&mut self, va: u64, cluster: u32, idx: u16) { self.swapped.insert(va, Slot::disk(cluster, idx)); }
    /// Brings a disk page back with its unpacked contents. 1 installed, 0 try again later, 2 the page is lost.
    pub fn install_page(&mut self, va: u64, cluster: u32, idx: u16, data: &[u8]) -> u8 {
        if self.disk_slot(va) != Some((cluster, idx)) { return 1; }
        let Some(v) = self.vma_at(va) else { return 2 };
        let Some(f) = Frame::for_program() else { return 0 };
        let Some(slot) = self.leaf_slot(va, false).ok().flatten() else { return 2 };
        if !unpack(data, frame_bytes(f.at())) { self.swapped.remove(&va); return 2; }
        // Marked as used, so the next reclaim pass does not take it back before the program gets to it.
        *slot = f.at() | P | US | ACCESSED | user_bits(v.write, v.exec);
        self.pages.push(f);
        self.swapped.remove(&va);
        SWAP_INS.fetch_add(1, Ordering::Relaxed);
        1
    }
    /// Gives up on a page that cannot be read back; touching it ends the process.
    pub fn lose_page(&mut self, va: u64, cluster: u32, idx: u16) {
        if self.disk_slot(va) == Some((cluster, idx)) { self.swapped.remove(&va); }
    }
    /// Tells the shared object `id` if this space wrote to its pages in `[lo, hi)` (the CPU set the dirty bit).
    pub fn note_dirty(&mut self, id: u32, lo: u64, hi: u64) {
        let mut va = lo & !0xFFF;
        while va < hi {
            if let Ok(Some(e)) = self.leaf_slot(va, false) { if *e & P != 0 && *e & DIRTY != 0 { crate::shm::mark_dirty(id); return; } }
            va += 4096;
        }
    }
    /// Pages of this process that are really present, region count and the mapped (committed) total.
    pub fn mapped_pages(&self) -> u64 { self.mapped }
}

impl Drop for Space {
    fn drop(&mut self) {
        for v in self.vmas.clone() { if let Kind::Shm(id) = v.kind { self.note_dirty(id, v.start, v.end()); crate::shm::detach(id); } }
        self.swapped.clear();
        self.flush_later();
        debug_assert_eq!(self.root, self.top.at());
    }
}

/// True if the page at `p` overlaps a buffer that the kernel still has to read or write for a blocked program.
fn pinned(pins: &[(u64, u64)], p: u64) -> bool { pins.iter().any(|&(a, l)| l != 0 && a < p.saturating_add(4096) && a.saturating_add(l) > p) }

/// Unpacks a swapped page: 4096 bytes are stored as they are, anything shorter is LZ4.
fn unpack(data: &[u8], out: &mut [u8]) -> bool {
    if data.len() == 4096 { out.copy_from_slice(data); true } else { lz4_flex::block::decompress_into(data, out).is_ok_and(|n| n == 4096) }
}

/// Verify the live paging policy in a disposable address space before
/// admitting a user program. The test space is never activated.
pub fn user_policy_self_check() -> bool {
    let Some(mut space) = Space::new() else { return false; };
    let code = USER_BASE + 4096;
    let data = code + 4096;
    let end = data + 4096;
    let dma_first_va = DMA_BASE;
    let dma_first_ok = match space.map_dma(dma_first_va, 1) {
        Some(p) => p != 0 && space.dma_contains(dma_first_va, 4096)
            && space.unmap_dma(dma_first_va) && !space.dma_contains(dma_first_va, 4096),
        None => false,
    };
    let dma_second_va = DMA_BASE + space.dma_next as u64;
    let dma_second_ok = dma_second_va == dma_first_va + 4096 && match space.map_dma(dma_second_va, 1) {
        Some(p) => p != 0 && space.dma_contains(dma_second_va, 4096)
            && space.unmap_dma(dma_second_va) && !space.dma_contains(dma_second_va, 4096),
        None => false,
    };
    space.map_user(code, false, true).is_ok()
        && space.map_user(data, true, false).is_ok()
        && space.map_user(code, true, false).is_err()
        && space.map_user(data, false, true).is_err()
        && space.map_user(end, true, true).is_err()
        && space.user_buffer(code, 8192, false)
        && !space.user_buffer(code, 8192, true)
        && space.user_buffer(data, 4096, true)
        && !space.user_buffer(end - 1, 2, true)
        && !space.user_buffer(u64::MAX - 1, 4, false)
        && !space.user_buffer(data | (1 << 48), 1, false)
        && dma_first_ok && dma_second_ok
}
