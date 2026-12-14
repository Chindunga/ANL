//! NVMe driver: admin queue, Identify, one I/O queue pair, polled PRP reads
//! and writes of one 4 KiB page per command.
use super::mmio::{ascii, r32, r64, w32, w64, wait};
use crate::paging::frame;
use alloc::format;
use alloc::string::String;
use aurafs::{BlockDevice, FsError, BLOCK};

const Q: u32 = 16;

struct Queue { sq: u64, cq: u64, tail: u32, head: u32, phase: u32, id: u32 }

pub struct Nvme {
    base: u64, stride: u64, admin: Queue, io: Queue, buf: u64, cid: u16,
    pub model: String, pub firmware: String,
    pub lba_size: u64, pub lbas: u64, pub version: u32,
    /// Optional NVM commands (Identify Controller ONCS): bit 2 is Dataset Management.
    pub oncs: u16,
}

impl Nvme {
    pub fn init(base: u64) -> Option<Nvme> {
        let cap = r64(base);
        let stride = 4u64 << ((cap >> 32) & 0xF);
        let to = ((cap >> 24) & 0xFF) * 5_000_000 + 5_000_000;
        w32(base + 0x14, r32(base + 0x14) & !1);
        if !wait(to, || r32(base + 0x1C) & 1 == 0) { return None; }
        let admin = Queue { sq: frame(), cq: frame(), tail: 0, head: 0, phase: 1, id: 0 };
        w32(base + 0x24, (Q - 1) << 16 | (Q - 1));
        w64(base + 0x28, admin.sq);
        w64(base + 0x30, admin.cq);
        w32(base + 0x14, 1 | 6 << 16 | 4 << 20);
        if !wait(to, || r32(base + 0x1C) & 1 == 1) { return None; }
        let mut n = Nvme { base, stride, admin, io: Queue { sq: frame(), cq: frame(), tail: 0, head: 0, phase: 1, id: 1 },
            buf: frame(), cid: 0, model: String::new(), firmware: String::new(),
            lba_size: 512, lbas: 0, version: r32(base + 0x08), oncs: 0 };
        n.admin_cmd(0x06, 0, [1, 0, 0, 0, 0, 0], n.buf).ok()?;
        let id = unsafe { core::slice::from_raw_parts(n.buf as *const u8, 4096) };
        n.model = ascii(&id[24..64]);
        n.firmware = ascii(&id[64..72]);
        n.oncs = u16::from_le_bytes([id[520], id[521]]);
        n.admin_cmd(0x06, 1, [0, 0, 0, 0, 0, 0], n.buf).ok()?;
        let ns = unsafe { core::slice::from_raw_parts(n.buf as *const u8, 4096) };
        n.lbas = u64::from_le_bytes(ns[0..8].try_into().unwrap());
        let f = (ns[26] & 0xF) as usize;
        n.lba_size = 1 << ns[128 + f * 4 + 2];
        let (cq, sq) = (n.io.cq, n.io.sq);
        n.admin_cmd(0x05, 0, [(Q - 1) << 16 | 1, 1, 0, 0, 0, 0], cq).ok()?;
        n.admin_cmd(0x01, 0, [(Q - 1) << 16 | 1, 1 << 16 | 1, 0, 0, 0, 0], sq).ok()?;
        Some(n)
    }

    fn submit(&mut self, io: bool, op: u8, nsid: u32, cdw: [u32; 6], prp: u64) -> Result<(), FsError> {
        self.cid = self.cid.wrapping_add(1);
        let cid = self.cid;
        let (base, stride) = (self.base, self.stride);
        let q = if io { &mut self.io } else { &mut self.admin };
        let e = q.sq + q.tail as u64 * 64;
        unsafe {
            core::ptr::write_bytes(e as *mut u8, 0, 64);
            let d = e as *mut u32;
            d.write_volatile(op as u32 | (cid as u32) << 16);
            d.add(1).write_volatile(nsid);
            d.add(6).write_volatile(prp as u32);
            d.add(7).write_volatile((prp >> 32) as u32);
            for (i, v) in cdw.iter().enumerate() { d.add(10 + i).write_volatile(*v); }
        }
        q.tail = (q.tail + 1) % Q;
        w32(base + 0x1000 + (2 * q.id as u64) * stride, q.tail);
        let c = q.cq + q.head as u64 * 16;
        let phase = q.phase;
        if !wait(100_000_000, || (r32(c + 12) >> 16) & 1 == phase) { return Err(FsError::Io); }
        let status = r32(c + 12) >> 17;
        q.head = (q.head + 1) % Q;
        if q.head == 0 { q.phase ^= 1; }
        w32(base + 0x1000 + (2 * q.id as u64 + 1) * stride, q.head);
        if status & 0xFF != 0 { return Err(FsError::Io); }
        Ok(())
    }
    fn admin_cmd(&mut self, op: u8, nsid: u32, cdw: [u32; 6], prp: u64) -> Result<(), FsError> { self.submit(false, op, nsid, cdw, prp) }
    /// After S3: bring the controller up again with fresh queues.
    pub fn restart(&mut self) -> bool { match Nvme::init(self.base) { Some(n) => { *self = n; true } None => false } }
    pub fn mib(&self) -> u64 { self.lbas * self.lba_size / (1 << 20) }
    fn per(&self) -> u64 { BLOCK as u64 / self.lba_size }

    /// The SMART / Health Information log page (02h) for the whole controller.
    pub fn health(&mut self) -> Option<alloc::vec::Vec<String>> {
        let b = self.buf;
        self.admin_cmd(0x02, 0xFFFF_FFFF, [(512 / 4 - 1) << 16 | 0x02, 0, 0, 0, 0, 0], b).ok()?;
        let l = unsafe { core::slice::from_raw_parts(b as *const u8, 512) };
        let u128at = |o: usize| u128::from_le_bytes(l[o..o + 16].try_into().unwrap());
        let warn = l[0];
        let mut out = alloc::vec::Vec::new();
        out.push(if warn == 0 { String::from("passed") } else {
            let mut why = alloc::vec::Vec::new();
            for (bit, w) in [(0, "spare below threshold"), (1, "temperature"), (2, "reliability degraded"), (3, "read-only"), (4, "backup memory failed"), (5, "persistent memory read-only")] {
                if warn & (1 << bit) != 0 { why.push(w); }
            }
            format!("FAILING: critical warning ({}); copy your data off this disk", why.join(", "))
        });
        let kelvin = u16::from_le_bytes([l[1], l[2]]) as i32;
        out.push(format!("temperature        {} C", kelvin - 273));
        out.push(format!("spare              {}% (threshold {}%)", l[3], l[4]));
        out.push(format!("life used          {}%", l[5]));
        // Data units are thousands of 512-byte units.
        out.push(format!("read               {} MiB", u128at(32) * 512_000 / (1 << 20)));
        out.push(format!("written            {} MiB", u128at(48) * 512_000 / (1 << 20)));
        out.push(format!("power cycles       {}", u128at(112)));
        out.push(format!("power-on hours     {}", u128at(128)));
        out.push(format!("unsafe shutdowns   {}", u128at(144)));
        out.push(format!("media errors       {}", u128at(160)));
        Some(out)
    }
}

impl BlockDevice for Nvme {
    fn block_count(&self) -> u64 { self.lbas / self.per() }
    fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<(), FsError> {
        let lba = n * self.per();
        let b = self.buf;
        self.submit(true, 0x02, 1, [lba as u32, (lba >> 32) as u32, self.per() as u32 - 1, 0, 0, 0], b)?;
        unsafe { core::ptr::copy_nonoverlapping(b as *const u8, buf.as_mut_ptr(), BLOCK) };
        Ok(())
    }
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<(), FsError> {
        let lba = n * self.per();
        let b = self.buf;
        unsafe { core::ptr::copy_nonoverlapping(buf.as_ptr(), b as *mut u8, BLOCK) };
        self.submit(true, 0x01, 1, [lba as u32, (lba >> 32) as u32, self.per() as u32 - 1, 0, 0, 0], b)
    }
    fn flush(&mut self) -> Result<(), FsError> { self.submit(true, 0x00, 1, [0; 6], 0) }
    /// Dataset Management with the Deallocate attribute: up to 256 ranges per command.
    fn discard(&mut self, n: u64, count: u64) -> Result<(), FsError> {
        if self.oncs & (1 << 2) == 0 { return Err(FsError::Unsupported); }
        if n + count > self.block_count() { return Err(FsError::Io); }
        let (mut lba, mut left) = (n * self.per(), count * self.per());
        while left > 0 {
            let mut ranges = 0u32;
            let b = self.buf;
            unsafe { core::ptr::write_bytes(b as *mut u8, 0, 4096) };
            while left > 0 && ranges < 256 {
                let len = left.min(u32::MAX as u64);
                let e = (b + ranges as u64 * 16) as *mut u32;
                unsafe {
                    e.add(1).write_volatile(len as u32);
                    e.add(2).write_volatile(lba as u32);
                    e.add(3).write_volatile((lba >> 32) as u32);
                }
                ranges += 1;
                lba += len;
                left -= len;
            }
            self.submit(true, 0x09, 1, [ranges - 1, 1 << 2, 0, 0, 0, 0], b)?;
        }
        Ok(())
    }
}
