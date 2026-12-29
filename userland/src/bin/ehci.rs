//! EHCI (USB 2.0) host controller driver, running in ring 3.
//!
//! The kernel starts it for each EHCI controller from the signed copy built into its image; it gets only that
//! controller (registers, configuration space, DMA memory, which the IOMMU confines it to).
//!
//! * BIOS hand-off through the USBLEGSUP extended capability.
//! * Asynchronous schedule: an idle head QH plus one work QH that is set up for each control or bulk transfer
//!   (the async schedule is paused while the QH is rewritten).
//! * Periodic schedule: every frame points at a chain of interrupt QHs, one per HID device (S-mask =
//!   microframe 0), with the toggle kept by the QH.
//! * High-speed devices only. Full- and low-speed devices on the root ports belong to companion controllers;
//!   below high-speed hubs they would need split transactions, which are not implemented.
//!
//! The bus logic (enumeration, hubs, HID, mass storage) is `usbbus.rs`; the mailboxes are `usbcore.rs`.
//! Every address the controller sees is a device address of the driver's DMA memory, below 4 GiB (the
//! controller's data structures are 32-bit).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::vec::Vec;
use aurora_userland::drv::{self, rd32, wr32};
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

const USBCMD: u64 = 0x00;
const USBSTS: u64 = 0x04;
const USBINTR: u64 = 0x08;
const CTRLDS: u64 = 0x10;
const PERIODIC: u64 = 0x14;
const ASYNC: u64 = 0x18;
const CONFIGFLAG: u64 = 0x40;
const PORTSC: u64 = 0x44;

const T: u32 = 1;
const TYP_QH: u32 = 2;
const ACTIVE: u32 = 1 << 7;
const HALTED: u32 = 1 << 6;
/// Interrupt on complete (qTD token): set on interrupt-transfer qTDs, so a report wakes the driver.
const IOC: u32 = 1 << 15;
const PID_OUT: u32 = 0;
const PID_IN: u32 = 1;
const PID_SETUP: u32 = 2;
/// Pages of DMA memory for the schedules, transfer descriptors and buffers.
const DMA_PAGES: usize = 96;

struct Ehci {
    op: u64,
    nports: u8,
    ppc: bool,
    /// Companion controllers take the full- and low-speed devices.
    companions: bool,
    /// Head and work QH (CPU addresses), and the interrupt anchor QH.
    head: u64,
    work: u64,
    int_anchor: u64,
    dma: Dma,
}

fn wr(a: u64, v: u32) { wr32(a, v) }
fn rd(a: u64) -> u32 { rd32(a) }

impl Ehci {
    /// Acknowledges the interrupt causes it enables (USBINT, USBERRINT, port change; write 1 to clear) before a pass.
    fn ack(&self) { wr(self.op + USBSTS, rd(self.op + USBSTS) & 0x7); }
    fn portsc(&self, p: u8) -> u64 { self.op + PORTSC + (p as u64 - 1) * 4 }
    /// Gives a port to its companion controller until the device there is unplugged (EHCI 4.2.2).
    fn hand_over(&self, p: u8) { let a = self.portsc(p); if self.companions { wr(a, (rd(a) & !0x2A) | 1 << 13); } }

    fn init(base: u64, mut dma: Dma) -> Result<Ehci, Dma> {
        let caplen = (rd(base) & 0xFF) as u64;
        let hcs = rd(base + 4);
        let hcc = rd(base + 8);
        let eecp = ((hcc >> 8) & 0xFC) as u8;
        if eecp >= 0x40 {
            let lg = drv::cfg_read(eecp);
            if lg & 0xFF == 1 && lg & (1 << 16) != 0 {
                drv::cfg_write(eecp, lg | 1 << 24);
                for _ in 0..100 { if drv::cfg_read(eecp) & (1 << 16) == 0 { break; } delay_ms(10); }
            }
            drv::cfg_write(eecp + 4, 0); // no SMIs
        }
        let op = base + caplen;
        // Stop, then reset.
        wr(op + USBCMD, rd(op + USBCMD) & !1);
        for _ in 0..50 { if rd(op + USBSTS) & (1 << 12) != 0 { break; } delay_ms(1); }
        wr(op + USBCMD, 2);
        let mut ok = false;
        for _ in 0..100 { if rd(op + USBCMD) & 2 == 0 { ok = true; break; } delay_ms(1); }
        if !ok { return Err(dma); }
        wr(op + CTRLDS, 0);
        wr(op + USBINTR, 0);
        // QHs: head (async anchor, H bit) and work in one page, the interrupt anchor in another.
        let q = dma.page();
        let fl = dma.page();
        let a = dma.page();
        if q == 0 || fl == 0 || a == 0 { return Err(dma); }
        let e = Ehci { op, nports: (hcs & 0xF) as u8, ppc: hcs & (1 << 4) != 0, companions: hcs >> 12 & 0xF != 0, head: q, work: q + 128, int_anchor: a, dma };
        wr(e.head, e.pa(e.work) | TYP_QH);
        wr(e.head + 4, 1 << 15); // H: head of reclamation list
        wr(e.head + 16, T); wr(e.head + 20, T); wr(e.head + 24, HALTED);
        wr(e.work, e.pa(e.head) | TYP_QH);
        wr(e.work + 16, T); wr(e.work + 20, T); wr(e.work + 24, HALTED);
        wr(a, T); wr(a + 4, 0); wr(a + 8, 0); wr(a + 16, T); wr(a + 20, T); wr(a + 24, HALTED);
        for i in 0..1024u64 { wr(fl + i * 4, e.pa(a) | TYP_QH); }
        wr(op + PERIODIC, e.pa(fl));
        wr(op + ASYNC, e.pa(e.head));
        // Run with async + periodic schedules, interrupt threshold 1 microframe.
        wr(op + USBCMD, 1 << 16 | 1 << 5 | 1 << 4 | 1);
        for _ in 0..50 { if rd(op + USBSTS) & (1 << 12) == 0 { break; } delay_ms(1); }
        // Interrupts for completed interrupt transfers (IOC), errors and port changes; the kernel turns them into
        // wake-ups.
        wr(op + USBINTR, 0x7);
        wr(op + CONFIGFLAG, 1); // route every port to this controller
        delay_ms(10);
        if e.ppc {
            for p in 0..e.nports as u64 { let a = op + PORTSC + p * 4; wr(a, (rd(a) & !0x2A) | 1 << 12); }
            delay_ms(20);
        }
        Ok(e)
    }

    /// 32-bit device address of a CPU address in the arena.
    fn pa(&self, va: u64) -> u32 { self.dma.pa(va) as u32 }

    fn async_enable(&self, on: bool) {
        let c = rd(self.op + USBCMD);
        wr(self.op + USBCMD, if on { c | 1 << 5 } else { c & !(1 << 5) });
        let end = uptime_ms() + 20;
        loop {
            if ((rd(self.op + USBSTS) >> 15) & 1 == 1) == on || uptime_ms() > end { return; }
            core::hint::spin_loop();
        }
    }

    /// Fills the qTD at CPU address `a`; `next` and `buf` are device addresses.
    fn qtd(a: u64, next: u32, pid: u32, toggle: u32, len: u32, buf: u64) {
        wr(a, next);
        wr(a + 4, T);
        wr(a + 8, toggle << 31 | len << 16 | 3 << 10 | pid << 8 | ACTIVE);
        wr(a + 12, buf as u32);
        for i in 1..5u64 { wr(a + 12 + i * 4, ((buf & !0xFFF) + i * 0x1000) as u32); }
    }

    fn qh_chars(d: &Dev, ep: u8, mps: u16, dtc: bool) -> u32 {
        (mps as u32) << 16 | (dtc as u32) << 14 | 2 << 12 | ((ep & 0xF) as u32) << 8 | d.addr as u32
    }

    /// Points the work QH at `first` and waits for the qTDs `tds` (CPU addresses) to finish.
    fn run(&mut self, chars: u32, first: u64, tds: &[u64], ms: u64) -> Result<(), Fault> {
        self.async_enable(false);
        let w = self.work;
        wr(w + 4, chars);
        wr(w + 8, 1 << 30);
        wr(w + 12, 0);
        wr(w + 16, self.pa(first));
        wr(w + 20, T);
        for i in 6..17u64 { wr(w + i * 4, 0); } // overlay token and buffers: inactive, toggle 0
        self.async_enable(true);
        let end = uptime_ms() + ms;
        let mut n = 0u32;
        let r = loop {
            let last = rd(tds[tds.len() - 1] + 8);
            // An error that a retry made good leaves its bit; only a halted descriptor failed: by a STALL, or by
            // babble, a buffer error or three errors in a row, which leave their own bits.
            if last & (ACTIVE | HALTED) == 0 { break Ok(()); }
            if let Some(s) = tds.iter().map(|&t| rd(t + 8)).find(|s| s & HALTED != 0) { break Err(if s & 0x3C == 0 { Fault::Stall } else { Fault::Silent }); }
            n = n.wrapping_add(1);
            if n % 256 == 0 && uptime_ms() > end { break Err(Fault::Silent); }
            core::hint::spin_loop();
        };
        self.async_enable(false);
        wr(w + 16, T); wr(w + 24, HALTED);
        self.async_enable(true);
        r
    }
}

impl Hc for Ehci {
    fn ports(&self) -> u8 { self.nports }
    fn dma(&mut self) -> &mut Dma { &mut self.dma }

    fn reset_port(&mut self, p: u8) -> Result<Speed, &'static str> {
        let a = self.portsc(p);
        let s = rd(a);
        if s & 1 == 0 { return Err(""); }
        if (s >> 10) & 3 == 1 { self.hand_over(p); return Err("low-speed device: belongs to a companion controller"); }
        wr(a, (s & !0x2A & !(1 << 2)) | 1 << 8); // reset, port disabled
        delay_ms(50);
        wr(a, rd(a) & !0x2A & !(1 << 8));
        for _ in 0..20 { if rd(a) & (1 << 8) == 0 { break; } delay_ms(1); }
        delay_ms(10);
        let s = rd(a);
        wr(a, s); // clear change bits (write-1-to-clear), keep the port enabled
        if s & 1 == 0 { return Err("device went away during reset"); }
        if s & (1 << 2) == 0 { self.hand_over(p); return Err("full-speed device: belongs to a companion controller"); }
        Ok(Speed::High)
    }

    fn connected(&mut self, p: u8) -> bool { rd(self.portsc(p)) & 1 != 0 }

    fn port_events(&mut self) -> Vec<(u8, bool)> {
        let mut v = Vec::new();
        for p in 1..=self.nports {
            let a = self.portsc(p);
            let s = rd(a);
            if s & 2 == 0 { continue; }
            wr(a, s & !0x28); // the changed connection is acknowledged, the other changes are left alone
            v.push((p, s & 1 != 0));
        }
        v
    }

    fn closed(&mut self, d: &Dev) {
        for page in d.pipes.iter().map(|p| p.handle).filter(|h| *h != 0) {
            // Out of the periodic schedule, and a frame later the controller has let go of it.
            let mut q = self.int_anchor;
            while let Some(next) = self.dma.va((rd(q) & !0x1F) as u64).filter(|_| rd(q) & T == 0) {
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
        let sbuf = page + 0x200;
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), sbuf as *mut u8, 8) };
        let len = u16::from_le_bytes([s[6], s[7]]) as u32;
        let dir_in = s[0] & 0x80 != 0;
        let (t0, t1, t2) = (page, page + 64, page + 128);
        let sp = self.dma.pa(sbuf);
        let mut tds = alloc::vec![t0];
        if len > 0 {
            Self::qtd(t0, self.pa(t1), PID_SETUP, 0, 8, sp);
            Self::qtd(t1, self.pa(t2), if dir_in { PID_IN } else { PID_OUT }, 1, len, buf);
            Self::qtd(t2, T, if dir_in { PID_OUT } else { PID_IN }, 1, 0, 0);
            tds.push(t1); tds.push(t2);
        } else {
            Self::qtd(t0, self.pa(t1), PID_SETUP, 0, 8, sp);
            Self::qtd(t1, T, PID_IN, 1, 0, 0);
            tds.push(t1);
        }
        let r = self.run(Self::qh_chars(d, 0, d.mps0, true), t0, &tds, 500);
        let left = if len > 0 { (rd(t1 + 8) >> 16) & 0x7FFF } else { 0 };
        self.dma.give_back(page);
        r.ok().map(|_| len - left.min(len))
    }

    fn bulk(&mut self, d: &mut Dev, ep: u8, buf: u64, len: u32) -> Result<u32, Fault> {
        let page = self.dma.page();
        if page == 0 { return Err(Fault::Silent); }
        let dir_in = ep & 0x80 != 0;
        let mps = if dir_in { d.bin_mps } else { d.bout_mps };
        Self::qtd(page, T, if dir_in { PID_IN } else { PID_OUT }, d.toggle(ep), len, buf);
        let r = self.run(Self::qh_chars(d, ep, mps, true), page, &[page], 2000);
        let left = (rd(page + 8) >> 16) & 0x7FFF;
        self.dma.give_back(page);
        r?;
        let moved = len - left.min(len);
        d.advance(ep, moved.div_ceil(mps as u32).max(1));
        Ok(moved)
    }

    fn begin(&mut self, d: &mut Dev, s: &mut Stream, buf: u64, len: u32) -> u32 {
        // Page layout: QH at 0, qTD at 128. The QH stays in the asynchronous schedule, behind the one for transfers that are
        // waited for, until the pipe is given up.
        let fresh = s.handle == 0;
        if fresh {
            s.handle = self.dma.page();
            if s.handle == 0 { return 0; }
            wr(s.handle + 4, Self::qh_chars(d, s.ep, s.mps, true));
            wr(s.handle + 8, 1 << 30);
            wr(s.handle + 20, T);
        }
        let (q, td) = (s.handle, s.handle + 128);
        Self::qtd(td, T, if s.ep & 0x80 != 0 { PID_IN } else { PID_OUT }, d.toggle(s.ep), len, buf);
        wr(td + 8, rd(td + 8) | IOC);
        wr(q + 24, 0); // the overlay: inactive, and not halted by what came before
        wr(q + 16, self.pa(td));
        if fresh {
            wr(q, rd(self.work));
            wr(self.work, self.pa(q) | TYP_QH);
        }
        len
    }

    fn begun(&mut self, d: &mut Dev, s: &mut Stream) -> Option<Result<u32, Fault>> {
        if s.handle == 0 { return None; }
        let td = s.handle + 128;
        let (tok, len) = (rd(td + 8), s.asked());
        if tok & ACTIVE != 0 { return None; }
        if tok & HALTED != 0 { return Some(Err(if tok & 0x3C == 0 { Fault::Stall } else { Fault::Silent })); }
        let moved = len - (tok >> 16 & 0x7FFF).min(len);
        d.advance(s.ep, moved.div_ceil(s.mps as u32).max(1));
        Some(Ok(moved))
    }

    fn give_up(&mut self, d: &mut Dev, s: &mut Stream) {
        let q = core::mem::take(&mut s.handle);
        if q == 0 { return; }
        // Out of the schedule, which stands still meanwhile, so the controller has nothing of it left.
        self.async_enable(false);
        let mut at = self.work;
        while let Some(next) = self.dma.va((rd(at) & !0x1F) as u64).filter(|n| *n != self.head) {
            if next == q { wr(at, rd(next)); break; }
            at = next;
        }
        // What went out of an unfinished transfer moved the toggle on.
        if s.asked() > 0 && rd(q + 12) & !0x1F == self.pa(q + 128) { d.set_toggle(s.ep, rd(q + 24) >> 31); }
        self.async_enable(true);
        self.dma.give_back(q);
    }

    fn int_start(&mut self, d: &mut Dev, p: &mut Pipe) -> bool {
        // Page layout: QH at 0, qTD at 128, report buffer at 256.
        let page = self.dma.page();
        if page == 0 { return false; }
        let q = page;
        wr(q + 4, Self::qh_chars(d, p.ep, p.mps, false));
        wr(q + 8, 1 << 30 | 0x01); // mult 1, S-mask microframe 0
        p.handle = page;
        self.int_resume(d, p);
        wr(q + 20, T);
        wr(q, rd(self.int_anchor));
        wr(self.int_anchor, self.pa(q) | TYP_QH);
        true
    }

    fn int_resume(&mut self, _d: &mut Dev, p: &mut Pipe) {
        let page = p.handle;
        wr(page + 24, 0); // the overlay: not halted, DATA0
        Self::qtd(page + 128, T, PID_IN, 0, p.mps as u32, self.dma.pa(page + 256));
        wr(page + 128 + 8, rd(page + 128 + 8) | IOC);
        wr(page + 16, self.pa(page + 128));
    }

    fn int_poll(&mut self, _d: &mut Dev, p: &mut Pipe) -> Option<Result<Report, Fault>> {
        let page = p.handle;
        let td = page + 128;
        let tok = rd(td + 8);
        if tok & ACTIVE != 0 { return None; }
        if tok & HALTED != 0 { return Some(Err(if tok & 0x3C == 0 { Fault::Stall } else { Fault::Silent })); }
        let got = p.mps as u32 - ((tok >> 16) & 0x7FFF).min(p.mps as u32);
        let r = Report::new(&usbcore::bytes(page + 256, (got as usize).min(64)));
        Self::qtd(td, T, PID_IN, 0, p.mps as u32, self.dma.pa(page + 256));
        wr(td + 8, rd(td + 8) | IOC);
        wr(page + 16, self.pa(td));
        (got > 0).then_some(Ok(r))
    }
}

fn bring_up(base: u64, dma: Dma) -> Result<Bus<Ehci>, Dma> {
    let e = Ehci::init(base, dma)?;
    let ports = e.nports;
    let mut b = Bus::new(e, "ehci");
    b.enumerate();
    usbcore::log(&format!("[ ok ] EHCI: {} ports, {} device(s)", ports, b.devices.len()));
    Ok(b)
}

fn main() -> i32 {
    heap_init();
    let Some(dev) = drv::dev() else { return 1 };
    let mut rest = drv::Rest::new(&dev, 5, 250);
    let Some(base) = drv::map_bar(0) else { return 2 };
    let Some(mut dma) = Dma::new(DMA_PAGES) else { return 3 };
    let Some(mut boxes) = Boxes::register(&mut dma, sysabi::usb::KIND_EHCI) else { return 4 };
    // The controller's schedules and buffers are 32-bit.
    if dma.pa(dma.base()) + (DMA_PAGES as u64) * 4096 > 1 << 32 || boxes.blk_p + (sysabi::blk::BYTES as u64) > 1 << 32 {
        usbcore::log("[fail] EHCI: DMA memory above 4 GiB, which the controller cannot reach");
        return 5;
    }
    let mut b = match bring_up(base, dma) {
        Ok(b) => b,
        Err(_) => { usbcore::log("[fail] EHCI controller reset failed"); return 6; }
    };
    let mut seen = boxes.epochs();
    boxes.describe(&b.describe(), b.devices.len());
    boxes.set_sticks(&b.sticks());
    boxes.set_printers(b.printers());
    boxes.ready(seen);
    b.changed = false;
    let mut loops = 0u32;
    loop {
        if boxes.epoch_moved(&mut seen) {
            // After wake from sleep the controller lost its state: start over in the same memory.
            let mut dma = b.hc.dma;
            dma.reset();
            b = match bring_up(base, dma) {
                Ok(b) => { usbcore::log(&format!("[ ok ] resume: EHCI back, {} device(s)", b.devices.len())); b }
                Err(_) => { usbcore::log("[fail] resume: EHCI reset failed"); return 7; }
            };
            boxes.describe(&b.describe(), b.devices.len());
            boxes.set_sticks(&b.sticks());
            boxes.set_printers(b.printers());
            boxes.ready(seen);
            b.changed = false;
            rest.reset();
        }
        b.hc.ack();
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
        // Until the interrupt is seen to work, input is polled every tick; then the interrupt wakes the driver.
        if let Some((addr, chan)) = boxes.line() { b.connect(addr, chan); }
        let (moved, open) = b.print();
        rest.pass_within(device, work | moved, if open { usbbus::LINE_MS } else { u64::MAX });
    }
}
