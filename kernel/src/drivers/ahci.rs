//! AHCI (SATA) driver: DMA reads and writes through a single command slot,
//! polled for completion. Each disk is exposed as a 4 KiB `BlockDevice`.
use super::mmio::{ascii, r32, w32, wait};
use crate::paging::frame;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurafs::{BlockDevice, FsError, BLOCK};

pub struct Disk {
    pub port: u32,
    base: u64,   // port register block
    mem: u64,    // command list (0), received FIS (1024), command table (2048)
    buf: u64,    // 4 KiB DMA bounce buffer
    big: u64,    // RUN_BLOCKS-block DMA buffer for multi-block reads, made on first use (0: not yet)
    pub sectors: u64,
    pub model: String,
    pub serial: String,
    /// DATA SET MANAGEMENT with TRIM (IDENTIFY word 169 bit 0).
    pub trim: bool,
    /// SMART feature set (word 82 bit 0).
    pub smart: bool,
}

const CMD_ST: u32 = 1;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;

/// Brings up the HBA at `abar` and returns every SATA disk found.
pub fn init(abar: u64) -> (u32, Vec<Disk>) {
    w32(abar + 0x04, r32(abar + 0x04) | 1 << 31); // AHCI enable
    let pi = r32(abar + 0x0C);
    let vs = r32(abar + 0x10);
    let mut out = Vec::new();
    for p in 0..32u32 {
        if pi & (1 << p) == 0 { continue; }
        let base = abar + 0x100 + p as u64 * 0x80;
        let ssts = r32(base + 0x28);
        if ssts & 0xF != 3 || r32(base + 0x24) != 0x0000_0101 { continue; } // present + ATA signature
        let mem = frame();
        start_port(base, mem);
        let mut d = Disk { port: p, base, mem, buf: frame(), big: 0, sectors: 0, model: String::new(), serial: String::new(), trim: false, smart: false };
        if d.command(0xEC, 0, 1, false).is_ok() {
            let id = unsafe { core::slice::from_raw_parts(d.buf as *const u16, 256) };
            let swap = |w: &[u16]| -> Vec<u8> { w.iter().flat_map(|x| [(x >> 8) as u8, *x as u8]).collect() };
            d.model = ascii(&swap(&id[27..47]));
            d.serial = ascii(&swap(&id[10..20]));
            d.trim = id[169] & 1 != 0;
            d.smart = id[82] & 1 != 0;
            d.sectors = id[100] as u64 | (id[101] as u64) << 16 | (id[102] as u64) << 32 | (id[103] as u64) << 48;
            if d.sectors == 0 { d.sectors = id[60] as u64 | (id[61] as u64) << 16; }
            out.push(d);
        }
    }
    (vs, out)
}

fn start_port(base: u64, mem: u64) {
    // Stop, point at our memory, restart.
    w32(base + 0x18, r32(base + 0x18) & !(CMD_ST | CMD_FRE));
    wait(1_000_000, || r32(base + 0x18) & (CMD_CR | CMD_FR) == 0);
    w32(base + 0x00, mem as u32); w32(base + 0x04, (mem >> 32) as u32);
    w32(base + 0x08, (mem + 1024) as u32); w32(base + 0x0C, ((mem + 1024) >> 32) as u32);
    w32(base + 0x30, 0xFFFF_FFFF);
    w32(base + 0x10, 0xFFFF_FFFF);
    w32(base + 0x14, 0);
    w32(base + 0x18, r32(base + 0x18) | CMD_FRE);
    wait(1_000_000, || r32(base + 0x18) & CMD_CR == 0);
    w32(base + 0x18, r32(base + 0x18) | CMD_ST);
}

impl Disk {
    /// After S3: the HBA was reset, so re-enable AHCI and reprogram the port.
    pub fn restart(&mut self) -> bool {
        let abar = self.base - 0x100 - self.port as u64 * 0x80;
        w32(abar + 0x04, r32(abar + 0x04) | 1 << 31);
        wait(10_000_000, || r32(self.base + 0x28) & 0xF == 3);
        start_port(self.base, self.mem);
        let mut ok = false;
        for _ in 0..3 { if self.command(0xEC, 0, 1, false).is_ok() { ok = true; break; } }
        ok
    }
    pub fn mib(&self) -> u64 { self.sectors / 2048 }

    fn command(&mut self, cmd: u8, lba: u64, count: u16, write: bool) -> Result<(), FsError> { self.command_at(cmd, lba, count, write, self.buf) }

    fn command_at(&mut self, cmd: u8, lba: u64, count: u16, write: bool, dma: u64) -> Result<(), FsError> {
        let bytes = if cmd == 0xEC { 512 } else { count as u32 * 512 };
        self.issue(cmd, 0, lba, count, write, dma, bytes)
    }

    /// One command through slot 0: `feature` goes in the features register, `bytes` (0 for none) is moved
    /// through one PRD entry at `dma`.
    fn issue(&mut self, cmd: u8, feature: u8, lba: u64, count: u16, write: bool, dma: u64, bytes: u32) -> Result<(), FsError> {
        let b = self.base;
        if !wait(10_000_000, || r32(b + 0x20) & 0x88 == 0) { return Err(FsError::Io); }
        let ct = self.mem + 2048;
        unsafe {
            core::ptr::write_bytes(ct as *mut u8, 0, 256);
            let hdr = self.mem as *mut u32;
            hdr.write_volatile(5 | if write { 1 << 6 } else { 0 } | if bytes > 0 { 1 << 16 } else { 0 });
            hdr.add(1).write_volatile(0);
            hdr.add(2).write_volatile(ct as u32);
            hdr.add(3).write_volatile((ct >> 32) as u32);
            let f = ct as *mut u8;
            let v = [0x27u8, 0x80, cmd, feature, lba as u8, (lba >> 8) as u8, (lba >> 16) as u8, 0x40,
                     (lba >> 24) as u8, (lba >> 32) as u8, (lba >> 40) as u8, 0, count as u8, (count >> 8) as u8];
            for (i, x) in v.iter().enumerate() { f.add(i).write_volatile(*x); }
            let prd = (ct + 0x80) as *mut u32;
            prd.write_volatile(dma as u32);
            prd.add(1).write_volatile((dma >> 32) as u32);
            prd.add(3).write_volatile(bytes.max(1) - 1);
        }
        w32(b + 0x10, 0xFFFF_FFFF);
        w32(b + 0x38, 1);
        let ok = wait(50_000_000, || r32(b + 0x38) & 1 == 0 || r32(b + 0x10) & (1 << 30) != 0);
        if !ok || r32(b + 0x10) & (1 << 30) != 0 || r32(b + 0x20) & 1 != 0 { return Err(FsError::Io); }
        Ok(())
    }
}

/// LBA mid and high of a SMART command (the 0x4F/0xC2 key), as the `lba` argument.
const SMART_KEY: u64 = 0xC2_4F00;

impl Disk {
    /// TRIM of sectors `lba..lba + count`: DATA SET MANAGEMENT with up to 64 ranges of 65535 sectors per command.
    fn trim_sectors(&mut self, mut lba: u64, mut count: u64) -> Result<(), FsError> {
        while count > 0 {
            let mut ents = [0u64; 64];
            let mut used = 0;
            while count > 0 && used < 64 {
                let n = count.min(0xFFFF);
                ents[used] = lba | n << 48;
                used += 1;
                lba += n;
                count -= n;
            }
            unsafe {
                core::ptr::write_bytes(self.buf as *mut u8, 0, 512);
                core::ptr::copy_nonoverlapping(ents.as_ptr() as *const u8, self.buf as *mut u8, used * 8);
            }
            let buf = self.buf;
            self.issue(0x06, 0x01, 0, 1, true, buf, 512)?;
        }
        Ok(())
    }

    /// SMART: the overall verdict (RETURN STATUS) and the attribute table with thresholds.
    pub fn health(&mut self) -> Option<Vec<String>> {
        if !self.smart { return None; }
        let buf = self.buf;
        let mut out = Vec::new();
        // Received D2H register FIS: LBA mid and high say whether a threshold was crossed.
        out.push(match self.issue(0xB0, 0xDA, SMART_KEY, 0, false, buf, 0) {
            Ok(()) => {
                let f = (self.mem + 1024 + 0x40) as *const u8;
                let (mid, high) = unsafe { (f.add(5).read_volatile(), f.add(6).read_volatile()) };
                match (mid, high) {
                    (0x4F, 0xC2) => String::from("passed"),
                    (0xF4, 0x2C) => String::from("FAILING: an attribute is past its threshold; copy your data off this disk"),
                    _ => format!("unknown status {:02x}{:02x}", high, mid),
                }
            }
            Err(_) => String::from("status not available"),
        });
        if self.issue(0xB0, 0xD0, SMART_KEY, 1, false, buf, 512).is_err() { return Some(out); }
        let data: Vec<u8> = unsafe { core::slice::from_raw_parts(buf as *const u8, 512) }.to_vec();
        let thresh: Vec<u8> = if self.issue(0xB0, 0xD1, SMART_KEY, 1, false, buf, 512).is_ok() {
            unsafe { core::slice::from_raw_parts(buf as *const u8, 512) }.to_vec()
        } else { alloc::vec![0; 512] };
        for i in 0..30 {
            let a = &data[2 + i * 12..14 + i * 12];
            if a[0] == 0 { continue; }
            let t = (0..30).map(|j| &thresh[2 + j * 12..14 + j * 12]).find(|x| x[0] == a[0]).map(|x| x[1]).unwrap_or(0);
            let mut raw = a[5..11].iter().rev().fold(0u64, |v, &x| v << 8 | x as u64);
            // Temperatures keep the current reading in the low byte (minimum and maximum above it).
            if matches!(a[0], 190 | 194) { raw &= 0xFF; }
            let bad = t != 0 && a[3] <= t;
            out.push(format!("{:3} {:<24} value {:3}  worst {:3}  threshold {:3}  raw {}{}", a[0], attr_name(a[0]), a[3], a[4], t, raw,
                if bad { "  PAST THRESHOLD" } else { "" }));
        }
        Some(out)
    }
}

fn attr_name(id: u8) -> &'static str {
    match id {
        1 => "read error rate", 3 => "spin-up time", 4 => "start/stop count", 5 => "reallocated sectors",
        7 => "seek error rate", 9 => "power-on hours", 10 => "spin retries", 12 => "power cycles",
        177 => "wear levelling", 187 => "uncorrectable errors", 190 | 194 => "temperature (C)",
        196 => "reallocation events", 197 => "pending sectors", 198 => "offline uncorrectable",
        199 => "CRC errors", 231 => "life left", 233 => "media wearout", 241 => "LBAs written", 242 => "LBAs read",
        _ => "vendor specific",
    }
}

impl BlockDevice for Disk {
    fn block_count(&self) -> u64 { self.sectors / 8 }
    fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<(), FsError> {
        self.command(0x25, n * 8, 8, false)?;
        unsafe { core::ptr::copy_nonoverlapping(self.buf as *const u8, buf.as_mut_ptr(), BLOCK) };
        Ok(())
    }
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<(), FsError> {
        unsafe { core::ptr::copy_nonoverlapping(buf.as_ptr(), self.buf as *mut u8, BLOCK) };
        self.command(0x35, n * 8, 8, true)
    }
    fn flush(&mut self) -> Result<(), FsError> { self.command(0xEA, 0, 0, false) }
    fn discard(&mut self, n: u64, count: u64) -> Result<(), FsError> {
        if !self.trim { return Err(FsError::Unsupported); }
        if n + count > self.block_count() { return Err(FsError::Io); }
        self.trim_sectors(n * 8, count * 8)
    }
    fn max_run(&self) -> usize { RUN_BLOCKS }
    /// One READ DMA EXT command for up to `RUN_BLOCKS` blocks, into a physically contiguous buffer (the kernel
    /// heap is identity mapped).
    fn read_blocks(&mut self, n: u64, buf: &mut [u8]) -> Result<(), FsError> {
        let blocks = buf.len() / BLOCK;
        if blocks <= 1 { return self.read_block(n, buf); }
        if blocks > RUN_BLOCKS { return Err(FsError::Io); }
        if self.big == 0 {
            let p = unsafe { alloc::alloc::alloc_zeroed(core::alloc::Layout::from_size_align(RUN_BLOCKS * BLOCK, 4096).unwrap()) } as u64;
            if p == 0 { for (i, b) in buf.chunks_exact_mut(BLOCK).enumerate() { self.read_block(n + i as u64, b)?; } return Ok(()); }
            self.big = p;
        }
        self.command_at(0x25, n * 8, (blocks * 8) as u16, false, self.big)?;
        unsafe { core::ptr::copy_nonoverlapping(self.big as *const u8, buf.as_mut_ptr(), blocks * BLOCK) };
        Ok(())
    }
}

/// Most blocks one multi-block read covers (128 KiB, one PRD entry).
const RUN_BLOCKS: usize = 32;
