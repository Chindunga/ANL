//! xHCI (USB 3) host controller driver.
//! * Controller reset, scratchpad, DCBAA, command ring, event ring.
//! * Port reset, Enable Slot, Address Device, descriptor reads, Set Config.
//! * HID boot-protocol keyboards and mice via interrupt-IN endpoints.
//! * USB mass storage (Bulk-Only Transport + SCSI INQUIRY / READ CAPACITY / READ(10)).
//! Everything is polled from the kernel event loop (no MSI).
use super::mmio::{r32, r64, w32, w64, wait};
use crate::paging::frame;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_ADDRESS: u32 = 11;
const TRB_CONFIG_EP: u32 = 12;
const TRB_DISABLE_SLOT: u32 = 10;
const EV_PORT: u32 = 34;
const EV_TRANSFER: u32 = 32;
const EV_CMD: u32 = 33;
const RING: usize = 256;

struct Ring { base: u64, idx: usize, cycle: u32 }
impl Ring {
    fn new() -> Ring { Ring { base: frame(), idx: 0, cycle: 1 } }
    fn push(&mut self, p: u64, status: u32, ctrl: u32) -> u64 {
        let a = self.base + self.idx as u64 * 16;
        w64(a, p); w32(a + 8, status); w32(a + 12, ctrl | self.cycle);
        self.idx += 1;
        if self.idx == RING - 1 {
            let l = self.base + self.idx as u64 * 16;
            w64(l, self.base); w32(l + 8, 0); w32(l + 12, TRB_LINK << 10 | 2 | self.cycle);
            self.idx = 0; self.cycle ^= 1;
        }
        a
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Event { pub kind: u32, pub param: u64, pub code: u32, pub slot: u8, pub ep: u8, pub len: u32 }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role { Keyboard, Mouse, Storage, Other }

pub struct UsbDev {
    pub slot: u8, pub port: u8, pub speed: u8, pub route: u32, pub path: String,
    pub vendor: u16, pub product: u16, pub class: u8,
    pub maker: String, pub name: String,
    pub role: Role,
    pub iface: String,
    rings: Vec<(u8, Ring)>, // (DCI, ring)
    int_ep: u8, int_buf: u64, int_len: u16, int_q: Vec<(u64, u64)>, // queued (TRB, buffer)
    bulk_in: u8, bulk_out: u8,
    pub capacity: Option<(u64, u32)>, // (blocks, block size)
    pub scsi: String,
    pub sector0: Option<[u8; 2]>,
    prev: [u8; 8],
}

pub struct Xhci {
    base: u64, op: u64, rt: u64, db: u64, csz: u64,
    dcbaa: u64, cmd: Ring, ev: u64, ev_idx: usize, ev_cycle: u32,
    pub ports: u32, pub slots: u32, pub version: u16,
    pub devices: Vec<UsbDev>,
    backlog: Vec<Event>,
    tag: u32,
    pub log: Vec<String>,
    arrived: Vec<u8>,
    left: Vec<u8>,
}

fn speed_name(s: u8) -> &'static str { match s { 1 => "full speed (12 Mb/s)", 2 => "low speed (1.5 Mb/s)", 3 => "high speed (480 Mb/s)", 4 => "SuperSpeed (5 Gb/s)", 5 => "SuperSpeed+ (10 Gb/s)", _ => "unknown speed" } }

impl Xhci {
    pub fn init(base: u64) -> Option<Xhci> {
        let caplen = r32(base) & 0xFF;
        let version = (r32(base) >> 16) as u16;
        let hcs1 = r32(base + 4);
        let hcs2 = r32(base + 8);
        let hcc1 = r32(base + 0x10);
        let op = base + caplen as u64;
        let rt = base + (r32(base + 0x18) & !0x1F) as u64;
        let db = base + (r32(base + 0x14) & !3) as u64;
        // BIOS hand-off (USB Legacy Support capability).
        let mut x = ((hcc1 >> 16) as u64) << 2;
        while x != 0 {
            let cap = r32(base + x);
            if cap & 0xFF == 1 {
                w32(base + x, cap | 1 << 24);
                wait(5_000_000, || r32(base + x) & (1 << 16) == 0);
                w32(base + x + 4, r32(base + x + 4) & 0xFFFF_0000 & !0xE000_0000 | 0);
            }
            let nx = (cap >> 8) & 0xFF;
            x = if nx == 0 { 0 } else { x + ((nx as u64) << 2) };
        }
        // Halt + reset.
        w32(op, r32(op) & !1);
        wait(10_000_000, || r32(op + 4) & 1 == 1);
        w32(op, r32(op) | 2);
        if !wait(50_000_000, || r32(op) & 2 == 0 && r32(op + 4) & (1 << 11) == 0) { return None; }
        let slots = (hcs1 & 0xFF).min(16);
        let ports = hcs1 >> 24;
        w32(op + 0x38, slots);
        let dcbaa = frame();
        let sp = ((hcs2 >> 27) & 0x1F) | ((hcs2 >> 21) & 0x1F) << 5;
        if sp > 0 {
            let arr = frame();
            for i in 0..sp as u64 { w64(arr + i * 8, frame()); }
            w64(dcbaa, arr);
        }
        w64(op + 0x30, dcbaa);
        let cmd = Ring::new();
        w64(op + 0x18, cmd.base | 1);
        let ev = frame();
        let erst = frame();
        w64(erst, ev); w32(erst + 8, RING as u32);
        let ir = rt + 0x20;
        w32(ir + 0x08, 1);
        w64(ir + 0x18, ev);
        w64(ir + 0x10, erst);
        w32(ir, r32(ir) | 1); // clear IP
        w32(op, r32(op) | 1); // run
        if !wait(10_000_000, || r32(op + 4) & 1 == 0) { return None; }
        let mut h = Xhci { base, op, rt, db, csz: if hcc1 & 4 != 0 { 64 } else { 32 }, dcbaa, cmd, ev, ev_idx: 0, ev_cycle: 1,
            ports, slots, version, devices: Vec::new(), backlog: Vec::new(), tag: 1, log: Vec::new(), arrived: Vec::new(), left: Vec::new() };
        h.log.push(format!("xHCI {}.{:x}: {} ports, {} slots, {}-byte contexts, {} scratchpad pages",
            version >> 8, version & 0xFF, ports, slots, h.csz, sp));
        let _ = h.base;
        Some(h)
    }

    // ------------------------------------------------------------ events
    fn next_event(&mut self) -> Option<Event> {
        let a = self.ev + self.ev_idx as u64 * 16;
        let ctrl = r32(a + 12);
        if ctrl & 1 != self.ev_cycle { return None; }
        let st = r32(a + 8);
        let e = Event { kind: (ctrl >> 10) & 0x3F, param: r64(a), code: st >> 24, slot: (ctrl >> 24) as u8, ep: ((ctrl >> 16) & 0x1F) as u8, len: st & 0xFF_FFFF };
        self.ev_idx += 1;
        if self.ev_idx == RING { self.ev_idx = 0; self.ev_cycle ^= 1; }
        w64(self.rt + 0x20 + 0x18, (self.ev + self.ev_idx as u64 * 16) | 8);
        Some(e)
    }

    fn wait_for(&mut self, f: impl Fn(&Event) -> bool) -> Option<Event> {
        for _ in 0..20_000_000u64 {
            if let Some(e) = self.next_event() {
                if f(&e) { return Some(e); }
                self.backlog.push(e);
            } else { core::hint::spin_loop(); }
        }
        None
    }

    fn command(&mut self, p: u64, status: u32, ctrl: u32) -> Option<Event> {
        let a = self.cmd.push(p, status, ctrl);
        w32(self.db, 0);
        let e = self.wait_for(|e| e.kind == EV_CMD && e.param == a)?;
        if e.code != 1 { self.log.push(format!("command type {} failed: completion code {}", (ctrl >> 10) & 0x3F, e.code)); return None; }
        Some(e)
    }

    // ------------------------------------------------------------ control transfers
    fn control(&mut self, di: usize, req_type: u8, req: u8, value: u16, index: u16, len: u16, buf: u64) -> Option<u32> {
        let slot = self.devices[di].slot;
        let setup = req_type as u64 | (req as u64) << 8 | (value as u64) << 16 | (index as u64) << 32 | (len as u64) << 48;
        let input = req_type & 0x80 != 0;
        let trt = if len == 0 { 0 } else if input { 3 } else { 2 };
        let ring = &mut self.devices[di].rings.iter_mut().find(|r| r.0 == 1)?.1;
        ring.push(setup, 8, TRB_SETUP << 10 | 1 << 6 | trt << 16);
        if len > 0 { ring.push(buf, len as u32, TRB_DATA << 10 | if input { 1 << 16 } else { 0 }); }
        let last = ring.push(0, 0, TRB_STATUS << 10 | 1 << 5 | if len == 0 || !input { 1 << 16 } else { 0 });
        w32(self.db + slot as u64 * 4, 1);
        let e = self.wait_for(|e| e.kind == EV_TRANSFER && e.slot == slot && e.param == last)?;
        if e.code != 1 && e.code != 13 { return None; }
        Some(len as u32)
    }

    fn string(&mut self, di: usize, idx: u8, buf: u64) -> String {
        if idx == 0 { return String::new(); }
        if self.control(di, 0x80, 6, 0x0300 | idx as u16, 0x0409, 255, buf).is_none() { return String::new(); }
        let b = unsafe { core::slice::from_raw_parts(buf as *const u8, 255) };
        let n = (b[0] as usize).min(255);
        (2..n).step_by(2).map(|i| char::from_u32(b[i] as u32 | (b[i + 1] as u32) << 8).unwrap_or('?')).collect()
    }

    fn ctx(&self, input: u64, dci: u64) -> u64 { input + (dci + 1) * self.csz }

    // ------------------------------------------------------------ enumeration
    pub fn enumerate(&mut self) {
        for p in 1..=self.ports { self.plug(p); }
    }

    /// Resets root port `p` and attaches whatever is connected (and, for a
    /// hub, what is behind it).
    fn plug(&mut self, p: u32) {
        let pr = self.op + 0x400 + (p as u64 - 1) * 0x10;
        let sc = r32(pr);
        if sc & 1 == 0 { return; }
        // Port reset (USB2 needs it; harmless on USB3). Don't write 1 to PED or W1C bits.
        let keep = sc & !(1 << 1) & !(0x7F << 17);
        w32(pr, keep | 1 << 4 | 1 << 9);
        wait(20_000_000, || r32(pr) & (1 << 21) != 0);
        let sc = r32(pr);
        w32(pr, (sc & !(1 << 1) & !(0x7F << 17)) | 0x7F << 17);
        if sc & 2 == 0 { self.log.push(format!("port {}: device present but not enabled", p)); return; }
        let speed = ((sc >> 10) & 0xF) as u8;
        match self.attach(p as u8, 0, 0, speed, format!("{}", p)) {
            Ok(di) => self.hub(di, 1),
            Err(why) => self.log.push(format!("port {}: {}", p, why)),
        }
    }

    /// Root port status changes (hot plug): attaches new devices and drops
    /// unplugged ones. Returns (storage slots that arrived, slots that left).
    fn port_changes(&mut self, ports: Vec<u8>) {
        for p in ports {
            if p == 0 || p as u32 > self.ports { continue; }
            let pr = self.op + 0x400 + (p as u64 - 1) * 0x10;
            let sc = r32(pr);
            // Acknowledge the change bits (write 1 to clear), keep power on.
            w32(pr, (sc & !(1 << 1) & !(0x7F << 17)) | (sc & (0x7F << 17)));
            let present = sc & 1 != 0;
            let known = self.devices.iter().any(|d| d.port == p);
            if present && !known {
                let before: Vec<u8> = self.devices.iter().map(|d| d.slot).collect();
                self.plug(p as u32);
                for d in self.devices.iter().filter(|d| !before.contains(&d.slot)) {
                    if d.role == Role::Storage && d.capacity.is_some() { self.arrived.push(d.slot); }
                }
                self.log.push(format!("hot plug: device connected on port {}", p));
            } else if !present && known {
                let gone: Vec<u8> = self.devices.iter().filter(|d| d.port == p).map(|d| d.slot).collect();
                for slot in gone {
                    let _ = self.command(0, 0, TRB_DISABLE_SLOT << 10 | (slot as u32) << 24);
                    w64(self.dcbaa + slot as u64 * 8, 0);
                    if let Some(i) = self.devices.iter().position(|d| d.slot == slot) {
                        if self.devices[i].role == Role::Storage { self.left.push(slot); }
                        self.devices.remove(i);
                    }
                }
                self.log.push(format!("hot plug: device removed from port {}", p));
            }
        }
    }

    /// Storage slots attached / detached since the last call.
    pub fn take_changes(&mut self) -> (Vec<u8>, Vec<u8>) { (core::mem::take(&mut self.arrived), core::mem::take(&mut self.left)) }

    /// If device `di` is a hub, powers and resets its ports and attaches what
    /// is behind them, addressing each child by its route string.
    fn hub(&mut self, di: usize, depth: u32) {
        if self.devices[di].iface != "Hub" || depth > 5 { return; }
        let (port, route, path) = (self.devices[di].port, self.devices[di].route, self.devices[di].path.clone());
        let mut log = Vec::new();
        let (n, found) = super::usb::hub_ports(&mut |s, b| {
            self.control(di, s[0], s[1], u16::from_le_bytes([s[2], s[3]]), u16::from_le_bytes([s[4], s[5]]), u16::from_le_bytes([s[6], s[7]]), b)
        }, &mut log);
        self.devices[di].iface = format!("Hub, {} ports", n);
        for l in log { self.log.push(format!("hub {}: {}", path, l)); }
        for (hp, sp) in found {
            let speed = match sp { super::usb::Speed::Full => 1, super::usb::Speed::Low => 2, super::usb::Speed::High => 3 };
            let r = route | ((hp.min(15) as u32) << (4 * (depth - 1)));
            let child = format!("{}.{}", path, hp);
            match self.attach(port, r, depth, speed, child.clone()) {
                Ok(ci) => self.hub(ci, depth + 1),
                Err(why) => self.log.push(format!("port {}: {}", child, why)),
            }
        }
    }

    fn attach(&mut self, port: u8, route: u32, _depth: u32, speed: u8, path: String) -> Result<usize, &'static str> {
        let e = self.command(0, 0, TRB_ENABLE_SLOT << 10).ok_or("Enable Slot failed")?;
        let slot = e.slot;
        let out = frame();
        w64(self.dcbaa + slot as u64 * 8, out);
        let input = frame();
        let ep0 = Ring::new();
        let mps: u32 = match speed { 4 | 5 => 512, 3 => 64, _ => 8 };
        w32(input + 4, 0b11); // add slot + EP0
        let sc = input + self.csz;
        w32(sc, route & 0xFFFFF | (speed as u32) << 20 | 1 << 27);
        w32(sc + 4, (port as u32) << 16);
        let e0 = self.ctx(input, 1);
        w32(e0 + 4, 3 << 1 | 4 << 3 | mps << 16);
        w64(e0 + 8, ep0.base | 1);
        w32(e0 + 16, 8);
        self.command(input, 0, TRB_ADDRESS << 10 | (slot as u32) << 24).ok_or("Address Device failed")?;
        self.devices.push(UsbDev { slot, port, speed, route, path: path.clone(), vendor: 0, product: 0, class: 0, maker: String::new(), name: String::new(),
            role: Role::Other, iface: String::new(), rings: alloc::vec![(1, ep0)], int_ep: 0, int_buf: 0, int_len: 0, int_q: Vec::new(),
            bulk_in: 0, bulk_out: 0, capacity: None, scsi: String::new(), sector0: None, prev: [0; 8] });
        let di = self.devices.len() - 1;
        let buf = frame();
        self.control(di, 0x80, 6, 0x0100, 0, 18, buf).ok_or("device descriptor failed")?;
        let d = unsafe { core::slice::from_raw_parts(buf as *const u8, 18) }.to_vec();
        {
            let dev = &mut self.devices[di];
            dev.class = d[4];
            dev.vendor = u16::from_le_bytes([d[8], d[9]]);
            dev.product = u16::from_le_bytes([d[10], d[11]]);
        }
        let s = self.string(di, d[14], buf); self.devices[di].maker = s;
        let s = self.string(di, d[15], buf); self.devices[di].name = s;
        // Configuration descriptor.
        self.control(di, 0x80, 6, 0x0200, 0, 9, buf).ok_or("config descriptor failed")?;
        let total = unsafe { core::ptr::read_unaligned((buf + 2) as *const u16) }.min(4096);
        self.control(di, 0x80, 6, 0x0200, 0, total, buf).ok_or("config descriptor failed")?;
        let c = unsafe { core::slice::from_raw_parts(buf as *const u8, total as usize) }.to_vec();
        let config_value = c[5];
        let (mut cls, mut sub, mut proto, mut ifnum) = (0u8, 0u8, 0u8, 0u8);
        let mut eps: Vec<(u8, u8, u16, u8)> = Vec::new(); // (address, attributes, max packet, interval)
        let mut i = 0usize;
        let mut chosen = false;
        while i + 2 <= c.len() && c[i] >= 2 {
            match c[i + 1] {
                4 if !chosen => { ifnum = c[i + 2]; cls = c[i + 5]; sub = c[i + 6]; proto = c[i + 7]; chosen = true; }
                4 => break,
                5 => eps.push((c[i + 2], c[i + 3], u16::from_le_bytes([c[i + 4], c[i + 5]]) & 0x7FF, c[i + 6])),
                _ => {}
            }
            i += c[i] as usize;
        }
        self.control(di, 0x00, 9, config_value as u16, 0, 0, 0).ok_or("Set Configuration failed")?;
        let role = match (cls, sub, proto) {
            (3, 1, 1) => Role::Keyboard,
            (3, 1, 2) => Role::Mouse,
            (3, _, _) => Role::Mouse,
            (8, 6, 0x50) => Role::Storage,
            _ => Role::Other,
        };
        self.devices[di].role = role;
        self.devices[di].iface = String::from(match (cls, sub, proto) {
            (3, 1, 1) => "HID boot keyboard", (3, 1, 2) => "HID boot mouse", (3, _, _) => "HID",
            (8, 6, 0x50) => "Mass storage (SCSI, bulk-only)", (8, _, _) => "Mass storage",
            (9, _, _) => "Hub", (1, _, _) => "Audio", (0xE0, _, _) => "Wireless", (2, _, _) | (0x0A, _, _) => "Communications",
            (0x0E, _, _) => "Video", (7, _, _) => "Printer", (0x0B, _, _) => "Smart card", _ => "Vendor specific",
        });
        match role {
            Role::Keyboard | Role::Mouse => {
                self.control(di, 0x21, 0x0B, 0, ifnum as u16, 0, 0); // SET_PROTOCOL boot
                self.control(di, 0x21, 0x0A, 0, ifnum as u16, 0, 0); // SET_IDLE
                if let Some(&(addr, _, mp, iv)) = eps.iter().find(|e| e.0 & 0x80 != 0 && e.1 & 3 == 3) {
                    let dci = (addr & 0xF) * 2 + 1;
                    self.configure_ep(di, input, dci, 7, mp, iv, speed)?;
                    let dev = &mut self.devices[di];
                    dev.int_ep = dci; dev.int_buf = frame(); dev.int_len = mp.min(8);
                    // 16 reports in flight so input buffers in the controller while the desktop renders.
                    for k in 0..16u64 { let b = self.devices[di].int_buf + k * 64; self.queue_int(di, b); }
                }
            }
            Role::Storage => {
                let bi = eps.iter().find(|e| e.0 & 0x80 != 0 && e.1 & 3 == 2).copied();
                let bo = eps.iter().find(|e| e.0 & 0x80 == 0 && e.1 & 3 == 2).copied();
                if let (Some(bi), Some(bo)) = (bi, bo) {
                    let (din, dout) = ((bi.0 & 0xF) * 2 + 1, (bo.0 & 0xF) * 2);
                    self.configure_eps(di, input, &[(din, 6, bi.2), (dout, 2, bo.2)])?;
                    self.devices[di].bulk_in = din; self.devices[di].bulk_out = dout;
                    self.storage_probe(di);
                }
            }
            Role::Other => {}
        }
        let dev = &self.devices[di];
        self.log.push(format!("port {} slot {}: {:04x}:{:04x} {} {} - {}, {}", dev.path, slot, dev.vendor, dev.product,
            dev.maker, dev.name, dev.iface, speed_name(speed)));
        Ok(di)
    }

    fn configure_ep(&mut self, di: usize, input: u64, dci: u8, ty: u32, mp: u16, interval: u8, speed: u8) -> Result<(), &'static str> {
        let iv = match speed { 3 | 4 | 5 => (interval.max(1) - 1) as u32, _ => { let mut f = (interval.max(1) as u32) * 8; let mut e = 0; while f > 1 { f >>= 1; e += 1; } e } };
        self.setup_ep_ctx(di, input, &[(dci, ty, mp, iv)])
    }
    fn configure_eps(&mut self, di: usize, input: u64, eps: &[(u8, u32, u16)]) -> Result<(), &'static str> {
        let v: Vec<(u8, u32, u16, u32)> = eps.iter().map(|&(d, t, m)| (d, t, m, 0)).collect();
        self.setup_ep_ctx(di, input, &v)
    }
    fn setup_ep_ctx(&mut self, di: usize, input: u64, eps: &[(u8, u32, u16, u32)]) -> Result<(), &'static str> {
        unsafe { core::ptr::write_bytes(input as *mut u8, 0, 4096) };
        let mut add = 1u32;
        let mut maxdci = 1u32;
        let dev_speed = self.devices[di].speed as u32;
        let port = self.devices[di].port as u32;
        for &(dci, ty, mp, iv) in eps {
            add |= 1 << dci;
            maxdci = maxdci.max(dci as u32);
            let ring = Ring::new();
            let e = self.ctx(input, dci as u64);
            w32(e, iv << 16);
            w32(e + 4, 3 << 1 | ty << 3 | (mp as u32) << 16);
            w64(e + 8, ring.base | 1);
            w32(e + 16, mp as u32 | (mp as u32) << 16);
            self.devices[di].rings.push((dci, ring));
        }
        w32(input + 4, add);
        let sc = input + self.csz;
        w32(sc, dev_speed << 20 | maxdci << 27);
        w32(sc + 4, port << 16);
        let slot = self.devices[di].slot;
        self.command(input, 0, TRB_CONFIG_EP << 10 | (slot as u32) << 24).ok_or("Configure Endpoint failed")?;
        Ok(())
    }

    fn queue_int(&mut self, di: usize, buf: u64) {
        let d = &mut self.devices[di];
        let (dci, len, slot) = (d.int_ep, d.int_len, d.slot);
        if let Some(r) = d.rings.iter_mut().find(|r| r.0 == dci) {
            let a = r.1.push(buf, len as u32, TRB_NORMAL << 10 | 1 << 5 | 1 << 2);
            d.int_q.push((a, buf));
            w32(self.db + slot as u64 * 4, dci as u32);
        }
    }

    // ------------------------------------------------------------ mass storage
    fn bulk(&mut self, di: usize, dci: u8, buf: u64, len: u32) -> Option<u32> {
        let slot = self.devices[di].slot;
        let r = &mut self.devices[di].rings.iter_mut().find(|r| r.0 == dci)?.1;
        let a = r.push(buf, len, TRB_NORMAL << 10 | 1 << 5 | 1 << 2);
        w32(self.db + slot as u64 * 4, dci as u32);
        let e = self.wait_for(|e| e.kind == EV_TRANSFER && e.slot == slot && e.param == a)?;
        if e.code != 1 && e.code != 13 { return None; }
        Some(len - e.len)
    }

    fn scsi(&mut self, di: usize, cb: &[u8], data_len: u32, buf: u64, out: bool) -> Option<u32> {
        let (bi, bo) = (self.devices[di].bulk_in, self.devices[di].bulk_out);
        let cbw = frame();
        self.tag += 1;
        unsafe {
            let p = cbw as *mut u8;
            core::ptr::write_unaligned(p as *mut u32, 0x4342_5355);
            core::ptr::write_unaligned(p.add(4) as *mut u32, self.tag);
            core::ptr::write_unaligned(p.add(8) as *mut u32, data_len);
            *p.add(12) = if out { 0x00 } else { 0x80 }; *p.add(13) = 0; *p.add(14) = cb.len() as u8;
            for (i, b) in cb.iter().enumerate() { *p.add(15 + i) = *b; }
        }
        let r = (|| {
            self.bulk(di, bo, cbw, 31)?;
            let got = if data_len > 0 { self.bulk(di, if out { bo } else { bi }, buf, data_len)? } else { 0 };
            self.bulk(di, bi, cbw + 512, 13)?;
            let status = unsafe { *((cbw + 512 + 12) as *const u8) };
            if status != 0 { return None; }
            Some(got)
        })();
        crate::paging::free_frame(cbw);
        r
    }

    fn storage_probe(&mut self, di: usize) {
        let buf = frame();
        if self.scsi(di, &[0x12, 0, 0, 0, 36, 0], 36, buf, false).is_some() {
            let b = unsafe { core::slice::from_raw_parts(buf as *const u8, 36) };
            self.devices[di].scsi = format!("{} {}", super::mmio::ascii(&b[8..16]), super::mmio::ascii(&b[16..32]));
        }
        // A freshly plugged stick answers its first media command with
        // CHECK CONDITION (unit attention); read the sense data and retry.
        for _ in 0..4 {
            if self.scsi(di, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, buf, false).is_some() {
                let b = unsafe { core::slice::from_raw_parts(buf as *const u8, 8) };
                let last = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64;
                let bs = u32::from_be_bytes([b[4], b[5], b[6], b[7]]);
                self.devices[di].capacity = Some((last + 1, bs));
                break;
            }
            let _ = self.scsi(di, &[0x03, 0, 0, 0, 18, 0], 18, buf, false);
            let _ = self.scsi(di, &[0x00, 0, 0, 0, 0, 0], 0, buf, false);
        }
        if self.devices[di].capacity.is_none() { self.log.push(format!("slot {}: READ CAPACITY failed", self.devices[di].slot)); }
        if self.scsi(di, &[0x28, 0, 0, 0, 0, 0, 0, 0, 1, 0], 512, buf, false).is_some() {
            let b = unsafe { core::slice::from_raw_parts(buf as *const u8, 512) };
            self.devices[di].sector0 = Some([b[510], b[511]]);
            let _ = b;
        }
        crate::paging::free_frame(buf);
    }

    /// SCSI READ(10)/WRITE(10) of up to 8 blocks for the file system layer.
    fn rw_blocks(&mut self, slot: u8, lba: u32, n: u16, page: u64, write: bool) -> bool {
        let Some(di) = self.devices.iter().position(|d| d.slot == slot && d.role == Role::Storage) else { return false };
        self.scsi(di, &super::usb::rw10(lba, n, write), n as u32 * 512, page, write).is_some()
    }

    /// Reads one sector from a USB storage device (used by `drives`).
    pub fn read_sector(&mut self, slot: u8, lba: u32, out: &mut [u8; 512]) -> bool {
        let Some(di) = self.devices.iter().position(|d| d.slot == slot && d.role == Role::Storage) else { return false };
        let buf = frame();
        let l = lba.to_be_bytes();
        let ok = self.scsi(di, &[0x28, 0, l[0], l[1], l[2], l[3], 0, 0, 1, 0], 512, buf, false).is_some();
        if ok { unsafe { core::ptr::copy_nonoverlapping(buf as *const u8, out.as_mut_ptr(), 512) }; }
        crate::paging::free_frame(buf);
        ok
    }

    // ------------------------------------------------------------ HID polling
    /// Drains events; returns HID reports as (role, report bytes).
    pub fn poll(&mut self) -> Vec<(Role, [u8; 8])> {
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

    /// Keyboard reports -> newly pressed (usage, modifiers).
    pub fn new_keys(&mut self, slot_role_report: &[u8; 8]) -> Vec<(u8, u8)> {
        let Some(d) = self.devices.iter_mut().find(|d| d.role == Role::Keyboard) else { return Vec::new() };
        let r = slot_role_report;
        let v = r[2..8].iter().filter(|&&k| k > 3 && !d.prev[2..8].contains(&k)).map(|&k| (k, r[0])).collect();
        d.prev = *r;
        v
    }

    pub fn describe(&self) -> Vec<String> {
        let mut v = Vec::new();
        for d in &self.devices {
            v.push(format!("{:04x}:{:04x}  port {}  {}  {}", d.vendor, d.product, d.path, speed_name(d.speed), d.iface));
            let n = format!("{} {}", d.maker, d.name);
            if !n.trim().is_empty() { v.push(format!("            {}", n.trim())); }
            if let Some((blocks, bs)) = d.capacity {
                v.push(format!("            {}  {} x {} B = {} MiB{}", d.scsi, blocks, bs, blocks * bs as u64 / (1 << 20),
                    match d.sector0 { Some([0x55, 0xAA]) => ", MBR", Some(_) => "", None => "" }));
            }
        }
        v
    }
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

impl super::usb::Storage for Xhci {
    fn sticks(&self) -> Vec<(u8, u64, u32, String)> {
        self.devices.iter().filter(|d| d.role == Role::Storage)
            .filter_map(|d| d.capacity.map(|(b, bs)| (d.slot, b, bs, String::from(format!("{} {}", d.maker, d.name).trim())))).collect()
    }
    fn rw(&mut self, id: u8, lba: u32, n: u16, page: u64, write: bool) -> bool { self.rw_blocks(id, lba, n, page, write) }
}
