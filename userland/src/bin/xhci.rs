//! xHCI (USB 3) host controller driver, running in ring 3.
//!
//! The kernel starts it for each xHCI controller from the signed copy built into its image. It gets only
//! that controller (its registers, configuration space and DMA memory, which the IOMMU confines it to).
//!
//! * Controller reset, scratchpad, DCBAA, command ring, event ring.
//! * Port reset and hot plug, Enable Slot, Address Device, endpoints and their recovery after an error.
//!
//! What is the same on every controller (descriptors, hubs, keyboards and mice, sticks) is `usbbus`; this file
//! gives it the transfers. Every address the controller sees is a device address of the driver's DMA memory.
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
use usbcore::{wait, Boxes, Dma};
use usbdesc::Endpoint;
entry!(main);
heap!(512 * 1024);

fn r64(a: u64) -> u64 { rd32(a) as u64 | (rd32(a + 4) as u64) << 32 }
fn w64(a: u64, v: u64) { wr32(a, v as u32); wr32(a + 4, (v >> 32) as u32); }

const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_DISABLE_SLOT: u32 = 10;
const TRB_ADDRESS: u32 = 11;
const TRB_CONFIG_EP: u32 = 12;
const TRB_EVALUATE: u32 = 13;
const TRB_RESET_EP: u32 = 14;
const TRB_STOP_EP: u32 = 15;
const TRB_SET_DEQ: u32 = 16;
const EV_TRANSFER: u32 = 32;
const EV_CMD: u32 = 33;
const EV_PORT: u32 = 34;
const RING: usize = 256;
/// Pages of DMA memory for rings, contexts and buffers.
const DMA_PAGES: usize = 384;

struct Ring { va: u64, pa: u64, idx: usize, cycle: u32 }
impl Ring {
    fn new(dma: &mut Dma) -> Option<Ring> { let va = dma.page(); (va != 0).then(|| Ring { va, pa: dma.pa(va), idx: 0, cycle: 1 }) }
    /// Queues one TRB (`p` already a device address); returns the TRB's device address.
    fn push(&mut self, p: u64, status: u32, ctrl: u32) -> u64 {
        let a = self.va + self.idx as u64 * 16;
        w64(a, p); wr32(a + 8, status); wr32(a + 12, ctrl | self.cycle);
        let at = self.pa + self.idx as u64 * 16;
        self.idx += 1;
        if self.idx == RING - 1 {
            let l = self.va + self.idx as u64 * 16;
            w64(l, self.pa); wr32(l + 8, 0); wr32(l + 12, TRB_LINK << 10 | 2 | self.cycle);
            self.idx = 0; self.cycle ^= 1;
        }
        at
    }
    /// Where the next TRB goes, with its cycle bit: the dequeue pointer of an endpoint with nothing to do.
    fn next(&self) -> u64 { self.pa + self.idx as u64 * 16 | self.cycle as u64 }
}

#[derive(Clone, Copy)]
struct Event { kind: u32, param: u64, code: u32, slot: u8, ep: u8, len: u32 }

/// An endpoint of a device: its context index, type, packet size and interval, and its transfer ring.
struct Ep { dci: u8, ty: u32, mps: u16, iv: u32, ring: Ring }

/// What the controller holds for one device. `Dev::addr` is its slot number.
struct Slot {
    id: u8, root: u8, route: u32, speed: Speed, tt: Option<(u8, u8)>,
    /// Ports and think time of a hub.
    hub: (u8, u8),
    /// Output (the controller's) and input (ours) context pages.
    out: u64, input: u64,
    eps: Vec<Ep>,
    inputs: Vec<Input>,
    slow: Vec<Slow>,
}

/// A bulk transfer nobody waits for: the context index of its endpoint, its TRB's device address, its length, and how it ended
/// (completion code, bytes missing).
struct Slow { dci: u8, at: u64, len: u32, done: Option<(u32, u32)> }

/// An interrupt pipe: its context index, the page its reports go to, their size, the reports asked for (TRB device
/// address, buffer) and those that came (completion code, bytes missing, buffer).
struct Input { dci: u8, page: u64, len: u32, asked: Vec<(u64, u64)>, done: Vec<(u32, u32, u64)> }

struct Xhci {
    op: u64, rt: u64, db: u64, csz: u64,
    dcbaa: u64, cmd: Ring, ev: u64, ev_idx: usize, ev_cycle: u32,
    ports: u32, slots: u32,
    devices: Vec<Slot>,
    /// Root ports the controller reported a change on.
    moved: Vec<u8>,
    dma: Dma,
}

/// The context index of an endpoint address.
fn dci(ep: u8) -> u8 { (ep & 0xF) * 2 + (ep >> 7) }

impl Xhci {
    fn init(base: u64, mut dma: Dma) -> Result<Xhci, Dma> {
        let caplen = rd32(base) & 0xFF;
        let version = (rd32(base) >> 16) as u16;
        let hcs1 = rd32(base + 4);
        let hcs2 = rd32(base + 8);
        let hcc1 = rd32(base + 0x10);
        let op = base + caplen as u64;
        let rt = base + (rd32(base + 0x18) & !0x1F) as u64;
        let db = base + (rd32(base + 0x14) & !3) as u64;
        // BIOS hand-off (USB Legacy Support capability).
        let mut x = ((hcc1 >> 16) as u64) << 2;
        let mut guard = 0;
        while x != 0 && guard < 64 {
            guard += 1;
            let cap = rd32(base + x);
            if cap & 0xFF == 1 {
                wr32(base + x, cap | 1 << 24);
                wait(100, || rd32(base + x) & (1 << 16) == 0);
                wr32(base + x + 4, rd32(base + x + 4) & 0xFFFF_0000 & !0xE000_0000);
            }
            let nx = (cap >> 8) & 0xFF;
            x = if nx == 0 { 0 } else { x + ((nx as u64) << 2) };
        }
        // Halt + reset.
        wr32(op, rd32(op) & !1);
        wait(100, || rd32(op + 4) & 1 == 1);
        wr32(op, rd32(op) | 2);
        if !wait(1000, || rd32(op) & 2 == 0 && rd32(op + 4) & (1 << 11) == 0) { return Err(dma); }
        let slots = (hcs1 & 0xFF).min(16);
        let ports = hcs1 >> 24;
        wr32(op + 0x38, slots);
        let dcbaa = dma.page();
        if dcbaa == 0 { return Err(dma); }
        let sp = ((hcs2 >> 27) & 0x1F) | ((hcs2 >> 21) & 0x1F) << 5;
        if sp > 0 {
            let arr = dma.page();
            if arr == 0 { return Err(dma); }
            for i in 0..(sp as u64).min(64) { let p = dma.page(); w64(arr + i * 8, dma.pa(p)); }
            w64(dcbaa, dma.pa(arr));
        }
        w64(op + 0x30, dma.pa(dcbaa));
        let Some(cmd) = Ring::new(&mut dma) else { return Err(dma) };
        w64(op + 0x18, cmd.pa | 1);
        let ev = dma.page();
        let erst = dma.page();
        if ev == 0 || erst == 0 { return Err(dma); }
        w64(erst, dma.pa(ev)); wr32(erst + 8, RING as u32);
        let ir = rt + 0x20;
        wr32(ir + 0x08, 1);
        w64(ir + 0x18, dma.pa(ev));
        w64(ir + 0x10, dma.pa(erst));
        wr32(ir, rd32(ir) | 1 | 2); // clear IP, interrupter enable (IE)
        wr32(op, rd32(op) | 1 | 4); // run, interrupts on (INTE): the kernel turns them into wake-ups
        if !wait(100, || rd32(op + 4) & 1 == 0) { return Err(dma); }
        let h = Xhci { op, rt, db, csz: if hcc1 & 4 != 0 { 64 } else { 32 }, dcbaa, cmd, ev, ev_idx: 0, ev_cycle: 1,
            ports, slots, devices: Vec::new(), moved: Vec::new(), dma };
        usbcore::log(&format!("[ ok ] usb: xHCI {}.{:x}: {} ports, {} slots, {}-byte contexts, {} scratchpad pages",
            version >> 8, version & 0xFF, ports, slots, h.csz, sp));
        Ok(h)
    }

    // ------------------------------------------------------------ events
    fn next_event(&mut self) -> Option<Event> {
        let a = self.ev + self.ev_idx as u64 * 16;
        let ctrl = rd32(a + 12);
        if ctrl & 1 != self.ev_cycle { return None; }
        let st = rd32(a + 8);
        let e = Event { kind: (ctrl >> 10) & 0x3F, param: r64(a), code: st >> 24, slot: (ctrl >> 24) as u8, ep: ((ctrl >> 16) & 0x1F) as u8, len: st & 0xFF_FFFF };
        self.ev_idx += 1;
        if self.ev_idx == RING { self.ev_idx = 0; self.ev_cycle ^= 1; }
        w64(self.rt + 0x20 + 0x18, self.dma.pa(self.ev + self.ev_idx as u64 * 16) | 8);
        Some(e)
    }

    /// Acknowledges the interrupt (IMAN.IP and USBSTS.EINT are write-1-to-clear) before a pass: an event after
    /// this raises a new one.
    fn ack(&self) {
        wr32(self.rt + 0x20, rd32(self.rt + 0x20) | 1);
        wr32(self.op + 4, 1 << 3);
    }

    /// Keeps an event nobody waited for: port changes and input reports. Any other is of a transfer given up.
    fn keep(&mut self, e: Event) {
        if e.kind == EV_PORT {
            let p = (e.param >> 24) as u8;
            if !self.moved.contains(&p) { self.moved.push(p); }
        }
        if e.kind != EV_TRANSFER { return; }
        let Some(d) = self.devices.iter_mut().find(|d| d.id == e.slot) else { return };
        if let Some(s) = d.slow.iter_mut().find(|s| s.dci == e.ep && s.at == e.param) { s.done = Some((e.code, e.len)); }
        let Some(p) = d.inputs.iter_mut().find(|p| p.dci == e.ep) else { return };
        let Some(q) = p.asked.iter().position(|q| q.0 == e.param) else { return };
        let (_, buf) = p.asked.remove(q);
        p.done.push((e.code, e.len, buf));
    }

    fn pump(&mut self) { while let Some(e) = self.next_event() { self.keep(e); } }

    /// Waits up to two seconds for the event `f` describes; less when the device at root port `root` (0: none)
    /// is pulled out.
    fn wait_for(&mut self, root: u8, f: impl Fn(&Event) -> bool) -> Option<Event> {
        let end = uptime_ms() + 2000;
        let mut n = 0u32;
        loop {
            if let Some(e) = self.next_event() {
                if f(&e) { return Some(e); }
                self.keep(e);
                if e.kind == EV_PORT && root != 0 && !self.connected(root) { return None; }
                continue;
            }
            n = n.wrapping_add(1);
            if n % 256 == 0 && uptime_ms() >= end { return None; }
            core::hint::spin_loop();
        }
    }

    fn command(&mut self, p: u64, status: u32, ctrl: u32) -> Option<Event> {
        let a = self.cmd.push(p, status, ctrl);
        wr32(self.db, 0);
        let e = self.wait_for(0, |e| e.kind == EV_CMD && e.param == a)?;
        if e.code != 1 { usbcore::log(&format!("[ ok ] usb: command type {} failed: completion code {}", (ctrl >> 10) & 0x3F, e.code)); return None; }
        Some(e)
    }

    // ------------------------------------------------------------ slots and endpoints
    fn at(&self, d: &Dev) -> Option<usize> { self.devices.iter().position(|s| s.id == d.addr) }
    fn portsc(&self, p: u8) -> u64 { self.op + 0x400 + (p as u64 - 1) * 0x10 }

    /// Fills the input context of slot `i`: the contexts of `drop` go, those of `add` (bit 0: the slot's own) come,
    /// each endpoint with nothing queued before the next TRB of its ring.
    fn write_input(&self, i: usize, drop: u32, add: u32) {
        let s = &self.devices[i];
        // SAFETY: `input` is a page of the driver's DMA memory; the controller reads it during a command only.
        unsafe { core::ptr::write_bytes(s.input as *mut u8, 0, 4096) };
        wr32(s.input, drop);
        wr32(s.input + 4, add);
        let sc = s.input + self.csz;
        let speed = match s.speed { Speed::Full => 1, Speed::Low => 2, Speed::High => 3, Speed::Super => 4, Speed::SuperPlus => 5u32 };
        let last = s.eps.iter().map(|e| e.dci as u32).max().unwrap_or(1);
        wr32(sc, s.route & 0xFFFFF | speed << 20 | ((s.hub.0 > 0) as u32) << 26 | last << 27);
        wr32(sc + 4, (s.root as u32) << 16 | (s.hub.0 as u32) << 24);
        if let Some((hub, port)) = s.tt { wr32(sc + 8, hub as u32 | (port as u32) << 8); }
        if s.hub.0 > 0 && s.speed == Speed::High { wr32(sc + 8, (s.hub.1 as u32) << 16); }
        for e in s.eps.iter().filter(|e| add & 1 << e.dci != 0) {
            let c = s.input + (e.dci as u64 + 1) * self.csz;
            wr32(c, e.iv << 16);
            wr32(c + 4, 3 << 1 | e.ty << 3 | (e.mps as u32) << 16);
            w64(c + 8, e.ring.next());
            wr32(c + 16, if e.dci == 1 { 8 } else { e.mps as u32 | if e.ty == 7 { (e.mps as u32) << 16 } else { 0 } });
        }
    }

    /// One of the commands that take slot `i`'s input context.
    fn input_command(&mut self, i: usize, ty: u32) -> bool {
        let (id, pa) = (self.devices[i].id, self.dma.pa(self.devices[i].input));
        self.command(pa, 0, ty << 10 | (id as u32) << 24).is_some()
    }

    /// Takes everything queued for endpoint `ep` of slot `i` back from the controller, after a transfer that failed
    /// or was given up: its memory can be used again, and the endpoint waits for the next TRB.
    fn abandon(&mut self, i: usize, ep: u8) {
        let s = &self.devices[i];
        let Some(next) = s.eps.iter().find(|e| e.dci == ep).map(|e| e.ring.next()) else { return };
        let who = (ep as u32) << 16 | (s.id as u32) << 24;
        match rd32(s.out + ep as u64 * self.csz) & 7 {
            0 => return, // not set up
            1 => { self.command(0, 0, TRB_STOP_EP << 10 | who); }
            2 => { self.command(0, 0, TRB_RESET_EP << 10 | who); }
            _ => {}
        }
        // A stop crosses with the endpoint halting by itself (xHCI 4.6.9).
        if rd32(self.devices[i].out + ep as u64 * self.csz) & 7 == 2 { self.command(0, 0, TRB_RESET_EP << 10 | who); }
        self.command(next, 0, TRB_SET_DEQ << 10 | who);
    }

    /// Asks input `k` of slot `i` for a report into the 64 bytes at `buf`. Every piece of its page is asked for: 64
    /// in flight, so input waits in the controller while the driver is not running (QEMU's keyboard keeps only 16
    /// events of its own).
    fn queue_int(&mut self, i: usize, k: usize, buf: u64) {
        let bp = self.dma.pa(buf);
        let s = &mut self.devices[i];
        let p = &mut s.inputs[k];
        let Some(e) = s.eps.iter_mut().find(|e| e.dci == p.dci) else { return };
        p.asked.push((e.ring.push(bp, p.len, TRB_NORMAL << 10 | 1 << 5 | 1 << 2), buf));
        wr32(self.db + s.id as u64 * 4, p.dci as u32);
    }

    /// The slot of `d` and which of its inputs `p` is.
    fn input(&self, d: &Dev, p: &Pipe) -> Option<(usize, usize)> {
        let i = self.at(d)?;
        Some((i, self.devices[i].inputs.iter().position(|x| x.dci == dci(p.ep))?))
    }
}

impl Hc for Xhci {
    const NUMBERS: bool = true;
    const SPLITS: bool = true;
    fn ports(&self) -> u8 { self.ports as u8 }
    fn dma(&mut self) -> &mut Dma { &mut self.dma }

    fn reset_port(&mut self, p: u8) -> Result<Speed, &'static str> {
        let pr = self.portsc(p);
        let sc = rd32(pr);
        if sc & 1 == 0 { return Err(""); }
        // Port reset (USB2 needs it; harmless on USB3). Don't write 1 to PED or W1C bits.
        let keep = sc & !(1 << 1) & !(0x7F << 17);
        wr32(pr, keep | 1 << 4 | 1 << 9);
        wait(500, || rd32(pr) & (1 << 21) != 0);
        let sc = rd32(pr);
        wr32(pr, (sc & !(1 << 1) & !(0x7F << 17)) | 0x7F << 17);
        if sc & 2 == 0 { return Err("device present but not enabled"); }
        usbcore::delay_ms(10); // reset recovery
        match (sc >> 10) & 0xF {
            1 => Ok(Speed::Full), 2 => Ok(Speed::Low), 3 => Ok(Speed::High), 4 => Ok(Speed::Super), 5 => Ok(Speed::SuperPlus),
            _ => Err("a speed this driver does not know"),
        }
    }

    fn connected(&mut self, p: u8) -> bool { rd32(self.portsc(p)) & 1 != 0 }

    fn port_events(&mut self) -> Vec<(u8, bool)> {
        self.pump();
        let mut v = Vec::new();
        for p in core::mem::take(&mut self.moved) {
            if p == 0 || p as u32 > self.ports { continue; }
            let pr = self.portsc(p);
            let sc = rd32(pr);
            // Acknowledge the change bits (write 1 to clear), keep power on.
            wr32(pr, (sc & !(1 << 1) & !(0x7F << 17)) | (sc & (0x7F << 17)));
            // Only a changed connection counts: the driver's own reset of a port is reported as well.
            if sc & 1 << 17 != 0 { v.push((p, sc & 1 != 0)); }
        }
        v
    }

    fn address(&mut self, d: &mut Dev, _a: u8) -> Result<(), &'static str> {
        let id = self.command(0, 0, TRB_ENABLE_SLOT << 10).ok_or("Enable Slot failed")?.slot;
        if id == 0 || id as u32 > self.slots || self.devices.iter().any(|s| s.id == id) { return Err("invalid slot"); }
        let (out, input, ring) = (self.dma.page(), self.dma.page(), Ring::new(&mut self.dma));
        d.addr = id;
        let eps = ring.map(|ring| Ep { dci: 1, ty: 4, mps: d.mps0, iv: 0, ring }).into_iter().collect();
        self.devices.push(Slot { id, root: d.root, route: d.route, speed: d.speed, tt: d.tt, hub: (0, 0), out, input, eps, inputs: Vec::new(), slow: Vec::new() });
        let i = self.devices.len() - 1;
        if out == 0 || input == 0 || self.devices[i].eps.is_empty() { return Err("out of DMA memory"); }
        w64(self.dcbaa + id as u64 * 8, self.dma.pa(out));
        self.write_input(i, 0, 0b11);
        if self.input_command(i, TRB_ADDRESS) { Ok(()) } else { Err("Address Device failed") }
    }

    fn ep0(&mut self, d: &Dev) -> bool {
        let Some(i) = self.at(d) else { return false };
        self.devices[i].eps[0].mps = d.mps0;
        self.write_input(i, 0, 0b10);
        self.input_command(i, TRB_EVALUATE)
    }

    fn open(&mut self, d: &Dev, eps: &[Endpoint]) -> Result<(), &'static str> {
        let i = self.at(d).ok_or("no slot")?;
        let mut add = 1u32;
        for e in eps {
            let n = dci(e.addr);
            if self.devices[i].eps.iter().any(|x| x.dci == n) { return Err("two endpoints with one address"); }
            let input = e.is_in() as u32 * 4;
            let iv = if !e.is_interrupt() { 0 } else if d.speed >= Speed::High { (e.interval.clamp(1, 16) - 1) as u32 }
                else { (e.interval.max(1) as u32 * 8).ilog2() };
            let ring = Ring::new(&mut self.dma).ok_or("out of DMA memory")?;
            self.devices[i].eps.push(Ep { dci: n, ty: if e.is_interrupt() { 3 } else { 2 } + input, mps: e.packet(d.speed), iv, ring });
            add |= 1 << n;
        }
        self.write_input(i, 0, add);
        if self.input_command(i, TRB_CONFIG_EP) { Ok(()) } else { Err("Configure Endpoint failed") }
    }

    fn hub(&mut self, d: &Dev, ports: u8, think: u8) {
        let Some(i) = self.at(d) else { return };
        self.devices[i].hub = (ports, think);
        self.write_input(i, 0, 1);
        self.input_command(i, TRB_CONFIG_EP);
    }

    fn closed(&mut self, d: &Dev) {
        let Some(i) = self.at(d) else { return };
        // Its memory goes back once the slot is disabled; if that fails the controller may still use it.
        let ok = self.command(0, 0, TRB_DISABLE_SLOT << 10 | (d.addr as u32) << 24).is_some();
        let s = self.devices.remove(i);
        if !ok { return; }
        w64(self.dcbaa + d.addr as u64 * 8, 0);
        for e in &s.eps { self.dma.give_back(e.ring.va); }
        for a in s.inputs.iter().map(|p| p.page).chain([s.out, s.input]) { self.dma.give_back(a); }
    }

    fn control(&mut self, d: &Dev, s: [u8; 8], buf: u64) -> Option<u32> {
        let i = self.at(d)?;
        let len = u16::from_le_bytes([s[6], s[7]]) as u32;
        let input = s[0] & 0x80 != 0;
        let dir = |on: bool| if on { 1 << 16 } else { 0 };
        let ring = &mut self.devices[i].eps.first_mut()?.ring;
        let first = ring.push(u64::from_le_bytes(s), 8, TRB_SETUP << 10 | 1 << 6 | if len == 0 { 0 } else if input { 3 } else { 2 } << 16);
        // A short answer is reported on its own (ISP), before the status stage.
        let data = if len > 0 { ring.push(buf, len, TRB_DATA << 10 | 1 << 2 | dir(input)) } else { first };
        let last = ring.push(0, 0, TRB_STATUS << 10 | 1 << 5 | dir(len == 0 || !input));
        let id = self.devices[i].id;
        wr32(self.db + id as u64 * 4, 1);
        let mut left = 0;
        loop {
            let e = self.wait_for(d.root, |e| e.kind == EV_TRANSFER && e.slot == id && [first, data, last].contains(&e.param));
            match e {
                Some(e) if e.param == data && e.code == 13 && len > 0 => left = e.len.min(len),
                Some(e) if e.param == last && matches!(e.code, 1 | 13) => return Some(len - left),
                _ => { self.abandon(i, 1); return None; }
            }
        }
    }

    fn bulk(&mut self, d: &mut Dev, ep: u8, buf: u64, len: u32) -> Result<u32, Fault> {
        let i = self.at(d).ok_or(Fault::Silent)?;
        let (id, n) = (d.addr, dci(ep));
        let ring = &mut self.devices[i].eps.iter_mut().find(|e| e.dci == n).ok_or(Fault::Silent)?.ring;
        let a = ring.push(buf, len, TRB_NORMAL << 10 | 1 << 5 | 1 << 2);
        wr32(self.db + id as u64 * 4, n as u32);
        match self.wait_for(d.root, |e| e.kind == EV_TRANSFER && e.slot == id && e.param == a) {
            Some(e) if matches!(e.code, 1 | 13) => Ok(len.saturating_sub(e.len)),
            e => { self.abandon(i, n); Err(if e.is_some_and(|e| e.code == 6) { Fault::Stall } else { Fault::Silent }) }
        }
    }

    fn begin(&mut self, d: &mut Dev, s: &mut Stream, buf: u64, len: u32) -> u32 {
        let n = dci(s.ep);
        let Some(i) = self.at(d) else { return 0 };
        let x = &mut self.devices[i];
        let Some(e) = x.eps.iter_mut().find(|e| e.dci == n) else { return 0 };
        let at = e.ring.push(buf, len, TRB_NORMAL << 10 | 1 << 5 | 1 << 2);
        x.slow.retain(|x| x.dci != n);
        x.slow.push(Slow { dci: n, at, len, done: None });
        wr32(self.db + x.id as u64 * 4, n as u32);
        len
    }

    fn begun(&mut self, d: &mut Dev, s: &mut Stream) -> Option<Result<u32, Fault>> {
        self.pump();
        let (i, n) = (self.at(d)?, dci(s.ep));
        let slow = &mut self.devices[i].slow;
        let k = slow.iter().position(|x| x.dci == n && x.done.is_some())?;
        let x = slow.remove(k);
        let (code, left) = x.done?;
        if matches!(code, 1 | 13) { return Some(Ok(x.len.saturating_sub(left))); }
        self.abandon(i, n);
        Some(Err(if code == 6 { Fault::Stall } else { Fault::Silent }))
    }

    fn give_up(&mut self, d: &mut Dev, s: &mut Stream) {
        let (Some(i), n) = (self.at(d), dci(s.ep)) else { return };
        let slow = &mut self.devices[i].slow;
        let Some(k) = slow.iter().position(|x| x.dci == n) else { return };
        slow.remove(k);
        self.abandon(i, n);
    }

    /// The endpoint is dropped and added again, which is what starts its data toggle (or sequence number) over.
    fn restart(&mut self, d: &mut Dev, ep: u8) {
        let Some(i) = self.at(d) else { return };
        let n = dci(ep);
        if n < 2 || !self.devices[i].eps.iter().any(|e| e.dci == n) { return; }
        self.write_input(i, 1 << n, 1 | 1 << n);
        self.input_command(i, TRB_CONFIG_EP);
    }

    fn int_start(&mut self, d: &mut Dev, p: &mut Pipe) -> bool {
        let Some(i) = self.at(d) else { return false };
        let page = self.dma.page();
        if page == 0 { return false; }
        self.devices[i].inputs.push(Input { dci: dci(p.ep), page, len: p.mps.min(64) as u32, asked: Vec::new(), done: Vec::new() });
        self.int_resume(d, p);
        true
    }

    fn int_resume(&mut self, d: &mut Dev, p: &mut Pipe) {
        let Some((i, k)) = self.input(d, p) else { return };
        let x = &mut self.devices[i].inputs[k];
        x.asked.clear();
        x.done.clear();
        let page = x.page;
        for n in 0..64 { self.queue_int(i, k, page + n * 64); }
    }

    fn int_poll(&mut self, d: &mut Dev, p: &mut Pipe) -> Option<Result<Report, Fault>> {
        self.pump();
        let (i, k) = self.input(d, p)?;
        let x = &mut self.devices[i].inputs[k];
        if x.done.is_empty() { return None; }
        let ((code, left, buf), len) = (x.done.remove(0), x.len);
        if !matches!(code, 1 | 13) {
            self.abandon(i, dci(p.ep));
            return Some(Err(if code == 6 { Fault::Stall } else { Fault::Silent }));
        }
        let r = Report::new(&usbcore::bytes(buf, len.saturating_sub(left).min(64) as usize));
        self.queue_int(i, k, buf);
        Some(Ok(r))
    }
}

fn bring_up(base: u64, dma: Dma) -> Result<Bus<Xhci>, Dma> {
    let mut b = Bus::new(Xhci::init(base, dma)?, "xhci");
    b.enumerate();
    Ok(b)
}

fn main() -> i32 {
    heap_init();
    let Some(dev) = drv::dev() else { return 1 };
    let mut rest = drv::Rest::new(&dev, 5, 250);
    let Some(base) = drv::map_bar(0) else { return 2 };
    let Some(mut dma) = Dma::new(DMA_PAGES) else { return 3 };
    let Some(mut boxes) = Boxes::register(&mut dma, sysabi::usb::KIND_XHCI) else { return 4 };
    let mut x = match bring_up(base, dma) {
        Ok(x) => x,
        Err(_) => { usbcore::log("[fail] xHCI controller reset failed"); return 5; }
    };
    let mut seen = boxes.epochs();
    let publish = |x: &mut Bus<Xhci>, boxes: &mut Boxes| {
        boxes.describe(&x.describe(), x.devices.len());
        boxes.set_sticks(&x.sticks());
        boxes.set_printers(x.printers());
        x.changed = false;
    };
    publish(&mut x, &mut boxes);
    boxes.ready(seen);
    let mut loops = 0u32;
    drv::pm_take();
    loop {
        let pm = drv::pm_check(|| {});
        if boxes.epoch_moved(&mut seen) || pm.is_some() {
            // After wake from sleep: the controller lost its state. Start over in the same memory.
            let mut dma = x.hc.dma;
            dma.reset();
            x = match bring_up(base, dma) {
                Ok(x) => { usbcore::log(&format!("[ ok ] resume: xHCI back, {} device(s)", x.devices.len())); x }
                Err(_) => { usbcore::log("[fail] resume: xHCI reset failed"); return 6; }
            };
            publish(&mut x, &mut boxes);
            boxes.ready(seen);
            rest.reset();
            if let Some(s) = pm { drv::pm_answer(s, true); }
        }
        x.hc.ack();
        let mut work = false;
        x.lights = boxes.lights();
        for r in x.poll() { boxes.report(&r); work = true; }
        if x.changed { publish(&mut x, &mut boxes); work = true; }
        let device = work;
        work |= boxes.serve_blk(&mut |id, op| match op { Some((lba, n, bp, write)) => x.rw(id, lba, n, bp, write), None => x.sync(id) });
        loops = loops.wrapping_add(1);
        if loops % 256 == 0 { boxes.heartbeat(); }
        // Until the interrupt is seen to work, input is polled every tick; then the interrupt wakes the driver.
        if let Some((addr, chan)) = boxes.line() { x.connect(addr, chan); }
        let (moved, open) = x.print();
        rest.pass_within(device, work | moved, if open { usbbus::LINE_MS } else { u64::MAX });
    }
}
