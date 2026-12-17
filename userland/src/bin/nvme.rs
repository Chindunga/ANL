//! NVMe storage driver, running in ring 3.
//!
//! The kernel starts it for each NVMe controller (PCI class 01:08:02), at boot
//! or when a drive is hot-plugged, from the signed copy built into the kernel
//! image. It gets only that controller: its register BAR (BAR 0), its
//! configuration registers and DMA memory, which the IOMMU confines the device
//! to. It sets up the admin queue and one I/O queue pair, identifies namespace
//! 1, and serves it through the same mailbox as the AHCI driver
//! (`sysabi::blk`): reads and writes of up to 32 blocks in one command (a PRP
//! list over the mailbox's data area), flush, Dataset Management (deallocate)
//! and the SMART / Health log as text. Polled; no interrupts. When the kernel
//! raises the mailbox epoch (after wake from sleep) the controller is reset and
//! set up again in the same memory.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd32, rd8, wr32, wr8};
use aurora_userland::*;
use core::fmt::Write;
use core::sync::atomic::{fence, Ordering::SeqCst};
use sysabi::blk::*;
entry!(main);

/// Entries per queue.
const Q: u32 = 16;

fn wait(ms: u64, f: impl Fn() -> bool) -> bool {
    let end = uptime_ms() + ms;
    let mut n = 0u32;
    loop {
        if f() { return true; }
        n = n.wrapping_add(1);
        if n % 1024 == 0 && uptime_ms() >= end { return f(); }
        core::hint::spin_loop();
    }
}

fn r64(a: u64) -> u64 { drv::rd64(a) }
fn w64(a: u64, v: u64) { drv::wr64(a, v) }

/// A page: address here and for the device.
#[derive(Clone, Copy)]
struct Page { va: u64, pa: u64 }

struct Queue { sq: Page, cq: Page, tail: u32, head: u32, phase: u32, id: u32 }

struct Nvme {
    base: u64, stride: u64, admin: Queue, io: Queue, cid: u16,
    /// Identify data and small payloads (DSM ranges, log pages); the PRP list for data transfers.
    buf: Page, prp: Page,
    lba_size: u64, lbas: u64, oncs: u16, max_blocks: u32,
}

impl Nvme {
    /// Resets the controller and sets up its queues in the given pages. False if it does not come up.
    fn init(&mut self) -> bool {
        let base = self.base;
        let cap = r64(base);
        self.stride = 4u64 << ((cap >> 32) & 0xF);
        let to = ((cap >> 24) & 0xFF) * 500 + 500; // CAP.TO is in 500 ms units
        wr32(base + 0x14, rd32(base + 0x14) & !1);
        if !wait(to, || rd32(base + 0x1C) & 1 == 0) { return false; }
        for q in [&mut self.admin, &mut self.io] {
            unsafe { core::ptr::write_bytes(q.sq.va as *mut u8, 0, 4096); core::ptr::write_bytes(q.cq.va as *mut u8, 0, 4096); }
            q.tail = 0; q.head = 0; q.phase = 1;
        }
        wr32(base + 0x24, (Q - 1) << 16 | (Q - 1));
        w64(base + 0x28, self.admin.sq.pa);
        w64(base + 0x30, self.admin.cq.pa);
        wr32(base + 0x14, 1 | 6 << 16 | 4 << 20); // enable, 64-byte SQ and 16-byte CQ entries, 4 KiB pages
        if !wait(to, || rd32(base + 0x1C) & 1 == 1) { return false; }
        // Identify Controller: optional commands and the largest transfer.
        if !self.cmd(false, 0x06, 0, [1, 0, 0, 0, 0, 0], self.buf.pa, 0) { return false; }
        self.oncs = u16::from_le_bytes([rd8(self.buf.va + 520), rd8(self.buf.va + 521)]);
        let mdts = rd8(self.buf.va + 77) as u32;
        let min_page = 1u64 << (12 + ((cap >> 48) & 0xF));
        let max_bytes = if mdts == 0 { u64::MAX } else { (min_page << mdts.min(20)).max(4096) };
        self.max_blocks = (max_bytes / 4096).min(DATA_BLOCKS as u64) as u32;
        // Identify Namespace 1: size and LBA format.
        if !self.cmd(false, 0x06, 1, [0; 6], self.buf.pa, 0) { return false; }
        self.lbas = r64(self.buf.va);
        let f = (rd8(self.buf.va + 26) & 0xF) as u64;
        self.lba_size = 1 << rd8(self.buf.va + 128 + f * 4 + 2).min(16);
        let (cq, sq) = (self.io.cq.pa, self.io.sq.pa);
        self.cmd(false, 0x05, 0, [(Q - 1) << 16 | 1, 1, 0, 0, 0, 0], cq, 0)
            && self.cmd(false, 0x01, 0, [(Q - 1) << 16 | 1, 1 << 16 | 1, 0, 0, 0, 0], sq, 0)
    }

    /// One command, waited for: PRP entry 1 is `prp1`, entry 2 `prp2`. True on success.
    fn cmd(&mut self, io: bool, op: u8, nsid: u32, cdw: [u32; 6], prp1: u64, prp2: u64) -> bool {
        self.cid = self.cid.wrapping_add(1);
        let cid = self.cid;
        let (base, stride) = (self.base, self.stride);
        let q = if io { &mut self.io } else { &mut self.admin };
        let e = q.sq.va + q.tail as u64 * 64;
        unsafe { core::ptr::write_bytes(e as *mut u8, 0, 64) };
        wr32(e, op as u32 | (cid as u32) << 16);
        wr32(e + 4, nsid);
        w64(e + 24, prp1);
        w64(e + 32, prp2);
        for (i, v) in cdw.iter().enumerate() { wr32(e + 40 + i as u64 * 4, *v); }
        fence(SeqCst);
        q.tail = (q.tail + 1) % Q;
        wr32(base + 0x1000 + (2 * q.id as u64) * stride, q.tail);
        let c = q.cq.va + q.head as u64 * 16;
        let phase = q.phase;
        if !wait(30_000, || (rd32(c + 12) >> 16) & 1 == phase) { return false; }
        fence(SeqCst);
        let status = rd32(c + 12) >> 17;
        q.head = (q.head + 1) % Q;
        if q.head == 0 { q.phase ^= 1; }
        wr32(base + 0x1000 + (2 * q.id as u64 + 1) * stride, q.head);
        status & 0xFF == 0
    }

    fn per(&self) -> u64 { 4096 / self.lba_size }
    fn blocks(&self) -> u64 { if self.lba_size > 4096 || self.lba_size < 512 { 0 } else { self.lbas / self.per() } }

    /// Read or write `count` blocks at block `n`, to or from the data area at device address `data`.
    fn rw(&mut self, write: bool, n: u64, count: u64, data: u64) -> bool {
        let lba = n * self.per();
        let lbas = count * self.per();
        let prp2 = match count {
            1 => 0,
            2 => data + 4096,
            _ => {
                for i in 1..count { w64(self.prp.va + (i - 1) * 8, data + i * 4096); }
                self.prp.pa
            }
        };
        self.cmd(true, if write { 0x01 } else { 0x02 }, 1, [lba as u32, (lba >> 32) as u32, lbas as u32 - 1, 0, 0, 0], data, prp2)
    }

    /// Dataset Management with the Deallocate attribute: up to 256 ranges per command.
    fn trim(&mut self, n: u64, count: u64) -> bool {
        let (mut lba, mut left) = (n * self.per(), count * self.per());
        while left > 0 {
            let b = self.buf;
            unsafe { core::ptr::write_bytes(b.va as *mut u8, 0, 4096) };
            let mut ranges = 0u32;
            while left > 0 && ranges < 256 {
                let len = left.min(u32::MAX as u64);
                let e = b.va + ranges as u64 * 16;
                wr32(e + 4, len as u32);
                w64(e + 8, lba);
                ranges += 1;
                lba += len;
                left -= len;
            }
            if !self.cmd(true, 0x09, 1, [ranges - 1, 1 << 2, 0, 0, 0, 0], b.pa, 0) { return false; }
        }
        true
    }

    /// The SMART / Health Information log page (02h) for the whole controller, as text.
    fn health(&mut self, out: &mut Text) -> bool {
        let b = self.buf;
        if !self.cmd(false, 0x02, 0xFFFF_FFFF, [(512 / 4 - 1) << 16 | 0x02, 0, 0, 0, 0, 0], b.pa, 0) { return false; }
        let at = |o: u64| rd8(b.va + o);
        let u128at = |o: u64| (0..16).rev().fold(0u128, |v, i| v << 8 | at(o + i) as u128);
        let warn = at(0);
        let _ = if warn == 0 { writeln!(out, "passed") } else {
            let _ = write!(out, "FAILING: critical warning (");
            let mut first = true;
            for (bit, w) in [(0, "spare below threshold"), (1, "temperature"), (2, "reliability degraded"), (3, "read-only"), (4, "backup memory failed"), (5, "persistent memory read-only")] {
                if warn & (1 << bit) != 0 { let _ = write!(out, "{}{}", if first { "" } else { ", " }, w); first = false; }
            }
            writeln!(out, "); copy your data off this disk")
        };
        let kelvin = u16::from_le_bytes([at(1), at(2)]) as i32;
        let _ = writeln!(out, "temperature        {} C", kelvin - 273);
        let _ = writeln!(out, "spare              {}% (threshold {}%)", at(3), at(4));
        let _ = writeln!(out, "life used          {}%", at(5));
        // Data units are thousands of 512-byte units.
        let _ = writeln!(out, "read               {} MiB", u128at(32) * 512_000 / (1 << 20));
        let _ = writeln!(out, "written            {} MiB", u128at(48) * 512_000 / (1 << 20));
        let _ = writeln!(out, "power cycles       {}", u128at(112));
        let _ = writeln!(out, "power-on hours     {}", u128at(128));
        let _ = writeln!(out, "unsafe shutdowns   {}", u128at(144));
        let _ = writeln!(out, "media errors       {}", u128at(160));
        true
    }

    /// The disk table (one disk: namespace 1) with model and firmware from Identify Controller.
    fn table(&mut self, mb: u64) {
        let e = mb + DISK_AT as u64;
        unsafe { core::ptr::write_bytes(e as *mut u8, 0, DISK_BYTES) };
        let blocks = self.blocks();
        wr32(mb + O_DISKS as u64, if blocks == 0 { 0 } else { 1 });
        if blocks == 0 { return; }
        drv::wr64(e + D_BLOCKS as u64, blocks);
        wr32(e + D_FLAGS as u64, FLAG_SMART | if self.oncs & (1 << 2) != 0 { FLAG_TRIM } else { 0 });
        wr32(e + D_MAX_BLOCKS as u64, self.max_blocks);
        wr32(e + D_SECTOR as u64, self.lba_size as u32);
        if self.cmd(false, 0x06, 0, [1, 0, 0, 0, 0, 0], self.buf.pa, 0) {
            for i in 0..40 { wr8(e + (D_MODEL + i) as u64, rd8(self.buf.va + 24 + i as u64)); }
            for i in 0..20 { wr8(e + (D_SERIAL + i) as u64, rd8(self.buf.va + 4 + i as u64)); }
            for i in 0..8 { wr8(e + (D_FIRMWARE + i) as u64, rd8(self.buf.va + 64 + i as u64)); }
        }
    }
}

/// Text written straight into the mailbox's data area.
struct Text { at: u64, len: usize, cap: usize }
impl Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            if self.len >= self.cap { return Err(core::fmt::Error); }
            wr8(self.at + self.len as u64, b);
            self.len += 1;
        }
        Ok(())
    }
}

fn serve(n: &mut Nvme, mb: u64, data_p: u64) -> (u32, u32) {
    let m = |o: usize| mb + o as u64;
    let (op, disk, lba, count) = (rd32(m(O_OP)), rd32(m(O_DISK)), drv::rd64(m(O_LBA)), drv::rd64(m(O_COUNT)));
    let blocks = n.blocks();
    if disk != 0 || blocks == 0 { return (ST_INVALID, 0); }
    let in_disk = lba.checked_add(count).is_some_and(|end| end <= blocks);
    match op {
        OP_READ | OP_WRITE => {
            if count == 0 || count > n.max_blocks as u64 || !in_disk { return (ST_INVALID, 0); }
            (if n.rw(op == OP_WRITE, lba, count, data_p) { ST_OK } else { ST_IO }, 0)
        }
        OP_FLUSH => (if n.cmd(true, 0x00, 1, [0; 6], 0, 0) { ST_OK } else { ST_IO }, 0),
        OP_TRIM => {
            if n.oncs & (1 << 2) == 0 { return (ST_UNSUPPORTED, 0); }
            if !in_disk { return (ST_INVALID, 0); }
            (if n.trim(lba, count) { ST_OK } else { ST_IO }, 0)
        }
        OP_SMART => {
            let mut t = Text { at: mb + DATA_AT as u64, len: 0, cap: DATA_BYTES };
            if n.health(&mut t) { (ST_OK, t.len as u32) } else { (ST_IO, 0) }
        }
        _ => (ST_INVALID, 0),
    }
}

fn main() -> i32 {
    if drv::dev().is_none() { return 1; }
    let Some(base) = drv::map_bar(0) else { return 2 };
    let Some((mb, mb_p)) = drv::dma(PAGES) else { return 3 };
    let page = || drv::dma(1).map(|(va, pa)| Page { va, pa });
    let (Some(asq), Some(acq), Some(isq), Some(icq), Some(buf), Some(prp)) = (page(), page(), page(), page(), page(), page()) else { return 3 };
    let mut n = Nvme { base, stride: 4, admin: Queue { sq: asq, cq: acq, tail: 0, head: 0, phase: 1, id: 0 },
        io: Queue { sq: isq, cq: icq, tail: 0, head: 0, phase: 1, id: 1 }, cid: 0, buf, prp,
        lba_size: 512, lbas: 0, oncs: 0, max_blocks: 1 };
    let up = n.init();
    if !drv::blk_register(mb) { return 4; }
    if rd32(mb + O_MAGIC as u64) != MAGIC { return 4; }
    let m = |o: usize| mb + o as u64;
    let data_p = mb_p + DATA_AT as u64;
    if up { n.table(mb); }
    let mut epoch = rd32(m(O_EPOCH));
    wr32(m(O_ACK), epoch);
    fence(SeqCst);
    if !up { return 5; }
    wr32(m(O_READY), 1);
    let (mut idle, mut loops) = (0u32, 0u32);
    drv::pm_take();
    loop {
        let pm = drv::pm_check(|| wr32(m(O_READY), 0));
        let e = rd32(m(O_EPOCH));
        if e != epoch || pm.is_some() {
            epoch = e;
            wr32(m(O_READY), 0);
            let ok = n.init();
            if ok { n.table(mb); }
            wr32(m(O_ACK), e);
            fence(SeqCst);
            if ok { wr32(m(O_READY), 1); }
            if let Some(s) = pm { drv::pm_answer(s, ok); }
        }
        let seq = rd32(m(O_SEQ));
        let mut work = false;
        if seq != rd32(m(O_DONE)) {
            fence(SeqCst);
            let (st, result) = if rd32(m(O_READY)) == 1 { serve(&mut n, mb, data_p) } else { (ST_IO, 0) };
            wr32(m(O_STATUS), st);
            wr32(m(O_RESULT), result);
            fence(SeqCst);
            wr32(m(O_DONE), seq);
            work = true;
        }
        loops = loops.wrapping_add(1);
        if loops % 4096 == 0 { wr32(m(O_HEARTBEAT), rd32(m(O_HEARTBEAT)).wrapping_add(1)); }
        // The kernel wakes the driver when it posts a request or moves the epoch (a wake-up that comes while the
        // driver is awake makes its next sleep return at once), so an idle driver can sleep long.
        if work { idle = 0; } else if idle < 200 { idle += 1; yield_now(); } else { sleep(500); }
    }
}
