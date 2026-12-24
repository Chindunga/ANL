//! xHCI (USB 3) host controller driver, running in ring 3.
//!
//! The kernel starts it for each xHCI controller from the signed copy built into its image. It gets only
//! that controller (its registers, configuration space and DMA memory, which the IOMMU confines it to).
//!
//! * Controller reset, scratchpad, DCBAA, command ring, event ring.
//! * Port reset, Enable Slot, Address Device, descriptor reads, Set Configuration; hubs at any depth.
//! * HID boot-protocol keyboards and mice via interrupt-IN endpoints: reports go to the kernel through the
//!   `usb` mailbox's input ring.
//! * USB mass storage (Bulk-Only Transport + SCSI INQUIRY / READ CAPACITY / READ(10) / WRITE(10)), served
//!   to the kernel as `blk` disks; sticks that arrive or leave change the disk table.
//!
//! Polled (no MSI). Every address the controller sees is a device address of the driver's DMA memory.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::drv::{self, rd32, wr32};
use aurora_userland::*;
#[path = "../usbdesc.rs"]
mod usbdesc;
#[path = "../usbcore.rs"]
mod usbcore;
#[path = "../uvc.rs"]
mod uvc;
use usbcore::{class_name, wait, Boxes, Dma, Role, Stick};
use usbdesc::Config;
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
const EV_TRANSFER: u32 = 32;
const EV_CMD: u32 = 33;
const EV_PORT: u32 = 34;
const RING: usize = 256;
/// Pages of DMA memory for rings, contexts and buffers.
const DMA_PAGES: usize = 384;

struct Ring { va: u64, pa: u64, idx: usize, cycle: u32 }
impl Ring {
    fn new(dma: &mut Dma) -> Ring { let va = dma.page(); Ring { va, pa: dma.pa(va), idx: 0, cycle: 1 } }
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
}

#[derive(Clone, Copy)]
struct Event { kind: u32, param: u64, code: u32, slot: u8, ep: u8, len: u32 }

struct UsbDev {
    slot: u8, port: u8, speed: u8, route: u32, path: String,
    vendor: u16, product: u16, class: u8,
    maker: String, name: String, role: Role, iface: String,
    rings: Vec<(u8, Ring)>,
    out: u64, input: u64,
    int_ep: u8, int_buf: u64, int_len: u16, int_q: Vec<(u64, u64)>, // (TRB device address, buffer CPU address)
    bulk_in: u8, bulk_out: u8,
    capacity: Option<(u64, u32)>, scsi: String, sector0: Option<[u8; 2]>,
    /// Command block wrapper and status page for mass storage.
    cbw: u64,
}

struct Xhci {
    op: u64, rt: u64, db: u64, csz: u64,
    dcbaa: u64, cmd: Ring, ev: u64, ev_idx: usize, ev_cycle: u32,
    ports: u32, slots: u32,
    devices: Vec<UsbDev>,
    backlog: Vec<Event>,
    tag: u32,
    dma: Dma,
    /// The device list changed (hot plug).
    changed: bool,
}

fn speed_name(s: u8) -> &'static str { match s { 1 => "full speed (12 Mb/s)", 2 => "low speed (1.5 Mb/s)", 3 => "high speed (480 Mb/s)", 4 => "SuperSpeed (5 Gb/s)", 5 => "SuperSpeed+ (10 Gb/s)", _ => "unknown speed" } }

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
        let sp = ((hcs2 >> 27) & 0x1F) | ((hcs2 >> 21) & 0x1F) << 5;
        if sp > 0 {
            let arr = dma.page();
            for i in 0..(sp as u64).min(64) { let p = dma.page(); w64(arr + i * 8, dma.pa(p)); }
            w64(dcbaa, dma.pa(arr));
        }
        w64(op + 0x30, dma.pa(dcbaa));
        let cmd = Ring::new(&mut dma);
        w64(op + 0x18, cmd.pa | 1);
        let ev = dma.page();
        let erst = dma.page();
        w64(erst, dma.pa(ev)); wr32(erst + 8, RING as u32);
        let ir = rt + 0x20;
        wr32(ir + 0x08, 1);
        w64(ir + 0x18, dma.pa(ev));
        w64(ir + 0x10, dma.pa(erst));
        wr32(ir, rd32(ir) | 1 | 2); // clear IP, interrupter enable (IE)
        wr32(op, rd32(op) | 1 | 4); // run, interrupts on (INTE): the kernel turns them into wake-ups
        if !wait(100, || rd32(op + 4) & 1 == 0) { return Err(dma); }
        let h = Xhci { op, rt, db, csz: if hcc1 & 4 != 0 { 64 } else { 32 }, dcbaa, cmd, ev, ev_idx: 0, ev_cycle: 1,
            ports, slots, devices: Vec::new(), backlog: Vec::new(), tag: 1, dma, changed: true };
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

    fn wait_for(&mut self, f: impl Fn(&Event) -> bool) -> Option<Event> {
        let end = uptime_ms() + 2000;
        let mut n = 0u32;
        loop {
            if let Some(e) = self.next_event() {
                if f(&e) { return Some(e); }
                self.backlog.push(e);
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
        let e = self.wait_for(|e| e.kind == EV_CMD && e.param == a)?;
        if e.code != 1 { usbcore::log(&format!("[ ok ] usb: command type {} failed: completion code {}", (ctrl >> 10) & 0x3F, e.code)); return None; }
        Some(e)
    }

    // ------------------------------------------------------------ control transfers
    /// `buf` is a CPU address in the DMA block (or 0 with `len` 0).
    fn control(&mut self, di: usize, req_type: u8, req: u8, value: u16, index: u16, len: u16, buf: u64) -> Option<u32> {
        let slot = self.devices[di].slot;
        let setup = req_type as u64 | (req as u64) << 8 | (value as u64) << 16 | (index as u64) << 32 | (len as u64) << 48;
        let input = req_type & 0x80 != 0;
        let trt = if len == 0 { 0 } else if input { 3 } else { 2 };
        let bp = self.dma.pa(buf);
        let ring = &mut self.devices[di].rings.iter_mut().find(|r| r.0 == 1)?.1;
        ring.push(setup, 8, TRB_SETUP << 10 | 1 << 6 | trt << 16);
        if len > 0 { ring.push(bp, len as u32, TRB_DATA << 10 | if input { 1 << 16 } else { 0 }); }
        let last = ring.push(0, 0, TRB_STATUS << 10 | 1 << 5 | if len == 0 || !input { 1 << 16 } else { 0 });
        wr32(self.db + slot as u64 * 4, 1);
        let e = self.wait_for(|e| e.kind == EV_TRANSFER && e.slot == slot && e.param == last)?;
        if e.code != 1 && e.code != 13 { return None; }
        Some(len as u32)
    }

    fn string(&mut self, di: usize, idx: u8, buf: u64) -> String {
        if idx == 0 { return String::new(); }
        if self.control(di, 0x80, 6, 0x0300 | idx as u16, 0x0409, 255, buf).is_none() { return String::new(); }
        usbdesc::string(&usbcore::bytes(buf, 255))
    }

    fn ctx(&self, input: u64, dci: u64) -> u64 { input + (dci + 1) * self.csz }

    // ------------------------------------------------------------ enumeration
    fn enumerate(&mut self) { for p in 1..=self.ports { self.plug(p); } }

    /// Resets root port `p` and attaches whatever is connected (and, for a hub, what is behind it).
    fn plug(&mut self, p: u32) {
        let pr = self.op + 0x400 + (p as u64 - 1) * 0x10;
        let sc = rd32(pr);
        if sc & 1 == 0 { return; }
        // Port reset (USB2 needs it; harmless on USB3). Don't write 1 to PED or W1C bits.
        let keep = sc & !(1 << 1) & !(0x7F << 17);
        wr32(pr, keep | 1 << 4 | 1 << 9);
        wait(500, || rd32(pr) & (1 << 21) != 0);
        let sc = rd32(pr);
        wr32(pr, (sc & !(1 << 1) & !(0x7F << 17)) | 0x7F << 17);
        if sc & 2 == 0 { usbcore::log(&format!("[ ok ] usb: port {}: device present but not enabled", p)); return; }
        let speed = ((sc >> 10) & 0xF) as u8;
        match self.attach(p as u8, 0, speed, format!("{}", p)) {
            Ok(di) => self.hub(di, 1),
            Err(why) => usbcore::log(&format!("[ ok ] usb: port {}: {}", p, why)),
        }
    }

    /// Root port status changes (hot plug): attaches new devices and drops unplugged ones.
    fn port_changes(&mut self, ports: Vec<u8>) {
        for p in ports {
            if p == 0 || p as u32 > self.ports { continue; }
            let pr = self.op + 0x400 + (p as u64 - 1) * 0x10;
            let sc = rd32(pr);
            // Acknowledge the change bits (write 1 to clear), keep power on.
            wr32(pr, (sc & !(1 << 1) & !(0x7F << 17)) | (sc & (0x7F << 17)));
            let present = sc & 1 != 0;
            let known = self.devices.iter().any(|d| d.port == p);
            if present && !known {
                self.plug(p as u32);
                usbcore::log(&format!("[ ok ] usb: hot plug: device connected on port {}", p));
                self.changed = true;
            } else if !present && known {
                let gone: Vec<u8> = self.devices.iter().filter(|d| d.port == p).map(|d| d.slot).collect();
                for slot in gone {
                    let _ = self.command(0, 0, TRB_DISABLE_SLOT << 10 | (slot as u32) << 24);
                    w64(self.dcbaa + slot as u64 * 8, 0);
                    if let Some(i) = self.devices.iter().position(|d| d.slot == slot) {
                        let d = self.devices.remove(i);
                        // Its memory goes back once the slot is disabled.
                        for (_, r) in &d.rings { self.dma.give_back(r.va); }
                        for a in [d.out, d.input, d.int_buf, d.cbw] { self.dma.give_back(a); }
                    }
                }
                usbcore::log(&format!("[ ok ] usb: hot plug: device removed from port {}", p));
                self.changed = true;
            }
        }
    }

    /// If device `di` is a hub, powers and resets its ports and attaches what is behind them, addressing each
    /// child by its route string.
    fn hub(&mut self, di: usize, depth: u32) {
        if !self.devices[di].iface.starts_with("Hub") || depth > 5 { return; }
        let (port, route, path) = (self.devices[di].port, self.devices[di].route, self.devices[di].path.clone());
        let buf = self.dma.page();
        let mut found = Vec::new();
        let mut n = 0u8;
        if self.control(di, 0xA0, 6, 0x2900, 0, 8, buf).is_none() {
            usbcore::log(&format!("[ ok ] usb: hub {}: GET_DESCRIPTOR(hub) failed", path));
        } else {
            let (ports, power_ms) = usbdesc::hub(&usbcore::bytes(buf, 8)).unwrap_or((0, 20));
            n = ports;
            for p in 1..=n { self.control(di, 0x23, 3, 8, p as u16, 0, 0); } // SET_FEATURE PORT_POWER
            usbcore::delay_ms(power_ms);
            for p in 1..=n {
                if self.control(di, 0xA3, 0, 0, p as u16, 4, buf).is_none() { continue; }
                let st = u32::from_le_bytes(usbcore::bytes(buf, 4).try_into().unwrap_or([0; 4]));
                if st & 1 == 0 { continue; }
                self.control(di, 0x23, 1, 16, p as u16, 0, 0); // CLEAR C_PORT_CONNECTION
                self.control(di, 0x23, 3, 4, p as u16, 0, 0); // SET_FEATURE PORT_RESET
                let mut st = 0;
                for _ in 0..20 {
                    usbcore::delay_ms(10);
                    if self.control(di, 0xA3, 0, 0, p as u16, 4, buf).is_none() { break; }
                    st = u32::from_le_bytes(usbcore::bytes(buf, 4).try_into().unwrap_or([0; 4]));
                    if st & (1 << 20) != 0 { break; }
                }
                self.control(di, 0x23, 1, 20, p as u16, 0, 0); // CLEAR C_PORT_RESET
                usbcore::delay_ms(10);
                if st & 2 == 0 { usbcore::log(&format!("[ ok ] usb: hub {}: hub port {}: device did not enable after reset", path, p)); continue; }
                let speed = if st & (1 << 9) != 0 { 2 } else if st & (1 << 10) != 0 { 3 } else { 1 };
                found.push((p, speed));
            }
        }
        self.dma.give_back(buf);
        self.devices[di].iface = format!("Hub, {} ports", n);
        for (hp, speed) in found {
            let r = route | ((hp.min(15) as u32) << (4 * (depth - 1)));
            let child = format!("{}.{}", path, hp);
            match self.attach(port, r, speed, child.clone()) {
                Ok(ci) => self.hub(ci, depth + 1),
                Err(why) => usbcore::log(&format!("[ ok ] usb: port {}: {}", child, why)),
            }
        }
    }

    fn attach(&mut self, port: u8, route: u32, speed: u8, path: String) -> Result<usize, &'static str> {
        let e = self.command(0, 0, TRB_ENABLE_SLOT << 10).ok_or("Enable Slot failed")?;
        let slot = e.slot;
        if slot == 0 || slot as u32 > self.slots { return Err("invalid slot"); }
        let out = self.dma.page();
        let input = self.dma.page();
        let cbw = self.dma.page();
        if out == 0 || input == 0 || cbw == 0 { return Err("out of DMA memory"); }
        w64(self.dcbaa + slot as u64 * 8, self.dma.pa(out));
        let ep0 = Ring::new(&mut self.dma);
        let mps: u32 = match speed { 4 | 5 => 512, 3 => 64, _ => 8 };
        wr32(input + 4, 0b11); // add slot + EP0
        let sc = input + self.csz;
        wr32(sc, route & 0xFFFFF | (speed as u32) << 20 | 1 << 27);
        wr32(sc + 4, (port as u32) << 16);
        let e0 = self.ctx(input, 1);
        wr32(e0 + 4, 3 << 1 | 4 << 3 | mps << 16);
        w64(e0 + 8, ep0.pa | 1);
        wr32(e0 + 16, 8);
        self.command(self.dma.pa(input), 0, TRB_ADDRESS << 10 | (slot as u32) << 24).ok_or("Address Device failed")?;
        self.devices.push(UsbDev { slot, port, speed, route, path, vendor: 0, product: 0, class: 0, maker: String::new(), name: String::new(),
            role: Role::Other, iface: String::new(), rings: alloc::vec![(1, ep0)], out, input, int_ep: 0, int_buf: 0, int_len: 0, int_q: Vec::new(),
            bulk_in: 0, bulk_out: 0, capacity: None, scsi: String::new(), sector0: None, cbw });
        let di = self.devices.len() - 1;
        let buf = self.dma.page();
        let r = self.configure(di, input, speed, buf);
        self.dma.give_back(buf);
        r?;
        let dev = &self.devices[di];
        usbcore::log(&format!("[ ok ] usb: port {} slot {}: {:04x}:{:04x} {} {} - {}, {}", dev.path, slot, dev.vendor, dev.product,
            dev.maker, dev.name, dev.iface, speed_name(speed)));
        Ok(di)
    }

    fn configure(&mut self, di: usize, input: u64, speed: u8, buf: u64) -> Result<(), &'static str> {
        self.control(di, 0x80, 6, 0x0100, 0, 18, buf).ok_or("device descriptor failed")?;
        let d = usbdesc::Device::parse(&usbcore::bytes(buf, 18));
        {
            let dev = &mut self.devices[di];
            dev.class = d.class;
            dev.vendor = d.vendor;
            dev.product = d.product;
        }
        let s = self.string(di, d.maker, buf); self.devices[di].maker = s;
        let s = self.string(di, d.name, buf); self.devices[di].name = s;
        // Configuration descriptor.
        self.control(di, 0x80, 6, 0x0200, 0, 9, buf).ok_or("config descriptor failed")?;
        let total = u16::from_le_bytes([usbcore::bytes(buf + 2, 1)[0], usbcore::bytes(buf + 3, 1)[0]]).min(4096);
        if total < 9 { return Err("invalid configuration length"); }
        // A short USB transfer must not reuse bytes from a previous descriptor.
        unsafe { core::ptr::write_bytes(buf as *mut u8, 0, total as usize); }
        self.control(di, 0x80, 6, 0x0200, 0, total, buf).ok_or("config descriptor failed")?;
        let c = usbcore::bytes(buf, total as usize);
        let cfg = Config::parse(&c).ok_or("invalid configuration descriptor")?;
        let (modem, config_value, cls, sub, proto, ifnum) = (cfg.modem, cfg.value, cfg.class, cfg.sub, cfg.proto, cfg.ifnum);
        self.control(di, 0x00, 9, config_value as u16, 0, 0, 0).ok_or("Set Configuration failed")?;
        // devd chooses while it runs (checked by the kernel against the class); at boot the driver's own match.
        let (path, vendor, product) = (self.devices[di].path.clone(), self.devices[di].vendor, self.devices[di].product);
        let role = usbcore::choose(&path, vendor, product, cls, sub, proto);
        self.devices[di].role = role;
        let label = class_name(cls, sub, proto);
        self.devices[di].iface = if modem { format!("{} / CDC MBIM modem (detected only)", label) }
            else if let Some(cam) = uvc::summary(&c) { cam } else { label.into() };
        match role {
            Role::Keyboard | Role::Mouse => {
                self.control(di, 0x21, 0x0B, 0, ifnum as u16, 0, 0); // SET_PROTOCOL boot
                self.control(di, 0x21, 0x0A, 0, ifnum as u16, 0, 0); // SET_IDLE
                if let Some(usbdesc::Endpoint { addr, mps: mp, interval: iv, .. }) = cfg.interrupt_in() {
                    let dci = (addr & 0xF) * 2 + 1;
                    self.configure_ep(di, input, dci, 7, mp, iv, speed)?;
                    let page = self.dma.page();
                    let dev = &mut self.devices[di];
                    dev.int_ep = dci; dev.int_buf = page; dev.int_len = mp.min(8);
                    // 64 reports in flight (the whole page) so input waits in the controller while the driver is not
                    // running; QEMU's keyboard keeps only 16 events of its own, then drops keys.
                    for k in 0..64u64 { self.queue_int(di, page + k * 64); }
                }
            }
            Role::Storage => {
                if let (Some(bi), Some(bo)) = (cfg.bulk_in(), cfg.bulk_out()) {
                    let (din, dout) = ((bi.addr & 0xF) * 2 + 1, (bo.addr & 0xF) * 2);
                    self.setup_ep_ctx(di, input, &[(din, 6, bi.mps, 0), (dout, 2, bo.mps, 0)])?;
                    self.devices[di].bulk_in = din; self.devices[di].bulk_out = dout;
                    self.storage_probe(di, buf);
                }
            }
            Role::Printer => {
                // The bulk pipes a print job would use are set up; there is no print path behind them yet.
                if let Some(bo) = cfg.bulk_out() {
                    let dout = (bo.addr & 0xF) * 2;
                    self.setup_ep_ctx(di, input, &[(dout, 2, bo.mps, 0)])?;
                    self.devices[di].bulk_out = dout;
                    self.devices[di].iface = format!("{} (usb-printer: bulk out ready; no print path yet)", self.devices[di].iface);
                }
            }
            Role::Other => {}
        }
        Ok(())
    }

    fn configure_ep(&mut self, di: usize, input: u64, dci: u8, ty: u32, mp: u16, interval: u8, speed: u8) -> Result<(), &'static str> {
        let iv = match speed { 3 | 4 | 5 => (interval.max(1) - 1) as u32, _ => { let mut f = (interval.max(1) as u32) * 8; let mut e = 0; while f > 1 { f >>= 1; e += 1; } e } };
        self.setup_ep_ctx(di, input, &[(dci, ty, mp, iv)])
    }

    fn setup_ep_ctx(&mut self, di: usize, input: u64, eps: &[(u8, u32, u16, u32)]) -> Result<(), &'static str> {
        unsafe { core::ptr::write_bytes(input as *mut u8, 0, 4096) };
        let mut add = 1u32;
        let mut maxdci = 1u32;
        let dev_speed = self.devices[di].speed as u32;
        let port = self.devices[di].port as u32;
        let route = self.devices[di].route;
        for &(dci, ty, mp, iv) in eps {
            if dci > 31 { return Err("invalid endpoint"); }
            add |= 1 << dci;
            maxdci = maxdci.max(dci as u32);
            let ring = Ring::new(&mut self.dma);
            let e = self.ctx(input, dci as u64);
            wr32(e, iv << 16);
            wr32(e + 4, 3 << 1 | ty << 3 | (mp as u32) << 16);
            w64(e + 8, ring.pa | 1);
            wr32(e + 16, mp as u32 | (mp as u32) << 16);
            self.devices[di].rings.push((dci, ring));
        }
        wr32(input + 4, add);
        let sc = input + self.csz;
        wr32(sc, route & 0xFFFFF | dev_speed << 20 | maxdci << 27);
        wr32(sc + 4, port << 16);
        let slot = self.devices[di].slot;
        self.command(self.dma.pa(input), 0, TRB_CONFIG_EP << 10 | (slot as u32) << 24).ok_or("Configure Endpoint failed")?;
        Ok(())
    }

    fn queue_int(&mut self, di: usize, buf: u64) {
        let bp = self.dma.pa(buf);
        let d = &mut self.devices[di];
        let (dci, len, slot) = (d.int_ep, d.int_len, d.slot);
        if let Some(r) = d.rings.iter_mut().find(|r| r.0 == dci) {
            let a = r.1.push(bp, len as u32, TRB_NORMAL << 10 | 1 << 5 | 1 << 2);
            d.int_q.push((a, buf));
            wr32(self.db + slot as u64 * 4, dci as u32);
        }
    }

    // ------------------------------------------------------------ mass storage
    /// One bulk transfer of `len` bytes at device address `bp`.
    fn bulk(&mut self, di: usize, dci: u8, bp: u64, len: u32) -> Option<u32> {
        let slot = self.devices[di].slot;
        let r = &mut self.devices[di].rings.iter_mut().find(|r| r.0 == dci)?.1;
        let a = r.push(bp, len, TRB_NORMAL << 10 | 1 << 5 | 1 << 2);
        wr32(self.db + slot as u64 * 4, dci as u32);
        let e = self.wait_for(|e| e.kind == EV_TRANSFER && e.slot == slot && e.param == a)?;
        if e.code != 1 && e.code != 13 { return None; }
        Some(len.saturating_sub(e.len))
    }

    /// One SCSI command; data moves to or from device address `bp`.
    fn scsi(&mut self, di: usize, cb: &[u8], data_len: u32, bp: u64, out: bool) -> Option<u32> {
        let (bi, bo, cbw) = (self.devices[di].bulk_in, self.devices[di].bulk_out, self.devices[di].cbw);
        self.tag = self.tag.wrapping_add(1);
        unsafe {
            let p = cbw as *mut u8;
            core::ptr::write_bytes(p, 0, 31);
            core::ptr::write_unaligned(p as *mut u32, 0x4342_5355);
            core::ptr::write_unaligned(p.add(4) as *mut u32, self.tag);
            core::ptr::write_unaligned(p.add(8) as *mut u32, data_len);
            *p.add(12) = if out { 0x00 } else { 0x80 }; *p.add(13) = 0; *p.add(14) = cb.len().min(16) as u8;
            for (i, b) in cb.iter().take(16).enumerate() { *p.add(15 + i) = *b; }
        }
        let cp = self.dma.pa(cbw);
        self.bulk(di, bo, cp, 31)?;
        let got = if data_len > 0 { self.bulk(di, if out { bo } else { bi }, bp, data_len)? } else { 0 };
        self.bulk(di, bi, cp + 512, 13)?;
        let status = unsafe { *((cbw + 512 + 12) as *const u8) };
        if status != 0 { return None; }
        Some(got)
    }

    fn storage_probe(&mut self, di: usize, buf: u64) {
        let bp = self.dma.pa(buf);
        if self.scsi(di, &[0x12, 0, 0, 0, 36, 0], 36, bp, false).is_some() {
            let b = usbcore::bytes(buf, 36);
            self.devices[di].scsi = format!("{} {}", usbcore::ascii(&b[8..16]), usbcore::ascii(&b[16..32]));
        }
        // A freshly plugged stick answers its first media command with CHECK CONDITION (unit attention);
        // read the sense data and retry.
        for _ in 0..4 {
            if self.scsi(di, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, bp, false).is_some() {
                let b = usbcore::bytes(buf, 8);
                let last = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64;
                let bs = u32::from_be_bytes([b[4], b[5], b[6], b[7]]);
                self.devices[di].capacity = Some((last + 1, bs));
                break;
            }
            let _ = self.scsi(di, &[0x03, 0, 0, 0, 18, 0], 18, bp, false);
            let _ = self.scsi(di, &[0x00, 0, 0, 0, 0, 0], 0, bp, false);
        }
        if self.devices[di].capacity.is_none() { usbcore::log(&format!("[ ok ] usb: slot {}: READ CAPACITY failed", self.devices[di].slot)); }
        if self.scsi(di, &[0x28, 0, 0, 0, 0, 0, 0, 0, 1, 0], 512, bp, false).is_some() {
            let b = usbcore::bytes(buf, 512);
            self.devices[di].sector0 = Some([b[510], b[511]]);
        }
    }

    /// SCSI READ(10)/WRITE(10) of `n` sectors at device address `bp`.
    fn rw(&mut self, slot: u8, lba: u32, n: u16, bp: u64, write: bool) -> bool {
        let Some(di) = self.devices.iter().position(|d| d.slot == slot && d.role == Role::Storage) else { return false };
        self.scsi(di, &usbcore::rw10(lba, n, write), n as u32 * 512, bp, write).is_some()
    }

    fn sync(&mut self, slot: u8) -> bool {
        let Some(di) = self.devices.iter().position(|d| d.slot == slot && d.role == Role::Storage) else { return false };
        self.scsi(di, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, false).is_some()
    }

    // ------------------------------------------------------------ HID polling
    /// Drains events; returns HID reports as (role, report bytes).
    fn poll(&mut self) -> Vec<(Role, [u8; 8])> {
        // Acknowledge first (IMAN.IP and USBSTS.EINT are write-1-to-clear): an event after this raises a new one.
        wr32(self.rt + 0x20, rd32(self.rt + 0x20) | 1);
        wr32(self.op + 4, 1 << 3);
        let mut evs = core::mem::take(&mut self.backlog);
        while let Some(e) = self.next_event() { evs.push(e); }
        let mut out = Vec::new();
        let mut ports: Vec<u8> = Vec::new();
        for e in evs {
            if e.kind == EV_PORT { let p = (e.param >> 24) as u8; if !ports.contains(&p) { ports.push(p); } continue; }
            if e.kind != EV_TRANSFER { continue; }
            let Some(di) = self.devices.iter().position(|d| d.slot == e.slot && d.int_ep == e.ep && d.int_ep != 0) else { continue };
            let Some(qi) = self.devices[di].int_q.iter().position(|q| q.0 == e.param) else { continue };
            let (_, buf) = self.devices[di].int_q.remove(qi);
            if e.code == 1 || e.code == 13 {
                let d = &self.devices[di];
                let mut r = [0u8; 8];
                unsafe { core::ptr::copy_nonoverlapping(buf as *const u8, r.as_mut_ptr(), d.int_len as usize) };
                out.push((d.role, r));
            }
            self.queue_int(di, buf);
        }
        if !ports.is_empty() { self.port_changes(ports); }
        out
    }

    fn describe(&self) -> Vec<String> {
        let mut v = Vec::new();
        for d in &self.devices {
            v.push(format!("{:04x}:{:04x}  port {}  {}  {}", d.vendor, d.product, d.path, speed_name(d.speed), d.iface));
            let n = format!("{} {}", d.maker, d.name);
            if !n.trim().is_empty() { v.push(format!("            {}", n.trim())); }
            if let Some((blocks, bs)) = d.capacity {
                v.push(format!("            {}  {} x {} B = {} MiB{}", d.scsi, blocks, bs, blocks * bs as u64 / (1 << 20),
                    match d.sector0 { Some([0x55, 0xAA]) => ", MBR", _ => "" }));
            }
        }
        v
    }

    fn sticks(&self) -> Vec<Stick> {
        self.devices.iter().filter(|d| d.role == Role::Storage).filter_map(|d| match d.capacity {
            Some((b, 512)) => Some(Stick { id: d.slot, sectors: b, model: String::from(format!("{} {}", d.maker, d.name).trim()), serial: String::new() }),
            Some((_, bs)) => { usbcore::log(&format!("[info] usb: slot {} has {}-byte blocks (only 512 is supported)", d.slot, bs)); None }
            None => None,
        }).collect()
    }
}

fn bring_up(base: u64, dma: Dma) -> Result<Xhci, Dma> {
    let mut x = Xhci::init(base, dma)?;
    x.enumerate();
    Ok(x)
}

fn main() -> i32 {
    heap_init();
    let Some(dev) = drv::dev() else { return 1 };
    let mut rest = drv::Rest::new(&dev, 5, 100);
    let Some(base) = drv::map_bar(0) else { return 2 };
    let Some(mut dma) = Dma::new(DMA_PAGES) else { return 3 };
    let Some(mut boxes) = Boxes::register(&mut dma, sysabi::usb::KIND_XHCI) else { return 4 };
    let mut x = match bring_up(base, dma) {
        Ok(x) => x,
        Err(_) => { usbcore::log("[fail] xHCI controller reset failed"); return 5; }
    };
    let mut seen = boxes.epochs();
    let publish = |x: &mut Xhci, boxes: &mut Boxes| {
        boxes.describe(&x.describe(), x.devices.len());
        boxes.set_sticks(&x.sticks());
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
            let Xhci { mut dma, .. } = x;
            dma.reset();
            x = match bring_up(base, dma) {
                Ok(x) => { usbcore::log(&format!("[ ok ] resume: xHCI back, {} device(s)", x.devices.len())); x }
                Err(_) => { usbcore::log("[fail] resume: xHCI reset failed"); return 6; }
            };
            x.changed = true;
            publish(&mut x, &mut boxes);
            boxes.ready(seen);
            rest.reset();
            if let Some(s) = pm { drv::pm_answer(s, true); }
        }
        let mut work = false;
        for (role, r) in x.poll() { boxes.report(role, &r); work = true; }
        if x.changed { publish(&mut x, &mut boxes); work = true; }
        let device = work;
        work |= boxes.serve_blk(&mut |id, op| match op { Some((lba, n, bp, write)) => x.rw(id, lba, n, bp, write), None => x.sync(id) });
        loops = loops.wrapping_add(1);
        if loops % 256 == 0 { boxes.heartbeat(); }
        // Until the interrupt is seen to work, input is polled every tick; then the interrupt wakes the driver.
        rest.pass(device, work);
    }
}
