//! Drive bays: hot plug of disks on storage controllers that stay in place (SATA ports on AHCI, SAS targets on a
//! MegaRAID controller). The controller's ring-3 driver keeps its disk table current and raises the mailbox's
//! change counter (`sysabi::blk::O_CHANGES`); the kernel compares the table with the disks it knows. A disk that
//! left has its volumes dropped (the person should `eject` it first, as with a USB stick). A disk that arrived
//! is offered to devd, which chooses its driver ("sata-disk" or "sas-disk") or leaves it alone; the kernel checks
//! the name against the controller's kind and mounts the disk. Without devd, or after `udrv::devd_wait_ms` of
//! silence, the kernel mounts it by its own rule.

use crate::proc::sysabi::blk::O_CHANGES;
use crate::ublk::UserBlock;
use alloc::string::String;
use alloc::vec::Vec;

pub struct Bay {
    pub bdf: (u8, u8, u8),
    /// "sata" or "sas": the disks' name prefix and devd's word for the bus.
    pub kind: &'static str,
    /// The disks' name prefix: the kind for the first controller of a kind, then the kind and a letter ("sasb").
    pub prefix: String,
    changes: u32,
    pid: u32,
    /// Disks known on this controller: (table entry, name).
    pub disks: Vec<(u32, String)>,
    /// Disks that arrived and wait for devd's answer: (disk, when devd was asked, in ms).
    pub waiting: Vec<(UserBlock, u64)>,
}

/// What became of a disk that arrived.
pub enum Arrival { Mount(UserBlock, &'static str), Refused(UserBlock, String), Left(UserBlock) }

impl Bay {
    pub fn new(bdf: (u8, u8, u8), kind: &'static str) -> Self {
        let (changes, pid) = crate::udrv::blk_with(bdf, |b, pid| (crate::ublk::rd32_at(b, O_CHANGES), pid)).unwrap_or((0, 0));
        let mut b = Bay { bdf, kind, prefix: String::from(kind), changes, pid, disks: Vec::new(), waiting: Vec::new() };
        b.disks = b.current().into_iter().map(|d| (d.index(), d.name)).collect();
        b
    }

    /// A controller that was itself hot-plugged: none of its disks is known yet, so the first `sync` reports
    /// every disk it serves as arrived (and devd chooses for each). `others` is how many bays of this kind exist.
    pub fn arriving(bdf: (u8, u8, u8), kind: &'static str, others: usize) -> Self {
        let prefix = if others == 0 { String::from(kind) } else { alloc::format!("{}{}", kind, (b'a' + others.min(25) as u8) as char) };
        Bay { bdf, kind, prefix, changes: 0, pid: 0, disks: Vec::new(), waiting: Vec::new() }
    }

    /// The driver's driver name for devd ("sata-disk", "sas-disk").
    pub fn driver(&self) -> &'static str { if self.kind == "sas" { "sas-disk" } else { "sata-disk" } }

    /// The disks the driver serves now, named by kind and port.
    pub fn current(&self) -> Vec<UserBlock> {
        let mut v = crate::ublk::discover(self.bdf).unwrap_or_default();
        for d in v.iter_mut() { d.name = alloc::format!("{}{}", self.prefix, d.port()); }
        v
    }

    /// Whether the disk table changed since the last call (or the driver was replaced).
    fn changed(&mut self) -> bool {
        let Some((c, pid)) = crate::udrv::blk_with(self.bdf, |b, pid| (crate::ublk::rd32_at(b, O_CHANGES), pid)) else { return false };
        if c == self.changes && pid == self.pid { return false; }
        self.changes = c;
        self.pid = pid;
        true
    }

    /// Compares the table with the known disks: returns (names that left, disks that arrived).
    pub fn sync(&mut self) -> (Vec<String>, Vec<UserBlock>) {
        if !self.changed() || !crate::ublk::ready(self.bdf) { return (Vec::new(), Vec::new()); }
        let now = self.current();
        let gone: Vec<String> = self.disks.iter().filter(|(i, n)| !now.iter().any(|d| d.index() == *i && &d.name == n)).map(|d| d.1.clone()).collect();
        self.disks.retain(|(i, n)| now.iter().any(|d| d.index() == *i && &d.name == n));
        self.waiting.retain(|(w, _)| now.iter().any(|d| d.index() == w.index() && d.name == w.name));
        let fresh: Vec<UserBlock> = now.into_iter().filter(|d| !self.disks.iter().any(|(i, n)| *i == d.index() && *n == d.name)).collect();
        for d in &fresh { self.disks.push((d.index(), d.name.clone())); }
        (gone, fresh)
    }

    /// devd's answers for disks waiting on it, or the kernel's own rule once it stayed silent.
    pub fn answers(&mut self, now_ms: u64) -> Vec<Arrival> {
        let mut out = Vec::new();
        let driver = self.driver();
        let mut keep = Vec::new();
        for (d, asked) in core::mem::take(&mut self.waiting) {
            match crate::udrv::take_match(&d.name) {
                Some(Some(n)) if n == driver => out.push(Arrival::Mount(d, "devd")),
                Some(Some(n)) => out.push(Arrival::Refused(d, n)),
                Some(None) => out.push(Arrival::Left(d)),
                None if now_ms.saturating_sub(asked) < crate::udrv::devd_wait_ms() => keep.push((d, asked)),
                None => out.push(Arrival::Mount(d, "the kernel; devd did not answer")),
            }
        }
        self.waiting = keep;
        out
    }
}
