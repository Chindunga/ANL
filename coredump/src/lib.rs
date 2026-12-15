//! ELF core files for crashed programs, in the x86-64 Linux layout so `gdb program core` and `readelf -n` read
//! them: an `NT_PRSTATUS` note with the registers (`user_regs_struct` order), an `NT_PRPSINFO` note with the name
//! and ids, and one `PT_LOAD` segment per run of memory. `no_std` with `alloc`; the kernel fills it in.
#![no_std]
extern crate alloc;

use alloc::vec::Vec;

const ET_CORE: u16 = 4;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const PT_NOTE: u32 = 4;
const NT_PRSTATUS: u32 = 1;
const NT_PRPSINFO: u32 = 3;
pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;
const EHDR: usize = 64;
const PHDR: usize = 56;
/// `struct elf_prstatus` and `struct elf_prpsinfo` on x86-64 Linux.
const PRSTATUS_LEN: usize = 336;
const PRPSINFO_LEN: usize = 136;
/// Signals as Linux numbers them, for the faults the kernel reports.
pub const SIGILL: u32 = 4;
pub const SIGFPE: u32 = 8;
pub const SIGSEGV: u32 = 11;

/// The registers at the fault, in `user_regs_struct` order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Regs {
    pub r15: u64, pub r14: u64, pub r13: u64, pub r12: u64, pub rbp: u64, pub rbx: u64, pub r11: u64, pub r10: u64,
    pub r9: u64, pub r8: u64, pub rax: u64, pub rcx: u64, pub rdx: u64, pub rsi: u64, pub rdi: u64, pub orig_rax: u64,
    pub rip: u64, pub cs: u64, pub rflags: u64, pub rsp: u64, pub ss: u64, pub fs_base: u64, pub gs_base: u64,
    pub ds: u64, pub es: u64, pub fs: u64, pub gs: u64,
}
impl Regs {
    fn words(&self) -> [u64; 27] {
        [self.r15, self.r14, self.r13, self.r12, self.rbp, self.rbx, self.r11, self.r10, self.r9, self.r8, self.rax, self.rcx,
         self.rdx, self.rsi, self.rdi, self.orig_rax, self.rip, self.cs, self.rflags, self.rsp, self.ss, self.fs_base, self.gs_base,
         self.ds, self.es, self.fs, self.gs]
    }
}

/// Who crashed and why.
#[derive(Clone, Copy, Debug)]
pub struct Process<'a> { pub pid: u32, pub ppid: u32, pub uid: u32, pub signal: u32, pub name: &'a str }

/// One run of memory: its address, `PF_*` flags and contents.
#[derive(Clone, Debug)]
pub struct Segment { pub vaddr: u64, pub flags: u32, pub data: Vec<u8> }

fn note(out: &mut Vec<u8>, ty: u32, desc: &[u8]) {
    out.extend_from_slice(&5u32.to_le_bytes());
    out.extend_from_slice(&(desc.len() as u32).to_le_bytes());
    out.extend_from_slice(&ty.to_le_bytes());
    out.extend_from_slice(b"CORE\0\0\0\0");
    out.extend_from_slice(desc);
    while out.len() % 4 != 0 { out.push(0); }
}

fn prstatus(p: &Process, r: &Regs) -> Vec<u8> {
    let mut d = Vec::with_capacity(PRSTATUS_LEN);
    d.extend_from_slice(&p.signal.to_le_bytes()); // si_signo
    d.extend_from_slice(&[0; 8]); // si_code, si_errno
    d.extend_from_slice(&(p.signal as u16).to_le_bytes()); // pr_cursig
    d.extend_from_slice(&[0; 2 + 8 + 8]); // pad, pr_sigpend, pr_sighold
    for v in [p.pid, p.ppid, p.pid, p.pid] { d.extend_from_slice(&v.to_le_bytes()); } // pid, ppid, pgrp, sid
    d.extend_from_slice(&[0; 64]); // utime, stime, cutime, cstime
    for w in r.words() { d.extend_from_slice(&w.to_le_bytes()); }
    d.extend_from_slice(&[0; 8]); // pr_fpvalid, pad
    debug_assert_eq!(d.len(), PRSTATUS_LEN);
    d
}

fn prpsinfo(p: &Process) -> Vec<u8> {
    let mut d = Vec::with_capacity(PRPSINFO_LEN);
    d.extend_from_slice(&[0, b'R', 0, 0, 0, 0, 0, 0]); // state, sname, zomb, nice, pad
    d.extend_from_slice(&[0; 8]); // pr_flag
    for v in [p.uid, p.uid, p.pid, p.ppid, p.pid, p.pid] { d.extend_from_slice(&v.to_le_bytes()); } // uid, gid, pid, ppid, pgrp, sid
    let mut fname = [0u8; 16];
    let n = p.name.len().min(15);
    fname[..n].copy_from_slice(&p.name.as_bytes()[..n]);
    d.extend_from_slice(&fname);
    let mut args = [0u8; 80];
    let n = p.name.len().min(79);
    args[..n].copy_from_slice(&p.name.as_bytes()[..n]);
    d.extend_from_slice(&args);
    debug_assert_eq!(d.len(), PRPSINFO_LEN);
    d
}

/// The whole core file.
pub fn write(p: &Process, regs: &Regs, segments: &[Segment]) -> Vec<u8> {
    let mut notes = Vec::new();
    note(&mut notes, NT_PRSTATUS, &prstatus(p, regs));
    note(&mut notes, NT_PRPSINFO, &prpsinfo(p));
    let phnum = 1 + segments.len();
    let notes_at = EHDR + PHDR * phnum;
    // Segment contents start page-aligned, as Linux writes them.
    let mut at = (notes_at + notes.len() + 0xfff) & !0xfff;
    let mut out = Vec::with_capacity(at + segments.iter().map(|s| s.data.len()).sum::<usize>());
    out.extend_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&ET_CORE.to_le_bytes());
    out.extend_from_slice(&EM_X86_64.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // e_version
    out.extend_from_slice(&0u64.to_le_bytes()); // e_entry
    out.extend_from_slice(&(EHDR as u64).to_le_bytes()); // e_phoff
    out.extend_from_slice(&0u64.to_le_bytes()); // e_shoff
    out.extend_from_slice(&0u32.to_le_bytes()); // e_flags
    for v in [EHDR as u16, PHDR as u16, phnum as u16, 64, 0, 0] { out.extend_from_slice(&v.to_le_bytes()); }
    let ph = |out: &mut Vec<u8>, ty: u32, flags: u32, off: u64, va: u64, size: u64, align: u64| {
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        for v in [off, va, 0, size, size, align] { out.extend_from_slice(&v.to_le_bytes()); }
    };
    ph(&mut out, PT_NOTE, 0, notes_at as u64, 0, notes.len() as u64, 4);
    for s in segments {
        ph(&mut out, PT_LOAD, s.flags, at as u64, s.vaddr, s.data.len() as u64, 0x1000);
        at += s.data.len();
    }
    out.extend_from_slice(&notes);
    out.resize((out.len() + 0xfff) & !0xfff, 0);
    for s in segments { out.extend_from_slice(&s.data); }
    out
}

/// Joins `(address, flags, page)` entries, sorted by address, into segments of adjacent pages with the same flags.
pub fn segments(pages: impl IntoIterator<Item = (u64, u32, [u8; 4096])>) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    for (va, flags, page) in pages {
        match out.last_mut() {
            Some(s) if s.flags == flags && s.vaddr + s.data.len() as u64 == va => s.data.extend_from_slice(&page),
            _ => out.push(Segment { vaddr: va, flags, data: page.to_vec() }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use alloc::vec;

    fn u16at(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o + 1]]) }
    fn u32at(b: &[u8], o: usize) -> u32 { u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) }
    fn u64at(b: &[u8], o: usize) -> u64 { u64::from_le_bytes(b[o..o + 8].try_into().unwrap()) }

    fn sample() -> Vec<u8> {
        let regs = Regs { rip: 0x4000_1234, rsp: 0x7fff_f000, r12: 0x1234_5678_9abc_def0, rax: 7, cs: 0x23, ss: 0x1b, ..Regs::default() };
        let p = Process { pid: 42, ppid: 7, uid: 1000, signal: SIGSEGV, name: "crash" };
        let pages = [(0x4000_0000u64, PF_R | PF_X, [0xccu8; 4096]), (0x4000_1000, PF_R | PF_X, [0x90; 4096]), (0x7fff_e000, PF_R | PF_W, [0x55; 4096])];
        write(&p, &regs, &segments(pages))
    }

    #[test]
    fn header_notes_and_segments_are_where_they_say() {
        let c = sample();
        assert_eq!(&c[..4], b"\x7fELF");
        assert_eq!((u16at(&c, 16), u16at(&c, 18)), (ET_CORE, EM_X86_64));
        let (phoff, phnum) = (u64at(&c, 32) as usize, u16at(&c, 56) as usize);
        assert_eq!(phnum, 3, "a note and two runs of pages");
        let ph = |i: usize| { let o = phoff + i * PHDR; (u32at(&c, o), u32at(&c, o + 4), u64at(&c, o + 8) as usize, u64at(&c, o + 16), u64at(&c, o + 32) as usize) };
        let (ty, _, noff, _, nlen) = ph(0);
        assert_eq!(ty, PT_NOTE);
        // NT_PRSTATUS first: name CORE, pid, and rip/rsp/r12 at their user_regs_struct slots.
        assert_eq!((u32at(&c, noff), u32at(&c, noff + 4) as usize, u32at(&c, noff + 8)), (5, PRSTATUS_LEN, NT_PRSTATUS));
        assert_eq!(&c[noff + 12..noff + 16], b"CORE");
        let d = noff + 20;
        assert_eq!(u32at(&c, d), SIGSEGV);
        assert_eq!(u32at(&c, d + 32), 42);
        let reg = |i: usize| u64at(&c, d + 112 + i * 8);
        assert_eq!((reg(3), reg(10), reg(16), reg(19)), (0x1234_5678_9abc_def0, 7, 0x4000_1234, 0x7fff_f000));
        // NT_PRPSINFO next, with the name.
        let n2 = d + PRSTATUS_LEN;
        assert_eq!(u32at(&c, n2 + 8), NT_PRPSINFO);
        assert_eq!(&c[n2 + 20 + 40..n2 + 20 + 45], b"crash");
        assert_eq!(n2 + 20 + PRPSINFO_LEN, noff + nlen);
        let (ty, flags, off, va, len) = ph(1);
        assert_eq!((ty, flags, va, len), (PT_LOAD, PF_R | PF_X, 0x4000_0000, 8192));
        assert_eq!(off % 4096, 0);
        assert!(c[off..off + 4096].iter().all(|&b| b == 0xcc) && c[off + 4096..off + 8192].iter().all(|&b| b == 0x90));
        let (_, flags, off, va, len) = ph(2);
        assert_eq!((flags, va, len), (PF_R | PF_W, 0x7fff_e000, 4096));
        assert!(c[off..off + len].iter().all(|&b| b == 0x55));
        assert_eq!(off + len, c.len());
    }

    #[test]
    fn pages_join_only_when_adjacent_with_the_same_flags() {
        let s = segments(vec![(0x1000, PF_R, [0; 4096]), (0x2000, PF_R, [0; 4096]), (0x3000, PF_R | PF_W, [0; 4096]), (0x5000, PF_R | PF_W, [0; 4096])]);
        let got: Vec<(u64, u32, usize)> = s.iter().map(|s| (s.vaddr, s.flags, s.data.len())).collect();
        assert_eq!(got, vec![(0x1000, PF_R, 8192), (0x3000, PF_R | PF_W, 4096), (0x5000, PF_R | PF_W, 4096)]);
    }

    /// readelf, where the host has it, reads the file as a Linux core.
    #[test]
    fn readelf_reads_it() {
        let path = std::env::temp_dir().join(std::format!("aurora-core-test-{}", std::process::id()));
        std::fs::write(&path, sample()).unwrap();
        let out = std::process::Command::new("readelf").arg("-h").arg("-l").arg("-n").arg(&path).output();
        let _ = std::fs::remove_file(&path);
        let Ok(out) = out else { return };
        let text = std::string::String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("CORE (Core file)"), "{text}");
        assert!(text.contains("NT_PRSTATUS") && text.contains("NT_PRPSINFO"), "{text}");
        assert_eq!(text.matches("LOAD").count(), 2, "{text}");
    }

    /// gdb, where the host has it, takes the registers and memory from it.
    #[test]
    fn gdb_reads_registers_and_memory() {
        let path = std::env::temp_dir().join(std::format!("aurora-core-gdb-{}", std::process::id()));
        std::fs::write(&path, sample()).unwrap();
        let out = std::process::Command::new("gdb")
            .args(["-nx", "-batch", "-ex", "info registers r12 rip rsp", "-ex", "x/1xb 0x7fffe010", "-core"]).arg(&path).output();
        let _ = std::fs::remove_file(&path);
        let Ok(out) = out else { return };
        let text = std::string::String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("0x123456789abcdef0"), "{text}");
        assert!(text.contains("0x40001234") && text.contains("0x7ffff000"), "{text}");
        assert!(text.contains("0x55"), "{text}");
    }
}
