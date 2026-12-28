//! Volumes other than the AuraFS root and encrypted AuraFS volumes, served by `fsd` (see `abi/fsipc.rs` and `userland/src/bin/fsd.rs`).
//!
//! The FAT, exFAT, ext2/3/4, NTFS, ISO 9660 and APFS parsers no longer run in the kernel. Each mounted volume is
//! a `RemoteVolume`: it implements `vfs::Volume` by sending each call to its own `fsd` process (file-system
//! account, console/memory/messages only) and, while it waits, carries out the sector transfers that `fsd` asks
//! for on the partition, after checking that they lie inside it. `Vfs` keeps doing every access check, as
//! before. If `fsd` ends or stops answering, the call fails with a device error and the next call starts a new
//! one (3 times at most).
//!
//! AuraFS volumes stay in the kernel: they are the system's own format, and the keys of the encrypted ones must
//! not leave it.
use crate::proc;
use crate::proc::sysabi;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use aurafs::FsError;
use core::mem::offset_of;
use core::sync::atomic::{fence, AtomicU64, Ordering};
use vfs::{Entry, Sectors, Volume};

#[path = "../../abi/fsipc.rs"]
pub mod ipc;
use ipc::Ctl;

/// The file-system account: owns no files of the system's own disks.
pub const FS_UID: u32 = 904;
/// Pages one `fsd` may map: its heap (which grows as needed), its stack and its buffers. A check keeps a map of the volume
/// in memory, so a large volume has more.
fn map_limit(sectors: u64) -> u64 { 20_480 + vfs::check_memory(sectors) / 4096 }
/// How long `fsd` may go without asking for a sector or answering before it is ended.
const STALL_MS: u64 = 15_000;
/// One request may keep the kernel task serving `fsd`'s sector transfers at most this long, and move at most
/// four times the partition (plus 32 MiB): a parser looping on a crafted volume must not hold the kernel forever.
/// A whole check or format of the volume stays well inside both.
const REQUEST_MS: u64 = 300_000;
/// A repair that is ended halfway leaves more to repair, so it has longer.
const REPAIR_MS: u64 = 1_800_000;
fn request_sectors(dev: u64) -> u64 { dev.saturating_mul(4).saturating_add(65_536) }
const RESTARTS: u32 = 3;

/// Sector transfers served and `fsd` processes started (for `drivers` and the tests).
pub static TRANSFERS: AtomicU64 = AtomicU64::new(0);
pub static STARTED: AtomicU64 = AtomicU64::new(0);

/// The names `vfs` gives the formats `fsd` serves (a `Volume` names its format with a static string).
/// Unencrypted AuraFS data volumes (not the root, and not encrypted ones, whose keys stay in the kernel) go to
/// `fsd` as well.
const NAMES: [&str; 11] = ["FAT12", "FAT16", "FAT32", "exFAT", "ext2", "ext3", "ext4", "NTFS", "ISO 9660", "APFS", "AuraFS"];

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }

fn image() -> Option<&'static [u8]> { crate::PROGRAMS.iter().find(|(n, _)| *n == "fsd").map(|(_, i)| *i) }

// SAFETY: `repr(C)`, only integers, floats and byte arrays.
unsafe impl proc::Plain for Ctl {}
fn read_ctl(pid: u32, at: u64) -> Option<Ctl> {
    let c: Ctl = proc::peek_plain(pid, at)?;
    (c.magic == ipc::MAGIC && c.version == ipc::VERSION).then_some(c)
}

/// Opens the volumes of file system `kind` on `dev`: AuraFS in the kernel, every other format in `fsd`.
pub fn open_volumes<S: Sectors + Clone + 'static>(dev: S, kind: &str, ro: bool, notes: &mut Vec<String>) -> vfs::Result<Vec<Box<dyn Volume>>> {
    if !NAMES.contains(&kind) { return vfs::open_volumes(dev, kind, ro, notes); }
    let first = RemoteVolume::start(dev.clone(), kind, ro, 0, notes)?;
    let count = first.count;
    let mut out: Vec<Box<dyn Volume>> = vec![Box::new(first)];
    for i in 1..count.min(16) {
        match RemoteVolume::start(dev.clone(), kind, ro, i, notes) {
            Ok(v) => out.push(Box::new(v)),
            Err(e) => notes.push(format!("volume {} of the {} container did not open: {}", i + 1, kind, e.as_str())),
        }
    }
    Ok(out)
}

pub struct RemoteVolume<S: Sectors> {
    dev: S,
    kind: &'static str,
    ro: bool,
    index: u8,
    count: u32,
    pid: u32,
    ctl: u64,
    io_ack: u32,
    req_seq: u32,
    name: &'static str,
    label: String,
    serial: u32,
    read_only: bool,
    total: u64,
    free: u64,
    /// What it was told last: the time, and how far the local clocks are ahead of UTC.
    clock: (u64, i32),
    restarts: u32,
    transfer_fenced: bool,
    /// How long the request that is being made may take.
    patience: u64,
}

impl<S: Sectors> RemoteVolume<S> {
    fn start(dev: S, kind: &str, ro: bool, index: u32, notes: &mut Vec<String>) -> vfs::Result<RemoteVolume<S>> {
        let kind = NAMES.iter().copied().find(|n| *n == kind).ok_or(FsError::Unsupported)?;
        // These parsers have no write implementation at all. The daemon may not
        // override that policy by claiming a writable metadata flag.
        let ro = ro || matches!(kind, "NTFS" | "ISO 9660" | "APFS");
        let mut v = RemoteVolume { dev, kind, ro, index: index as u8, count: 1, pid: 0, ctl: 0, io_ack: 0, req_seq: 0, name: kind, label: String::new(),
            serial: 0, read_only: ro, total: 0, free: 0, clock: (0, 0), restarts: 0, transfer_fenced: false, patience: REQUEST_MS };
        v.spawn(notes)?;
        Ok(v)
    }

    /// Starts `fsd` for this volume and waits until it has mounted it.
    fn spawn(&mut self, notes: &mut Vec<String>) -> vfs::Result<()> {
        let image = image().ok_or(FsError::Unsupported)?;
        let pid = proc::spawn_held("fsd", image, FS_UID, "fs").map_err(|_| FsError::Io)?;
        proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
        proc::set_map_limit(pid, map_limit(self.dev.sector_count()));
        proc::mark_service(pid);
        proc::release(pid);
        STARTED.fetch_add(1, Ordering::Relaxed);
        let mut msg = vec![ipc::MSG_START];
        msg.extend_from_slice(&self.dev.sector_count().to_le_bytes());
        msg.push(if self.ro { ipc::START_RO } else { 0 });
        msg.push(self.index);
        msg.extend_from_slice(self.kind.as_bytes());
        if !proc::kernel_send(pid, &msg) { let _ = proc::end(pid, 0, true); return Err(FsError::Io); }
        self.pid = pid;
        self.io_ack = 0;
        self.req_seq = 0;
        self.patience = REQUEST_MS;
        // fsd names its control block, then mounts, reading through us.
        let t0 = now_ms();
        let mut ctl = 0;
        while ctl == 0 {
            proc::serve_memory_only(pid);
            for l in proc::take_lines(pid) {
                match l.strip_prefix("fsd: ctl 0x") { Some(h) => ctl = u64::from_str_radix(h.trim(), 16).unwrap_or(0), None => notes.push(l) }
            }
            if !proc::alive(pid) || now_ms() - t0 > 3000 { self.kill(); return Err(FsError::Io); }
            if ctl == 0 { proc::doze(); }
        }
        self.ctl = ctl;
        let c = self.wait(None, |c| c.state != ipc::STATE_STARTING).ok_or(FsError::Io)?;
        for l in proc::take_lines(pid) { notes.push(String::from(l.strip_prefix("fsd: note ").unwrap_or(&l))); }
        if c.state != ipc::STATE_MOUNTED {
            let why = String::from(ipc::text(&c.error));
            self.kill();
            return Err(match why.as_str() { "BadMagic" => FsError::BadMagic, "Corrupt" => FsError::Corrupt, "Unsupported" => FsError::Unsupported, _ => FsError::Io });
        }
        let n = ipc::text(&c.fs_name);
        let Some(name) = NAMES.iter().copied().find(|x| *x == n) else { self.kill(); return Err(FsError::Corrupt); };
        // A parser may refine FAT and ext variants, but cannot claim an unrelated
        // filesystem (in particular a false FAT identity for boot-slot discovery).
        let same_family = name == self.kind || (name.starts_with("FAT") && self.kind.starts_with("FAT")) ||
            (name.starts_with("ext") && self.kind.starts_with("ext"));
        let count = if self.kind == "APFS" { c.vol_count.min(16) } else { c.vol_count };
        if !same_family || count == 0 || u32::from(self.index) >= count ||
            (self.kind != "APFS" && count != 1) ||
            (self.restarts != 0 && (name != self.name || c.serial != self.serial || count != self.count)) {
            self.kill(); return Err(FsError::Corrupt);
        }
        self.count = count;
        self.name = name;
        self.label = ipc::text(&c.label).chars().filter(|ch| !ch.is_control()).collect();
        self.serial = c.serial;
        self.read_only = self.ro || c.read_only != 0;
        self.total = c.total.min(self.dev.sector_count().saturating_mul(vfs::SECTOR as u64));
        self.free = c.free.min(self.total);
        crate::serial::write_line(&format!("[ ok ] vfs: {} volume served by fsd (pid {}, uid {}, console/memory/messages only)", self.name, pid, FS_UID));
        Ok(())
    }

    fn kill(&mut self) {
        if self.pid != 0 && proc::alive(self.pid) { let _ = proc::end(self.pid, 0, true); }
        self.pid = 0;
    }

    /// (Not `put`: a volume has a method of that name.)
    fn set(&self, off: usize, bytes: &[u8]) -> bool { proc::poke_at(self.pid, self.ctl, off as u64, bytes) }
    fn wake(&self) { proc::kernel_send(self.pid, &[ipc::MSG_WAKE]); }

    /// One sector transfer `fsd` asked for, checked against the partition.
    fn serve_io(&mut self, c: &Ctl, op: Option<u32>) -> bool {
        let count = c.io_count;
        let allowed = !self.ro && op.is_none_or(ipc::may_write);
        let inside = ipc::valid_sector_span(c.io_lba, count, self.dev.sector_count(), c.io_op == ipc::IO_DISCARD);
        let r = match c.io_op {
            ipc::IO_FLUSH if c.io_lba == 0 && count == 0 => self.dev.flush(),
            ipc::IO_READ | ipc::IO_WRITE if !inside => Err(FsError::Io),
            ipc::IO_WRITE if !allowed => Err(FsError::ReadOnly),
            ipc::IO_READ | ipc::IO_WRITE => {
                // The transfer length is nonzero and bounded before this multiplication.
                let bytes = count as usize * vfs::SECTOR;
                if proc::user_span(c.io_addr, 0, bytes as u64).is_none() { Err(FsError::Io) }
                else {
                    let mut buf = Vec::new();
                    if buf.try_reserve_exact(bytes).is_err() { Err(FsError::NoMemory) }
                    else {
                        buf.resize(bytes, 0);
                        if c.io_op == ipc::IO_READ {
                            self.dev.read_sectors(c.io_lba, &mut buf).and_then(|_| if proc::poke(self.pid, c.io_addr, &buf) { Ok(()) } else { Err(FsError::Io) })
                        } else if proc::peek(self.pid, c.io_addr, &mut buf) {
                            self.dev.write_sectors(c.io_lba, &buf)
                        } else { Err(FsError::Io) }
                    }
                }
            }
            ipc::IO_DISCARD if !inside => Err(FsError::Io),
            ipc::IO_DISCARD if !allowed || op != Some(ipc::OP_TRIM) => Err(FsError::Denied),
            ipc::IO_DISCARD => self.dev.discard_sectors(c.io_lba, count),
            _ => Err(FsError::Io),
        };
        TRANSFERS.fetch_add(1, Ordering::Relaxed);
        if !self.set(offset_of!(Ctl, io_status), &r.map_or_else(ipc::err_code, |_| 0).to_le_bytes()) { return false; }
        fence(Ordering::SeqCst);
        if !self.set(offset_of!(Ctl, io_ack), &c.io_seq.to_le_bytes()) { return false; }
        self.io_ack = c.io_seq;
        self.wake();
        true
    }

    /// Serves `fsd`'s sector transfers until `done` holds for its control block. None if it ended, broke its
    /// block or went `STALL_MS` without doing anything (it is ended then).
    fn wait(&mut self, op: Option<u32>, mut done: impl FnMut(&Ctl) -> bool) -> Option<Ctl> {
        let pid = self.pid;
        let mut last = now_ms();
        let (began, limit) = (last, request_sectors(self.dev.sector_count()));
        let mut moved = 0u64;
        let mut idle = 0u32;
        loop {
            let Some(c) = read_ctl(pid, self.ctl) else { self.kill(); return None };
            if c.io_seq != self.io_ack {
                if c.io_seq != self.io_ack.wrapping_add(1) || op.is_some_and(|o| !ipc::may_io(o) ||
                    (c.io_op == ipc::IO_WRITE && !ipc::may_write(o)) || (c.io_op == ipc::IO_DISCARD && o != ipc::OP_TRIM)) {
                    self.kill();
                    return None;
                }
                // A discard is charged for the entire range, not merely one command.
                moved = moved.saturating_add(c.io_count.max(1));
                if moved > limit || now_ms().saturating_sub(began) > self.patience {
                    crate::serial::write_line(&format!("[warn] vfs: fsd (pid {}) for {} kept transferring ({} sectors in {} s) for one request; ended", pid, self.name, moved, now_ms().saturating_sub(began) / 1000));
                    self.kill();
                    return None;
                }
                if !self.serve_io(&c, op) { self.kill(); return None; }
                last = now_ms(); idle = 0; continue;
            }
            if done(&c) { return Some(c); }
            idle += 1;
            if idle % 64 == 0 {
                proc::serve_memory_only(pid);
                if !proc::alive(pid) { self.pid = 0; return None; }
                if now_ms().saturating_sub(last) > STALL_MS || now_ms().saturating_sub(began) > self.patience {
                    crate::serial::write_line(&format!("[warn] vfs: fsd (pid {}) for {} did not answer in {} s; ended", pid, self.name, STALL_MS / 1000));
                    self.kill();
                    return None;
                }
            }
            // Spin briefly (fsd usually answers within microseconds), then rest until fsd rings the doorbell.
            if idle < 256 { for _ in 0..64 { core::hint::spin_loop(); } } else { proc::doze(); }
        }
    }

    /// `fsd` for this volume, started again if the last one ended.
    fn alive(&mut self) -> vfs::Result<()> {
        if self.pid != 0 && proc::alive(self.pid) { return Ok(()); }
        if self.transfer_fenced { return Err(FsError::Io); }
        self.pid = 0;
        if self.restarts >= RESTARTS { return Err(FsError::Io); }
        self.restarts += 1;
        let mut notes = Vec::new();
        self.spawn(&mut notes)?;
        crate::serial::write_line(&format!("[warn] vfs: fsd for {} \"{}\" ended; started again (pid {}, restart {} of {})", self.name, self.label, self.pid, self.restarts, RESTARTS));
        if self.clock.0 != 0 { let _ = self.ask(ipc::OP_CLOCK, self.clock.0, &self.clock.1.to_le_bytes()); }
        Ok(())
    }

    /// One request: the first piece of the answer, and the rest fetched with `OP_MORE`.
    fn ask(&mut self, op: u32, a: u64, payload: &[u8]) -> vfs::Result<Vec<u8>> {
        self.alive()?;
        if payload.len() > ipc::REQ_MAX { return Err(FsError::TooLarge); }
        let began = now_ms();
        let (mut data, total) = self.once(op, a, payload)?;
        let patience = self.patience;
        data.try_reserve_exact((total as usize).saturating_sub(data.len())).map_err(|_| FsError::NoMemory)?;
        while (data.len() as u64) < total {
            if now_ms().saturating_sub(began) > patience { self.kill(); return Err(FsError::Io); }
            let (more, got_total) = self.once(ipc::OP_MORE, data.len() as u64, &[])?;
            if got_total != total || more.is_empty() || more.len() as u64 > total - data.len() as u64 {
                self.kill(); return Err(FsError::Io);
            }
            data.extend_from_slice(&more);
        }
        Ok(data)
    }

    fn once(&mut self, op: u32, a: u64, payload: &[u8]) -> vfs::Result<(Vec<u8>, u64)> {
        if payload.len() > ipc::REQ_MAX { return Err(FsError::TooLarge); }
        let c = read_ctl(self.pid, self.ctl).ok_or_else(|| { self.kill(); FsError::Io })?;
        if !payload.is_empty() && !proc::poke(self.pid, c.req_addr, payload) { self.kill(); return Err(FsError::Io); }
        if !self.set(offset_of!(Ctl, req_op), &op.to_le_bytes()) ||
            !self.set(offset_of!(Ctl, req_len), &(payload.len() as u32).to_le_bytes()) ||
            !self.set(offset_of!(Ctl, req_a), &a.to_le_bytes()) {
            self.kill(); return Err(FsError::Io);
        }
        fence(Ordering::SeqCst);
        let seq = self.req_seq.wrapping_add(1);
        if !self.set(offset_of!(Ctl, req_seq), &seq.to_le_bytes()) { self.kill(); return Err(FsError::Io); }
        self.req_seq = seq;
        self.wake();
        self.patience = if op == ipc::OP_REPAIR { REPAIR_MS } else { REQUEST_MS };
        let c = self.wait(Some(op), |c| c.resp_seq == seq).ok_or(FsError::Io)?;
        self.total = c.total.min(self.dev.sector_count().saturating_mul(vfs::SECTOR as u64));
        self.free = c.free.min(self.total);
        // A repair can make a volume writable, and a failed write read-only.
        self.read_only = self.ro || c.read_only != 0;
        if c.resp_status != 0 {
            if c.resp_len != 0 || c.resp_total != 0 { self.kill(); return Err(FsError::Io); }
            return Err(ipc::code_err(c.resp_status));
        }
        let offset = if op == ipc::OP_MORE { a } else { 0 };
        if !ipc::valid_response(c.resp_total, offset, c.resp_len, ipc::response_max(op)) {
            self.kill(); return Err(FsError::Io);
        }
        let n = c.resp_len as usize;
        let mut data = Vec::new();
        data.try_reserve_exact(n).map_err(|_| FsError::NoMemory)?;
        data.resize(n, 0);
        if n > 0 && !proc::peek(self.pid, c.resp_addr, &mut data) { self.kill(); return Err(FsError::Io); }
        Ok((data, c.resp_total))
    }

    /// The number that the rest of the kernel knows a file of this `fsd` by.
    fn number(&mut self, b: &[u8]) -> vfs::Result<u32> {
        let id = b.first_chunk().map(|b| u32::from_le_bytes(*b)).filter(|n| *n < ipc::ID_MAX).ok_or(FsError::Io)?;
        const { assert!(RESTARTS as u64 * (ipc::ID_MAX as u64) < 1 << 32) };
        Ok(self.restarts * ipc::ID_MAX + id)
    }
    /// `fsd`'s own number of a file it knows. None: it was another `fsd`'s, which is gone with all it knew.
    fn known(&self, id: u32) -> Option<u32> { (self.pid != 0 && proc::alive(self.pid) && id / ipc::ID_MAX == self.restarts).then_some(id % ipc::ID_MAX) }

    fn entry(b: &[u8], at: &mut usize) -> Option<Entry> {
        let (name, dir, size, mtime) = ipc::take_entry(b, at)?;
        let name = core::str::from_utf8(name).ok()?;
        let mut text = String::new();
        text.try_reserve_exact(name.len()).ok()?;
        text.push_str(name);
        let name = text;
        Some(Entry { name, dir, size, mtime })
    }

    fn lines(b: Vec<u8>) -> Vec<String> {
        String::from_utf8_lossy(&b).lines().take(1000).map(|l| l.chars().filter(|ch| !ch.is_control()).take(300).collect()).collect()
    }
}

impl<S: Sectors> Drop for RemoteVolume<S> {
    fn drop(&mut self) { self.kill(); }
}

impl<S: Sectors> Volume for RemoteVolume<S> {
    fn move_backend_epoch(&self) -> Option<u64> {
        (self.pid != 0 && proc::alive(self.pid)).then_some(self.restarts as u64)
    }
    fn transfer_fence(&mut self, on: bool) { self.transfer_fenced = on; }
    fn fs_name(&self) -> &'static str { self.name }
    fn label(&self) -> String { self.label.clone() }
    fn serial(&self) -> u32 { self.serial }
    fn capacity(&self) -> (u64, u64) { (self.total, self.free) }
    fn read_only(&self) -> bool { self.read_only }
    fn set_clock(&mut self, epoch: u64, zone: i32) { self.clock = (epoch, zone); let _ = self.ask(ipc::OP_CLOCK, epoch, &zone.to_le_bytes()); }
    fn list(&mut self, path: &str) -> vfs::Result<Vec<Entry>> {
        let b = self.ask(ipc::OP_LIST, 0, path.as_bytes())?;
        let mut at = 0;
        let mut out = Vec::new();
        while at < b.len() {
            let e = Self::entry(&b, &mut at).ok_or(FsError::Corrupt)?;
            if !vfs::valid_leaf_name(&e.name) { return Err(FsError::Corrupt); }
            if out.len() >= vfs::DIR_ENTRIES_MAX { return Err(FsError::TooLarge); }
            out.try_reserve(1).map_err(|_| FsError::NoMemory)?;
            out.push(e);
        }
        Ok(out)
    }
    fn stat(&mut self, path: &str) -> vfs::Result<Entry> {
        let b = self.ask(ipc::OP_STAT, 0, path.as_bytes())?;
        let mut at = 0;
        let e = Self::entry(&b, &mut at).ok_or(FsError::Corrupt)?;
        if at != b.len() { return Err(FsError::Corrupt); }
        Ok(e)
    }
    fn read(&mut self, path: &str) -> vfs::Result<Vec<u8>> { self.ask(ipc::OP_READ, 0, path.as_bytes()) }
    fn write(&mut self, path: &str, data: &[u8], append: bool) -> vfs::Result<()> {
        if self.read_only { return Err(FsError::ReadOnly); }
        if data.len() > ipc::FILE_MAX { return Err(FsError::TooLarge); }
        self.alive()?;
        self.once(ipc::OP_PUT, 0, &[])?;
        for (i, piece) in data.chunks(ipc::REQ_MAX).enumerate() { self.once(ipc::OP_PUT, (i * ipc::REQ_MAX) as u64, piece)?; }
        self.once(ipc::OP_WRITE, append as u64, path.as_bytes()).map(|_| ())
    }
    fn hold(&mut self, path: &str) -> vfs::Result<(u32, u64)> {
        let b = self.ask(ipc::OP_HOLD, 0, path.as_bytes())?;
        if b.len() != 12 { return Err(FsError::Corrupt); }
        let size = b.get(4..).and_then(|b| b.first_chunk()).map(|b| u64::from_le_bytes(*b)).ok_or(FsError::Io)?;
        Ok((self.number(&b)?, size))
    }
    fn held_read(&mut self, id: u32, off: u64, len: usize) -> vfs::Result<Vec<u8>> {
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| FsError::NoMemory)?;
        while out.len() < len {
            let n = (len - out.len()).min(ipc::RESP_MAX);
            let mut what = [0u8; 8];
            what[..4].copy_from_slice(&self.known(id).ok_or(FsError::NotFound)?.to_le_bytes());
            what[4..].copy_from_slice(&(n as u32).to_le_bytes());
            let at = off.checked_add(out.len() as u64).ok_or(FsError::TooLarge)?;
            let (part, _) = self.once(ipc::OP_PART, at, &what)?;
            if part.len() > n { self.kill(); return Err(FsError::Corrupt); }
            out.extend_from_slice(&part);
            if part.len() < n { break; }
        }
        Ok(out)
    }
    fn release(&mut self, id: u32) { if let Some(id) = self.known(id) { let _ = self.once(ipc::OP_RELEASE, id.into(), &[]); } }
    fn begin(&mut self, path: &str, size: u64) -> vfs::Result<u32> {
        if self.read_only { return Err(FsError::ReadOnly); }
        let b = self.ask(ipc::OP_BEGIN, size, path.as_bytes())?;
        if b.len() != 4 { return Err(FsError::Corrupt); }
        self.number(&b)
    }
    fn put(&mut self, id: u32, data: &[u8]) -> vfs::Result<()> {
        for piece in data.chunks(ipc::REQ_MAX) { let id = self.known(id).ok_or(FsError::NotFound)?; self.once(ipc::OP_FILL, id.into(), piece)?; }
        Ok(())
    }
    fn finish(&mut self, id: u32, path: &str) -> vfs::Result<()> {
        let id = self.known(id).ok_or(FsError::NotFound)?;
        if path.len() > ipc::REQ_MAX { return Err(FsError::InvalidName); }
        self.once(ipc::OP_FINISH, id.into(), path.as_bytes()).map(|_| ())
    }
    fn abandon(&mut self, id: u32) { if let Some(id) = self.known(id) { let _ = self.once(ipc::OP_ABANDON, id.into(), &[]); } }
    fn make_dir(&mut self, path: &str) -> vfs::Result<()> { self.ask(ipc::OP_MKDIR, 0, path.as_bytes()).map(|_| ()) }
    fn remove(&mut self, path: &str) -> vfs::Result<()> { self.ask(ipc::OP_REMOVE, 0, path.as_bytes()).map(|_| ()) }
    fn rename(&mut self, from: &str, to: &str) -> vfs::Result<()> {
        let mut p = Vec::with_capacity(from.len() + to.len() + 1);
        p.extend_from_slice(from.as_bytes());
        p.push(0);
        p.extend_from_slice(to.as_bytes());
        self.ask(ipc::OP_RENAME, 0, &p).map(|_| ())
    }
    fn sync(&mut self) -> vfs::Result<()> { self.ask(ipc::OP_SYNC, 0, &[]).map(|_| ()) }
    fn keep(&mut self) -> vfs::Result<()> { self.ask(ipc::OP_SYNC, 1, &[]).map(|_| ()) }
    fn restart(&mut self) -> bool { self.dev.restart() }
    fn check(&mut self) -> vfs::Result<Vec<String>> { self.ask(ipc::OP_CHECK, 0, &[]).map(Self::lines) }
    fn repair(&mut self) -> vfs::Result<Vec<String>> { self.ask(ipc::OP_REPAIR, 0, &[]).map(Self::lines) }
    fn trim(&mut self) -> vfs::Result<(u64, u64)> {
        if self.read_only { return Err(FsError::ReadOnly); }
        let b = self.ask(ipc::OP_TRIM, 0, &[])?;
        if b.len() != 16 { return Err(FsError::Corrupt); }
        let n = |i: usize| b.get(i..i + 8).and_then(|x| x.try_into().ok()).map(u64::from_le_bytes).ok_or(FsError::Io);
        Ok((n(0)?, n(8)?))
    }
}
