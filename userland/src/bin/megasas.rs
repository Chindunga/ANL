//! LSI MegaRAID SAS storage driver (MFI interface: SAS 1078 and SAS 2108), running in ring 3.
//!
//! The kernel starts it for each MegaRAID controller (PCI class 01:04, LSI vendor 1000, devices 0060 and
//! 0078/0079), from the signed copy built into the kernel image. It gets only that controller: its register BAR,
//! configuration registers and DMA memory. It brings the firmware to READY, hands it a reply queue (MFI INIT),
//! and passes SCSI commands straight to each physical disk (MFI PD SCSI I/O): INQUIRY, READ CAPACITY (16),
//! READ / WRITE (16) and SYNCHRONIZE CACHE. It serves the disks through the same mailbox as the AHCI and NVMe
//! drivers (`sysabi::blk`), one table entry per disk.
//!
//! Hot plug: the controller's physical-disk list (DCMD PD GET LIST) is read again about once a second while the
//! driver is idle. A disk that appears is set up in a free table entry, one that is gone leaves its entry empty,
//! and either raises the mailbox's change counter: the kernel then asks devd about the new disk and mounts it, or
//! drops the mounts of the one that left. Polled, no interrupts (completion is the frame's status byte).
//!
//! Firmware with a RAID personality may refuse I/O to disks that are not exposed to the host (JBOD); logical
//! drives (RAID volumes) are not served.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd32, rd8, wr32, wr8};
use aurora_userland::*;
use core::sync::atomic::{fence, Ordering::SeqCst};
use sysabi::blk::*;
entry!(main);

// Registers.
const OMSG0: u64 = 0x18;
const IDB: u64 = 0x20;
const IQP: u64 = 0x40;
const OSP0: u64 = 0xB0;
const IQPL: u64 = 0xC0;
const IQPH: u64 = 0xC4;
const FWSTATE_MASK: u32 = 0xF000_0000;
const FWSTATE_READY: u32 = 0xB000_0000;
const FWSTATE_OPERATIONAL: u32 = 0xC000_0000;
const FWINIT_ABORT: u32 = 1;
const FWINIT_READY: u32 = 2;
// Frames.
const CMD_INIT: u8 = 0;
const CMD_PD_SCSI_IO: u8 = 4;
const CMD_DCMD: u8 = 5;
const FLAG_SGL64: u16 = 2;
const FLAG_DIR_WRITE: u16 = 8;
const FLAG_DIR_READ: u16 = 0x10;
const DCMD_PD_GET_LIST: u32 = 0x0201_0000;
const STAT_OK: u8 = 0;
/// Written to a frame's status byte before it is posted; the firmware replaces it.
const PENDING: u8 = 0xFF;
const REPLY_ENTRIES: u32 = 64;
const SENSE_LEN: u8 = 32;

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

#[derive(Clone, Copy)]
struct Page { va: u64, pa: u64 }

/// A physical disk in a table entry.
#[derive(Clone, Copy)]
struct Pd { id: u16, target: u8, lun: u8, sectors: u64, sector: u32 }

struct Mfi {
    base: u64, gen2: bool,
    /// One frame (the controller maps 2 KiB of it), then sense data at 2048.
    frame: Page,
    /// The INIT queue information, the reply queue and its producer and consumer words.
    queue: Page,
    /// Small replies: INQUIRY, READ CAPACITY, the disk list.
    buf: Page,
    ctx: u64,
    disks: [Option<Pd>; MAX_DISKS],
}

impl Mfi {
    fn state(&self) -> u32 { rd32(self.base + if self.gen2 { OSP0 } else { OMSG0 }) & FWSTATE_MASK }

    /// Brings the firmware to READY (from OPERATIONAL a previous driver left it in, too) and hands it the reply
    /// queue. False if it does not come up.
    fn init(&mut self) -> bool {
        if self.state() != FWSTATE_READY {
            wr32(self.base + IDB, FWINIT_READY | FWINIT_ABORT);
            if !wait(10_000, || self.state() == FWSTATE_READY) { return false; }
        }
        let q = self.queue;
        unsafe { core::ptr::write_bytes(q.va as *mut u8, 0, 4096) };
        // Queue information at 0, producer at 64, consumer at 68, reply entries from 128.
        let (rq, pi, ci) = (q.pa + 128, q.pa + 64, q.pa + 68);
        wr32(q.va + 4, REPLY_ENTRIES);
        drv::wr64(q.va + 8, rq);
        drv::wr64(q.va + 16, pi);
        drv::wr64(q.va + 24, ci);
        let f = self.frame;
        self.clear(CMD_INIT);
        drv::wr64(f.va + 24, q.pa);
        if !self.post(5_000) { return false; }
        self.state() == FWSTATE_OPERATIONAL
    }

    /// Zeroes the frame and sets its command and context.
    fn clear(&mut self, cmd: u8) {
        let f = self.frame.va;
        unsafe { core::ptr::write_bytes(f as *mut u8, 0, 2048) };
        wr8(f, cmd);
        self.ctx = self.ctx.wrapping_add(1);
        drv::wr64(f + 8, self.ctx);
    }

    /// Posts the frame and waits for its status. True when the firmware reports success.
    fn post(&mut self, ms: u64) -> bool {
        let f = self.frame;
        wr8(f.va + 2, PENDING);
        fence(SeqCst);
        // Frame address (32-byte aligned) with its extra-frame count (0) in bits 1-4.
        if f.pa >> 32 == 0 { wr32(self.base + IQP, f.pa as u32 | 1); }
        else { wr32(self.base + IQPH, (f.pa >> 32) as u32); wr32(self.base + IQPL, f.pa as u32 | 1); }
        let done = wait(ms, || rd8(f.va + 2) != PENDING);
        fence(SeqCst);
        done && rd8(f.va + 2) == STAT_OK
    }

    /// The physical disks the controller sees: (device id, target, lun) of up to `MAX_DISKS * 2` disks.
    fn pd_list(&mut self, out: &mut [(u16, u8, u8, u8); 16]) -> Option<usize> {
        let b = self.buf;
        unsafe { core::ptr::write_bytes(b.va as *mut u8, 0, 4096) };
        self.clear(CMD_DCMD);
        let f = self.frame.va;
        wr8(f + 7, 1); // one SG entry
        drv::wr16(f + 16, FLAG_SGL64 | FLAG_DIR_READ);
        wr32(f + 20, 4096);
        wr32(f + 24, DCMD_PD_GET_LIST);
        drv::wr64(f + 40, b.pa);
        wr32(f + 48, 4096);
        if !self.post(5_000) { return None; }
        let count = (rd32(b.va + 4) as usize).min(240);
        let mut n = 0;
        for i in 0..count {
            if n >= out.len() { break; }
            let e = b.va + 8 + i as u64 * 24;
            let id = drv::rd16(e);
            let ty = rd8(e + 6);
            out[n] = (id, (id >> 8) as u8, id as u8, ty);
            n += 1;
        }
        Some(n)
    }

    /// One SCSI command to a physical disk. `bytes` move through one SG entry at device address `dma`.
    fn scsi(&mut self, target: u8, lun: u8, cdb: &[u8], write: bool, dma: u64, bytes: u32) -> bool {
        self.clear(CMD_PD_SCSI_IO);
        let f = self.frame;
        wr8(f.va + 1, SENSE_LEN);
        wr8(f.va + 4, target);
        wr8(f.va + 5, lun);
        wr8(f.va + 6, cdb.len() as u8);
        // One SG entry even with no data: some firmware (QEMU's among it) refuses a command without one.
        wr8(f.va + 7, 1);
        drv::wr16(f.va + 16, FLAG_SGL64 | if bytes == 0 { 0 } else if write { FLAG_DIR_WRITE } else { FLAG_DIR_READ });
        drv::wr16(f.va + 18, 30); // seconds
        wr32(f.va + 20, bytes);
        drv::wr64(f.va + 24, f.pa + 2048);
        for (i, b) in cdb.iter().enumerate() { wr8(f.va + 32 + i as u64, *b); }
        let (sg, len) = if bytes > 0 { (dma, bytes) } else { (self.buf.pa, 512) };
        drv::wr64(f.va + 48, sg);
        wr32(f.va + 56, len);
        self.post(30_000) && rd8(f.va + 3) == 0
    }

    /// A SCSI command retried past unit attentions (a disk just plugged in reports one first).
    fn scsi_retry(&mut self, target: u8, lun: u8, cdb: &[u8], write: bool, dma: u64, bytes: u32) -> bool {
        (0..4).any(|_| self.scsi(target, lun, cdb, write, dma, bytes))
    }

    /// Sets up a disk: a direct-access device with a size and a 512- or 4096-byte sector.
    fn probe(&mut self, id: u16, target: u8, lun: u8) -> Option<Pd> {
        let b = self.buf;
        let _ = self.scsi_retry(target, lun, &[0, 0, 0, 0, 0, 0], false, 0, 0); // TEST UNIT READY
        if !self.scsi_retry(target, lun, &[0x12, 0, 0, 0, 96, 0], false, b.pa, 96) || rd8(b.va) & 0x1F != 0 { return None; }
        let mut rc = [0u8; 16];
        rc[0] = 0x9E; rc[1] = 0x10; rc[13] = 32; // READ CAPACITY (16)
        if !self.scsi_retry(target, lun, &rc, false, b.pa, 32) { return None; }
        let last = (0..8).fold(0u64, |v, i| v << 8 | rd8(b.va + i) as u64);
        let sector = (0..4).fold(0u32, |v, i| v << 8 | rd8(b.va + 8 + i) as u32);
        if sector != 512 && sector != 4096 { return None; }
        Some(Pd { id, target, lun, sectors: last + 1, sector })
    }

    /// Reads the disk list again: removes disks that left, sets up new ones in free entries. True on a change.
    fn rescan(&mut self) -> bool {
        let mut list = [(0u16, 0u8, 0u8, 0u8); 16];
        let Some(n) = self.pd_list(&mut list) else { return false };
        let list = &list[..n];
        let mut changed = false;
        for d in self.disks.iter_mut() {
            if d.is_some_and(|p| !list.iter().any(|l| l.0 == p.id)) { *d = None; changed = true; }
        }
        for &(id, target, lun, ty) in list {
            if ty != 0 || self.disks.iter().flatten().any(|p| p.id == id) { continue; }
            let Some(free) = self.disks.iter().position(|d| d.is_none()) else { break };
            if let Some(p) = self.probe(id, target, lun) { self.disks[free] = Some(p); changed = true; }
        }
        changed
    }

    fn table(&mut self, mb: u64) {
        for i in 0..MAX_DISKS {
            let e = mb + (DISK_AT + i * DISK_BYTES) as u64;
            unsafe { core::ptr::write_bytes(e as *mut u8, 0, DISK_BYTES) };
            let Some(p) = self.disks[i] else { continue };
            drv::wr64(e + D_BLOCKS as u64, p.sectors * p.sector as u64 / 4096);
            wr32(e + D_PORT as u64, p.target as u32);
            wr32(e + D_MAX_BLOCKS as u64, DATA_BLOCKS as u32);
            wr32(e + D_SECTOR as u64, p.sector);
            // Vendor (8-15), product (16-31) and revision (32-35) from INQUIRY.
            let b = self.buf;
            if self.scsi_retry(p.target, p.lun, &[0x12, 0, 0, 0, 96, 0], false, b.pa, 96) {
                for k in 0..24 { wr8(e + (D_MODEL + k) as u64, rd8(b.va + 8 + k as u64)); }
                for k in 0..4 { wr8(e + (D_FIRMWARE + k) as u64, rd8(b.va + 32 + k as u64)); }
            }
        }
        wr32(mb + O_DISKS as u64, MAX_DISKS as u32);
    }

    /// Read or write `count` 4 KiB blocks at block `n` of disk `p`.
    fn rw(&mut self, p: Pd, write: bool, n: u64, count: u64, data: u64) -> bool {
        let per = 4096 / p.sector as u64;
        let (lba, len) = (n * per, (count * per) as u32);
        let mut cdb = [0u8; 16];
        cdb[0] = if write { 0x8A } else { 0x88 };
        for i in 0..8 { cdb[2 + i] = (lba >> (56 - 8 * i)) as u8; }
        for i in 0..4 { cdb[10 + i] = (len >> (24 - 8 * i)) as u8; }
        self.scsi_retry(p.target, p.lun, &cdb, write, data, (count * 4096) as u32)
    }
}

fn serve(m: &mut Mfi, mb: u64, data_p: u64) -> (u32, u32) {
    let at = |o: usize| mb + o as u64;
    let (op, disk, lba, count) = (rd32(at(O_OP)) , rd32(at(O_DISK)) as usize, drv::rd64(at(O_LBA)), drv::rd64(at(O_COUNT)));
    let Some(p) = m.disks.get(disk).copied().flatten() else { return (ST_INVALID, 0) };
    let blocks = p.sectors * p.sector as u64 / 4096;
    let in_disk = lba.checked_add(count).is_some_and(|end| end <= blocks);
    match op {
        OP_READ | OP_WRITE => {
            if count == 0 || count > DATA_BLOCKS as u64 || !in_disk { return (ST_INVALID, 0); }
            (if m.rw(p, op == OP_WRITE, lba, count, data_p) { ST_OK } else { ST_IO }, 0)
        }
        OP_FLUSH => (if m.scsi_retry(p.target, p.lun, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], false, 0, 0) { ST_OK } else { ST_IO }, 0),
        OP_TRIM | OP_SMART => (ST_UNSUPPORTED, 0),
        _ => (ST_INVALID, 0),
    }
}

fn main() -> i32 {
    let Some(dev) = drv::dev() else { return 1 };
    let gen2 = dev.device != 0x0060;
    let Some(base) = drv::map_bar(if gen2 { 1 } else { 0 }) else { return 2 };
    let Some((mb, mb_p)) = drv::dma(PAGES) else { return 3 };
    let page = || drv::dma(1).map(|(va, pa)| Page { va, pa });
    let (Some(frame), Some(queue), Some(buf)) = (page(), page(), page()) else { return 3 };
    let mut m = Mfi { base, gen2, frame, queue, buf, ctx: 0, disks: [None; MAX_DISKS] };
    let t0 = uptime_ms();
    let up = m.init();
    if up { m.rescan(); }
    let n = m.disks.iter().flatten().count();
    if up {
        Line::new().s("megasas: firmware operational (").s(if gen2 { "SAS 2108" } else { "SAS 1078" }).s("), ").u(n as u64).s(" disk(s), set up in ").u(uptime_ms() - t0).s(" ms").say();
    } else {
        Line::new().s("megasas: the firmware did not become operational (state ").hex(m.state() as u64 >> 28).s(")").say();
    }
    if !drv::blk_register(mb) { return 4; }
    if rd32(mb + O_MAGIC as u64) != MAGIC { return 4; }
    let at = |o: usize| mb + o as u64;
    let data_p = mb_p + DATA_AT as u64;
    if up { m.table(mb); }
    let mut epoch = rd32(at(O_EPOCH));
    wr32(at(O_ACK), epoch);
    fence(SeqCst);
    if !up { return 5; }
    wr32(at(O_READY), 1);
    let (mut idle, mut loops) = (0u32, 0u32);
    let mut next_scan = uptime_ms() + 1000;
    drv::pm_take();
    loop {
        let pm = drv::pm_check(|| wr32(at(O_READY), 0));
        let e = rd32(at(O_EPOCH));
        if e != epoch || pm.is_some() {
            epoch = e;
            wr32(at(O_READY), 0);
            let ok = m.init();
            if ok && m.rescan() { wr32(at(O_CHANGES), rd32(at(O_CHANGES)).wrapping_add(1)); }
            m.table(mb);
            wr32(at(O_ACK), e);
            fence(SeqCst);
            if ok { wr32(at(O_READY), 1); }
            if let Some(s) = pm { drv::pm_answer(s, ok); }
        }
        let seq = rd32(at(O_SEQ));
        let mut work = false;
        if seq != rd32(at(O_DONE)) {
            fence(SeqCst);
            let (st, result) = if rd32(at(O_READY)) == 1 { serve(&mut m, mb, data_p) } else { (ST_IO, 0) };
            wr32(at(O_STATUS), st);
            wr32(at(O_RESULT), result);
            fence(SeqCst);
            wr32(at(O_DONE), seq);
            work = true;
        } else if uptime_ms() >= next_scan && rd32(at(O_READY)) == 1 {
            // Between requests: disks that arrived or left (the kernel posts nothing while this runs).
            next_scan = uptime_ms() + 1000;
            if m.rescan() {
                m.table(mb);
                fence(SeqCst);
                wr32(at(O_CHANGES), rd32(at(O_CHANGES)).wrapping_add(1));
            }
        }
        loops = loops.wrapping_add(1);
        if loops % 4096 == 0 { wr32(at(O_HEARTBEAT), rd32(at(O_HEARTBEAT)).wrapping_add(1)); }
        // Sleep at most until the next disk-list check.
        if work { idle = 0; } else if idle < 200 { idle += 1; yield_now(); } else { sleep(500); }
    }
}
