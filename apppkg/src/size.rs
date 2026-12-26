//! How much memory a program's own image may take (its segments and its first stack), which the kernel holds it to when
//! it starts, and how much one takes, so that a program that is too large is found when it is built.

/// Pages of an app or tool, and of any program a person starts: 2 MiB.
pub const PAGES: usize = 512;
/// Pages of a program that runs under one of the system's own accounts: 4 MiB. The desktop has the window manager, the
/// system's apps and their fonts in it.
pub const SYSTEM_PAGES: usize = 1024;
/// Pages of the first thread's stack.
pub const STACK_PAGES: usize = 16;

/// The pages an ELF image takes with its stack. None: not a 64-bit ELF image with sound program headers.
pub fn pages(elf: &[u8]) -> Option<usize> {
    let n16 = |at: usize| Some(u16::from_le_bytes(elf.get(at..at + 2)?.try_into().ok()?));
    let n64 = |at: usize| Some(u64::from_le_bytes(elf.get(at..at + 8)?.try_into().ok()?));
    if elf.get(..5)? != b"\x7fELF\x02" { return None; }
    let (table, size, count) = (usize::try_from(n64(32)?).ok()?, usize::from(n16(54)?), usize::from(n16(56)?));
    // They stand in the order of their addresses, and two may share a page.
    let (mut all, mut upto) = (0u64, 0u64);
    for i in 0..count {
        let at = table.checked_add(i * size)?;
        if elf.get(at..at + 4)? != [1, 0, 0, 0] { continue; }
        let (va, len) = (n64(at + 16)?, n64(at + 40)?);
        if len == 0 { continue; }
        let end = va.checked_add(len)?.div_ceil(4096);
        all += end.saturating_sub((va / 4096).max(upto));
        upto = upto.max(end);
    }
    usize::try_from(all).ok()?.checked_add(STACK_PAGES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn elf(parts: &[(u32, u64, u64)]) -> Vec<u8> {
        let mut b = alloc::vec![0u8; 64];
        b[..5].copy_from_slice(b"\x7fELF\x02");
        b[32] = 64; b[54] = 56; b[56] = parts.len() as u8;
        for (kind, va, len) in parts {
            let mut p = [0u8; 56];
            p[..4].copy_from_slice(&kind.to_le_bytes());
            p[16..24].copy_from_slice(&va.to_le_bytes());
            p[40..48].copy_from_slice(&len.to_le_bytes());
            b.extend_from_slice(&p);
        }
        b
    }

    #[test]
    fn counts_the_pages_of_an_image() {
        assert_eq!(pages(&elf(&[(1, 0, 1)])), Some(1 + STACK_PAGES));
        // The second begins in the last page of the first, and what is not loaded does not count.
        assert_eq!(pages(&elf(&[(1, 0, 0x1800), (2, 0x9000, 0x9000), (1, 0x1800, 0x1000), (1, 0x5000, 0)])), Some(3 + STACK_PAGES));
        assert_eq!(pages(&elf(&[(1, u64::MAX, 2)])), None);
        assert_eq!(pages(b"\x7fELF"), None);
        assert_eq!(pages(&elf(&[(1, 0, 1)])[..100]), None);
    }

    #[test]
    fn no_package_of_a_program_too_large_to_start() {
        let m = "name=big\nversion=1.0.0\nabi=1\nsummary=A program.\n";
        let room = (PAGES - STACK_PAGES) as u64 * 4096;
        assert!(crate::build(m, &elf(&[(1, 0, room)])).is_ok());
        assert!(crate::build(m, &elf(&[(1, 0, room + 1)])).unwrap_err().contains("too large"));
    }
}
