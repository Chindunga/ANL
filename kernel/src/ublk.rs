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

/// Longest a request may take, in 10 ms ticks: a read or write, and a FLUSH of a big cache or TRIM of a large range.
const TIMEOUT_TICKS: u64 = 1000;
const LONG_TIMEOUT_TICKS: u64 = 3000;
/// How long a request waits for a restarted driver to set its controller up again.
const RECOVER_TICKS: u64 = 1500;

enum Attempt { Done(Result<(), FsError>), Lost(u32) }
/// One request at a time across all user-mode disks (each controller has one request slot). A gate held while the
/// driver works, so SCHED is taken under it; it is only ever tried, never waited for (KERNEL-INVARIANTS.md §1).
static IO: crate::klock::Mutex<()> = crate::klock::outer(());
/// Failed requests logged so far (the first 16 are).
static FAILS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

pub struct UserBlock {
    bdf: (u8, u8, u8),
    index: u32,
    /// The controller's port (a USB driver's id for the stick).
    port: u32,
    blocks: u64,
    trim: bool,
    smart: bool,
    pub model: String,
    pub firmware: String,
    /// The disk's own sector size in bytes (512 or 4096 in practice).
    pub sector: u32,
    /// Most blocks one request may move.
    max: usize,
    /// Device name in logs and `drives` ("sata2", "nvme0n1"); set by whoever starts the driver.
    pub name: String,
}

pub fn rd32_at(b: u64, o: usize) -> u32 { rd32(b, o) }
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
            let port = rd32(b, e + D_PORT).min(255);
            let max = match rd32(b, e + D_MAX_BLOCKS) as usize { 0 => DATA_BLOCKS, m => m.min(DATA_BLOCKS) };
            v.push(UserBlock { bdf, index: i as u32, port, blocks,
                trim: flags & FLAG_TRIM != 0, smart: flags & FLAG_SMART != 0,
                model: text(b, e + D_MODEL, 40), firmware: text(b, e + D_FIRMWARE, 8),
                sector: rd32(b, e + D_SECTOR).clamp(512, 4096), max, name: alloc::format!("sata{}", port) });
        }
        Some(v)
    }).flatten()
}

impl UserBlock {
    pub fn mib(&self) -> u64 { self.blocks / 256 }
    pub fn port(&self) -> u32 { self.port }
    /// The entry of the driver's disk table this disk is.
    pub fn index(&self) -> u32 { self.index }

    /// Posts one request and waits for it. `put` fills the data area first; `take` reads it after success
    /// (with the result word). Both run under the grant lock.
    fn request(&self, op: u32, lba: u64, count: u64, put: Option<&[u8]>, take: Option<&mut dyn FnMut(u64, u32)>) -> Result<(), FsError> {
        let Some(_one) = IO.try_lock() else { return Err(FsError::Busy) };
        // A machine with one CPU runs the driver only when the timer can preempt this wait.
        if !x86_64::instructions::interrupts::are_enabled() && crate::smp::online() < 2 { return Err(FsError::Io); }
        let mut take = take;
        let mut lost = 0;
        loop {
            // A driver that ended is brought back here, and the request is sent again to its replacement:
            // a file system must not see a failed write just because its driver was restarted.
            let t0 = TICKS.load(Ordering::Relaxed);
            loop {
                // (SCHED is never taken under the grant lock: ask about the pid after it is let go.)
                let ready = crate::udrv::blk_with(self.bdf, |b, pid| (rd32(b, O_MAGIC) == MAGIC && rd32(b, O_READY) == 1).then_some(pid)).flatten();
                if ready.is_some_and(crate::proc::alive) { break; }
                if !crate::udrv::recover_blk(self.bdf) || TICKS.load(Ordering::Relaxed) > t0 + RECOVER_TICKS {
                    crate::serial::write_line(&alloc::format!("[fail] storage: no working driver for disk {} after {} s", self.name, RECOVER_TICKS / 100));
                    return Err(FsError::Io);
                }
                for _ in 0..256 { core::hint::spin_loop(); }
            }
            match self.once(op, lba, count, put, &mut take) {
                Attempt::Done(r) => return r,
                Attempt::Lost(pid) => {
                    lost += 1;
                    crate::serial::write_line(&alloc::format!("[warn] storage: driver pid {} ended during a request to {}; {}", pid, self.name,
                        if lost <= 2 { "sending it again to its replacement" } else { "giving up" }));
                    if lost > 2 { return Err(FsError::Io); }
                }
            }
        }
    }

    /// Posts the request once and waits for the answer.
    fn once(&self, op: u32, lba: u64, count: u64, put: Option<&[u8]>, take: &mut Option<&mut dyn FnMut(u64, u32)>) -> Attempt {
        let posted = crate::udrv::blk_with(self.bdf, |b, pid| {
            let seq = rd32(b, O_SEQ);
            if rd32(b, O_DONE) != seq { return Err(pid); } // an earlier request that timed out is still running
            wr32(b, O_OP, op);
            wr32(b, O_DISK, self.index);
            wr64(b, O_LBA, lba);
            wr64(b, O_COUNT, count);
            wr32(b, O_STATUS, u32::MAX);
            if let Some(d) = put { unsafe { core::ptr::copy_nonoverlapping(d.as_ptr(), (b + DATA_AT as u64) as *mut u8, d.len().min(DATA_BYTES)) } }
            fence(Ordering::SeqCst);
            let next = seq.wrapping_add(1);
            wr32(b, O_SEQ, next);
            Ok((pid, next))
        });
        let (pid, seq) = match posted {
            Some(Ok(p)) => p,
            Some(Err(pid)) => {
                crate::serial::write_line(&alloc::format!("[warn] storage: driver pid {} is still busy with a request that timed out", pid));
                return Attempt::Done(Err(FsError::Io));
            }
            None => return Attempt::Lost(0),
        };
        crate::proc::nudge(pid);
        // Test images: a device error or an unanswered request on purpose (`kselftest fault blkerr|blkhang`).
        let inject_err = crate::faultinj::fail_for(crate::faultinj::Point::BlkErr, self.name.as_bytes());
        let inject_hang = !inject_err && crate::faultinj::fail_for(crate::faultinj::Point::BlkHang, self.name.as_bytes());
        let t0 = TICKS.load(Ordering::Relaxed);
        let mut spins = 0u64;
        if inject_hang {
            // As a request that timed out: end the driver; `request` sends it again to the replacement.
            crate::serial::write_line(&alloc::format!("[warn] storage: driver pid {} did not answer a request to {} (injected); ending it", pid, self.name));
            let _ = crate::proc::end(pid, 0, true);
            return Attempt::Lost(pid);
        }
        loop {
            let r = crate::udrv::blk_with(self.bdf, |b, p| {
                if p != pid { return Some(Attempt::Lost(pid)); }
                if rd32(b, O_DONE) != seq { return None; }
                fence(Ordering::SeqCst);
                Some(Attempt::Done(match rd32(b, O_STATUS) {
                    ST_OK if inject_err => {
                        crate::serial::write_line(&alloc::format!("[warn] storage: injected device error on {} of block {} on {}",
                            match op { OP_READ => "a read", OP_WRITE => "a write", OP_FLUSH => "a flush", OP_TRIM => "a trim", _ => "a request" }, lba, self.name));
                        Err(FsError::Io)
                    }
                    ST_OK => { if let Some(f) = take.as_mut() { f(b + DATA_AT as u64, rd32(b, O_RESULT)); } Ok(()) }
                    ST_UNSUPPORTED => Err(FsError::Unsupported),
                    st => {
                        if FAILS.fetch_add(1, Ordering::Relaxed) < 16 {
                            crate::serial::write_line(&alloc::format!("[warn] storage: driver pid {} failed {} of block {} on {} (status {})",
                                pid, match op { OP_READ => "a read", OP_WRITE => "a write", OP_FLUSH => "a flush", OP_TRIM => "a trim", _ => "a request" },
                                lba, self.name, st));
                        }
                        Err(FsError::Io)
                    }
                }))
            });
            match r {
                None => return Attempt::Lost(pid),
                Some(Some(a)) => return a,
                Some(None) => {}
            }
            spins += 1;
            if spins % 4096 == 0 {
                if !crate::proc::alive(pid) { return Attempt::Lost(pid); }
                let limit = if op == OP_FLUSH || op == OP_TRIM { LONG_TIMEOUT_TICKS } else { TIMEOUT_TICKS };
                if TICKS.load(Ordering::Relaxed) > t0 + limit || spins > 1 << 34 {
                    // A hung driver: end it, so the request goes again to a fresh one (`request` restarts it). Left
                    // alone it would hold the request slot, and every later request would fail as busy.
                    crate::serial::write_line(&alloc::format!("[warn] storage: driver pid {} did not answer a request to {} in {} s; ending it",
                        pid, self.name, limit / 100));
                    let _ = crate::proc::end(pid, 0, true);
                    return Attempt::Lost(pid);
                }
            }
            for _ in 0..32 { core::hint::spin_loop(); }
        }
    }

    /// After S3: asks the driver to set its controller up again and waits for it.
    pub fn restart(&mut self) -> bool {
        // Right after a resume the other processors run again, and one of them may be in the middle of a request:
        // wait for it (giving up at once used to report the disk as gone). The same 10 s cover the whole restart.
        let t0 = TICKS.load(Ordering::Relaxed);
        let deadline = t0 + 1000;
        let one = loop {
            if let Some(g) = IO.try_lock() { break g; }
            if TICKS.load(Ordering::Relaxed) >= deadline {
                crate::serial::write_line(&alloc::format!("[warn] storage: disk {} not restarted: another request held the disks for 10 s", self.name));
                return false;
            }
            core::hint::spin_loop();
        };
        let Some((pid, e)) = crate::udrv::blk_with(self.bdf, |b, pid| {
            let e = rd32(b, O_EPOCH).wrapping_add(1);
            wr32(b, O_EPOCH, e);
            (pid, e)
        }) else {
            crate::serial::write_line(&alloc::format!("[warn] storage: disk {} not restarted: its controller has no driver", self.name));
            return false;
        };
        crate::proc::nudge(pid);
        while TICKS.load(Ordering::Relaxed) < deadline {
            if crate::udrv::blk_with(self.bdf, |b, _| rd32(b, O_ACK) == e).unwrap_or(false) { break; }
            core::hint::spin_loop();
        }
        let (acked, ready) = crate::udrv::blk_with(self.bdf, |b, _| (rd32(b, O_ACK) == e, rd32(b, O_READY) == 1)).unwrap_or((false, false));
        drop(one);
        if !(acked && ready) {
            crate::serial::write_line(&alloc::format!("[warn] storage: disk {} not restarted: driver pid {} {} after {} ms", self.name, pid,
                if acked { "answered but is not ready" } else { "did not answer" }, (TICKS.load(Ordering::Relaxed) - t0) * 10));
        }
        acked && ready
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
    fn max_run(&self) -> usize { self.max }
    fn read_blocks(&mut self, n: u64, buf: &mut [u8]) -> Result<(), FsError> {
        let count = buf.len() / BLOCK;
        if count == 0 || count > self.max || buf.len() % BLOCK != 0 { return Err(FsError::Io); }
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
