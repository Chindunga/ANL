//! Controller-independent USB core used by the UHCI (USB 1.1) and EHCI
//! (USB 2.0) drivers: enumeration (addressing, descriptors, configuration),
//! hubs (class 9, any depth), HID boot keyboards and mice, and mass storage
//! (Bulk-Only Transport + SCSI). The host controller driver supplies only
//! root port reset and the three transfer types through [`Hc`].
//!
//! The hub port logic in [`hub_ports`] is shared with the xHCI driver, which
//! keeps its own device contexts but uses the same hub requests.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use crate::paging::{frame, free_frame};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Speed { Low, Full, High }

impl Speed {
    pub fn name(self) -> &'static str {
        match self { Speed::Low => "low speed (1.5 Mb/s)", Speed::Full => "full speed (12 Mb/s)", Speed::High => "high speed (480 Mb/s)" }
    }
}

/// Waits about `ms` milliseconds on the 100 Hz timer (at least one tick).
pub fn delay_ms(ms: u64) {
    let t = crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::SeqCst);
    let n = ms.div_ceil(10) + 1;
    while crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::SeqCst) < t + n { core::hint::spin_loop(); }
}

pub struct Dev {
    pub addr: u8, pub speed: Speed, pub mps0: u16,
    /// Root port, then hub ports, e.g. "1.3" = hub on root port 1, its port 3.
    pub path: String,
    /// (hub address, hub port) when attached below a hub.
    pub parent: Option<(u8, u8)>,
    pub vendor: u16, pub product: u16, pub class: u8,
    pub maker: String, pub name: String, pub iface: String, pub role: Role,
    pub hub_ports: u8,
    pub ifnum: u8,
    pub int_ep: u8, pub int_mps: u16, pub int_iv: u8,
    pub bulk_in: u8, pub bulk_out: u8, pub bin_mps: u16, pub bout_mps: u16,
    /// Data toggle per endpoint number: bit n = IN ep n, bit 16+n = OUT ep n.
    pub toggles: u32,
    pub capacity: Option<(u64, u32)>, pub scsi: String, pub sector0: Option<[u8; 2]>,
    pub prev: [u8; 8],
    /// Controller-private handle for the interrupt pipe (QH / TD page).
    pub int_handle: u64,
}

impl Dev {
    fn new(speed: Speed, path: String, parent: Option<(u8, u8)>) -> Dev {
        Dev { addr: 0, speed, mps0: if speed == Speed::High { 64 } else { 8 }, path, parent, vendor: 0, product: 0, class: 0,
            maker: String::new(), name: String::new(), iface: String::new(), role: Role::Other, hub_ports: 0, ifnum: 0,
            int_ep: 0, int_mps: 0, int_iv: 0, bulk_in: 0, bulk_out: 0, bin_mps: 64, bout_mps: 64, toggles: 0,
            capacity: None, scsi: String::new(), sector0: None, prev: [0; 8], int_handle: 0 }
    }
    pub fn toggle(&self, ep: u8) -> u32 {
        let bit = if ep & 0x80 != 0 { ep & 0xF } else { 16 + (ep & 0xF) };
        (self.toggles >> bit) & 1
    }
    /// Advances the toggle of `ep` by `packets` packets.
    pub fn advance(&mut self, ep: u8, packets: u32) {
        let bit = if ep & 0x80 != 0 { ep & 0xF } else { 16 + (ep & 0xF) };
        if packets & 1 == 1 { self.toggles ^= 1 << bit; }
    }
}

/// What a host controller driver provides to the USB core.
pub trait Hc {
    fn ports(&self) -> u8;
    /// Resets root port `p` (1-based). Returns the device speed if a device
    /// is connected and the port is enabled afterwards.
    fn reset_port(&mut self, p: u8) -> Result<Speed, &'static str>;
    /// Control transfer on endpoint 0. Direction comes from `setup[0]`;
    /// `buf` is a physical buffer of at least wLength bytes.
    fn control(&mut self, d: &Dev, setup: [u8; 8], buf: u64) -> Option<u32>;
    /// Bulk transfer on endpoint `ep` (bit 7 = IN). Keeps data toggles in `d`.
    fn bulk(&mut self, d: &mut Dev, ep: u8, buf: u64, len: u32) -> Option<u32>;
    /// Starts polling the interrupt-IN endpoint of a HID device.
    fn int_start(&mut self, d: &mut Dev) -> bool;
    /// Returns a completed interrupt report, if any, and re-arms the pipe.
    fn int_poll(&mut self, d: &mut Dev) -> Option<[u8; 8]>;
}

pub fn setup(rt: u8, req: u8, value: u16, index: u16, len: u16) -> [u8; 8] {
    let (v, i, l) = (value.to_le_bytes(), index.to_le_bytes(), len.to_le_bytes());
    [rt, req, v[0], v[1], i[0], i[1], l[0], l[1]]
}

fn bytes(buf: u64, n: usize) -> Vec<u8> { unsafe { core::slice::from_raw_parts(buf as *const u8, n) }.to_vec() }

/// Hub port status bits (wPortStatus | wPortChange << 16).
const PS_CONNECTION: u32 = 1 << 0;
const PS_ENABLE: u32 = 1 << 1;
const PS_LOW: u32 = 1 << 9;
const PS_HIGH: u32 = 1 << 10;
const PS_C_RESET: u32 = 1 << 20;

/// Powers, resets and inspects every downstream port of a hub, using the
/// hub's own endpoint 0 through `ctl`. Returns (port, speed) for each port
/// with an enabled device, plus log lines for ports that failed.
pub fn hub_ports(ctl: &mut dyn FnMut([u8; 8], u64) -> Option<u32>, log: &mut Vec<String>) -> (u8, Vec<(u8, Speed)>) {
    let buf = frame();
    let mut found = Vec::new();
    if ctl(setup(0xA0, 6, 0x2900, 0, 8), buf).is_none() { log.push(String::from("hub: GET_DESCRIPTOR(hub) failed")); free_frame(buf); return (0, found); }
    let d = bytes(buf, 8);
    let n = d[2];
    let power_ms = (d[5] as u64 * 2).max(20);
    for p in 1..=n {
        ctl(setup(0x23, 3, 8, p as u16, 0), 0); // SET_FEATURE PORT_POWER
    }
    delay_ms(power_ms);
    for p in 1..=n {
        if ctl(setup(0xA3, 0, 0, p as u16, 4), buf).is_none() { continue; }
        let st = u32::from_le_bytes(bytes(buf, 4).try_into().unwrap());
        if st & PS_CONNECTION == 0 { continue; }
        ctl(setup(0x23, 1, 16, p as u16, 0), 0); // CLEAR C_PORT_CONNECTION
        ctl(setup(0x23, 3, 4, p as u16, 0), 0); // SET_FEATURE PORT_RESET
        let mut st = 0;
        for _ in 0..20 {
            delay_ms(10);
            if ctl(setup(0xA3, 0, 0, p as u16, 4), buf).is_none() { break; }
            st = u32::from_le_bytes(bytes(buf, 4).try_into().unwrap());
            if st & PS_C_RESET != 0 { break; }
        }
        ctl(setup(0x23, 1, 20, p as u16, 0), 0); // CLEAR C_PORT_RESET
        delay_ms(10); // reset recovery
        if st & PS_ENABLE == 0 { log.push(format!("hub port {}: device did not enable after reset", p)); continue; }
        let sp = if st & PS_LOW != 0 { Speed::Low } else if st & PS_HIGH != 0 { Speed::High } else { Speed::Full };
        found.push((p, sp));
    }
    free_frame(buf);
    (n, found)
}

pub fn class_name(cls: u8, sub: u8, proto: u8) -> &'static str {
    match (cls, sub, proto) {
        (3, 1, 1) => "HID boot keyboard", (3, 1, 2) => "HID boot mouse", (3, _, _) => "HID",
        (8, 6, 0x50) => "Mass storage (SCSI, bulk-only)", (8, _, _) => "Mass storage",
        (9, _, _) => "Hub", (1, _, _) => "Audio", (0xE0, _, _) => "Wireless", (2, _, _) | (0x0A, _, _) => "Communications",
        (0x0E, _, _) => "Video", (7, _, _) => "Printer", (0x0B, _, _) => "Smart card", _ => "Vendor specific",
    }
}

/// A USB bus driven by one host controller.
pub struct Bus<H: Hc> {
    pub hc: H,
    pub kind: &'static str,
    pub devices: Vec<Dev>,
    next_addr: u8,
    pub log: Vec<String>,
}

impl<H: Hc> Bus<H> {
    pub fn new(hc: H, kind: &'static str) -> Self { Bus { hc, kind, devices: Vec::new(), next_addr: 1, log: Vec::new() } }

    pub fn hc_ports(&self) -> u8 { self.hc.ports() }

    pub fn enumerate(&mut self) {
        for p in 1..=self.hc.ports() {
            match self.hc.reset_port(p) {
                Ok(sp) => { if let Err(e) = self.attach(sp, format!("{}", p), None) { self.log.push(format!("{} port {}: {}", self.kind, p, e)); } }
                Err("") => {}
                Err(e) => self.log.push(format!("{} port {}: {}", self.kind, p, e)),
            }
        }
    }

    fn ctl(&mut self, di: usize, s: [u8; 8], buf: u64) -> Option<u32> {
        let d = &self.devices[di];
        self.hc.control(d, s, buf)
    }

    fn string(&mut self, di: usize, idx: u8, buf: u64) -> String {
        if idx == 0 { return String::new(); }
        if self.ctl(di, setup(0x80, 6, 0x0300 | idx as u16, 0x0409, 2), buf).is_none() { return String::new(); }
        let n = (unsafe { *(buf as *const u8) } as u16).clamp(2, 254) & !1;
        if self.ctl(di, setup(0x80, 6, 0x0300 | idx as u16, 0x0409, n), buf).is_none() { return String::new(); }
        let b = bytes(buf, n as usize);
        let units: Vec<u16> = b[2..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units).trim().into()
    }

    fn attach(&mut self, speed: Speed, path: String, parent: Option<(u8, u8)>) -> Result<(), String> {
        if self.next_addr > 127 { return Err("out of USB addresses".into()); }
        self.devices.push(Dev::new(speed, path.clone(), parent));
        let di = self.devices.len() - 1;
        let r = self.configure(di);
        if let Err(e) = &r { self.devices.truncate(di); return Err(format!("{}: {}", path, e)); }
        let hub = self.devices[di].class == 9;
        let d = &self.devices[di];
        self.log.push(format!("{} port {} addr {}: {:04x}:{:04x} {} {} - {}, {}", self.kind, d.path, d.addr, d.vendor, d.product,
            d.maker, d.name, d.iface, d.speed.name()));
        if hub { self.hub(di); }
        Ok(())
    }

    fn configure(&mut self, di: usize) -> Result<(), &'static str> {
        let buf = frame();
        let r = self.configure_with(di, buf);
        free_frame(buf);
        r
    }

    fn configure_with(&mut self, di: usize, buf: u64) -> Result<(), &'static str> {
        // First 8 bytes of the device descriptor at address 0 give EP0's packet size.
        self.ctl(di, setup(0x80, 6, 0x0100, 0, 8), buf).ok_or("device descriptor (8 bytes) failed")?;
        let mps = unsafe { *((buf + 7) as *const u8) } as u16;
        if matches!(mps, 8 | 16 | 32 | 64) { self.devices[di].mps0 = mps; }
        let addr = self.next_addr;
        self.ctl(di, setup(0x00, 5, addr as u16, 0, 0), 0).ok_or("SET_ADDRESS failed")?;
        self.next_addr += 1;
        self.devices[di].addr = addr;
        delay_ms(10);
        self.ctl(di, setup(0x80, 6, 0x0100, 0, 18), buf).ok_or("device descriptor failed")?;
        let d = bytes(buf, 18);
        {
            let dev = &mut self.devices[di];
            dev.class = d[4];
            dev.vendor = u16::from_le_bytes([d[8], d[9]]);
            dev.product = u16::from_le_bytes([d[10], d[11]]);
        }
        let s = self.string(di, d[14], buf); self.devices[di].maker = s;
        let s = self.string(di, d[15], buf); self.devices[di].name = s;
        self.ctl(di, setup(0x80, 6, 0x0200, 0, 9), buf).ok_or("config descriptor failed")?;
        let total = u16::from_le_bytes([unsafe { *((buf + 2) as *const u8) }, unsafe { *((buf + 3) as *const u8) }]).clamp(9, 4096);
        let got = self.ctl(di, setup(0x80, 6, 0x0200, 0, total), buf).ok_or("config descriptor failed")?;
        let c = bytes(buf, got.min(total as u32) as usize);
        if c.len() < 9 || c[0] != 9 || c[1] != 2 { return Err("invalid configuration descriptor"); }
        let mbim = super::usb_config::mbim(&c);
        let (mut cls, mut sub, mut proto, mut chosen) = (0u8, 0u8, 0u8, false);
        let mut eps: Vec<(u8, u8, u16, u8)> = Vec::new();
        for d in super::usb_config::descriptors(&c) {
            match d[1] {
                4 if !chosen && d.len() >= 9 => { self.devices[di].ifnum = d[2]; cls = d[5]; sub = d[6]; proto = d[7]; chosen = true; }
                4 => break,
                5 if chosen && d.len() >= 7 => eps.push((d[2], d[3], u16::from_le_bytes([d[4], d[5]]) & 0x7FF, d[6])),
                _ => {}
            }
        }
        self.ctl(di, setup(0x00, 9, c[5] as u16, 0, 0), 0).ok_or("SET_CONFIGURATION failed")?;
        if self.devices[di].class == 0 { self.devices[di].class = cls; }
        let role = match (cls, sub, proto) {
            (3, 1, 1) => Role::Keyboard, (3, _, _) => Role::Mouse, (8, 6, 0x50) => Role::Storage, _ => Role::Other,
        };
        self.devices[di].role = role;
        let label = class_name(cls, sub, proto);
        self.devices[di].iface = if mbim { format!("{} / CDC MBIM modem (detected only)", label) } else { label.into() };
        match role {
            Role::Keyboard | Role::Mouse => {
                let ifn = self.devices[di].ifnum as u16;
                self.ctl(di, setup(0x21, 0x0B, 0, ifn, 0), 0); // SET_PROTOCOL boot
                self.ctl(di, setup(0x21, 0x0A, 0, ifn, 0), 0); // SET_IDLE
                if let Some(&(a, _, mp, iv)) = eps.iter().find(|e| e.0 & 0x80 != 0 && e.1 & 3 == 3) {
                    let dev = &mut self.devices[di];
                    dev.int_ep = a; dev.int_mps = mp.min(8); dev.int_iv = iv;
                    let mut dv = core::mem::replace(&mut self.devices[di], Dev::new(Speed::Full, String::new(), None));
                    if !self.hc.int_start(&mut dv) { self.log.push(format!("{} port {}: interrupt pipe could not start", self.kind, dv.path)); }
                    self.devices[di] = dv;
                }
            }
            Role::Storage => {
                let bi = eps.iter().find(|e| e.0 & 0x80 != 0 && e.1 & 3 == 2).copied();
                let bo = eps.iter().find(|e| e.0 & 0x80 == 0 && e.1 & 3 == 2).copied();
                if let (Some(bi), Some(bo)) = (bi, bo) {
                    let dev = &mut self.devices[di];
                    dev.bulk_in = bi.0; dev.bulk_out = bo.0; dev.bin_mps = bi.2; dev.bout_mps = bo.2;
                    self.storage_probe(di, buf);
                }
            }
            Role::Other => {}
        }
        Ok(())
    }

    fn hub(&mut self, di: usize) {
        let (addr, path) = (self.devices[di].addr, self.devices[di].path.clone());
        let mut log = Vec::new();
        let (n, found) = {
            let hc = &mut self.hc;
            let dev = &self.devices[di];
            hub_ports(&mut |s, b| hc.control(dev, s, b), &mut log)
        };
        self.devices[di].hub_ports = n;
        self.devices[di].iface = format!("Hub, {} ports", n);
        for l in log { self.log.push(format!("{} hub {}: {}", self.kind, path, l)); }
        for (p, sp) in found {
            if self.devices[di].speed == Speed::High && sp != Speed::High {
                self.log.push(format!("{} port {}.{}: {} device behind a high-speed hub needs split transactions (not supported)", self.kind, path, p, sp.name()));
                continue;
            }
            if let Err(e) = self.attach(sp, format!("{}.{}", path, p), Some((addr, p))) { self.log.push(format!("{} port {}", self.kind, e)); }
        }
    }

    // ------------------------------------------------------------ storage
    fn scsi(&mut self, di: usize, cb: &[u8], data_len: u32, buf: u64, out: bool) -> Option<u32> {
        let tag = 0xA0A0_0000 | self.devices[di].addr as u32;
        let cbw = frame();
        unsafe {
            let p = cbw as *mut u8;
            core::ptr::copy_nonoverlapping(b"USBC".as_ptr(), p, 4);
            core::ptr::write_unaligned((cbw + 4) as *mut u32, tag);
            core::ptr::write_unaligned((cbw + 8) as *mut u32, data_len);
            *p.add(12) = if out { 0x00 } else { 0x80 }; // data direction
            *p.add(14) = cb.len() as u8;
            core::ptr::copy_nonoverlapping(cb.as_ptr(), p.add(15), cb.len());
        }
        let mut d = core::mem::replace(&mut self.devices[di], Dev::new(Speed::Full, String::new(), None));
        let (bi, bo) = (d.bulk_in, d.bulk_out);
        let mut ok = self.hc.bulk(&mut d, bo, cbw, 31).is_some();
        let mut got = 0;
        if ok && data_len > 0 { match self.hc.bulk(&mut d, if out { bo } else { bi }, buf, data_len) { Some(n) => got = n, None => ok = false } }
        if ok { ok = self.hc.bulk(&mut d, bi, cbw, 13).is_some() && unsafe { *((cbw + 12) as *const u8) } == 0; }
        self.devices[di] = d;
        free_frame(cbw);
        if ok { Some(got) } else { None }
    }

    fn storage_probe(&mut self, di: usize, buf: u64) {
        if self.scsi(di, &[0x12, 0, 0, 0, 36, 0], 36, buf, false).is_some() {
            let b = bytes(buf, 36);
            self.devices[di].scsi = format!("{} {}", super::mmio::ascii(&b[8..16]), super::mmio::ascii(&b[16..32]));
        }
        // After a reset (plug-in or S3 wake) the first media command gets
        // CHECK CONDITION (unit attention): read the sense data and retry.
        for _ in 0..4 {
            if self.scsi(di, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, buf, false).is_some() {
                let b = bytes(buf, 8);
                let last = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64;
                self.devices[di].capacity = Some((last + 1, u32::from_be_bytes([b[4], b[5], b[6], b[7]])));
                break;
            }
            let _ = self.scsi(di, &[0x03, 0, 0, 0, 18, 0], 18, buf, false);
            let _ = self.scsi(di, &[0x00, 0, 0, 0, 0, 0], 0, buf, false);
        }
        if self.devices[di].capacity.is_none() { self.log.push(format!("{} address {}: READ CAPACITY failed", self.kind, self.devices[di].addr)); }
        if self.scsi(di, &[0x28, 0, 0, 0, 0, 0, 0, 0, 1, 0], 512, buf, false).is_some() {
            let b = bytes(buf, 512);
            self.devices[di].sector0 = Some([b[510], b[511]]);
        }
    }

    // ------------------------------------------------------------ HID
    /// Completed HID reports as (role, report).
    pub fn poll(&mut self) -> Vec<(Role, [u8; 8])> {
        let mut out = Vec::new();
        for i in 0..self.devices.len() {
            if self.devices[i].int_handle == 0 { continue; }
            let mut d = core::mem::replace(&mut self.devices[i], Dev::new(Speed::Full, String::new(), None));
            for _ in 0..8 {
                match self.hc.int_poll(&mut d) { Some(r) => out.push((d.role, r)), None => break }
            }
            self.devices[i] = d;
        }
        out
    }

    /// Keyboard report -> newly pressed (usage, modifiers).
    pub fn new_keys(&mut self, r: &[u8; 8]) -> Vec<(u8, u8)> {
        let Some(d) = self.devices.iter_mut().find(|d| d.role == Role::Keyboard) else { return Vec::new() };
        let v = r[2..8].iter().filter(|&&k| k > 3 && !d.prev[2..8].contains(&k)).map(|&k| (k, r[0])).collect();
        d.prev = *r;
        v
    }

    pub fn describe(&self) -> Vec<String> {
        let mut v = Vec::new();
        for d in &self.devices {
            v.push(format!("{:04x}:{:04x}  port {}  {}  {}", d.vendor, d.product, d.path, d.speed.name(), d.iface));
            let n = format!("{} {}", d.maker, d.name);
            if !n.trim().is_empty() { v.push(format!("            {}", n.trim())); }
            if let Some((blocks, bs)) = d.capacity {
                v.push(format!("            {}  {} x {} B = {} MiB{}", d.scsi, blocks, bs, blocks * bs as u64 / (1 << 20),
                    match d.sector0 { Some([0x55, 0xAA]) => ", MBR", _ => "" }));
            }
        }
        v
    }
}

// ------------------------------------------------------------ storage for the file system layer

/// USB mass storage as seen by the file system layer, implemented by the
/// xHCI driver and by the UHCI/EHCI bus. `id` is the xHCI slot or the USB
/// device address.
pub trait Storage {
    /// (id, blocks, block size, description) of each storage device.
    fn sticks(&self) -> Vec<(u8, u64, u32, String)>;
    /// One SCSI READ(10) or WRITE(10) of `n` 512-byte blocks to or from
    /// `page` (at most 8 blocks, one 4 KiB frame).
    fn rw(&mut self, id: u8, lba: u32, n: u16, page: u64, write: bool) -> bool;
}

/// The SCSI command block for READ(10) / WRITE(10).
pub fn rw10(lba: u32, n: u16, write: bool) -> [u8; 10] {
    let (l, c) = (lba.to_be_bytes(), n.to_be_bytes());
    [if write { 0x2A } else { 0x28 }, 0, l[0], l[1], l[2], l[3], 0, c[0], c[1], 0]
}

impl<H: Hc> Storage for Bus<H> {
    fn sticks(&self) -> Vec<(u8, u64, u32, String)> {
        self.devices.iter().filter(|d| d.role == Role::Storage)
            .filter_map(|d| d.capacity.map(|(b, bs)| (d.addr, b, bs, format!("{} {}", d.maker, d.name).trim().into()))).collect()
    }
    fn rw(&mut self, id: u8, lba: u32, n: u16, page: u64, write: bool) -> bool {
        let Some(di) = self.devices.iter().position(|d| d.addr == id && d.role == Role::Storage) else { return false };
        self.scsi(di, &rw10(lba, n, write), n as u32 * 512, page, write).is_some()
    }
}

/// A USB stick in 512-byte sectors, shared with its controller.
pub struct UsbDisk<T: Storage> { pub ctl: alloc::rc::Rc<core::cell::RefCell<T>>, pub id: u8, pub blocks: u64 }
impl<T: Storage> Clone for UsbDisk<T> { fn clone(&self) -> Self { UsbDisk { ctl: self.ctl.clone(), id: self.id, blocks: self.blocks } } }

impl<T: Storage> vfs::Sectors for UsbDisk<T> {
    fn sector_count(&self) -> u64 { self.blocks }
    fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> aurafs::Result<()> {
        check_io(self.blocks, lba, buf.len())?;
        if buf.is_empty() { return Ok(()); }
        let io = crate::telemetry::BlockIo::begin(true);
        let page = frame();
        let mut r = Ok(());
        for (k, chunk) in buf.chunks_mut(4096).enumerate() {
            let at = (lba + k as u64 * 8) as u32;
            let n = (chunk.len() / 512) as u16;
            // One retry: a stick may fail the first command after idling.
            if !(0..2).any(|_| self.ctl.borrow_mut().rw(self.id, at, n, page, false)) { r = Err(aurafs::FsError::Io); break; }
            io.complete(chunk.len(), false);
            unsafe { core::ptr::copy_nonoverlapping(page as *const u8, chunk.as_mut_ptr(), chunk.len()) };
        }
        free_frame(page);
        r
    }
    fn write_sectors(&mut self, lba: u64, buf: &[u8]) -> aurafs::Result<()> {
        check_io(self.blocks, lba, buf.len())?;
        if buf.is_empty() { return Ok(()); }
        let io = crate::telemetry::BlockIo::begin(true);
        let page = frame();
        let mut r = Ok(());
        for (k, chunk) in buf.chunks(4096).enumerate() {
            unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), page as *mut u8, chunk.len()) };
            let at = (lba + k as u64 * 8) as u32;
            let n = (chunk.len() / 512) as u16;
            if !(0..2).any(|_| self.ctl.borrow_mut().rw(self.id, at, n, page, true)) { r = Err(aurafs::FsError::Io); break; }
            io.complete(chunk.len(), true);
        }
        free_frame(page);
        r
    }
    fn restart(&mut self) -> bool { self.ctl.borrow().sticks().iter().any(|s| s.0 == self.id) }
}

fn check_io(blocks: u64, lba: u64, bytes: usize) -> aurafs::Result<()> {
    if bytes % 512 != 0 || lba.checked_add((bytes / 512) as u64)
        .is_none_or(|end| end > blocks.min(u32::MAX as u64 + 1)) {
        return Err(aurafs::FsError::Io);
    }
    Ok(())
}

/// What a USB device is used as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role { Keyboard, Mouse, Storage, Other }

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
