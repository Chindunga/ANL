//! Helpers shared by the fuzz targets.
use vfs::{FsError, Sectors};

/// Sectors backed by fuzzer bytes, padded to whole sectors; out-of-range access is an I/O error, never a panic.
#[derive(Clone)]
pub struct Disk(pub std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

impl Disk {
    pub fn new(data: &[u8]) -> Disk {
        let mut v = data.to_vec();
        v.resize(data.len().div_ceil(512).max(1) * 512, 0);
        Disk(std::rc::Rc::new(std::cell::RefCell::new(v)))
    }
}

impl Sectors for Disk {
    fn sector_count(&self) -> u64 { (self.0.borrow().len() / 512) as u64 }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> Result<(), FsError> {
        let d = self.0.borrow();
        let o = lba.checked_mul(512).and_then(|o| usize::try_from(o).ok()).ok_or(FsError::Io)?;
        let src = o.checked_add(b.len()).and_then(|e| d.get(o..e)).ok_or(FsError::Io)?;
        b.copy_from_slice(src);
        Ok(())
    }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> Result<(), FsError> {
        let mut d = self.0.borrow_mut();
        let o = lba.checked_mul(512).and_then(|o| usize::try_from(o).ok()).ok_or(FsError::Io)?;
        let dst = o.checked_add(b.len()).and_then(|e| d.get_mut(o..e)).ok_or(FsError::Io)?;
        dst.copy_from_slice(b);
        Ok(())
    }
}

/// Walks a volume: lists folders (depth and count limited), stats and reads files, then tries a few writes.
pub fn exercise(v: &mut dyn vfs::Volume) {
    let _ = (v.fs_name(), v.label(), v.serial(), v.capacity());
    let mut todo = vec![String::from("/")];
    let mut seen = 0;
    while let Some(dir) = todo.pop() {
        let Ok(list) = v.list(&dir) else { continue };
        for e in list.into_iter().take(64) {
            seen += 1;
            if seen > 256 { return; }
            let p = if dir == "/" { format!("/{}", e.name) } else { format!("{}/{}", dir, e.name) };
            let _ = v.stat(&p);
            if e.dir { if p.matches('/').count() < 6 { todo.push(p); } } else { let _ = v.read(&p); }
        }
    }
    let _ = v.check();
    if !v.read_only() {
        let _ = v.make_dir("/fz");
        let _ = v.write("/fz/a", b"fuzz", false);
        let _ = v.write("/fz/a", b"more", true);
        let _ = v.rename("/fz/a", "/fz/b");
        let _ = v.remove("/fz/b");
        let _ = v.sync();
    }
}
