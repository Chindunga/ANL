//! Whether the kernel will start a program: its own loader (`abi/elf.rs`, the same file) puts it into a model of a process here, so
//! that one it would refuse is found when it is built.
use std::collections::BTreeMap;

#[path = "../../../abi/elf.rs"]
mod elf;

/// Pages: whether a program may write to them. At most `room` of them.
struct Space { pages: BTreeMap<u64, bool>, room: usize }

impl elf::Target for Space {
    fn map(&mut self, va: u64, writable: bool, exec: bool) -> Result<(), &'static str> {
        if writable && exec { return Err("writable executable program page"); }
        let new = !self.pages.contains_key(&va);
        if new && self.pages.len() >= self.room { return Err("it takes more memory to start than a program may have"); }
        *self.pages.entry(va).or_insert(false) |= writable;
        Ok(())
    }
    fn write(&mut self, va: u64, data: &[u8]) -> Result<(), &'static str> {
        if (va >> 12..(va + data.len() as u64).div_ceil(4096)).all(|p| self.pages.contains_key(&(p << 12))) { Ok(()) } else { Err("segment not mapped") }
    }
    fn writable(&mut self, va: u64, len: u64) -> bool { (va >> 12..(va + len).div_ceil(4096)).all(|p| self.pages.get(&(p << 12)) == Some(&true)) }
    fn seal(&mut self, va: u64, len: u64) { for (_, w) in self.pages.range_mut(va..va + len) { *w = false; } }
}

/// `most`: the pages it may have in all (`apppkg::size`).
pub fn check(program: &[u8], most: usize) -> Result<(), &'static str> {
    let low = 0x4000_0000_0000u64;
    let layout = elf::Layout { pie_bias: low + 0x40_0000, low, high: low + 0x18_0000_0000, max_bytes: 256 << 20 };
    elf::load(program, &mut Space { pages: BTreeMap::new(), room: most - apppkg::size::STACK_PAGES }, &layout).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program with so many relocations: a page of code, then the table and the word they are for, and the dynamic table.
    fn program(relocations: usize) -> Vec<u8> {
        let table = 0x1000 + 0x100;
        let end = table + relocations * 24;
        let mut b = vec![0u8; end];
        b[..6].copy_from_slice(b"\x7fELF\x02\x01");
        let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        put(16, &3u16.to_le_bytes()); put(18, &0x3Eu16.to_le_bytes());
        put(24, &0x800u64.to_le_bytes()); put(32, &64u64.to_le_bytes());
        put(54, &56u16.to_le_bytes()); put(56, &3u16.to_le_bytes());
        // (kind, flags, where in the file and in memory, how long)
        for (i, (kind, flags, at, len)) in [(1u32, 5u32, 0u64, 0x1000u64), (1, 6, 0x1000, end as u64 - 0x1000), (2, 6, 0x1000, 0x40)].into_iter().enumerate() {
            let h = 64 + i * 56;
            put(h, &kind.to_le_bytes()); put(h + 4, &flags.to_le_bytes());
            for (k, v) in [at, at, at, len, len, 4096].into_iter().enumerate() { put(h + 8 + k * 8, &v.to_le_bytes()); }
        }
        for (i, v) in [7u64, table as u64, 8, relocations as u64 * 24, 0, 0].into_iter().enumerate() { put(0x1000 + i * 8, &v.to_le_bytes()); }
        for i in 0..relocations { put(table + i * 24, &0x1080u64.to_le_bytes()); put(table + i * 24 + 8, &8u64.to_le_bytes()); }
        b
    }

    #[test]
    fn what_the_kernel_would_refuse_is_refused_here() {
        let most = apppkg::size::SYSTEM_PAGES;
        assert_eq!(check(&program(3), most), Ok(()));
        assert_eq!(check(&program(30_000), most), Ok(()));
        assert_eq!(check(&program(elf::RELOCATIONS_MAX as usize + 1), most), Err("too many relocations"));
        assert_eq!(check(&program(30_000), 100), Err("it takes more memory to start than a program may have"));
        let mut p = program(1);
        p[64 + 56 + 4] = 7;
        assert_eq!(check(&p, most), Err("writable executable program page"));
        assert!(check(b"\x7fELF", most).is_err());
    }
}
