//! Page protection for a firmware-loaded PE32+ image.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page { ReadOnly, Writable, Executable }

pub struct Image<'a> { pub base: u64, pub end: u64, sections: &'a [u8] }

fn u16_at(b: &[u8], n: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(n..n.checked_add(2)?)?.try_into().ok()?))
}
fn u32_at(b: &[u8], n: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(n..n.checked_add(4)?)?.try_into().ok()?))
}

impl<'a> Image<'a> {
    pub fn parse(base: u64, image: &'a [u8], loaded_size: u64) -> Option<Self> {
        if base % 4096 != 0 || !image.starts_with(b"MZ") { return None; }
        let pe = u32_at(image, 0x3c)? as usize;
        if image.get(pe..pe.checked_add(24)?)?.get(..4)? != b"PE\0\0" { return None; }
        let n = u16_at(image, pe + 6)? as usize;
        let opt = pe + 24;
        let opt_len = u16_at(image, pe + 20)? as usize;
        let start = opt.checked_add(opt_len)?;
        if n == 0 || n > 96 || opt_len < 64 || u16_at(image, opt)? != 0x20b
            || u32_at(image, opt + 32)? != 4096 { return None; }
        let size = u64::from(u32_at(image, opt + 56)?);
        if size == 0 || size % 4096 != 0 || size > loaded_size { return None; }
        let sections = image.get(start..start.checked_add(n * 40)?)?;
        let mut prev_end = u64::from(u32_at(image, opt + 60)?).div_ceil(4096) * 4096;
        if prev_end < (start + n * 40) as u64 || prev_end > size { return None; }
        let mut exec_found = false;
        for s in sections.chunks_exact(40) {
            let (lo, hi, perm) = Self::section(s)?;
            if lo < prev_end || hi > size { return None; }
            prev_end = hi;
            exec_found |= perm == Page::Executable;
        }
        exec_found.then_some(Self { base, end: base.checked_add(size)?, sections })
    }

    fn section(s: &[u8]) -> Option<(u64, u64, Page)> {
        let lo = u64::from(u32_at(s, 12)?);
        let len = u64::from(u32_at(s, 8)?);
        if lo % 4096 != 0 || len == 0 { return None; }
        let flags = u32_at(s, 36)?;
        let perm = match (flags & (1 << 29) != 0, flags & (1 << 31) != 0) {
            (true, true) => return None,
            (true, false) => Page::Executable,
            (false, true) => Page::Writable,
            (false, false) => Page::ReadOnly,
        };
        Some((lo, lo + len.div_ceil(4096) * 4096, perm))
    }

    pub fn page(&self, addr: u64) -> Page {
        let offset = addr - self.base;
        for s in self.sections.chunks_exact(40) {
            let (lo, hi, perm) = Self::section(s).unwrap();
            if (lo..hi).contains(&offset) { return perm; }
        }
        Page::ReadOnly
    }
}

/// The base relocation table (RVA, size) named by a PE32+ header, if it has one.
pub fn reloc_dir(header: &[u8]) -> Option<(u32, u32)> {
    let pe = u32_at(header, 0x3c)? as usize;
    if header.get(pe..pe.checked_add(4)?)? != b"PE\0\0" { return None; }
    let opt = pe + 24;
    if u16_at(header, opt)? != 0x20b || u32_at(header, opt + 108)? < 6 { return None; }
    let (rva, size) = (u32_at(header, opt + 112 + 5 * 8)?, u32_at(header, opt + 112 + 5 * 8 + 4)?);
    (rva != 0 && size >= 8).then_some((rva, size))
}

/// Applies the base relocations of an image that was copied `delta` bytes away from where its pointers were
/// last fixed up: every 64-bit slot the table names gets `delta` added. `image` is the whole copy. Returns the
/// number of slots changed, or None (and possibly a partly relocated copy) if the table is malformed.
pub fn relocate(image: &mut [u8], rva: u32, size: u32, delta: u64) -> Option<usize> {
    let (lo, hi) = (rva as usize, (rva as usize).checked_add(size as usize)?);
    if hi > image.len() { return None; }
    let mut at = lo;
    let mut n = 0;
    while at + 8 <= hi {
        let page = u32_at(image, at)? as usize;
        let block = u32_at(image, at + 4)? as usize;
        if block < 8 || block % 2 != 0 || at + block > hi { return None; }
        for k in (at + 8..at + block).step_by(2) {
            let e = u16_at(image, k)?;
            match e >> 12 {
                0 => {}
                10 => {
                    let slot = page.checked_add((e & 0xFFF) as usize)?;
                    // The table itself is never a target.
                    if (lo..hi).contains(&slot) || (lo..hi).contains(&(slot + 7)) { return None; }
                    let v = u64::from_le_bytes(image.get(slot..slot.checked_add(8)?)?.try_into().ok()?);
                    image[slot..slot + 8].copy_from_slice(&v.wrapping_add(delta).to_le_bytes());
                    n += 1;
                }
                _ => return None,
            }
        }
        at += block;
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(b: &mut [u8], n: usize, v: u32) { b[n..n + 4].copy_from_slice(&v.to_le_bytes()); }

    fn fixture() -> Vec<u8> {
        let mut b = vec![0; 0x4000];
        b[..2].copy_from_slice(b"MZ");
        put(&mut b, 0x3c, 0x40);
        put(&mut b, 0x40, 0x4550);
        b[0x46] = 2;
        b[0x54] = 64;
        put(&mut b, 0x58, 0x20b);
        put(&mut b, 0x58 + 32, 0x1000);
        put(&mut b, 0x58 + 56, 0x4000);
        put(&mut b, 0x58 + 60, 0x200);
        for (s, rva, flags) in [(0x98, 0x1000, 1 << 29), (0xc0, 0x2000, 1 << 31)] {
            put(&mut b, s + 8, 12);
            put(&mut b, s + 12, rva);
            put(&mut b, s + 36, flags);
        }
        b
    }

    #[test]
    fn maps_text_data_headers_and_gaps() {
        let b = fixture();
        let img = Image::parse(0x10000, &b[..4096], b.len() as u64).unwrap();
        assert_eq!(img.end, 0x14000);
        assert_eq!(img.page(0x10000), Page::ReadOnly);
        assert_eq!(img.page(0x11000), Page::Executable);
        assert_eq!(img.page(0x12000), Page::Writable);
        assert_eq!(img.page(0x13000), Page::ReadOnly);
    }

    #[test]
    fn relocates_dir64_slots() {
        let mut b = fixture();
        // Data directory 5 (base relocations) at 0x3000, one block for page 0x2000: two DIR64 slots and padding.
        put(&mut b, 0x58 + 108, 16);
        put(&mut b, 0x58 + 112 + 40, 0x3000);
        put(&mut b, 0x58 + 112 + 44, 16);
        put(&mut b, 0x3000, 0x2000);
        put(&mut b, 0x3004, 16);
        for (k, e) in [(0x3008, 0xA010u16), (0x300a, 0xA018), (0x300c, 0), (0x300e, 0)] { b[k..k + 2].copy_from_slice(&e.to_le_bytes()); }
        b[0x2010..0x2018].copy_from_slice(&0x1_4000_1234u64.to_le_bytes());
        b[0x2018..0x2020].copy_from_slice(&0x1_4000_2000u64.to_le_bytes());
        assert_eq!(reloc_dir(&b[..4096]), Some((0x3000, 16)));
        assert_eq!(relocate(&mut b, 0x3000, 16, 0x10_0000), Some(2));
        assert_eq!(u64::from_le_bytes(b[0x2010..0x2018].try_into().unwrap()), 0x1_4010_1234);
        assert_eq!(u64::from_le_bytes(b[0x2018..0x2020].try_into().unwrap()), 0x1_4010_2000);
        // Moving down works the same way (wrapping add of a negative delta).
        assert_eq!(relocate(&mut b, 0x3000, 16, 0u64.wrapping_sub(0x10_0000)), Some(2));
        assert_eq!(u64::from_le_bytes(b[0x2010..0x2018].try_into().unwrap()), 0x1_4000_1234);
        // Unknown entry types, a slot inside the table, or a block past the end are refused.
        b[0x300c..0x300e].copy_from_slice(&0x3010u16.to_le_bytes());
        assert_eq!(relocate(&mut b.clone(), 0x3000, 16, 1), None);
        b[0x300c..0x300e].copy_from_slice(&0xA000u16.to_le_bytes());
        put(&mut b, 0x3000, 0x3000);
        assert_eq!(relocate(&mut b.clone(), 0x3000, 16, 1), None);
        put(&mut b, 0x3000, 0x2000);
        put(&mut b, 0x3004, 0x100);
        assert_eq!(relocate(&mut b, 0x3000, 16, 1), None);
    }

    #[test]
    fn rejects_wx_overlaps_and_truncation() {
        let mut b = fixture();
        assert!(Image::parse(0x10000, &b[..4096], 0x3000).is_none());
        assert!(Image::parse(0x10000, &b[..0xc0], b.len() as u64).is_none());
        put(&mut b, 0x98 + 36, (1 << 29) | (1 << 31));
        assert!(Image::parse(0x10000, &b[..4096], b.len() as u64).is_none());
        put(&mut b, 0x98 + 36, 1 << 29);
        put(&mut b, 0xc0 + 12, 0x1000);
        assert!(Image::parse(0x10000, &b[..4096], b.len() as u64).is_none());
    }
}
