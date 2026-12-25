//! Files behind private mappings (`mmap` with `MAP_FILE`). The file system holds such a file as it was when it was
//! mapped (`vfs::Held`), and a page of it is read when the program first touches it: `paging::Space` knows which pages
//! come from where, `proc::serve_pageins` brings them, as it does with pages from the swap area.
use alloc::vec::Vec;

/// A file held for mappings. All of a file's mappings that came from one `mmap` share it; the last one lets go of it.
pub struct HeldFile(Option<vfs::Held>);

/// Let go of by programs, on whatever CPU they ended: the kernel task tells the file system.
static LET_GO: crate::klock::Mutex<Vec<vfs::Held>> = crate::klock::Mutex::new(Vec::new());

impl HeldFile {
    pub fn new(h: vfs::Held) -> HeldFile { HeldFile(Some(h)) }
    pub fn held(&self) -> Option<&vfs::Held> { self.0.as_ref() }
    pub fn size(&self) -> u64 { self.0.as_ref().map_or(0, |h| h.size) }
}
impl Drop for HeldFile {
    fn drop(&mut self) { if let Some(h) = self.0.take() { x86_64::instructions::interrupts::without_interrupts(|| LET_GO.lock().push(h)); } }
}

/// The files nothing is mapped from any more.
pub fn take_let_go() -> Vec<vfs::Held> { x86_64::instructions::interrupts::without_interrupts(|| core::mem::take(&mut *LET_GO.lock())) }
