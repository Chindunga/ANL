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
