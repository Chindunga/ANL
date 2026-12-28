//! ELF64 x86-64 loader (static and static-PIE executables), shared by the kernel and the host fuzzer
//! (`fuzz/`). Every field read from the file is bounds-checked; addresses and sizes use checked arithmetic.

/// Where the loader puts the program.
pub trait Target {
    /// Maps the page at `va` (page aligned) for the program; mapping a page twice is not an error.
    fn map(&mut self, va: u64, writable: bool, exec: bool) -> Result<(), &'static str>;
    /// Copies `data` to mapped memory at `va`.
    fn write(&mut self, va: u64, data: &[u8]) -> Result<(), &'static str>;
    /// Whether `va..va + len` is mapped and writable.
    fn writable(&mut self, va: u64, len: u64) -> bool;
    /// Makes the whole pages in `va..va + len` read-only (RELRO, after relocation).
    fn seal(&mut self, va: u64, len: u64);
}

pub struct Layout {
    /// Load address of a position-independent program.
    pub pie_bias: u64,
    /// Segments must lie in `low..high`.
    pub low: u64,
    pub high: u64,
    /// Most memory the segments may take in all.
    pub max_bytes: u64,
}

/// The most relocations a program may have. (Each takes 24 bytes of its file. Tables of texts and of functions are what they are
/// for: `pdfd`, which knows the characters of the world's fonts, has 20,000.)
pub const RELOCATIONS_MAX: u64 = 48 * 1024;

fn rd<T: Copy>(b: &[u8], o: usize) -> Option<T> {
    if o.checked_add(core::mem::size_of::<T>())? > b.len() { return None; }
    // SAFETY: inside `b` (just checked); `T` is an integer or a header of integers, for which any bytes are valid.
    Some(unsafe { core::ptr::read_unaligned(b.as_ptr().add(o) as *const T) })
}

/// Loads the program; returns its entry point.
pub fn load(elf: &[u8], t: &mut dyn Target, l: &Layout) -> Result<u64, &'static str> {
    if elf.len() < 64 || &elf[0..4] != b"\x7FELF" || elf[4] != 2 || elf[5] != 1 { return Err("not an ELF64 little-endian file"); }
    let ty: u16 = rd(elf, 16).ok_or("short header")?;
    let machine: u16 = rd(elf, 18).ok_or("short header")?;
    if machine != 0x3E { return Err("not an x86-64 program"); }
    let bias = match ty { 3 => l.pie_bias, 2 => 0, _ => return Err("not an executable") };
    let entry: u64 = rd(elf, 24).ok_or("short header")?;
    let phoff = rd::<u64>(elf, 32).ok_or("short header")?;
    let (phent, phnum) = (rd::<u16>(elf, 54).ok_or("short header")? as usize, rd::<u16>(elf, 56).ok_or("short header")? as usize);
    let phoff = usize::try_from(phoff).map_err(|_| "bad program header table")?;
    if phent < 56 || !(1..=128).contains(&phnum) || phoff.checked_add(phent * phnum).is_none_or(|end| end > elf.len()) {
        return Err("bad program header table");
    }
    let entry = entry.checked_add(bias).ok_or("entry address overflow")?;
    let mut executable_entry = false;
    let mut total = 0u64;
    let mut segs: [(u64, u64, u64); 128] = [(0, 0, 0); 128]; // (vaddr, offset, filesz)
    let mut nsegs = 0;
    let mut dynamic = None;
    let mut relro = None;
    for i in 0..phnum {
        let o = phoff + i * phent;
        let pt: u32 = rd(elf, o).ok_or("bad program header")?;
        let flags: u32 = rd(elf, o + 4).ok_or("bad program header")?;
        let field = |at: usize| rd::<u64>(elf, o + at).ok_or("bad program header");
        let (off, va, fsz, msz) = (field(8)?, field(16)?, field(32)?, field(40)?);
        if pt == 2 {
            let end = off.checked_add(fsz).filter(|&end| end <= elf.len() as u64).ok_or("truncated dynamic table")?;
            if dynamic.replace((off, end)).is_some() { return Err("duplicate dynamic table"); }
        }
        if pt == 0x6474_E552 { relro = Some((va, msz)); }
        if pt != 1 || msz == 0 { continue; }
        let start = va.checked_add(bias).ok_or("segment address overflow")?;
        let end = start.checked_add(msz).ok_or("segment address overflow")?;
        if start < l.low || end > l.high { return Err("segment outside the program range"); }
        total = total.checked_add(msz).filter(|&n| n <= l.max_bytes).ok_or("program needs too much memory")?;
        let file_end = off.checked_add(fsz).filter(|&end| end <= elf.len() as u64 && fsz <= msz).ok_or("truncated segment")?;
        executable_entry |= flags & 1 != 0 && (start..start + fsz).contains(&entry);
        let mut p = start & !0xFFF;
        while p < end { t.map(p, flags & 2 != 0, flags & 1 != 0)?; p += 4096; }
        t.write(start, &elf[off as usize..file_end as usize])?;
        segs[nsegs] = (va, off, fsz);
        nsegs += 1;
    }
    if !executable_entry { return Err("entry is not in executable file data"); }
    // Static PIE: apply R_X86_64_RELATIVE relocations.
    if let (Some((doff, dend)), true) = (dynamic, bias != 0) {
        let (mut rela, mut relasz) = (0u64, 0u64);
        let mut o = doff as usize;
        while o + 16 <= dend as usize {
            let (tag, val) = (rd::<i64>(elf, o).ok_or("bad dynamic table")?, rd::<u64>(elf, o + 8).ok_or("bad dynamic table")?);
            match tag { 0 => break, 7 => rela = val, 8 => relasz = val, _ => {} }
            o += 16;
        }
        if rela != 0 {
            if relasz % 24 != 0 { return Err("invalid relocation table size"); }
            if relasz > 24 * RELOCATIONS_MAX { return Err("too many relocations"); }
            let end = rela.checked_add(relasz).ok_or("relocation address overflow")?;
            let file_off = segs[..nsegs].iter().find(|s| rela >= s.0 && end <= s.0 + s.2).map(|s| s.1 + (rela - s.0)).ok_or("relocations not in file")?;
            for k in 0..relasz / 24 {
                let r = file_off as usize + k as usize * 24;
                let (roff, info, add) = (rd::<u64>(elf, r).ok_or("bad rela")?, rd::<u64>(elf, r + 8).ok_or("bad rela")?, rd::<i64>(elf, r + 16).ok_or("bad rela")?);
                if info & 0xFFFF_FFFF != 8 { return Err("unsupported relocation"); }
                let dest = bias.checked_add(roff).ok_or("relocation destination overflow")?;
                if !t.writable(dest, 8) { return Err("relocation target is not writable"); }
                t.write(dest, &(bias.wrapping_add(add as u64)).to_le_bytes())?;
            }
        }
    }
    // RELRO: data the loader relocated (the GOT among it) becomes read-only, so a write bug cannot redirect
    // the calls that go through it. As on other systems, the pages from the start of the range up to the
    // page holding its end; the linker places writable data after that page.
    if let Some((va, len)) = relro {
        let start = va.checked_add(bias).ok_or("RELRO address overflow")?;
        let end = start.checked_add(len).ok_or("RELRO address overflow")?;
        if start < l.low || end > l.high { return Err("RELRO outside the program range"); }
        let (s, e) = (start & !0xFFF, end & !0xFFF);
        if e > s { t.seal(s, e - s); }
    }
    Ok(entry)
}
