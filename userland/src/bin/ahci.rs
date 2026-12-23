//! AHCI (SATA) storage driver, running in ring 3.
//!
//! The kernel starts it for each AHCI controller, from the signed copy built
//! into the kernel image (the root disk is needed before the driver store can
//! be read). It gets only that controller: its register BAR (ABAR, BAR 5), its
//! configuration registers and DMA memory, which the IOMMU confines the device
//! to. It serves every SATA disk on the controller through one mailbox in its
//! DMA memory (layout: `sysabi::blk`): the kernel posts one request at a time,
//! the device moves the data directly to or from the mailbox's data area, and
//! the driver reports the outcome. Polled; no interrupts. When the kernel
//! raises the mailbox epoch (after wake from sleep) the driver enables the
//! controller again and reprograms every port.
//!
//! Hot plug: about once a second while idle the driver reads every
//! implemented port's link state (PxSSTS.DET) and change bits (PxSERR.DIAG.X,
//! PxIS.PCS). A port whose disk lost its link is stopped and its table entry
//! emptied; a port that gained one is brought up, identified and given a free
//! entry (the other disks keep theirs). Either raises the mailbox's change
//! counter, and the kernel drops or mounts the disk's volumes. This needs a
//! hot-plug-capable port (CAP.SSS / PxCMD.HPCP on real hardware); QEMU's AHCI
//! cannot hot-plug disks, so this path is untested there.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd32, rd8, wr32, wr8};
use aurora_userland::*;
use core::sync::atomic::{fence, Ordering::SeqCst};
use sysabi::blk::*;
entry!(main);

const CMD_ST: u32 = 1;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;
/// LBA mid and high of a SMART command (the 0x4F/0xC2 key), as the `lba` argument.
const SMART_KEY: u64 = 0xC2_4F00;

/// Spins until `f` holds or `ms` milliseconds pass.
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
struct Port {
    no: u32,
    base: u64,
    /// Command list (0), received FIS (1024), command table (2048): address here and for the device.
    mem: u64, mem_p: u64,
    sectors: u64,
    trim: bool,
    smart: bool,
}

struct Hba { abar: u64, ports: [Option<Port>; MAX_DISKS], n: usize, bounce: u64, bounce_p: u64,
    /// Port memory, kept per port number once allocated (a disk that comes back reuses it).
    mem: [Option<(u64, u64)>; 32],
    /// Ports with a linked device that is not an ATA disk (an optical drive): not probed again until the link drops.
    skip: u32 }

fn r(a: u64) -> u32 { rd32(a) }
fn w(a: u64, v: u32) { wr32(a, v) }

fn start_port(p: &Port) {
    let b = p.base;
    w(b + 0x18, r(b + 0x18) & !(CMD_ST | CMD_FRE));
    wait(500, || r(b + 0x18) & (CMD_CR | CMD_FR) == 0);
    w(b, p.mem_p as u32); w(b + 0x04, (p.mem_p >> 32) as u32);
    w(b + 0x08, (p.mem_p + 1024) as u32); w(b + 0x0C, ((p.mem_p + 1024) >> 32) as u32);
    w(b + 0x30, 0xFFFF_FFFF);
    w(b + 0x10, 0xFFFF_FFFF);
    w(b + 0x14, 0);
    w(b + 0x18, r(b + 0x18) | CMD_FRE);
    wait(500, || r(b + 0x18) & CMD_CR == 0);
    w(b + 0x18, r(b + 0x18) | CMD_ST);
}

fn stop_port(p: &Port) {
    w(p.base + 0x18, r(p.base + 0x18) & !(CMD_ST | CMD_FRE));
    wait(500, || r(p.base + 0x18) & (CMD_CR | CMD_FR) == 0);
}

/// One command through slot 0: `feature` goes in the features register, `bytes` (0 for none) move through one
/// PRD entry at device address `dma`.
fn issue(p: &Port, cmd: u8, feature: u8, lba: u64, count: u16, write: bool, dma: u64, bytes: u32) -> bool {
    let b = p.base;
    if !wait(1000, || r(b + 0x20) & 0x88 == 0) { return false; }
    let ct = p.mem + 2048;
    let ct_p = p.mem_p + 2048;
    unsafe {
        core::ptr::write_bytes(ct as *mut u8, 0, 256);
        let hdr = p.mem as *mut u32;
        hdr.write_volatile(5 | if write { 1 << 6 } else { 0 } | if bytes > 0 { 1 << 16 } else { 0 });
        hdr.add(1).write_volatile(0);
        hdr.add(2).write_volatile(ct_p as u32);
        hdr.add(3).write_volatile((ct_p >> 32) as u32);
        let v = [0x27u8, 0x80, cmd, feature, lba as u8, (lba >> 8) as u8, (lba >> 16) as u8, 0x40,
                 (lba >> 24) as u8, (lba >> 32) as u8, (lba >> 40) as u8, 0, count as u8, (count >> 8) as u8];
        for (i, x) in v.iter().enumerate() { wr8(ct + i as u64, *x); }
        let prd = (ct + 0x80) as *mut u32;
        prd.write_volatile(dma as u32);
        prd.add(1).write_volatile((dma >> 32) as u32);
        prd.add(3).write_volatile(bytes.max(1) - 1);
    }
    fence(SeqCst);
    w(b + 0x10, 0xFFFF_FFFF);
    w(b + 0x38, 1);
    let ok = wait(30_000, || r(b + 0x38) & 1 == 0 || r(b + 0x10) & (1 << 30) != 0);
    fence(SeqCst);
    ok && r(b + 0x10) & (1 << 30) == 0 && r(b + 0x20) & 1 == 0
}

impl Hba {
    /// IDENTIFY DEVICE into the bounce page; fills in size and features.
    fn identify(&self, p: &mut Port) -> bool {
        if !issue(p, 0xEC, 0, 0, 1, false, self.bounce_p, 512) { return false; }
        let id = |i: usize| -> u16 { drv::rd16(self.bounce + i as u64 * 2) };
        p.trim = id(169) & 1 != 0;
        p.smart = id(82) & 1 != 0;
        p.sectors = id(100) as u64 | (id(101) as u64) << 16 | (id(102) as u64) << 32 | (id(103) as u64) << 48;
        if p.sectors == 0 { p.sectors = id(60) as u64 | (id(61) as u64) << 16; }
        true
    }

    /// Resets the whole controller (GHC.HR) and enables AHCI mode again. A driver that ended in the middle of a
    /// command (or the firmware) can leave a port busy; only a reset clears that. Waits for the links to come up.
    fn reset(&self) {
        let a = self.abar;
        w(a + 0x04, r(a + 0x04) | 1 << 31);
        w(a + 0x04, r(a + 0x04) | 1);
        wait(1000, || r(a + 0x04) & 1 == 0);
        w(a + 0x04, r(a + 0x04) | 1 << 31);
        let pi = r(a + 0x0C);
        // A port that sees a device (DET 1) gets a moment to establish the link (DET 3).
        wait(20, || false);
        wait(500, || (0..32).filter(|p| pi & (1 << p) != 0).all(|p| r(a + 0x100 + p as u64 * 0x80 + 0x28) & 0xF != 1));
    }

    /// Starts a port and waits for its device to report ready (task file not busy).
    fn bring_up(p: &Port) -> bool {
        start_port(p);
        wait(2000, || r(p.base + 0x20) & 0x88 == 0 && r(p.base + 0x24) != 0xFFFF_FFFF)
    }

    /// Resets the controller and brings up every port with a SATA disk.
    fn init(&mut self, mut mem: impl FnMut() -> Option<(u64, u64)>) {
        self.reset();
        let a = self.abar;
        let pi = r(a + 0x0C);
        for no in 0..32u32 {
            if self.n >= MAX_DISKS { break; }
            if pi & (1 << no) == 0 { continue; }
            let base = a + 0x100 + no as u64 * 0x80;
            if r(base + 0x28) & 0xF != 3 { continue; } // no device with an established link
            let Some((m, m_p)) = self.mem[no as usize].or_else(&mut mem) else { break };
            self.mem[no as usize] = Some((m, m_p));
            let mut p = Port { no, base, mem: m, mem_p: m_p, sectors: 0, trim: false, smart: false };
            // The signature arrives with the device's first register FIS, once FIS receive is on.
            if !Self::bring_up(&p) || r(base + 0x24) != 0x0000_0101 { stop_port(&p); self.skip |= 1 << no; continue; } // ATA disks only
            if self.identify(&mut p) { self.ports[self.n] = Some(p); self.n += 1; } else { self.skip |= 1 << no; }
        }
    }

    /// After sleep: the controller lost its state. Same ports, same memory.
    fn restart(&mut self) -> bool {
        self.reset();
        let mut all = true;
        for i in 0..MAX_DISKS {
            let Some(mut p) = self.ports[i] else { continue };
            wait(2000, || r(p.base + 0x28) & 0xF == 3);
            let ok = Self::bring_up(&p) && (0..3).any(|_| self.identify(&mut p));
            all &= ok;
            self.ports[i] = Some(p);
        }
        all
    }

    /// Hot plug: disks that lost their link leave their entry, new links get a free one. True on a change.
    fn rescan(&mut self) -> bool {
        let a = self.abar;
        let pi = r(a + 0x0C);
        let mut changed = false;
        for i in 0..MAX_DISKS {
            let Some(p) = self.ports[i] else { continue };
            if r(p.base + 0x28) & 0xF != 3 {
                stop_port(&p);
                w(p.base + 0x30, 0xFFFF_FFFF); // clear SERR (DIAG.X: the change)
                w(p.base + 0x10, 0xFFFF_FFFF);
                self.ports[i] = None;
                changed = true;
            }
        }
        for no in 0..32u32 {
            if pi & (1 << no) == 0 || self.ports.iter().flatten().any(|p| p.no == no) { continue; }
            let base = a + 0x100 + no as u64 * 0x80;
            if r(base + 0x28) & 0xF != 3 { self.skip &= !(1 << no); continue; }
            if self.skip & (1 << no) != 0 { continue; }
            let Some(free) = self.ports.iter().position(|p| p.is_none()) else { break };
            let Some((m, m_p)) = self.mem[no as usize].or_else(|| drv::dma(1)) else { break };
            self.mem[no as usize] = Some((m, m_p));
            let mut p = Port { no, base, mem: m, mem_p: m_p, sectors: 0, trim: false, smart: false };
            if !Self::bring_up(&p) || r(base + 0x24) != 0x0000_0101 { stop_port(&p); self.skip |= 1 << no; continue; }
            if self.identify(&mut p) {
                self.ports[free] = Some(p);
                self.n = self.n.max(free + 1);
                changed = true;
            } else { stop_port(&p); self.skip |= 1 << no; }
        }
        changed
    }

    fn table(&self, mb: u64) {
        for i in 0..MAX_DISKS {
            let e = mb + (DISK_AT + i * DISK_BYTES) as u64;
            unsafe { core::ptr::write_bytes(e as *mut u8, 0, DISK_BYTES) };
            let Some(p) = self.ports[i] else { continue };
            drv::wr64(e + D_BLOCKS as u64, p.sectors / 8);
            wr32(e + D_FLAGS as u64, if p.trim { FLAG_TRIM } else { 0 } | if p.smart { FLAG_SMART } else { 0 });
            wr32(e + D_PORT as u64, p.no);
            wr32(e + D_MAX_BLOCKS as u64, DATA_BLOCKS as u32);
            wr32(e + D_SECTOR as u64, 512);
        }
        wr32(mb + O_DISKS as u64, MAX_DISKS as u32);
    }

    /// Model and serial (IDENTIFY words 27-46 and 10-19, byte-swapped ASCII) into the disk table.
    fn names(&self, mb: u64) {
        for i in 0..MAX_DISKS {
            let Some(p) = self.ports[i] else { continue };
            if !issue(&p, 0xEC, 0, 0, 1, false, self.bounce_p, 512) { continue; }
            let e = mb + (DISK_AT + i * DISK_BYTES) as u64;
            let copy = |from: usize, words: usize, to: usize| {
                for k in 0..words {
                    let v = drv::rd16(self.bounce + (from + k) as u64 * 2);
                    wr8(e + (to + k * 2) as u64, (v >> 8) as u8);
                    wr8(e + (to + k * 2 + 1) as u64, v as u8);
                }
            };
            copy(27, 20, D_MODEL);
            copy(10, 10, D_SERIAL);
        }
    }

    fn trim(&self, p: &Port, mut lba: u64, mut count: u64) -> bool {
        while count > 0 {
            unsafe { core::ptr::write_bytes(self.bounce as *mut u8, 0, 512) };
            let mut used = 0u64;
            while count > 0 && used < 64 {
                let n = count.min(0xFFFF);
                drv::wr64(self.bounce + used * 8, lba | n << 48);
                used += 1;
                lba += n;
                count -= n;
            }
            if !issue(p, 0x06, 0x01, 0, 1, true, self.bounce_p, 512) { return false; }
        }
        true
    }

    /// SMART verdict and attribute table, as text lines into `out`.
    fn health(&self, p: &Port, out: &mut Text) {
        use core::fmt::Write;
        let _ = match issue(p, 0xB0, 0xDA, SMART_KEY, 0, false, self.bounce_p, 0) {
            true => {
                let f = p.mem + 1024 + 0x40;
                match (rd8(f + 5), rd8(f + 6)) {
                    (0x4F, 0xC2) => writeln!(out, "passed"),
                    (0xF4, 0x2C) => writeln!(out, "FAILING: an attribute is past its threshold; copy your data off this disk"),
                    (mid, high) => writeln!(out, "unknown status {:02x}{:02x}", high, mid),
                }
            }
            false => writeln!(out, "status not available"),
        };
        let mut data = [0u8; 512];
        let mut thresh = [0u8; 512];
        if !issue(p, 0xB0, 0xD0, SMART_KEY, 1, false, self.bounce_p, 512) { return; }
        for (i, b) in data.iter_mut().enumerate() { *b = rd8(self.bounce + i as u64); }
        if issue(p, 0xB0, 0xD1, SMART_KEY, 1, false, self.bounce_p, 512) {
            for (i, b) in thresh.iter_mut().enumerate() { *b = rd8(self.bounce + i as u64); }
        }
        for i in 0..30 {
            let a = &data[2 + i * 12..14 + i * 12];
            if a[0] == 0 { continue; }
            let t = (0..30).map(|j| &thresh[2 + j * 12..14 + j * 12]).find(|x| x[0] == a[0]).map(|x| x[1]).unwrap_or(0);
            let mut raw = a[5..11].iter().rev().fold(0u64, |v, &x| v << 8 | x as u64);
            // Temperatures keep the current reading in the low byte (minimum and maximum above it).
            if matches!(a[0], 190 | 194) { raw &= 0xFF; }
            let bad = t != 0 && a[3] <= t;
            let _ = writeln!(out, "{:3} {:<24} value {:3}  worst {:3}  threshold {:3}  raw {}{}", a[0], attr_name(a[0]), a[3], a[4], t, raw,
                if bad { "  PAST THRESHOLD" } else { "" });
        }
    }
}

fn attr_name(id: u8) -> &'static str {
    match id {
        1 => "read error rate", 3 => "spin-up time", 4 => "start/stop count", 5 => "reallocated sectors",
        7 => "seek error rate", 9 => "power-on hours", 10 => "spin retries", 12 => "power cycles",
        177 => "wear levelling", 187 => "uncorrectable errors", 190 | 194 => "temperature (C)",
        196 => "reallocation events", 197 => "pending sectors", 198 => "offline uncorrectable",
        199 => "CRC errors", 231 => "life left", 233 => "media wearout", 241 => "LBAs written", 242 => "LBAs read",
        _ => "vendor specific",
    }
}

/// Text written straight into the mailbox's data area.
struct Text { at: u64, len: usize, cap: usize }
impl core::fmt::Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            if self.len >= self.cap { return Err(core::fmt::Error); }
            wr8(self.at + self.len as u64, b);
            self.len += 1;
        }
        Ok(())
    }
}

/// Carries out the posted request; returns (status, result).
fn serve(hba: &Hba, mb: u64, data_p: u64) -> (u32, u32) {
    let m = |o: usize| mb + o as u64;
    let (op, disk, lba, count) = (rd32(m(O_OP)), rd32(m(O_DISK)) as usize, drv::rd64(m(O_LBA)), drv::rd64(m(O_COUNT)));
    let Some(p) = hba.ports.get(disk).copied().flatten() else { return (ST_INVALID, 0) };
    let blocks = p.sectors / 8;
    let in_disk = lba.checked_add(count).is_some_and(|end| end <= blocks);
    match op {
        OP_READ | OP_WRITE => {
            if count == 0 || count > DATA_BLOCKS as u64 || !in_disk { return (ST_INVALID, 0); }
            let write = op == OP_WRITE;
            let ok = issue(&p, if write { 0x35 } else { 0x25 }, 0, lba * 8, (count * 8) as u16, write, data_p, (count * 4096) as u32);
            (if ok { ST_OK } else { ST_IO }, 0)
        }
        OP_FLUSH => (if issue(&p, 0xEA, 0, 0, 0, false, 0, 0) { ST_OK } else { ST_IO }, 0),
        OP_TRIM => {
            if !p.trim { return (ST_UNSUPPORTED, 0); }
            if !in_disk { return (ST_INVALID, 0); }
            (if hba.trim(&p, lba * 8, count * 8) { ST_OK } else { ST_IO }, 0)
        }
        OP_SMART => {
            if !p.smart { return (ST_UNSUPPORTED, 0); }
            let mut t = Text { at: mb + DATA_AT as u64, len: 0, cap: DATA_BYTES };
            hba.health(&p, &mut t);
            (ST_OK, t.len as u32)
        }
        _ => (ST_INVALID, 0),
    }
}

fn main() -> i32 {
    let Some(dev) = drv::dev() else { return 1 };
    let Some(abar) = drv::map_bar(5) else { return 2 };
    let _ = dev;
    let Some((mb, mb_p)) = drv::dma(PAGES) else { return 3 };
    let Some((bounce, bounce_p)) = drv::dma(1) else { return 3 };
    let mut hba = Hba { abar, ports: [None; MAX_DISKS], n: 0, bounce, bounce_p, mem: [None; 32], skip: 0 };
    hba.init(|| drv::dma(1));
    if !drv::blk_register(mb) { return 4; }
    if rd32(mb + O_MAGIC as u64) != MAGIC { return 4; }
    let m = |o: usize| mb + o as u64;
    let data_p = mb_p + DATA_AT as u64;
    hba.table(mb);
    hba.names(mb);
    let mut epoch = rd32(m(O_EPOCH));
    wr32(m(O_ACK), epoch);
    fence(SeqCst);
    wr32(m(O_READY), 1);
    let (mut idle, mut loops) = (0u32, 0u32);
    let mut next_scan = uptime_ms() + 1000;
    // Requests are served one at a time, so between passes nothing is in flight: a suspend only stops serving.
    drv::pm_take();
    loop {
        let pm = drv::pm_check(|| wr32(m(O_READY), 0));
        let e = rd32(m(O_EPOCH));
        if e != epoch || pm.is_some() {
            epoch = e;
            wr32(m(O_READY), 0);
            let ok = hba.restart();
            hba.table(mb);
            hba.names(mb);
            wr32(m(O_ACK), e);
            fence(SeqCst);
            if ok { wr32(m(O_READY), 1); }
            if let Some(s) = pm { drv::pm_answer(s, ok); }
        }
        let seq = rd32(m(O_SEQ));
        let mut work = false;
        if seq != rd32(m(O_DONE)) {
            fence(SeqCst);
            let (st, result) = serve(&hba, mb, data_p);
            wr32(m(O_STATUS), st);
            wr32(m(O_RESULT), result);
            fence(SeqCst);
            wr32(m(O_DONE), seq);
            work = true;
        } else if uptime_ms() >= next_scan && rd32(m(O_READY)) == 1 {
            // Between requests: disks plugged into or pulled from a port.
            next_scan = uptime_ms() + 1000;
            if hba.rescan() {
                hba.table(mb);
                hba.names(mb);
                fence(SeqCst);
                wr32(m(O_CHANGES), rd32(m(O_CHANGES)).wrapping_add(1));
            }
        }
        loops = loops.wrapping_add(1);
        if loops % 4096 == 0 { wr32(m(O_HEARTBEAT), rd32(m(O_HEARTBEAT)).wrapping_add(1)); }
        // The kernel wakes the driver when it posts a request or moves the epoch (a wake-up that comes while the
        // driver is awake makes its next sleep return at once), so an idle driver can sleep long.
        if work { idle = 0; } else if idle < 200 { idle += 1; yield_now(); } else { sleep(500); }
    }
}
