//! Shared by the ring-3 USB host controller drivers (`xhci`, `ehci`): DMA memory with its device addresses,
//! descriptor parsing, and the two mailboxes they serve: `sysabi::usb` (HID input reports and the device
//! list) and `sysabi::blk` (mass storage, one disk per stick, with hot plug through `O_CHANGES`).
//! Included with `#[path]`, so it needs the binary's heap.
#![allow(dead_code)]
use aurora_userland::drv::{self, rd32, wr32, wr8};
use aurora_userland::sysabi;
#[path = "../../abi/storage_guard.rs"]
mod storage_guard;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering::SeqCst};

/// Spins until `f` holds or `ms` milliseconds pass.
pub fn wait(ms: u64, f: impl Fn() -> bool) -> bool {
    let end = aurora_userland::uptime_ms() + ms;
    let mut n = 0u32;
    loop {
        if f() { return true; }
        n = n.wrapping_add(1);
        if n % 256 == 0 && aurora_userland::uptime_ms() >= end { return f(); }
        core::hint::spin_loop();
    }
}

pub fn delay_ms(ms: u64) { let end = aurora_userland::uptime_ms() + ms; while aurora_userland::uptime_ms() < end { core::hint::spin_loop(); } }

/// One block of DMA memory: pages handed out one at a time, at a CPU address (`va`) and a device address (`pa`).
pub struct Dma { va: u64, pa: u64, pages: u64, next: u64, free: Vec<u64> }

impl Dma {
    pub fn new(pages: usize) -> Option<Dma> {
        let (va, pa) = drv::dma(pages)?;
        Some(Dma { va, pa, pages: pages as u64, next: 0, free: Vec::new() })
    }
    /// A zeroed page (CPU address); 0 when none is left.
    pub fn page(&mut self) -> u64 {
        let a = match self.free.pop() {
            Some(a) => a,
            None if self.next < self.pages => { self.next += 1; self.va + (self.next - 1) * 4096 }
            None => return 0,
        };
        unsafe { core::ptr::write_bytes(a as *mut u8, 0, 4096) };
        a
    }
    /// CPU address of the first page.
    pub fn base(&self) -> u64 { self.va }
    /// Forgets every page handed out (after a controller reset nothing refers to them).
    pub fn reset(&mut self) { self.next = 0; self.free.clear(); }
    pub fn give_back(&mut self, va: u64) { if va != 0 && self.owns(va) { self.free.push(va & !0xFFF); } }
    fn owns(&self, va: u64) -> bool { va >= self.va && va < self.va + self.pages * 4096 }
    /// Device address of a CPU address in this block (0 stays 0).
    pub fn pa(&self, va: u64) -> u64 { if va == 0 { 0 } else { va - self.va + self.pa } }
    /// CPU address of a device address in this block, if it is one.
    pub fn va(&self, pa: u64) -> Option<u64> { (pa >= self.pa && pa < self.pa + self.pages * 4096).then(|| pa - self.pa + self.va) }
}

pub fn bytes(va: u64, n: usize) -> Vec<u8> { unsafe { core::slice::from_raw_parts(va as *const u8, n) }.to_vec() }

pub fn ascii(b: &[u8]) -> String {
    let s: String = b.iter().map(|&c| if (0x20..0x7F).contains(&c) { c as char } else { ' ' }).collect();
    String::from(s.trim())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role { Keyboard, Mouse, Storage, Printer, Other,
    /// Only of a report: keys for the sound (`sysabi::usb::ROLE_MEDIA`), of an interface that is read as a mouse's.
    Media }

/// The driver's own match for an interface (used at boot, and when devd does not run or answer).
pub fn local_role(cls: u8, sub: u8, proto: u8) -> Role {
    match (cls, sub, proto) { (3, 1, 1) => Role::Keyboard, (3, _, _) => Role::Mouse, (8, 6, 0x50) => Role::Storage, (7, 1, _) => Role::Printer, _ => Role::Other }
}

/// The USB mailbox, for `choose` (set when it is registered).
static USB_MB: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Which role the device at `path` gets, or its interface `n` for "path:n". While initd's devd runs, it decides: the question goes to the kernel
/// in the mailbox, the kernel asks devd and checks its answer against the class. Otherwise (at boot), the
/// driver's own match. Waits at most 12 s (the kernel answers by itself after 10).
pub fn choose(path: &str, vendor: u16, product: u16, cls: u8, sub: u8, proto: u8) -> Role {
    use sysabi::usb as u;
    let local = local_role(cls, sub, proto);
    let mb = USB_MB.load(SeqCst);
    if mb == 0 || rd32(mb + u::O_DEVD as u64) != 1 { return local; }
    let seq = rd32(mb + u::O_ASK_SEQ as u64).wrapping_add(1);
    wr32(mb + u::O_ASK_IDS as u64, (vendor as u32) << 16 | product as u32);
    wr32(mb + u::O_ASK_CLASS as u64, (cls as u32) << 16 | (sub as u32) << 8 | proto as u32);
    for i in 0..u::ASK_PATH_BYTES {
        let b = path.as_bytes().get(i).copied().filter(|c| c.is_ascii_digit() || matches!(c, b'.' | b':')).unwrap_or(0);
        wr8(mb + (u::O_ASK_PATH + i) as u64, b);
    }
    fence(SeqCst);
    wr32(mb + u::O_ASK_SEQ as u64, seq);
    let end = aurora_userland::uptime_ms() + 12_000;
    while rd32(mb + u::O_ANS_SEQ as u64) != seq {
        if aurora_userland::uptime_ms() >= end { log(&alloc::format!("[warn] usb: {}: no answer about its driver; matched by the driver", path)); return local; }
        aurora_userland::sleep(5);
    }
    fence(SeqCst);
    match rd32(mb + u::O_ANS_ROLE as u64) as u8 {
        sysabi::usb::ROLE_KEYBOARD => Role::Keyboard, sysabi::usb::ROLE_MOUSE => Role::Mouse,
        u::ROLE_STORAGE => Role::Storage, u::ROLE_PRINTER => Role::Printer, _ => Role::Other,
    }
}

pub fn class_name(cls: u8, sub: u8, proto: u8) -> &'static str {
    match (cls, sub, proto) {
        (3, 1, 1) => "HID boot keyboard", (3, 1, 2) => "HID boot mouse", (3, _, _) => "HID",
        (8, 6, 0x50) => "Mass storage (SCSI, bulk-only)", (8, _, _) => "Mass storage",
        (9, _, _) => "Hub", (1, _, _) => "Audio", (0xE0, _, _) => "Wireless", (2, _, _) | (0x0A, _, _) => "Communications",
        (0x0E, _, _) => "Video", (7, _, _) => "Printer", (0x0B, _, _) => "Smart card", _ => "Vendor specific",
    }
}

/// The SCSI command block for READ(10) / WRITE(10).
pub fn rw10(lba: u32, n: u16, write: bool) -> [u8; 10] {
    let (l, c) = (lba.to_be_bytes(), n.to_be_bytes());
    [if write { 0x2A } else { 0x28 }, 0, l[0], l[1], l[2], l[3], 0, c[0], c[1], 0]
}

/// Prints one log line (the kernel adds it to its log).
pub fn log(l: &str) { aurora_userland::say(l); }

// ------------------------------------------------------------ the mailboxes

/// A stick as the `blk` disk table shows it.
#[derive(Clone)]
pub struct Stick { pub id: u8, pub sectors: u64, pub model: String, pub serial: String }

/// The entries of the printer table: the device's address and what is written of it.
type Printers = [Option<(u8, [u8; sysabi::usb::PRN_BYTES])>; sysabi::usb::PRN_SLOTS];

pub struct Boxes { pub usb: u64, pub blk: u64, pub blk_p: u64, sticks: [Option<u8>; sysabi::blk::MAX_DISKS], changes: u32, printers: Printers }

/// The driver's end of the print daemon's line to a printer; closed when it is dropped.
pub struct Chan(u32);
/// What came over it.
pub enum Said { Words(Vec<u8>), Nothing, Gone }

impl Chan {
    pub fn take(&self) -> Said {
        let mut b = [0u8; sysabi::CHAN_MSG_MAX];
        match aurora_userland::chan_read(self.0, &mut b, &mut []) {
            Ok((n, _)) => Said::Words(b[..n].to_vec()),
            Err(sysabi::Errno::Again) => Said::Nothing,
            Err(_) => Said::Gone,
        }
    }
    /// False: there is no room. None: there is nobody at the other end.
    pub fn say(&self, what: u8, b: &[u8]) -> Option<bool> {
        let mut m = Vec::with_capacity(1 + b.len());
        m.push(what);
        m.extend_from_slice(b);
        match aurora_userland::chan_write(self.0, &m, &[]) { Ok(()) => Some(true), Err(sysabi::Errno::Again) => Some(false), Err(_) => None }
    }
}
impl Drop for Chan { fn drop(&mut self) { let _ = aurora_userland::handle_close(self.0); } }

impl Boxes {
    /// Registers both mailboxes (the `blk` one first: the kernel serves disks only from a registered driver).
    pub fn register(dma: &mut Dma, kind: u32) -> Option<Boxes> {
        let (blk, blk_p) = drv::dma(sysabi::blk::PAGES)?;
        let (usb, _) = drv::dma(sysabi::usb::PAGES)?;
        let _ = dma;
        if !drv::blk_register(blk) || rd32(blk + sysabi::blk::O_MAGIC as u64) != sysabi::blk::MAGIC { return None; }
        if !drv::usb_register(usb) || rd32(usb + sysabi::usb::O_MAGIC as u64) != sysabi::usb::MAGIC { return None; }
        wr32(usb + sysabi::usb::O_KIND as u64, kind);
        USB_MB.store(usb, SeqCst);
        Some(Boxes { usb, blk, blk_p, sticks: [None; sysabi::blk::MAX_DISKS], changes: 0, printers: [None; sysabi::usb::PRN_SLOTS] })
    }

    /// One report (`Bus::poll`) into the input ring (the oldest is overwritten when the kernel is behind).
    pub fn report(&self, (role, from, r): &(Role, [u8; 2], [u8; 8])) {
        use sysabi::usb::*;
        let role = match role { Role::Keyboard => ROLE_KEYBOARD, Role::Mouse => ROLE_MOUSE, Role::Media => ROLE_MEDIA, _ => return };
        let head = rd32(self.usb + O_EV_HEAD as u64);
        let e = self.usb + (EV_AT + (head as usize % EV_SLOTS) * EV_BYTES) as u64;
        wr8(e, role); wr8(e + 1, 8); wr8(e + 2, from[0]); wr8(e + 3, from[1]);
        for (i, &b) in r.iter().enumerate() { wr8(e + 4 + i as u64, b); }
        fence(SeqCst);
        wr32(self.usb + O_EV_HEAD as u64, head.wrapping_add(1));
    }

    /// The device list (lines) and count.
    pub fn describe(&self, lines: &[String], devices: usize) {
        use sysabi::usb::*;
        let mut n = 0usize;
        for l in lines {
            for &b in l.as_bytes().iter().chain(b"\n") {
                if n >= DESC_BYTES { break; }
                wr8(self.usb + (DESC_AT + n) as u64, if b == b'\n' || (0x20..0x7F).contains(&b) { b } else { b'?' });
                n += 1;
            }
        }
        wr32(self.usb + O_DESC_LEN as u64, n as u32);
        wr32(self.usb + O_DEVICES as u64, devices as u32);
    }

    /// Makes the disk table match `sticks` (the same stick keeps its entry); raises `O_CHANGES` if it moved.
    pub fn set_sticks(&mut self, sticks: &[Stick]) {
        use sysabi::blk::*;
        let mut changed = false;
        for i in 0..MAX_DISKS {
            if let Some(id) = self.sticks[i] {
                if !sticks.iter().any(|s| s.id == id) { self.sticks[i] = None; self.clear(i); changed = true; }
            }
        }
        for s in sticks {
            if self.sticks.iter().any(|e| *e == Some(s.id)) { continue; }
            let Some(i) = self.sticks.iter().position(|e| e.is_none()) else { break };
            self.sticks[i] = Some(s.id);
            let e = self.blk + (DISK_AT + i * DISK_BYTES) as u64;
            self.clear(i);
            let blocks = s.sectors / 8;
            wr32(e + D_BLOCKS as u64, blocks as u32); wr32(e + D_BLOCKS as u64 + 4, (blocks >> 32) as u32);
            wr32(e + D_FLAGS as u64, 0);
            wr32(e + D_PORT as u64, s.id as u32);
            for (k, &b) in s.model.as_bytes().iter().take(40).enumerate() { wr8(e + (D_MODEL + k) as u64, b); }
            for (k, &b) in s.serial.as_bytes().iter().take(20).enumerate() { wr8(e + (D_SERIAL + k) as u64, b); }
            wr32(e + D_MAX_BLOCKS as u64, 8);
            wr32(e + D_SECTOR as u64, 512);
            changed = true;
        }
        let n = self.sticks.iter().rposition(|e| e.is_some()).map_or(0, |i| i + 1);
        wr32(self.blk + O_DISKS as u64, n as u32);
        if changed {
            fence(SeqCst);
            self.changes = self.changes.wrapping_add(1);
            wr32(self.blk + O_CHANGES as u64, self.changes);
        }
    }

    /// Makes the printer table match what is on the bus (`Bus::printers`). The same
    /// printer keeps its entry; more than there are entries for are left out.
    pub fn set_printers<'a>(&mut self, now: impl Iterator<Item = (u8, u16, u16, &'a str, &'a str, u16, bool)>) {
        use sysabi::usb::*;
        let entry = |vendor: u16, product: u16, name: &str, reads: &str, tag: u16, ipp: bool| {
            let mut e = [0u8; PRN_BYTES];
            e[P_WAY..P_WAY + 4].copy_from_slice(&if ipp { WAY_IPP } else { WAY_PLAIN }.to_le_bytes());
            e[P_IDS..P_IDS + 4].copy_from_slice(&((vendor as u32) << 16 | product as u32).to_le_bytes());
            e[P_TAG..P_TAG + 4].copy_from_slice(&(tag as u32).to_le_bytes());
            let ascii = |c: char| if (' '..='~').contains(&c) { c as u8 } else { b'?' };
            for (x, c) in e[P_NAME..P_NAME + P_NAME_BYTES].iter_mut().zip(name.chars()) { *x = ascii(c); }
            for (x, c) in e[P_READS..P_READS + P_READS_BYTES].iter_mut().zip(reads.chars()) { *x = ascii(c); }
            e
        };
        let now: Vec<_> = now.map(|(a, v, p, n, r, t, ipp)| (a, entry(v, p, n, r, t, ipp))).collect();
        let was = self.printers;
        for e in self.printers.iter_mut() { if e.is_some_and(|e| !now.contains(&e)) { *e = None; } }
        for n in now {
            if self.printers.contains(&Some(n)) { continue; }
            if let Some(e) = self.printers.iter_mut().find(|e| e.is_none()) { *e = Some(n); }
        }
        if self.printers == was { return; }
        for (i, e) in self.printers.iter().enumerate() {
            let at = self.usb + (PRN_AT + i * PRN_BYTES) as u64;
            for (k, b) in e.map_or([0; PRN_BYTES], |e| e.1).iter().enumerate() { wr8(at + k as u64, *b); }
        }
        fence(SeqCst);
        wr32(self.usb + O_PRN_CHANGES as u64, rd32(self.usb + O_PRN_CHANGES as u64).wrapping_add(1));
    }

    /// The print daemon wants to speak with a printer: its address, and the driver's end of the channel.
    pub fn line(&self) -> Option<(u8, Chan)> {
        use sysabi::usb::*;
        let m = |o: usize| self.usb + o as u64;
        let seq = rd32(m(O_PRN_SEQ));
        if seq == rd32(m(O_PRN_TAKEN)) { return None; }
        fence(SeqCst);
        // (Dropped, and so closed, if the printer has gone meanwhile.)
        let (slot, chan) = (rd32(m(O_PRN_SLOT)) as usize, Chan(rd32(m(O_PRN_LINE))));
        wr32(m(O_PRN_TAKEN), seq);
        Some((self.printers.get(slot).copied().flatten()?.0, chan))
    }

    fn clear(&self, i: usize) {
        use sysabi::blk::*;
        let e = self.blk + (DISK_AT + i * DISK_BYTES) as u64;
        for k in 0..DISK_BYTES as u64 { wr8(e + k, 0); }
    }

    /// Serves a pending disk request through `io(stick id, Some((first sector, sectors, device address, write)))`,
    /// at most 8 sectors (one 4 KiB block) a call, and `io(id, None)` to flush. Returns true when there was one.
    pub fn serve_blk(&self, io: &mut dyn FnMut(u8, Option<(u32, u16, u64, bool)>) -> bool) -> bool {
        use sysabi::blk::*;
        let m = |o: usize| self.blk + o as u64;
        let seq = rd32(m(O_SEQ));
        if seq == rd32(m(O_DONE)) { return false; }
        fence(SeqCst);
        let (op, disk) = (rd32(m(O_OP)), rd32(m(O_DISK)) as usize);
        let lba = rd32(m(O_LBA)) as u64 | (rd32(m(O_LBA) + 4) as u64) << 32;
        let count = rd32(m(O_COUNT)) as u64 | (rd32(m(O_COUNT) + 4) as u64) << 32;
        let id = self.sticks.get(disk).copied().flatten();
        let e = self.blk + (DISK_AT + disk.min(MAX_DISKS - 1) * DISK_BYTES) as u64;
        let blocks = rd32(e + D_BLOCKS as u64) as u64 | (rd32(e + D_BLOCKS as u64 + 4) as u64) << 32;
        let st = match (id, op) {
            (None, _) => ST_IO,
            (Some(id), OP_READ | OP_WRITE) => {
                if count > DATA_BLOCKS as u64 || !storage_guard::usb_range(lba, count, blocks) {
                    ST_INVALID
                } else {
                    let mut ok = true;
                    for k in 0..count {
                        let at = self.blk_p + (DATA_AT as u64) + k * 4096;
                        // One retry: a stick may fail the first command after idling.
                        if !(0..2).any(|_| io(id, Some((((lba + k) * 8) as u32, 8, at, op == OP_WRITE)))) { ok = false; break; }
                    }
                    if ok { ST_OK } else { ST_IO }
                }
            }
            (Some(id), OP_FLUSH) => if storage_guard::usb_flush(|| io(id, None)) { ST_OK } else { ST_IO },
            _ => ST_UNSUPPORTED,
        };
        wr32(m(O_STATUS), st);
        wr32(m(O_RESULT), 0);
        fence(SeqCst);
        wr32(m(O_DONE), seq);
        true
    }

    /// Epoch raised by the kernel on either mailbox (after wake from sleep): the caller sets the controller
    /// up again and calls `acked`.
    pub fn epoch_moved(&self, seen: &mut (u32, u32)) -> bool {
        let e = (rd32(self.blk + sysabi::blk::O_EPOCH as u64), rd32(self.usb + sysabi::usb::O_EPOCH as u64));
        if e == *seen { return false; }
        *seen = e;
        wr32(self.blk + sysabi::blk::O_READY as u64, 0);
        wr32(self.usb + sysabi::usb::O_READY as u64, 0);
        true
    }
    /// The lights that keyboards are to show.
    pub fn lights(&self) -> u32 { rd32(self.usb + sysabi::usb::O_LIGHTS as u64) }
    pub fn epochs(&self) -> (u32, u32) { (rd32(self.blk + sysabi::blk::O_EPOCH as u64), rd32(self.usb + sysabi::usb::O_EPOCH as u64)) }
    pub fn ready(&self, e: (u32, u32)) {
        wr32(self.blk + sysabi::blk::O_ACK as u64, e.0);
        wr32(self.usb + sysabi::usb::O_ACK as u64, e.1);
        fence(SeqCst);
        wr32(self.blk + sysabi::blk::O_READY as u64, 1);
        wr32(self.usb + sysabi::usb::O_READY as u64, 1);
    }
    pub fn heartbeat(&self) {
        let a = self.usb + sysabi::usb::O_HEARTBEAT as u64;
        wr32(a, rd32(a).wrapping_add(1));
    }
}

/// Newly pressed keys of a boot keyboard report against the previous one: (usage, modifiers).
pub fn new_keys(prev: &mut [u8; 8], r: &[u8; 8]) -> Vec<(u8, u8)> {
    let v = r[2..8].iter().filter(|&&k| k > 3 && !prev[2..8].contains(&k)).map(|&k| (k, r[0])).collect();
    *prev = *r;
    v
}
