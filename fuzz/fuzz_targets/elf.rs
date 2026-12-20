//! The kernel's ELF loader (`abi/elf.rs`, the same file) on any image, into a model address space that
//! checks every write lands in a mapped page.
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::collections::BTreeMap;

#[path = "../../abi/elf.rs"]
mod elf;

#[derive(Default)]
struct Space { pages: BTreeMap<u64, bool> }
impl elf::Target for Space {
    fn map(&mut self, va: u64, writable: bool, _exec: bool) -> Result<(), &'static str> {
        assert_eq!(va & 0xFFF, 0);
        if self.pages.len() > 70_000 { panic!("loader mapped more than its memory limit"); }
        let w = self.pages.entry(va).or_insert(false);
        *w |= writable;
        Ok(())
    }
    fn write(&mut self, va: u64, data: &[u8]) -> Result<(), &'static str> {
        for i in (0..data.len() as u64).step_by(4096).chain(data.len().checked_sub(1).map(|l| l as u64)) {
            let a = va.checked_add(i).expect("write address overflow");
            if !self.pages.contains_key(&(a & !0xFFF)) { return Err("segment not mapped"); }
        }
        Ok(())
    }
    fn seal(&mut self, va: u64, len: u64) {
        assert_eq!(va & 0xFFF, 0);
        let mut p = va;
        while p < va + len { if let Some(w) = self.pages.get_mut(&p) { *w = false; } p += 4096; }
    }
    fn writable(&mut self, va: u64, len: u64) -> bool {
        let Some(end) = va.checked_add(len) else { return false };
        let mut p = va & !0xFFF;
        while p < end { if self.pages.get(&p) != Some(&true) { return false; } p += 4096; }
        true
    }
}

fuzz_target!(|data: &[u8]| {
    let mut sp = Space::default();
    let low = 0x0000_4000_0000_0000u64;
    let l = elf::Layout { pie_bias: low + 0x40_0000, low, high: low + 0x20_0000_0000, max_bytes: 256 << 20 };
    if let Ok(entry) = elf::load(data, &mut sp, &l) { assert!(entry >= low && entry < l.high); }
});
