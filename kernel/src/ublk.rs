//! Disks served by user-mode storage drivers.
//!
//! A storage driver is a signed ring-3 process granted one controller (see
//! `udrv`). It shares one mailbox with the kernel (`sysabi::blk`): the kernel
//! posts a request (read, write, flush, trim, health) for one of the
//! controller's disks, nudges the driver awake and waits; the device moves
//! the data directly to or from the mailbox's data area, which is the only
//! memory the IOMMU lets the controller reach besides the driver's own
//! command memory.
//!
//! The driver is not trusted: the kernel checks every block range itself,
//! copies data in and out under the grant lock (so a driver that ends cannot
//! free the memory mid-copy), filters the text it returns, and turns a driver
//! that crashes or stops answering into an I/O error rather than a stalled
//! kernel. The kernel restarts a crashed driver; the disk works again once
//! the new one reports ready.
use crate::arch::idt::TICKS;
use crate::proc::sysabi::blk::*;
use alloc::string::String;
use alloc::vec::Vec;
use aurafs::{BlockDevice, FsError, BLOCK};
use core::sync::atomic::{fence, Ordering};

/// Longest a request may take (TRIM of a large range and FLUSH of a big cache included), in 10 ms ticks.
const TIMEOUT_TICKS: u64 = 3000;
/// One request at a time across all user-mode disks (each controller has one request slot).
static IO: spin::Mutex<()> = spin::Mutex::new(());

pub struct UserBlock {
    bdf: (u8, u8, u8),
    index: u32,
    pub port: u32,
    blocks: u64,
    trim: bool,
    smart: bool,
    pub model: String,
}

fn rd32(b: u64, o: usize) -> u32 { unsafe { core::ptr::read_volatile((b + o as u64) as *const u32) } }
fn wr32(b: u64, o: usize, v: u32) { unsafe { core::ptr::write_volatile((b + o as u64) as *mut u32, v) } }
fn rd64(b: u64, o: usize) -> u64 { rd32(b, o) as u64 | (rd32(b, o + 4) as u64) << 32 }
fn wr64(b: u64, o: usize, v: u64) { wr32(b, o, v as u32); wr32(b, o + 4, (v >> 32) as u32); }

/// Printable ASCII only, trimmed.
fn text(b: u64, o: usize, len: usize) -> String {
    let s: String = (0..len).map(|i| unsafe { core::ptr::read_volatile((b + (o + i) as u64) as *const u8) })
        .map(|c| if (0x20..0x7F).contains(&c) { c as char } else { ' ' }).collect();
    String::from(s.trim())
}

/// Whether the controller's driver has registered its mailbox and reports ready.
pub fn ready(bdf: (u8, u8, u8)) -> bool {
    crate::udrv::blk_with(bdf, |b, _| rd32(b, O_MAGIC) == MAGIC && rd32(b, O_READY) == 1).unwrap_or(false)
}

/// The disks a ready driver reports, or None if it is not ready.
pub fn discover(bdf: (u8, u8, u8)) -> Option<Vec<UserBlock>> {
    crate::udrv::blk_with(bdf, |b, _| {
        if rd32(b, O_MAGIC) != MAGIC || rd32(b, O_READY) != 1 { return None; }
        let n = (rd32(b, O_DISKS) as usize).min(MAX_DISKS);
        let mut v = Vec::new();
        for i in 0..n {
            let e = DISK_AT + i * DISK_BYTES;
            let blocks = rd64(b, e + D_BLOCKS);
            if blocks == 0 || blocks > 1 << 40 { continue; } // at most 4 PiB; anything else is not a disk
            let flags = rd32(b, e + D_FLAGS);
            v.push(UserBlock { bdf, index: i as u32, port: rd32(b, e + D_PORT).min(31), blocks,
                trim: flags & FLAG_TRIM != 0, smart: flags & FLAG_SMART != 0,
                model: text(b, e + D_MODEL, 40) });
        }
        Some(v)
    }).flatten()
}

impl UserBlock {
    pub fn mib(&self) -> u64 { self.blocks / 256 }

    /// Posts one request and waits for it. `put` fills the data area first; `take` reads it after success
    /// (with the result word). Both run under the grant lock.
    fn request(&self, op: u32, lba: u64, count: u64, put: Option<&[u8]>, take: Option<&mut dyn FnMut(u64, u32)>) -> Result<(), FsError> {
        let Some(_one) = IO.try_lock() else { return Err(FsError::Busy) };
        // A machine with one CPU runs the driver only when the timer can preempt this wait.
        if !x86_64::instructions::interrupts::are_enabled() && crate::smp::online() < 2 { return Err(FsError::Io); }
        let posted = crate::udrv::blk_with(self.bdf, |b, pid| {
            if rd32(b, O_MAGIC) != MAGIC || rd32(b, O_READY) != 1 { return None; }
            let seq = rd32(b, O_SEQ);
            if rd32(b, O_DONE) != seq { return None; } // an earlier request that timed out is still running
            wr32(b, O_OP, op);
            wr32(b, O_DISK, self.index);
            wr64(b, O_LBA, lba);
            wr64(b, O_COUNT, count);
            wr32(b, O_STATUS, u32::MAX);
            if let Some(d) = put { unsafe { core::ptr::copy_nonoverlapping(d.as_ptr(), (b + DATA_AT as u64) as *mut u8, d.len().min(DATA_BYTES)) } }
            fence(Ordering::SeqCst);
            let next = seq.wrapping_add(1);
            wr32(b, O_SEQ, next);
            Some((pid, next))
        }).flatten();
        let Some((pid, seq)) = posted else { return Err(FsError::Io) };
        crate::proc::nudge(pid);
        let t0 = TICKS.load(Ordering::Relaxed);
        let mut take = take;
        let mut spins = 0u64;
        loop {
            let r = crate::udrv::blk_with(self.bdf, |b, p| {
                if p != pid { return Some(Err(FsError::Io)); } // the driver was restarted: the request is lost
                if rd32(b, O_DONE) != seq { return None; }
                fence(Ordering::SeqCst);
                Some(match rd32(b, O_STATUS) {
                    ST_OK => { if let Some(f) = take.as_mut() { f(b + DATA_AT as u64, rd32(b, O_RESULT)); } Ok(()) }
                    ST_UNSUPPORTED => Err(FsError::Unsupported),
                    _ => Err(FsError::Io),
                })
            });
            match r {
                None => return Err(FsError::Io), // the driver is gone
                Some(Some(done)) => return done,
                Some(None) => {}
            }
            spins += 1;
            if spins % 4096 == 0 {
                if !crate::proc::alive(pid) { return Err(FsError::Io); }
                if TICKS.load(Ordering::Relaxed) > t0 + TIMEOUT_TICKS || spins > 1 << 34 {
                    crate::serial::write_line(&alloc::format!("[fail] storage: driver pid {} did not answer a request in {} s", pid, TIMEOUT_TICKS / 100));
                    return Err(FsError::Io);
                }
            }
            for _ in 0..32 { core::hint::spin_loop(); }
        }
    }

    /// After S3: asks the driver to set its controller up again and waits for it.
    pub fn restart(&mut self) -> bool {
        let Some(_one) = IO.try_lock() else { return false };
        let Some((pid, e)) = crate::udrv::blk_with(self.bdf, |b, pid| {
            let e = rd32(b, O_EPOCH).wrapping_add(1);
            wr32(b, O_EPOCH, e);
            (pid, e)
        }) else { return false };
        crate::proc::nudge(pid);
        let t0 = TICKS.load(Ordering::Relaxed);
        while TICKS.load(Ordering::Relaxed) < t0 + 1000 {
            if crate::udrv::blk_with(self.bdf, |b, _| rd32(b, O_ACK) == e).unwrap_or(false) { break; }
            core::hint::spin_loop();
        }
        crate::udrv::blk_with(self.bdf, |b, _| rd32(b, O_ACK) == e && rd32(b, O_READY) == 1).unwrap_or(false)
    }

    fn check(&self, n: u64, count: u64) -> Result<(), FsError> {
        if count == 0 || n.checked_add(count).map_or(true, |end| end > self.blocks) { Err(FsError::Io) } else { Ok(()) }
    }
}

impl BlockDevice for UserBlock {
    fn block_count(&self) -> u64 { self.blocks }
    fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<(), FsError> {
        if buf.len() < BLOCK { return Err(FsError::Io); }
        self.read_blocks(n, &mut buf[..BLOCK])
    }
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<(), FsError> {
        if buf.len() < BLOCK { return Err(FsError::Io); }
        self.check(n, 1)?;
        self.request(OP_WRITE, n, 1, Some(&buf[..BLOCK]), None)
    }
    fn flush(&mut self) -> Result<(), FsError> { self.request(OP_FLUSH, 0, 0, None, None) }
    fn max_run(&self) -> usize { DATA_BLOCKS }
    fn read_blocks(&mut self, n: u64, buf: &mut [u8]) -> Result<(), FsError> {
        let count = buf.len() / BLOCK;
        if count == 0 || count > DATA_BLOCKS || buf.len() % BLOCK != 0 { return Err(FsError::Io); }
        self.check(n, count as u64)?;
        let len = buf.len();
        self.request(OP_READ, n, count as u64, None, Some(&mut |data, _| unsafe {
            core::ptr::copy_nonoverlapping(data as *const u8, buf.as_mut_ptr(), len)
        }))
    }
    fn discard(&mut self, n: u64, count: u64) -> Result<(), FsError> {
        if !self.trim { return Err(FsError::Unsupported); }
        self.check(n, count)?;
        // In pieces, so each fits the request timeout.
        let (mut at, end) = (n, n + count);
        while at < end {
            let k = (end - at).min(1 << 22);
            self.request(OP_TRIM, at, k, None, None)?;
            at += k;
        }
        Ok(())
    }
    fn health(&mut self) -> Option<Vec<String>> {
        if !self.smart { return None; }
        let mut lines = Vec::new();
        let r = self.request(OP_SMART, 0, 0, None, Some(&mut |data, len| {
            let len = (len as usize).min(DATA_BYTES).min(16 * 1024);
            let raw: Vec<u8> = (0..len).map(|i| unsafe { core::ptr::read_volatile((data + i as u64) as *const u8) }).collect();
            for l in raw.split(|&c| c == b'\n').filter(|l| !l.is_empty()).take(64) {
                lines.push(l.iter().take(160).map(|&c| if (0x20..0x7F).contains(&c) { c as char } else { '?' }).collect());
            }
        }));
        match r {
            Ok(()) if !lines.is_empty() => Some(lines),
            _ => Some(alloc::vec![String::from("status not available")]),
        }
    }
}
