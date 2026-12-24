//! USB host controllers served by ring-3 drivers.
//!
//! A USB host driver (`xhci`) is a signed ring-3 process granted one controller (see `udrv`). It shares two
//! mailboxes with the kernel: `sysabi::usb`, where it writes the HID boot-protocol reports of keyboards and
//! mice into a ring and the device list as text, and `sysabi::blk`, where it serves each USB stick as a disk
//! (`ublk`), with stick arrival and removal announced by the disk table's change counter.
//!
//! The driver is not trusted: the kernel reads only fixed-size records from the input ring, filters the device
//! text to printable ASCII, and treats the disk table like any other storage driver's (every block range is
//! checked by `ublk`). A driver that crashes is restarted by `udrv`; its sticks come back as new disks.
use crate::proc::sysabi::usb::*;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};

/// What a HID report is from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role { Keyboard, Mouse }

fn rd32(b: u64, o: usize) -> u32 { unsafe { core::ptr::read_volatile((b + o as u64) as *const u32) } }
fn wr32(b: u64, o: usize, v: u32) { unsafe { core::ptr::write_volatile((b + o as u64) as *mut u32, v) } }
fn rd8(b: u64, o: usize) -> u8 { unsafe { core::ptr::read_volatile((b + o as u64) as *const u8) } }

/// Whether the driver of `bdf` has registered both mailboxes and reports ready.
pub fn ready(bdf: (u8, u8, u8)) -> bool {
    crate::udrv::usb_with(bdf, |u, _, _| rd32(u, O_MAGIC) == MAGIC && rd32(u, O_READY) == 1).unwrap_or(false)
}

/// One USB host controller with a ring-3 driver.
pub struct Host {
    pub bdf: (u8, u8, u8),
    /// Controller type ("xhci", "ehci") and the prefix of its sticks' names ("usb", "usb-e0-").
    pub kind: &'static str,
    prefix: String,
    /// Last keyboard report (keys held), to turn reports into key presses.
    prev: [u8; 8],
    /// Driver pid the reports and sticks below belong to (a restarted driver starts its ring at 0).
    pid: u32,
    /// Disk-table change count last seen, and the driver pid it was seen from.
    changes: u32,
    changes_pid: u32,
    /// Sticks mounted from this controller: (disk-table index, source name).
    pub sticks: Vec<(u32, String)>,
    /// A device the driver asked about, and when devd was asked: (sequence, key, ms, class word).
    asked: Option<(u32, String, u64, u32)>,
}

/// The role the kernel's own match gives an interface (class, subclass, protocol), and whether `role` fits it:
/// devd chooses, the kernel only refuses a driver that cannot serve the class.
pub fn local_role(c: u32) -> u8 {
    match ((c >> 16) as u8, (c >> 8) as u8, c as u8) {
        (3, 1, 1) => ROLE_KEYBOARD, (3, _, _) => ROLE_MOUSE, (8, 6, 0x50) => ROLE_STORAGE, (7, 1, _) => ROLE_PRINTER, _ => ROLE_NONE,
    }
}
pub fn role_fits(role: u8, c: u32) -> bool {
    let (cls, sub, proto) = ((c >> 16) as u8, (c >> 8) as u8, c as u8);
    match role {
        ROLE_NONE => true,
        ROLE_KEYBOARD => (cls, sub, proto) == (3, 1, 1),
        ROLE_MOUSE => cls == 3,
        ROLE_STORAGE => (cls, sub, proto) == (8, 6, 0x50),
        ROLE_PRINTER => (cls, sub) == (7, 1),
        _ => false,
    }
}
/// devd's driver names for USB roles.
pub fn role_of(driver: &str) -> Option<u8> {
    Some(match driver { "hid-keyboard" => ROLE_KEYBOARD, "hid-mouse" => ROLE_MOUSE, "usb-storage" => ROLE_STORAGE, "usb-printer" => ROLE_PRINTER, _ => return None })
}
fn role_name(r: u8) -> &'static str {
    match r { ROLE_KEYBOARD => "hid-keyboard", ROLE_MOUSE => "hid-mouse", ROLE_STORAGE => "usb-storage", ROLE_PRINTER => "usb-printer", _ => "no driver" }
}

impl Host {
    pub fn new(bdf: (u8, u8, u8), kind: &'static str, prefix: String) -> Host {
        Host { bdf, kind, prefix, prev: [0; 8], pid: 0, changes: 0, changes_pid: 0, sticks: Vec::new(), asked: None }
    }

    /// Matching (see `sysabi::usb::O_ASK_SEQ`): tells the driver whether devd runs, passes its question to devd,
    /// and answers with devd's choice once checked against the class, or with the kernel's own match when devd
    /// is not running or silent for `udrv::devd_wait_ms`. Returns log lines.
    pub fn matching(&mut self, devd: Option<u32>, now_ms: u64) -> Vec<String> {
        let mut log = Vec::new();
        let bdf = self.bdf;
        // Read the question under the driver table's lock; ask devd and decide outside it (sending a message takes
        // the scheduler's lock, which system calls hold while they look at the driver table).
        let q = crate::udrv::usb_with(bdf, |u, _, _| {
            if rd32(u, O_MAGIC) != MAGIC || rd32(u, O_KIND) == KIND_PS2 { return None; }
            wr32(u, O_DEVD, devd.is_some() as u32);
            let seq = rd32(u, O_ASK_SEQ);
            if seq == rd32(u, O_ANS_SEQ) { return None; }
            let c = rd32(u, O_ASK_CLASS) & 0xFF_FFFF;
            let ids = rd32(u, O_ASK_IDS);
            let path: String = (0..ASK_PATH_BYTES).map(|i| rd8(u, O_ASK_PATH + i)).take_while(|b| *b != 0)
                .filter(|b| b.is_ascii_digit() || *b == b'.').map(|b| b as char).collect();
            Some((seq, c, ids, path))
        }).flatten();
        let Some((seq, c, ids, path)) = q else { self.asked = None; return log };
        let key = alloc::format!("usb-{:02x}:{:02x}.{}-{}", bdf.0, bdf.1, bdf.2, if path.is_empty() { "?" } else { &path });
        let role = if self.asked.as_ref().map(|a| a.0) != Some(seq) {
            let sent = devd.is_some_and(|d| crate::proc::kernel_send(d, alloc::format!("usb {} {:04x}:{:04x} {:06x}", key, ids >> 16, ids & 0xFFFF, c).as_bytes()));
            if sent { self.asked = Some((seq, key, now_ms, c)); return log; }
            // No devd (or its mailbox is full): the kernel's own match, now.
            let r = local_role(c);
            log.push(alloc::format!("[ ok ] usb: {} ({:04x}:{:04x}, class {:06x}) gets {} (chosen by the kernel; devd {})", key, ids >> 16, ids & 0xFFFF, c, role_name(r), if devd.is_some() { "busy" } else { "is not running" }));
            r
        } else {
            let (role, by) = match crate::udrv::take_match(&key) {
                Some(Some(d)) => match role_of(&d) {
                    Some(r) if role_fits(r, c) => (r, "devd"),
                    _ => { log.push(alloc::format!("[deny] usb: devd named {} for {} (class {:06x}), which that driver does not fit; left without a driver", d, key, c)); (ROLE_NONE, "devd, refused") }
                },
                Some(None) => (ROLE_NONE, "devd"),
                None if now_ms.saturating_sub(self.asked.as_ref().map_or(now_ms, |a| a.2)) < crate::udrv::devd_wait_ms() => return log,
                None => (local_role(c), "the kernel; devd did not answer"),
            };
            log.push(alloc::format!("[ ok ] usb: {} ({:04x}:{:04x}, class {:06x}) gets {} (chosen by {})", key, ids >> 16, ids & 0xFFFF, c, role_name(role), by));
            role
        };
        self.asked = None;
        crate::udrv::usb_with(bdf, |u, _, _| { wr32(u, O_ANS_ROLE, role as u32); fence(Ordering::SeqCst); wr32(u, O_ANS_SEQ, seq); });
        log
    }

    /// HID reports written since the last call (at most one ring's worth; older ones were overwritten).
    pub fn poll(&mut self) -> Vec<(Role, [u8; 8])> {
        let mut out = Vec::new();
        let pid = crate::udrv::usb_with(self.bdf, |u, _, pid| {
            if rd32(u, O_MAGIC) != MAGIC { return pid; }
            let head = rd32(u, O_EV_HEAD);
            let mut tail = rd32(u, O_EV_TAIL);
            if head.wrapping_sub(tail) > EV_SLOTS as u32 {
                // The kernel fell a whole ring behind: the oldest reports were overwritten (keys can be lost).
                crate::serial::write_line(&alloc::format!("[warn] usb: {} input report(s) overwritten before the kernel read them", head.wrapping_sub(tail) - EV_SLOTS as u32));
                tail = head.wrapping_sub(EV_SLOTS as u32);
            }
            fence(Ordering::SeqCst);
            while tail != head {
                let e = EV_AT + (tail as usize % EV_SLOTS) * EV_BYTES;
                let role = match rd8(u, e) { ROLE_KEYBOARD => Some(Role::Keyboard), ROLE_MOUSE => Some(Role::Mouse), _ => None };
                let mut r = [0u8; 8];
                for (i, b) in r.iter_mut().enumerate() { *b = rd8(u, e + 4 + i); }
                if let Some(role) = role { out.push((role, r)); }
                tail = tail.wrapping_add(1);
            }
            wr32(u, O_EV_TAIL, tail);
            pid
        });
        if let Some(pid) = pid { if pid != self.pid { self.pid = pid; self.prev = [0; 8]; } }
        out
    }

    /// Keyboard report -> newly pressed (usage, modifiers).
    pub fn new_keys(&mut self, r: &[u8; 8]) -> Vec<(u8, u8)> {
        let v = r[2..8].iter().filter(|&&k| k > 3 && !self.prev[2..8].contains(&k)).map(|&k| (k, r[0])).collect();
        self.prev = *r;
        v
    }

    /// The device list as the driver describes it (printable ASCII only).
    pub fn describe(&self) -> Vec<String> {
        crate::udrv::usb_with(self.bdf, |u, _, _| {
            let n = (rd32(u, O_DESC_LEN) as usize).min(DESC_BYTES);
            let s: String = (0..n).map(|i| rd8(u, DESC_AT + i)).map(|c| if c == b'\n' || (0x20..0x7F).contains(&c) { c as char } else { '?' }).collect();
            s.split('\n').filter(|l| !l.trim().is_empty()).take(128).map(String::from).collect()
        }).unwrap_or_default()
    }

    /// Devices on the bus.
    pub fn devices(&self) -> usize {
        crate::udrv::usb_with(self.bdf, |u, _, _| (rd32(u, O_DEVICES) as usize).min(127)).unwrap_or(0)
    }

    /// Whether the stick table changed since the last call (or the driver was replaced).
    pub fn sticks_changed(&mut self) -> bool {
        let Some((c, pid)) = crate::udrv::usb_with(self.bdf, |_, b, pid| (rd32(b, crate::proc::sysabi::blk::O_CHANGES), pid)) else { return false };
        if c == self.changes && pid == self.changes_pid { return false; }
        self.changes = c;
        self.changes_pid = pid;
        true
    }

    /// The sticks the driver serves now, named prefix + the driver's id for the device (`usb3`, `usb-e0-2`).
    pub fn current(&self) -> Vec<crate::ublk::UserBlock> {
        if !ready(self.bdf) { return Vec::new(); }
        let mut v = crate::ublk::discover(self.bdf).unwrap_or_default();
        for d in v.iter_mut() { d.name = alloc::format!("{}{}", self.prefix, d.port()); }
        v
    }
}

/// Before a resume: the devices found again were there before, so the driver matches them itself, without waiting
/// for an answer the kernel gives only from its loop (it waits for the driver before that runs again). `matching`
/// tells the driver about devd again on the loop's next pass.
pub fn match_alone(bdf: (u8, u8, u8)) { let _ = crate::udrv::usb_with(bdf, |u, _, _| wr32(u, O_DEVD, 0)); }

/// After wake from sleep: the driver sets its controller up again.
pub fn resume(bdf: (u8, u8, u8)) {
    crate::udrv::usb_with(bdf, |u, b, _| {
        wr32(u, O_DEVD, 0); // as in `match_alone`
        wr32(u, O_EPOCH, rd32(u, O_EPOCH).wrapping_add(1));
        wr32(b, crate::proc::sysabi::blk::O_EPOCH, rd32(b, crate::proc::sysabi::blk::O_EPOCH).wrapping_add(1));
    });
}

/// HID usage ID -> (plain, shifted) character.
pub fn usage_char(u: u8) -> Option<(char, char)> {
    Some(match u {
        0x04..=0x1D => { let c = (b'a' + u - 0x04) as char; (c, c.to_ascii_uppercase()) }
        0x1E..=0x26 => { let d = (b'1' + u - 0x1E) as char; (d, b"!@#$%^&*("[(u - 0x1E) as usize] as char) }
        0x27 => ('0', ')'), 0x2C => (' ', ' '), 0x2D => ('-', '_'), 0x2E => ('=', '+'), 0x2F => ('[', '{'),
        0x30 => (']', '}'), 0x31 => ('\\', '|'), 0x33 => (';', ':'), 0x34 => ('\'', '"'), 0x35 => ('`', '~'),
        0x36 => (',', '<'), 0x37 => ('.', '>'), 0x38 => ('/', '?'),
        _ => return None,
    })
}
