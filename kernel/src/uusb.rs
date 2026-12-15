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
}

impl Host {
    pub fn new(bdf: (u8, u8, u8), kind: &'static str, prefix: String) -> Host {
        Host { bdf, kind, prefix, prev: [0; 8], pid: 0, changes: 0, changes_pid: 0, sticks: Vec::new() }
    }

    /// HID reports written since the last call (at most one ring's worth; older ones were overwritten).
    pub fn poll(&mut self) -> Vec<(Role, [u8; 8])> {
        let mut out = Vec::new();
        let pid = crate::udrv::usb_with(self.bdf, |u, _, pid| {
            if rd32(u, O_MAGIC) != MAGIC { return pid; }
            let head = rd32(u, O_EV_HEAD);
            let mut tail = rd32(u, O_EV_TAIL);
            if head.wrapping_sub(tail) > EV_SLOTS as u32 { tail = head.wrapping_sub(EV_SLOTS as u32); }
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

/// After wake from sleep: the driver sets its controller up again.
pub fn resume(bdf: (u8, u8, u8)) {
    crate::udrv::usb_with(bdf, |u, b, _| {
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
