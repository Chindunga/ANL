//! UHCI (USB 1.1, Intel PIIX/ICH) host controller driver, running in ring 3.
//!
//! The kernel starts it for each UHCI controller from the signed copy built into its image; it gets only that
//! controller: its configuration space, its DMA memory (confined by the IOMMU) and the ports of its I/O BAR,
//! each access going through the kernel's `pio` call, which refuses every other port.
//!
//! * 1024-entry frame list, queue heads and transfer descriptors (TDs) in DMA memory below 4 GiB.
//! * Schedule: every frame points at the interrupt QH chain (one QH per HID device), which ends in the
//!   control/bulk QH used for synchronous transfers; after it come the QHs of transfers nobody waits for (printers).
//! * Low- and full-speed devices, directly or behind full-speed hubs.
//!
//! The bus logic (enumeration, hubs, HID, mass storage) is `usbbus.rs`; the mailboxes are `usbcore.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::vec::Vec;
use aurora_userland::drv::{self};
use aurora_userland::*;
#[path = "../usbdesc.rs"]
mod usbdesc;
#[path = "../pointer.rs"]
mod pointer;
#[path = "../usbcore.rs"]
mod usbcore;
#[path = "../uvc.rs"]
mod uvc;
#[path = "../usbbus.rs"]
mod usbbus;
use usbbus::{Bus, Dev, Fault, Hc, Pipe, Report, Speed, Stream};
use usbcore::{delay_ms, Boxes, Dma};
entry!(main);
heap!(256 * 1024);

const CMD: u16 = 0x00;
const STS: u16 = 0x02;
const INTR: u16 = 0x04;
const FRNUM: u16 = 0x06;
const FLBASE: u16 = 0x08;
const SOF: u16 = 0x0C;
const PORTSC: u16 = 0x10;

const T: u32 = 1; // terminate
const Q: u32 = 2; // link points at a QH
const VF: u32 = 4; // depth first

const ACTIVE: u32 = 1 << 23;
/// Short packet detect (TD status): an IN packet that is not full ends the chain, so what comes next (a stick's
/// status after less data than asked for) is not taken for more of the same.
const SPD: u32 = 1 << 29;
const STALLED: u32 = 1 << 22;
/// Interrupt on complete (TD status): set on interrupt-transfer TDs, so a report wakes the driver.
const IOC: u32 = 1 << 24;
const ERRORS: u32 = 0x76 << 16; // stalled, buffer, babble, CRC/timeout, bitstuff (NAK is not an error)
const PID_SETUP: u32 = 0x2D;
const PID_IN: u32 = 0x69;
const PID_OUT: u32 = 0xE1;
/// Pages of DMA memory for the frame list, queue heads, TDs and buffers.
const DMA_PAGES: usize = 64;

struct Uhci {
    io: u16,
    /// Frame list, interrupt anchor QH and control/bulk QH (CPU addresses).
    fl: u64,
    qh_int: u64,
    qh_async: u64,
    nports: u8,
    /// When the ports are next looked at: there is no interrupt for a plug, and each look is a system call.
    look: u64,
    dma: Dma,
}

fn rd(a: u64) -> u32 { unsafe { core::ptr::read_volatile(a as *const u32) } }
fn wr(a: u64, v: u32) { unsafe { core::ptr::write_volatile(a as *mut u32, v) } }

impl Uhci {
    fn r16(&self, o: u16) -> u16 { drv::pio_read(self.io + o, 2).unwrap_or(0xFFFF) as u16 }
    fn w16(&self, o: u16, v: u16) { drv::pio_write(self.io + o, 2, v as u32); }
    fn w32p(&self, o: u16, v: u32) { drv::pio_write(self.io + o, 4, v); }
    fn pa(&self, va: u64) -> u32 { self.dma.pa(va) as u32 }

    /// `io` is the I/O BAR (BAR 4).
    fn init(io: u16, mut dma: Dma) -> Result<Uhci, Dma> {
        let fl = dma.page();
        let qhs = dma.page();
        if fl == 0 || qhs == 0 { return Err(dma); }
        let mut u = Uhci { io, fl, qh_int: qhs, qh_async: qhs + 32, nports: 0, look: 0, dma };
        // Global reset, then host controller reset.
        u.w16(CMD, 0x0004); delay_ms(20); u.w16(CMD, 0); delay_ms(10);
        u.w16(CMD, 0x0002);
        let mut n = 0;
        while u.r16(CMD) & 2 != 0 { delay_ms(1); n += 1; if n > 50 { return Err(u.dma); } }
        wr(u.qh_int, u.pa(u.qh_async) | Q); wr(u.qh_int + 4, T);
        wr(u.qh_async, T); wr(u.qh_async + 4, T);
        for i in 0..1024u64 { wr(u.fl + i * 4, u.pa(u.qh_int) | Q); }
        u.w16(INTR, 0);
        u.w16(FRNUM, 0);
        u.w32p(FLBASE, u.pa(u.fl));
        drv::pio_write(io + SOF, 1, 0x40);
        u.w16(STS, 0x3F);
        // DMA may only start after the frame base and every queue head are valid.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let cmd = drv::cfg_read(0x04);
        if !drv::cfg_write(0x04, (cmd & 0xFFFF) | 0x01 | 0x04 | 0x400)
            || drv::cfg_read(0x04) & 4 == 0 { return Err(u.dma); }
        u.w16(INTR, 0x000D); // interrupt on complete, on short packets and on timeout/CRC errors: the kernel turns them into wake-ups
        u.w16(CMD, 0x00C1); // run, configured, 64-byte max packet
        // Ports answer with bit 7 set; the root hub has at least two.
        let mut p = 0;
        while p < 8 && u.r16(PORTSC + p * 2) & 0x0080 != 0 && u.r16(PORTSC + p * 2) != 0xFFFF { p += 1; }
        u.nports = (p as u8).max(2);
        Ok(u)
    }

    /// Fills the TD at CPU address `a`; `link` and `buf` are device addresses.
    fn td(a: u64, link: u32, ls: bool, pid: u32, addr: u8, ep: u8, toggle: u32, len: u32, buf: u64) {
        let maxlen = if len == 0 { 0x7FF } else { len - 1 };
        wr(a, link);
        wr(a + 4, 3 << 27 | (ls as u32) << 26 | ACTIVE);
        wr(a + 8, maxlen << 21 | toggle << 19 | ((ep & 0xF) as u32) << 15 | (addr as u32) << 8 | pid);
        wr(a + 12, buf as u32);
    }

    /// Fills TDs from CPU address `tds` on with one bulk transfer, at most `room` packets: how many, and the bytes.
    fn packets(&self, d: &Dev, ep: u8, mps: u32, tds: u64, room: usize, buf: u64, len: u32) -> (usize, u32) {
        let pp = self.dma.pa(tds);
        let dir_in = ep & 0x80 != 0;
        let mut tog = d.toggle(ep);
        let (mut off, mut n) = (0u32, 0usize);
        loop {
            let l = (len - off).min(mps);
            let o = n as u64 * 32;
            Self::td(tds + o, (pp + o + 32) as u32 | VF, d.speed == Speed::Low, if dir_in { PID_IN } else { PID_OUT }, d.addr, ep, tog, l, buf + off as u64);
            if dir_in { wr(tds + o + 4, rd(tds + o + 4) | SPD); }
            n += 1; off += l; tog ^= 1;
            if off >= len || n >= room { break; }
        }
        wr(tds + (n as u64 - 1) * 32, T);
        (n, off)
    }

    /// How the chain of `n` TDs at `tds` ended, if it has: how many ran.
    fn ended(tds: u64, n: usize) -> Option<Result<usize, Fault>> {
        // It has when its last TD ran, one failed, or one with SPD came back short.
        (0..n).find_map(|i| {
            let td = tds + i as u64 * 32;
            let (s, t) = (rd(td + 4), rd(td + 8));
            if s & ACTIVE != 0 { return None; }
            if s & ERRORS != 0 { return Some(Err(if s & STALLED != 0 { Fault::Stall } else { Fault::Silent })); }
            (i == n - 1 || (s & SPD != 0 && (s + 1) & 0x7FF < ((t >> 21) + 1) & 0x7FF)).then_some(Ok(i + 1))
        })
    }

    /// The bytes the first `ran` TDs at `tds` with this PID moved.
    fn moved(tds: u64, ran: usize, pid: u32) -> u32 { (0..ran as u64).map(|i| tds + i * 32).filter(|td| rd(td + 8) & 0xFF == pid).map(|td| (rd(td + 4) + 1) & 0x7FF).sum() }

    /// Runs a TD chain (CPU address `page`) on the async QH and waits for it. Returns the bytes moved by the TDs
    /// whose PID is `count_pid`, and how many TDs ran.
    fn run(&mut self, page: u64, n: usize, count_pid: u32, ms: u64) -> Result<(u32, u32), Fault> {
        wr(self.qh_async + 4, self.pa(page));
        let end = uptime_ms() + ms;
        let mut k = 0u32;
        let r = loop {
            if let Some(r) = Self::ended(page, n) { break r; }
            k = k.wrapping_add(1);
            if k % 256 == 0 && uptime_ms() > end { break Err(Fault::Silent); }
            core::hint::spin_loop();
        };
        wr(self.qh_async + 4, T);
        delay_ms(1);
        let ran = r?;
        Ok((Self::moved(page, ran, count_pid), ran as u32))
    }
}

impl Hc for Uhci {
    fn ports(&self) -> u8 { self.nports }
    fn dma(&mut self) -> &mut Dma { &mut self.dma }

    fn reset_port(&mut self, p: u8) -> Result<Speed, &'static str> {
        let o = PORTSC + (p as u16 - 1) * 2;
        if self.r16(o) & 1 == 0 { return Err(""); }
        self.w16(o, 1 << 9); delay_ms(50);
        self.w16(o, 0); delay_ms(10);
        for _ in 0..10 {
            let s = self.r16(o);
            if s & 1 == 0 { return Err("device went away during reset"); }
            if s & 4 != 0 { break; }
            self.w16(o, 0x000E); // enable + clear change bits
            delay_ms(10);
        }
        let s = self.r16(o);
        self.w16(o, (s & 0x0004) | 0x000A);
        if s & 4 == 0 { return Err("port did not enable"); }
        Ok(if s & (1 << 8) != 0 { Speed::Low } else { Speed::Full })
    }

    fn connected(&mut self, p: u8) -> bool { self.r16(PORTSC + (p as u16 - 1) * 2) & 1 != 0 }

    fn port_events(&mut self) -> Vec<(u8, bool)> {
        let now = uptime_ms();
        if now < self.look { return Vec::new(); }
        self.look = now + 200;
        let mut v = Vec::new();
        for p in 1..=self.nports {
            let o = PORTSC + (p as u16 - 1) * 2;
            let s = self.r16(o);
            if s & 2 == 0 || s == 0xFFFF { continue; }
            self.w16(o, s & 0x1005 | 2); // acknowledge the changed connection only
            v.push((p, s & 1 != 0));
        }
        v
    }

    fn closed(&mut self, d: &Dev) {
        for page in d.pipes.iter().map(|p| p.handle).filter(|h| *h != 0) {
            // Out of the schedule, and a frame later the controller has let go of it.
            let mut q = self.qh_int;
            while let Some(next) = self.dma.va((rd(q) & !0xF) as u64).filter(|_| rd(q) & T == 0) {
                if next == page { wr(q, rd(next)); break; }
                q = next;
            }
            delay_ms(2);
            self.dma.give_back(page);
        }
    }

    fn control(&mut self, d: &Dev, s: [u8; 8], buf: u64) -> Option<u32> {
        let page = self.dma.page();
        if page == 0 { return None; }
        let sbuf = page + 0xF00;
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), sbuf as *mut u8, 8) };
        let len = u16::from_le_bytes([s[6], s[7]]) as u32;
        let dir_in = s[0] & 0x80 != 0;
        let ls = d.speed == Speed::Low;
        let mps = d.mps0.max(8) as u32;
        let (pp, sp) = (self.dma.pa(page), self.dma.pa(sbuf));
        let mut n = 0usize;
        let push = |pid: u32, tog: u32, l: u32, b: u64, n: &mut usize| {
            let off = *n as u64 * 32;
            Self::td(page + off, (pp + off + 32) as u32 | VF, ls, pid, d.addr, 0, tog, l, b);
            *n += 1;
        };
        push(PID_SETUP, 0, 8, sp, &mut n);
        let (mut off, mut tog) = (0u32, 1u32);
        while off < len && n < 100 {
            let l = (len - off).min(mps);
            push(if dir_in { PID_IN } else { PID_OUT }, tog, l, buf + off as u64, &mut n);
            off += l; tog ^= 1;
        }
        push(if dir_in && len > 0 { PID_OUT } else { PID_IN }, 1, 0, 0, &mut n);
        wr(page + (n as u64 - 1) * 32, T);
        let r = self.run(page, n, if dir_in { PID_IN } else { PID_OUT }, 500);
        self.dma.give_back(page);
        r.ok().map(|t| if len == 0 { 0 } else { t.0 })
    }

    fn bulk(&mut self, d: &mut Dev, ep: u8, buf: u64, len: u32) -> Result<u32, Fault> {
        // A page holds 128 TDs; 4 KiB in packets of 8 or 16 bytes takes several chains.
        let mps = if ep & 0x80 != 0 { d.bin_mps } else { d.bout_mps } as u32;
        let mut moved = 0;
        loop {
            let want = (len - moved).min(CHAIN as u32 * mps);
            let got = self.chain(d, ep, buf + moved as u64, want, mps)?;
            moved += got;
            if got < want || moved >= len { return Ok(moved); }
        }
    }

    fn begin(&mut self, d: &mut Dev, s: &mut Stream, buf: u64, len: u32) -> u32 {
        // Page layout: QH at 0, TDs after it. The QH stays in the schedule until the pipe is given up.
        let fresh = s.handle == 0;
        if fresh {
            s.handle = self.dma.page();
            if s.handle == 0 { return 0; }
            wr(s.handle + 4, T);
            wr(s.handle, rd(self.qh_async));
            wr(self.qh_async, self.pa(s.handle) | Q);
        }
        let tds = s.handle + 32;
        let (n, len) = self.packets(d, s.ep, s.mps as u32, tds, CHAIN - 1, buf, len);
        let last = tds + (n as u64 - 1) * 32;
        wr(last + 4, rd(last + 4) | IOC);
        wr(s.handle + 4, self.pa(tds));
        len
    }

    fn begun(&mut self, d: &mut Dev, s: &mut Stream) -> Option<Result<u32, Fault>> {
        if s.handle == 0 { return None; }
        let (tds, n) = (s.handle + 32, s.asked().div_ceil(s.mps as u32) as usize);
        let ran = match Self::ended(tds, n)? { Ok(n) => n, Err(f) => return Some(Err(f)) };
        d.advance(s.ep, ran as u32);
        Some(Ok(Self::moved(tds, ran, if s.ep & 0x80 != 0 { PID_IN } else { PID_OUT })))
    }

    fn give_up(&mut self, d: &mut Dev, s: &mut Stream) {
        let page = core::mem::take(&mut s.handle);
        if page == 0 { return; }
        // Out of the schedule, and a frame later the controller has let go of it.
        let mut q = self.qh_async;
        while let Some(next) = self.dma.va((rd(q) & !0xF) as u64).filter(|_| rd(q) & T == 0) {
            if next == page { wr(q, rd(next)); break; }
            q = next;
        }
        delay_ms(2);
        // What went out of an unfinished transfer moved the toggle on.
        let n = s.asked().div_ceil(s.mps as u32) as u64;
        d.advance(s.ep, (0..n).take_while(|i| rd(page + 32 + i * 32 + 4) & (ACTIVE | ERRORS) == 0).count() as u32);
        self.dma.give_back(page);
    }

    fn int_start(&mut self, d: &mut Dev, p: &mut Pipe) -> bool {
        // Page layout: QH at 0, TD at 32, report buffer at 64.
        let page = self.dma.page();
        if page == 0 { return false; }
        p.handle = page;
        self.int_resume(d, p);
        // Insert right after the anchor QH.
        wr(page, rd(self.qh_int));
        wr(self.qh_int, self.pa(page) | Q);
        true
    }

    fn int_resume(&mut self, d: &mut Dev, p: &mut Pipe) {
        let (page, td) = (p.handle, p.handle + 32);
        Self::td(td, T, d.speed == Speed::Low, PID_IN, d.addr, p.ep, d.toggle(p.ep), p.mps as u32, self.dma.pa(page + 64));
        wr(td + 4, rd(td + 4) | IOC);
        wr(page + 4, self.pa(td));
    }

    fn int_poll(&mut self, d: &mut Dev, p: &mut Pipe) -> Option<Result<Report, Fault>> {
        let page = p.handle;
        let st = rd(page + 32 + 4);
        if st & ACTIVE != 0 { return None; }
        if st & ERRORS != 0 { return Some(Err(if st & STALLED != 0 { Fault::Stall } else { Fault::Silent })); }
        let r = Report::new(&usbcore::bytes(page + 64, (((st + 1) & 0x7FF) as usize).min(64)));
        d.advance(p.ep, 1);
        self.int_resume(d, p);
        Some(Ok(r))
    }
}

/// The most TDs of one chain.
const CHAIN: usize = 128;

impl Uhci {
    /// One chain of bulk packets, at most [`CHAIN`]: the bytes moved.
    fn chain(&mut self, d: &mut Dev, ep: u8, buf: u64, len: u32, mps: u32) -> Result<u32, Fault> {
        let page = self.dma.page();
        if page == 0 { return Err(Fault::Silent); }
        let (n, _) = self.packets(d, ep, mps, page, CHAIN, buf, len);
        let r = self.run(page, n, if ep & 0x80 != 0 { PID_IN } else { PID_OUT }, 2000);
        self.dma.give_back(page);
        let (moved, ran) = r?;
        d.advance(ep, ran);
        Ok(moved)
    }
}

fn bring_up(io: u16, dma: Dma) -> Result<Bus<Uhci>, Dma> {
    // I/O space on, bus mastering off until the new schedule is programmed.
    // This also protects a controller whose frame base was reset to zero during S3.
    let c = drv::cfg_read(0x04);
    if !drv::cfg_write(0x04, (c & 0xFFFF & !4) | 0x01 | 0x400)
        || drv::cfg_read(0x04) & 4 != 0 { return Err(dma); }
    let leg = drv::cfg_read(0xC0);
    drv::cfg_write(0xC0, (leg & 0xFFFF_0000) | 0x8F00);
    let u = Uhci::init(io, dma)?;
    let ports = u.nports;
    let mut b = Bus::new(u, "uhci");
    b.enumerate();
    usbcore::log(&format!("[ ok ] UHCI at io {:#x}: {} ports, {} device(s)", io, ports, b.devices.len()));
    Ok(b)
}

fn main() -> i32 {
    heap_init();
    let Some(dev) = drv::dev() else { return 1 };
    let mut rest = drv::Rest::new(&dev, 5, 250);
    let Some(bar) = dev.bars.iter().find(|b| !b.mem && b.len >= 0x20 && b.base > 0 && b.base < 0x10000) else { return 2 };
    let io = bar.base as u16;
    let Some(mut dma) = Dma::new(DMA_PAGES) else { return 3 };
    let Some(mut boxes) = Boxes::register(&mut dma, sysabi::usb::KIND_UHCI) else { return 4 };
    // Frame list, QHs, TDs and buffers are 32-bit device addresses.
    if dma.pa(dma.base()) + (DMA_PAGES as u64) * 4096 > 1 << 32 || boxes.blk_p + (sysabi::blk::BYTES as u64) > 1 << 32 {
        usbcore::log("[fail] UHCI: DMA memory above 4 GiB, which the controller cannot reach");
        return 5;
    }
    let mut b = match bring_up(io, dma) {
        Ok(b) => b,
        Err(_) => { usbcore::log("[fail] UHCI controller reset failed"); return 6; }
    };
    let mut seen = boxes.epochs();
    boxes.describe(&b.describe(), b.devices.len());
    boxes.set_sticks(&b.sticks());
    boxes.set_printers(b.printers());
    boxes.ready(seen);
    b.changed = false;
    let mut loops = 0u32;
    drv::pm_take();
    loop {
        let pm = match drv::pm_poll() {
            Some((sysabi::DRV_PM_SUSPEND, seq)) => {
                b.hc.w16(INTR, 0);
                b.hc.w16(CMD, b.hc.r16(CMD) & !1);
                let mut halted = false;
                for _ in 0..50 {
                    if b.hc.r16(STS) & (1 << 5) != 0 { halted = true; break; }
                    delay_ms(1);
                }
                let cmd = drv::cfg_read(0x04);
                let off = drv::cfg_write(0x04, cmd & 0xFFFF & !4) && drv::cfg_read(0x04) & 4 == 0;
                drv::pm_answer(seq, halted && off);
                Some(drv::pm_wait_resume())
            }
            Some((_, seq)) => Some(seq),
            None => None,
        };
        if boxes.epoch_moved(&mut seen) || pm.is_some() {
            // After wake from sleep the controller lost its state: start over in the same memory.
            let mut dma = b.hc.dma;
            dma.reset();
            b = match bring_up(io, dma) {
                Ok(b) => { usbcore::log(&format!("[ ok ] resume: UHCI back, {} device(s)", b.devices.len())); b }
                Err(_) => { usbcore::log("[fail] resume: UHCI reset failed"); return 7; }
            };
            boxes.describe(&b.describe(), b.devices.len());
            boxes.set_sticks(&b.sticks());
            boxes.set_printers(b.printers());
            boxes.ready(seen);
            b.changed = false;
            rest.reset();
            if let Some(seq) = pm { drv::pm_answer(seq, true); }
        }
        // Acknowledge USBINT and USBERRINT (write 1 to clear) before looking at the schedule.
        b.hc.w16(STS, 0x3);
        let mut work = false;
        b.lights = boxes.lights();
        for r in b.poll() { boxes.report(&r); work = true; }
        if core::mem::take(&mut b.changed) {
            boxes.describe(&b.describe(), b.devices.len());
            boxes.set_sticks(&b.sticks());
            boxes.set_printers(b.printers());
            work = true;
        }
        let device = work;
        work |= boxes.serve_blk(&mut |id, op| match op { Some((lba, n, bp, write)) => b.rw(id, lba, n, bp, write), None => b.sync(id) });
        loops = loops.wrapping_add(1);
        if loops % 256 == 0 { boxes.heartbeat(); }
        if let Some((addr, chan)) = boxes.line() { b.connect(addr, chan); }
        let (moved, open) = b.print();
        rest.pass_within(device, work | moved, if open { usbbus::LINE_MS } else { u64::MAX });
    }
}
