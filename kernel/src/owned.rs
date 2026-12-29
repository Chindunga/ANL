//! Memory handed out by address, with an owner. A page frame or a block is taken as a value and goes back when that
//! value is dropped, so an early return cannot leak it and nothing can give it back twice. The address (`at`) is
//! only a number: a page table or a device may still hold it when the owner lets go, so whoever drops one of these
//! says at that place why no CPU (TLB shootdown) and no device (IOMMU, bus mastering) can reach it any more.
use crate::paging;
use crate::frameset::Set;

/// One 4 KiB page frame from the frame pool (or the kernel heap), identity mapped.
pub struct Frame(u64);
impl Frame {
    /// Takes over a frame. Only `paging` makes these, from a frame nothing else owns.
    pub(crate) fn own(at: u64) -> Frame { Frame(at) }
    /// A zeroed frame, for callers that handle there being none (fault injection may refuse it).
    pub fn new() -> Option<Frame> { paging::try_frame() }
    /// A zeroed frame for a page of a program: never out of the kernel's heap, which programs cannot use up so.
    pub fn for_program() -> Option<Frame> { paging::program_frame() }
    pub fn at(&self) -> u64 { self.0 }
    /// Gives up the handle: the frame stays allocated for good (the kernel's own tables, the clock page).
    pub fn keep(self) -> u64 { core::mem::ManuallyDrop::new(self).0 }
}
impl Drop for Frame { fn drop(&mut self) { paging::free_frame(self.0); } }

/// Physically contiguous zeroed bytes of the kernel heap: huge pages, DMA buffers, IOMMU tables.
pub struct Block { at: u64, size: usize, align: usize }
impl Block {
    pub fn new(size: usize, align: usize) -> Option<Block> { paging::alloc_block(size, align).map(|at| Block { at, size, align }) }
    pub fn at(&self) -> u64 { self.at }
    pub fn size(&self) -> usize { self.size }
    /// Gives up the handle: the block stays allocated for good.
    pub fn keep(self) -> u64 { core::mem::ManuallyDrop::new(self).at }
}
impl Drop for Block { fn drop(&mut self) { paging::free_block(self.at, self.size, self.align); } }

/// The frames a program's pages are in. Each is found and taken out at the same cost however many there are (`frameset`).
pub struct Frames(Set);
impl Frames {
    pub fn new() -> Frames { Frames(Set::new()) }
    pub fn len(&self) -> usize { self.0.len() }
    fn number(at: u64) -> u32 { u32::try_from(at >> 12).unwrap_or(0) }
    /// Whether the frame at `at` is one of them (rather than shared, or a device's).
    pub fn has(&self, at: u64) -> bool { self.0.has(&paging::FrameNotes, Frames::number(at)) }
    pub fn push(&mut self, f: Frame) {
        assert!(self.0.put(&paging::FrameNotes, Frames::number(f.0)), "a program's frame comes from `Frame::for_program`");
        f.keep();
    }
    pub fn take(&mut self, at: u64) -> Option<Frame> { self.0.take(&paging::FrameNotes, Frames::number(at)).then(|| Frame(at)) }
}
impl Drop for Frames { fn drop(&mut self) { while let Some(n) = self.0.pop(&paging::FrameNotes) { drop(Frame((n as u64) << 12)); } } }
