//! Controller-independent USB core for the ring-3 xHCI, EHCI and UHCI drivers: enumeration (addressing,
//! descriptors, configuration), hot plug on root ports and behind hubs, hubs (class 9, up to five deep), HID boot
//! keyboards and mice, mass storage (Bulk-Only Transport + SCSI), and printers (`usbprn.rs`). The host controller driver supplies root
//! port reset and the three transfer types through [`Hc`], plus its DMA arena: every buffer address handed to
//! [`Hc`] is a device address. Included with `#[path]` after `usbcore`.
//!
//! The device is not trusted: whatever it answers, no transfer reaches outside its buffer, a command counts as
//! done only when its own status wrapper says so and every byte came, and a device that stalls, falls silent or
//! lies costs a bounded number of tries. The fuzz target `usbbus` runs this file against such devices.
#![allow(dead_code)]
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use crate::usbcore::{self, bytes, class_name, delay_ms, Chan, Dma, Role, Stick};
use crate::usbdesc::{self, Config, Endpoint, Interface, PrinterId};
use crate::pointer::{self, Layout, Media};
use crate::uvc;
pub use crate::usbdesc::Speed;
#[path = "usbmsc.rs"]
pub mod usbmsc;
use usbmsc::Status;
#[path = "usbprn.rs"]
pub mod usbprn;
pub use usbprn::Stream;
use usbprn::Printer;

/// Hubs behind hubs that are followed (USB 2.0, 4.1.1).
pub const HUB_DEPTH: u8 = 5;
/// Failed input reports in a row before an input pipe is given up.
const INPUT_TRIES: u8 = 16;
/// Keyboards and mice read on one device, for example two of each in a receiver.
const MAX_PIPES: usize = 4;

/// How often the print daemon's line is looked at while it is open, when no interrupt comes.
pub const LINE_MS: u64 = 10;
/// The most bytes of an input report that are read.
pub const REPORT: usize = 64;

/// An input report: its first bytes (zeros after them), and how many came.
#[derive(Clone, Copy)]
pub struct Report { b: [u8; REPORT], n: usize }

impl Report {
    pub fn new(r: &[u8]) -> Report {
        let n = r.len().min(REPORT);
        let mut b = [0; REPORT];
        b[..n].copy_from_slice(&r[..n]);
        Report { b, n }
    }
    pub fn bytes(&self) -> &[u8] { &self.b[..self.n] }
    fn first(&self) -> [u8; 8] { core::array::from_fn(|i| self.b[i]) }
}

/// Why a transfer ended without its data.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fault {
    /// The device refused it; the endpoint is halted until it is told otherwise.
    Stall,
    /// No answer in time, or an error on the wire.
    Silent,
}

/// An interrupt pipe that is read: a hub's, which tells of its ports, or that of a keyboard or mouse.
pub struct Pipe {
    /// The endpoint's address (bit 7 = IN), packet size and interval, as the device gives it.
    pub ep: u8, pub mps: u16, pub iv: u8,
    /// Controller-private: a CPU address in the DMA arena, or 0.
    pub handle: u64,
    role: Role,
    /// A mouse's or tablet's reports, as it described them; without, they are the boot protocol's.
    pointer: Option<Layout>,
    /// Its keys for the sound, and which of them are held.
    media: Option<Media>,
    held: u8,
    /// Its interface, and the lights a keyboard was told last; None: not yet, or it is not told, as it refused.
    iface: u8, lit: Option<u32>, dark: bool,
    /// It is polled; how often in a row it failed.
    on: bool, errors: u8,
}

pub struct Dev {
    /// The USB address; the slot number where the controller hands out addresses itself (xHCI).
    pub addr: u8, pub speed: Speed, pub mps0: u16,
    /// Root port, then hub ports, e.g. "1.3" = hub on root port 1, its port 3.
    pub path: String,
    /// The root port, and the hub ports after it, four bits each (an xHCI route string).
    pub root: u8, pub route: u32,
    /// (hub address, hub port) when attached below a hub.
    pub parent: Option<(u8, u8)>,
    /// The high-speed hub (address, port) that speaks for this full- or low-speed device.
    pub tt: Option<(u8, u8)>,
    pub vendor: u16, pub product: u16, pub class: u8,
    pub maker: String, pub name: String, pub iface: String, pub role: Role,
    pub hub_ports: u8,
    /// The interface of the stick, its endpoint addresses (bit 7 = IN) and packet sizes.
    pub ifnum: u8, pub bulk_in: u8, pub bulk_out: u8, pub bin_mps: u16, pub bout_mps: u16,
    pub pipes: Vec<Pipe>,
    /// Data toggle per endpoint number: bit n = IN ep n, bit 16+n = OUT ep n.
    pub toggles: u32,
    pub capacity: Option<(u64, u32)>, pub scsi: String, pub sector0: Option<[u8; 2]>,
    pub printer: Option<Printer>,
}

fn toggle_bit(ep: u8) -> u8 { if ep & 0x80 != 0 { ep & 0xF } else { 16 + (ep & 0xF) } }

impl Dev {
    fn new(speed: Speed, path: String, root: u8, route: u32, parent: Option<(u8, u8)>, tt: Option<(u8, u8)>) -> Dev {
        Dev { addr: 0, speed, mps0: speed.first_mps0(), path, root, route, parent, tt, vendor: 0, product: 0, class: 0,
            maker: String::new(), name: String::new(), iface: String::new(), role: Role::Other, hub_ports: 0, ifnum: 0,
            bulk_in: 0, bulk_out: 0, bin_mps: 64, bout_mps: 64, pipes: Vec::new(),
            toggles: 0, capacity: None, scsi: String::new(), sector0: None, printer: None }
    }
    /// How many hubs are between the device and the root port.
    fn depth(&self) -> u8 { self.path.bytes().filter(|&b| b == b'.').count().min(255) as u8 }
    pub fn toggle(&self, ep: u8) -> u32 { (self.toggles >> toggle_bit(ep)) & 1 }
    /// Advances the toggle of `ep` by `packets` packets.
    pub fn advance(&mut self, ep: u8, packets: u32) { if packets & 1 == 1 { self.toggles ^= 1 << toggle_bit(ep); } }
    /// The toggle of `ep` as the controller left it.
    pub fn set_toggle(&mut self, ep: u8, t: u32) { self.toggles = self.toggles & !(1 << toggle_bit(ep)) | (t & 1) << toggle_bit(ep); }
    /// The next packet of `ep` is DATA0 again.
    pub fn restart(&mut self, ep: u8) { self.toggles &= !(1 << toggle_bit(ep)); }
}

impl Pipe {
    fn new(ep: &Endpoint, speed: Speed, role: Role, iface: u8, (pointer, media): (Option<Layout>, Option<Media>)) -> Pipe {
        Pipe { ep: ep.addr, mps: ep.packet(speed), iv: ep.interval, handle: 0, role, pointer, media, held: 0, iface, lit: None, dark: false, on: false, errors: 0 }
    }
}

/// What a host controller driver provides to the USB core.
pub trait Hc {
    /// The controller gives a device its address, before the first descriptor is read (xHCI).
    const NUMBERS: bool = false;
    /// It reaches full- and low-speed devices behind a high-speed hub.
    const SPLITS: bool = false;
    fn ports(&self) -> u8;
    fn dma(&mut self) -> &mut Dma;
    /// Resets root port `p` (1-based). Returns the device speed if a device is connected and the port is
    /// enabled afterwards; `Err("")` when nothing is connected.
    fn reset_port(&mut self, p: u8) -> Result<Speed, &'static str>;
    /// Whether something is still plugged into root port `p`.
    fn connected(&mut self, p: u8) -> bool;
    /// Root ports where something was plugged in or out since the last call, and whether something is there now.
    fn port_events(&mut self) -> Vec<(u8, bool)>;
    /// Gives the device, which answers at address 0 after its reset, the address `a` (or, with [`Hc::NUMBERS`],
    /// one of the controller's choice) and sets `d.addr`.
    fn address(&mut self, d: &mut Dev, a: u8) -> Result<(), &'static str> {
        self.control(d, setup(0x00, 5, a as u16, 0, 0), 0).ok_or("SET_ADDRESS failed")?;
        d.addr = a;
        delay_ms(10);
        Ok(())
    }
    /// Endpoint 0's packet size turned out to be `d.mps0`.
    fn ep0(&mut self, _d: &Dev) -> bool { true }
    /// Endpoints of the configured device that will be used.
    fn open(&mut self, _d: &Dev, _eps: &[Endpoint]) -> Result<(), &'static str> { Ok(()) }
    /// Device `d` is a hub with so many ports and this think time.
    fn hub(&mut self, _d: &Dev, _ports: u8, _think: u8) {}
    /// The device is gone, or could not be set up: its memory and its address are free again.
    fn closed(&mut self, _d: &Dev) {}
    /// Control transfer on endpoint 0: the bytes moved. Direction comes from `setup[0]`; `buf` is the device
    /// address of a buffer of at least wLength bytes.
    fn control(&mut self, d: &Dev, setup: [u8; 8], buf: u64) -> Option<u32>;
    /// Bulk transfer on endpoint `ep` (bit 7 = IN) to or from device address `buf`: the bytes moved. Keeps
    /// toggles in `d`. When it fails, nothing of it is left with the controller.
    fn bulk(&mut self, d: &mut Dev, ep: u8, buf: u64, len: u32) -> Result<u32, Fault>;
    /// Begins a bulk transfer that may take as long as it likes, of at most `len` bytes, which lie in one page, to or from
    /// device address `buf`: how many it is, or 0 when it could not begin. One at a time on each pipe, which `bulk` never
    /// uses. (Nothing on the bus waits for it.)
    fn begin(&mut self, d: &mut Dev, s: &mut Stream, buf: u64, len: u32) -> u32;
    /// What became of it, once it is over: the bytes moved. After a fault the pipe is as after a failed `bulk`.
    fn begun(&mut self, d: &mut Dev, s: &mut Stream) -> Option<Result<u32, Fault>>;
    /// The pipe is not used any more: what was begun is taken back, and its memory is free.
    fn give_up(&mut self, d: &mut Dev, s: &mut Stream);
    /// The device's side of `ep` was started again: the controller's side starts with DATA0 too.
    fn restart(&mut self, d: &mut Dev, ep: u8) { d.restart(ep); }
    /// Starts polling an interrupt-IN endpoint of `d`. While one is polled, `d.pipes` may not have it.
    fn int_start(&mut self, d: &mut Dev, p: &mut Pipe) -> bool;
    /// Returns a completed interrupt report (its first bytes), if any, and re-arms the pipe. After a fault it
    /// stays idle until `int_resume`.
    fn int_poll(&mut self, d: &mut Dev, p: &mut Pipe) -> Option<Result<Report, Fault>>;
    fn int_resume(&mut self, d: &mut Dev, p: &mut Pipe);
}

pub fn setup(rt: u8, req: u8, value: u16, index: u16, len: u16) -> [u8; 8] {
    let (v, i, l) = (value.to_le_bytes(), index.to_le_bytes(), len.to_le_bytes());
    [rt, req, v[0], v[1], i[0], i[1], l[0], l[1]]
}

/// Hub port status bits (wPortStatus | wPortChange << 16).
const PS_CONNECTION: u32 = 1 << 0;
const PS_ENABLE: u32 = 1 << 1;
const PS_LOW: u32 = 1 << 9;
const PS_HIGH: u32 = 1 << 10;
const PS_C_CONNECTION: u32 = 1 << 16;
const PS_C_RESET: u32 = 1 << 20;
/// The change bits a CLEAR_FEATURE of the same number (16 to 20) takes back.
const PS_CHANGES: u32 = 0x1F << 16;

/// A zeroed page: (CPU address, device address); (0, 0) when there is none.
fn page<H: Hc>(hc: &mut H) -> (u64, u64) { let d = hc.dma(); let v = d.page(); (v, d.pa(v)) }

/// Ends the halt of `ep`, on both sides.
pub fn unhalt<H: Hc>(hc: &mut H, d: &mut Dev, ep: u8) {
    if !hc.connected(d.root) { return; }
    hc.control(d, setup(0x02, 1, 0, ep as u16, 0), 0); // CLEAR_FEATURE ENDPOINT_HALT
    hc.restart(d, ep);
}

fn string<H: Hc>(hc: &mut H, d: &Dev, idx: u8, (va, pa): (u64, u64)) -> String {
    if idx == 0 { return String::new(); }
    let ask = |hc: &mut H, n: u16| hc.control(d, setup(0x80, 6, 0x0300 | idx as u16, 0x0409, n), pa).map(|got| bytes(va, got.min(n as u32) as usize));
    let Some(head) = ask(hc, 2) else { return String::new() };
    let n = (head.first().copied().unwrap_or(0) as u16).clamp(2, 254) & !1;
    ask(hc, n).map_or_else(String::new, |b| usbdesc::string(&b))
}

// ------------------------------------------------------------ mass storage
/// Reset recovery (Bulk-Only Transport, 5.3.4): the stick forgets the command it was at.
fn recover<H: Hc>(hc: &mut H, d: &mut Dev) {
    if !hc.connected(d.root) { return; }
    hc.control(d, setup(0x21, 0xFF, 0, d.ifnum as u16, 0), 0);
    let (bi, bo) = (d.bulk_in, d.bulk_out);
    unhalt(hc, d, bi);
    unhalt(hc, d, bo);
}

/// One SCSI command; `len` bytes move to or from device address `buf`. How many the stick stands by, or None when
/// it refused the command or the command got lost.
fn scsi<H: Hc>(hc: &mut H, tag: &mut u32, d: &mut Dev, cb: &[u8], len: u32, buf: u64, out: bool) -> Option<u32> {
    let w = page(hc);
    if w.0 == 0 { return None; }
    *tag = tag.wrapping_add(1);
    let r = transport(hc, *tag, d, cb, len, buf, out, w);
    hc.dma().give_back(w.0);
    if r.is_err() { recover(hc, d); }
    r.ok().flatten()
}

/// The three steps of one command. `Err`: the stick has to be reset before it takes another.
fn transport<H: Hc>(hc: &mut H, tag: u32, d: &mut Dev, cb: &[u8], len: u32, buf: u64, out: bool, (w, wpa): (u64, u64)) -> Result<Option<u32>, ()> {
    let (bi, bo) = (d.bulk_in, d.bulk_out);
    let cbw = usbmsc::cbw(tag, len, !out, cb);
    // SAFETY: `w` is a page of the driver's DMA memory that nothing else uses.
    unsafe { core::ptr::copy_nonoverlapping(cbw.as_ptr(), w as *mut u8, cbw.len()) };
    if hc.bulk(d, bo, wpa, cbw.len() as u32) != Ok(cbw.len() as u32) { return Err(()); }
    let mut got = 0;
    if len > 0 {
        let ep = if out { bo } else { bi };
        match hc.bulk(d, ep, buf, len) {
            Ok(n) => got = n.min(len),
            // It ends the data early, or refuses the command; the status still comes (6.7).
            Err(Fault::Stall) => unhalt(hc, d, ep),
            Err(Fault::Silent) => return Err(()),
        }
    }
    let at = (w + 512, wpa + 512);
    let mut n = hc.bulk(d, bi, at.1, usbmsc::CSW as u32);
    if n == Err(Fault::Stall) { unhalt(hc, d, bi); }
    // Once more after a stall (6.7.2), or after the empty packet some sticks end their data with.
    if matches!(n, Err(Fault::Stall) | Ok(0)) { n = hc.bulk(d, bi, at.1, usbmsc::CSW as u32); }
    let n = n.map_err(|_| ())?.min(usbmsc::CSW as u32);
    match usbmsc::csw(&bytes(at.0, n as usize), tag) {
        Status::Good(left) => Ok(Some(got.min(len - left.min(len)))),
        Status::Failed => Ok(None),
        Status::Lost => Err(()),
    }
}

fn storage_probe<H: Hc>(hc: &mut H, tag: &mut u32, d: &mut Dev, (va, pa): (u64, u64)) {
    if let Some(n) = scsi(hc, tag, d, &[0x12, 0, 0, 0, 36, 0], 36, pa, false) {
        let mut b = bytes(va, n as usize);
        b.resize(36, b' ');
        d.scsi = format!("{} {}", usbcore::ascii(&b[8..16]), usbcore::ascii(&b[16..32]));
    }
    // After a reset (plug-in or S3 wake) the first media command gets CHECK CONDITION (unit attention):
    // read the sense data and retry.
    for _ in 0..4 {
        if scsi(hc, tag, d, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, pa, false) == Some(8) {
            let b = bytes(va, 8);
            let last = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64;
            d.capacity = Some((last + 1, u32::from_be_bytes([b[4], b[5], b[6], b[7]])));
            break;
        }
        if !hc.connected(d.root) { break; }
        let _ = scsi(hc, tag, d, &[0x03, 0, 0, 0, 18, 0], 18, pa, false);
        let _ = scsi(hc, tag, d, &[0x00, 0, 0, 0, 0, 0], 0, pa, false);
    }
    if d.capacity.is_some_and(|c| c.1 == 512) && scsi(hc, tag, d, &usbcore::rw10(0, 1, false), 512, pa, false) == Some(512) {
        let b = bytes(va, 512);
        d.sector0 = Some([b[510], b[511]]);
    }
}

// ------------------------------------------------------------ keyboards and mice
/// What the HID interface `i` says about its pointer, when it is a mouse or tablet that can be read, and about its keys for the
/// sound.
fn layout<H: Hc>(hc: &mut H, d: &Dev, i: &Interface, (va, pa): (u64, u64)) -> (Option<Layout>, Option<Media>) {
    let n = i.hid_report.min(4096);
    let Some(ep) = i.interrupt_in().filter(|_| n > 0) else { return (None, None) };
    let Some(got) = hc.control(d, setup(0x81, 6, 0x2200, i.number as u16, n), pa) else { return (None, None) };
    // One packet is read at a time: a longer report would be taken for two.
    let (said, longest) = (bytes(va, got.min(n as u32) as usize), ep.packet(d.speed) as usize);
    let mouse = Layout::parse(&said).filter(|p| p.bytes() <= longest);
    // A mouse of the boot kind that is not understood speaks that protocol, which has no such keys.
    let keys = Media::parse(&said, longest).filter(|_| mouse.is_some() || (i.sub, i.proto) != (1, 2));
    (mouse, keys)
}

/// Has the pipes of `d` polled that are to be.
fn listen<H: Hc>(hc: &mut H, kind: &str, d: &mut Dev) {
    let mut pipes = core::mem::take(&mut d.pipes);
    for p in &mut pipes {
        p.on = hc.int_start(d, p);
        if !p.on { usbcore::log(&format!("[ ok ] usb: {} port {}: interrupt pipe could not start", kind, d.path)); }
    }
    d.pipes = pipes;
}

/// Tells a keyboard which of its lights are on (HID 1.11, appendix C): a report of one byte, by SET_REPORT.
fn light<H: Hc>(hc: &mut H, d: &Dev, p: &mut Pipe, lights: u32) {
    let (va, pa) = page(hc);
    if va == 0 { return; }
    // SAFETY: `va` is a page of the driver's DMA memory that nothing else uses.
    unsafe { core::ptr::write_volatile(va as *mut u8, lights as u8) };
    p.dark = hc.control(d, setup(0x21, 9, 0x0200, p.iface as u16, 1), pa).is_none();
    p.lit = Some(lights);
    hc.dma().give_back(va);
}

// ------------------------------------------------------------ the bus
/// A USB bus driven by one host controller.
pub struct Bus<H: Hc> {
    pub hc: H,
    pub kind: &'static str,
    pub devices: Vec<Dev>,
    /// Devices came or went since the list was last published.
    pub changed: bool,
    /// Keyboards and mice that went: whatever was held on them is not any more.
    let_go: Vec<(Role, [u8; 2])>,
    /// Keys for the sound that were held on a device that went.
    let_go_media: u8,
    /// The lights that keyboards are to show (`sysabi::usb::LIGHT_*`).
    pub lights: u32,
    tag: u32,
}

impl<H: Hc> Bus<H> {
    pub fn new(hc: H, kind: &'static str) -> Self { Bus { hc, kind, devices: Vec::new(), changed: true, let_go: Vec::new(), let_go_media: 0, lights: 0, tag: 0 } }

    fn say(&self, l: String) { usbcore::log(&format!("[ ok ] usb: {}", l)); }

    pub fn enumerate(&mut self) { for p in 1..=self.hc.ports() { self.plug(p); } }

    /// Resets root port `p` and attaches what is there, with what is behind it if it is a hub.
    fn plug(&mut self, p: u8) {
        match self.hc.reset_port(p) {
            Ok(sp) => self.attach(Dev::new(sp, format!("{}", p), p, 0, None, None)),
            Err("") => {}
            Err(e) => self.say(format!("{} port {}: {}", self.kind, p, e)),
        }
    }

    /// Forgets the device at `path` and everything behind it. Returns whether there was one.
    pub fn unplug(&mut self, path: &str) -> bool {
        let mut any = false;
        let mut i = 0;
        while i < self.devices.len() {
            let p = &self.devices[i].path;
            if p == path || p.strip_prefix(path).is_some_and(|r| r.starts_with('.')) {
                let mut d = self.devices.remove(i);
                // What was held on a keyboard or a mouse is let go: no report will say so.
                self.let_go.extend(d.pipes.iter().filter(|p| p.role == Role::Keyboard || p.role == Role::Mouse && (p.pointer.is_some() || p.media.is_none())).map(|p| (p.role, [d.addr, p.ep])));
                self.let_go_media |= d.pipes.iter().fold(0, |h, p| h | p.held);
                if let Some(p) = d.printer.take() { p.gone(&mut self.hc, &mut d); }
                self.hc.closed(&d);
                any = true;
            } else { i += 1; }
        }
        any
    }

    /// Devices plugged into root ports or pulled out of them.
    pub fn hot_plug(&mut self) {
        for (p, there) in self.hc.port_events() {
            if self.unplug(&format!("{}", p)) {
                self.say(format!("hot plug: device removed from port {}", p));
                self.changed = true;
            }
            if there {
                self.plug(p);
                self.say(format!("hot plug: device connected on port {}", p));
                self.changed = true;
            }
        }
    }

    /// Sets up the device that was just reset and, if it is a hub, what is behind it.
    fn attach(&mut self, mut d: Dev) {
        let free = (1..=127).find(|a| !self.devices.iter().any(|d| d.addr == *a));
        let buf = page(&mut self.hc);
        let r = match free {
            None => Err("out of USB addresses"),
            _ if buf.0 == 0 => Err("out of DMA memory"),
            Some(a) => self.configure(&mut d, a, buf),
        };
        self.hc.dma().give_back(buf.0);
        if let Err(e) = r {
            self.hc.closed(&d);
            return self.say(format!("{} port {}: {}", self.kind, d.path, e));
        }
        self.say(format!("{} port {} addr {}: {:04x}:{:04x} {} {} - {}, {}", self.kind, d.path, d.addr, d.vendor, d.product,
            d.maker, d.name, d.iface, d.speed.name()));
        let (hub, addr) = (d.class == 9, d.addr);
        self.devices.push(d);
        if hub { self.hub(addr); }
    }

    fn configure(&mut self, d: &mut Dev, a: u8, buf: (u64, u64)) -> Result<(), &'static str> {
        let (va, pa) = buf;
        let hc = &mut self.hc;
        if H::NUMBERS { hc.address(d, a)?; }
        // The first 8 bytes of the device descriptor give endpoint 0's packet size.
        let got = hc.control(d, setup(0x80, 6, 0x0100, 0, 8), pa).ok_or("device descriptor (8 bytes) failed")?;
        let mps0 = d.speed.mps0(if got >= 8 { bytes(va, 8)[7] } else { 0 });
        if mps0 != d.mps0 { d.mps0 = mps0; if !hc.ep0(d) { return Err("endpoint 0's packet size was refused"); } }
        if !H::NUMBERS { hc.address(d, a)?; }
        let got = hc.control(d, setup(0x80, 6, 0x0100, 0, 18), pa).ok_or("device descriptor failed")?;
        let desc = usbdesc::Device::parse(&bytes(va, got.min(18) as usize));
        (d.class, d.vendor, d.product) = (desc.class, desc.vendor, desc.product);
        d.maker = string(hc, d, desc.maker, buf);
        d.name = string(hc, d, desc.name, buf);
        let head = hc.control(d, setup(0x80, 6, 0x0200, 0, 9), pa).ok_or("config descriptor failed")?;
        if head < 9 { return Err("invalid configuration length"); }
        let b = bytes(va, 9);
        let total = u16::from_le_bytes([b[2], b[3]]).clamp(9, 4096);
        let got = hc.control(d, setup(0x80, 6, 0x0200, 0, total), pa).ok_or("config descriptor failed")?;
        let c = bytes(va, got.min(total as u32) as usize);
        let cfg = Config::parse(&c).ok_or("invalid configuration descriptor")?;
        hc.control(d, setup(0x00, 9, cfg.value as u16, 0, 0), 0).ok_or("SET_CONFIGURATION failed")?;
        let none = Interface::default();
        let first = cfg.interfaces.first().unwrap_or(&none);
        let printer = cfg.printer();
        if d.class == 0 { d.class = first.class; }
        let (mut eps, mut texts): (Vec<Endpoint>, Vec<String>) = (Vec::new(), Vec::new());
        for i in core::iter::once(first).chain(cfg.interfaces.iter().skip(1)) {
            let main = texts.is_empty();
            // What says it is a hub is only that: its input pipe tells of its ports.
            if d.class == 9 {
                if let Some(ep) = i.interrupt_in() { eps.push(ep); d.pipes.push(Pipe::new(&ep, d.speed, Role::Other, i.number, (None, None))); }
                texts.push(String::from(class_name(i.class, i.sub, i.proto)));
                break;
            }
            // Any interface may be a keyboard, a mouse, a stick or a printer, or have keys for the sound, as a second one of
            // keyboards and one of headsets does. The others are left alone: mice have settings.
            let local = usbcore::local_role(i.class, i.sub, i.proto);
            let (mouse, keys) = if local == Role::Mouse { layout(hc, d, i, buf) } else { (None, None) };
            let boot = (i.sub, i.proto) == (1, 2);
            if !main && (local == Role::Other || local == Role::Mouse && mouse.is_none() && keys.is_none() && !boot) { continue; }
            // devd chooses while it runs (checked by the kernel against the class); at boot the driver's own match.
            let path = if main { d.path.clone() } else { format!("{}:{}", d.path, i.number) };
            let role = usbcore::choose(&path, d.vendor, d.product, i.class, i.sub, i.proto);
            let mut text = String::from(class_name(i.class, i.sub, i.proto));
            if main {
                d.role = role;
                if cfg.modem { text.push_str(" / CDC MBIM modem (detected only)"); }
                else if let Some(cam) = uvc::summary(&c) { text = cam; }
            }
            let fresh = |ep: &Endpoint| !eps.iter().any(|e| e.addr == ep.addr);
            match role {
                Role::Keyboard | Role::Mouse => {
                    // It says itself where its reports have the wheel and how fine they are. The boot protocol, which a
                    // boot mouse can always speak, has neither; other HID devices are only a mouse if they say so.
                    let (mouse, keys) = if role == Role::Mouse { (mouse, keys) } else { (None, None) };
                    if role == Role::Mouse && mouse.is_none() && keys.is_none() && !boot { text.push_str(" (not a keyboard or mouse; not used)"); }
                    else if let Some(ep) = i.interrupt_in().filter(|ep| fresh(ep) && d.pipes.len() < MAX_PIPES) {
                        if let Some(p) = &mouse { text.push_str(if p.absolute() { " (places on the screen)" } else if p.wheel() { " with a wheel" } else { "" }); }
                        if keys.is_some() { text.push_str(" (keys for the sound)"); }
                        if i.sub == 1 { hc.control(d, setup(0x21, 0x0B, mouse.is_some() as u16, i.number as u16, 0), 0); } // SET_PROTOCOL: 0 is boot
                        hc.control(d, setup(0x21, 0x0A, 0, i.number as u16, 0), 0); // SET_IDLE
                        eps.push(ep);
                        d.pipes.push(Pipe::new(&ep, d.speed, role, i.number, (mouse, keys)));
                    }
                }
                Role::Storage => if let (Some(bo), Some(bi), 0) = (i.bulk_out().filter(&fresh), i.bulk_in().filter(&fresh), d.bulk_out) {
                    (d.bulk_in, d.bin_mps) = (bi.addr, bi.packet(d.speed));
                    (d.role, d.ifnum, d.bulk_out, d.bout_mps) = (role, i.number, bo.addr, bo.packet(d.speed));
                    eps.extend([bi, bo]);
                },
                // One of its interfaces, in the setting it is spoken to best.
                Role::Printer => if let Some(w) = printer.filter(|w| w.number == i.number && w.bulk_out().is_some_and(|e| fresh(&e)) && w.bulk_in().is_none_or(|e| fresh(&e))) {
                    let got = hc.control(d, setup(0xA1, 0, 0, (w.number as u16) << 8 | w.alt as u16, 1024), pa); // GET_DEVICE_ID
                    let mut id = PrinterId::parse(&bytes(va, got.unwrap_or(0).min(1024) as usize));
                    if id.name.is_empty() { id.name = String::from(format!("{} {}", d.maker, d.name).trim()); }
                    let serial = string(hc, d, desc.serial, buf);
                    let tag = if serial.is_empty() { 0 } else { usbdesc::tag(&serial) };
                    eps.extend(w.bulk_out().into_iter().chain(w.bulk_in()));
                    d.printer = Printer::new(w, d.speed, id, tag);
                    if let Some(p) = &d.printer { text = format!("Printer{}", p.about()); }
                },
                Role::Other | Role::Media => {}
            }
            texts.push(text);
        }
        d.iface = texts.join(" + ");
        if !eps.is_empty() { hc.open(d, &eps)?; }
        if d.printer.as_ref().is_some_and(|p| !p.choose(hc, d)) { return Err("the printer refused the setting it offers"); }
        // A hub is listened to once its ports were looked at.
        if d.class != 9 { listen(hc, self.kind, d); }
        if d.role == Role::Storage && d.bulk_in != 0 {
            storage_probe(hc, &mut self.tag, d, buf);
            if d.capacity.is_none() { self.say(format!("{} address {}: READ CAPACITY failed", self.kind, d.addr)); }
        }
        Ok(())
    }

    // ------------------------------------------------------------ hubs
    fn at(&self, addr: u8) -> Option<usize> { self.devices.iter().position(|d| d.addr == addr) }

    /// Powers and inspects every port of the hub at `addr`, attaches what is behind them and listens for changes.
    fn hub(&mut self, addr: u8) {
        let Some(i) = self.at(addr) else { return };
        let d = &self.devices[i];
        let (path, fast) = (d.path.clone(), d.speed >= Speed::Super);
        if d.depth() >= HUB_DEPTH { return self.say(format!("{} hub {}: too many hubs behind each other; not used", self.kind, path)); }
        let (va, pa) = page(&mut self.hc);
        if va == 0 { return; }
        if fast { self.hc.control(d, setup(0x20, 12, d.depth() as u16, 0, 0), 0); } // SET_HUB_DEPTH
        let what = if fast { 0x2A00 } else { 0x2900 };
        let desc = self.hc.control(d, setup(0xA0, 6, what, 0, 8), pa).and_then(|n| usbdesc::hub(&bytes(va, n.min(8) as usize)));
        self.hc.dma().give_back(va);
        let Some((n, power_ms, think)) = desc else { return self.say(format!("{} hub {}: GET_DESCRIPTOR(hub) failed", self.kind, path)) };
        self.hc.hub(d, n, think);
        for p in 1..=n { self.hc.control(d, setup(0x23, 3, 8, p as u16, 0), 0); } // SET_FEATURE PORT_POWER
        delay_ms(power_ms);
        self.devices[i].hub_ports = n;
        self.devices[i].iface = format!("Hub, {} ports", n);
        for p in 1..=n { self.hub_port(addr, p, true); }
        // What came before stays in place while others are attached and dropped behind it, but look again.
        let Some(i) = self.at(addr) else { return };
        listen(&mut self.hc, self.kind, &mut self.devices[i]);
    }

    fn port_status(&mut self, i: usize, p: u8) -> Option<u32> {
        let (va, pa) = page(&mut self.hc);
        if va == 0 { return None; }
        let got = self.hc.control(&self.devices[i], setup(0xA3, 0, 0, p as u16, 4), pa);
        let st = bytes(va, 4);
        self.hc.dma().give_back(va);
        (got? >= 4).then(|| u32::from_le_bytes([st[0], st[1], st[2], st[3]]))
    }

    /// Looks at port `p` of the hub at `addr`: drops what left it, and resets and attaches what came. `first`: the
    /// hub is new, so what is there came.
    fn hub_port(&mut self, addr: u8, p: u8, first: bool) {
        let Some(i) = self.at(addr) else { return };
        let Some(st) = self.port_status(i, p) else { return };
        // Take the changes back, or the hub reports them again and again.
        for bit in 16..=20 { if st & PS_CHANGES & 1 << bit != 0 { self.hc.control(&self.devices[i], setup(0x23, 1, bit, p as u16, 0), 0); } }
        if !first && st & PS_C_CONNECTION == 0 { return; }
        let (path, route, depth, root, hub_speed, tt) = { let d = &self.devices[i]; (d.path.clone(), d.route, d.depth(), d.root, d.speed, d.tt) };
        let child = format!("{}.{}", path, p);
        if self.unplug(&child) { self.say(format!("hot plug: device removed from port {}", child)); self.changed = true; }
        // Only devices behind this hub went, and each of those comes after it.
        if st & PS_CONNECTION == 0 { return; }
        self.hc.control(&self.devices[i], setup(0x23, 3, 4, p as u16, 0), 0); // SET_FEATURE PORT_RESET
        let mut st = 0;
        for _ in 0..20 {
            delay_ms(10);
            match self.port_status(i, p) { Some(s) => st = s, None => break }
            if st & PS_C_RESET != 0 { break; }
        }
        self.hc.control(&self.devices[i], setup(0x23, 1, 20, p as u16, 0), 0); // CLEAR C_PORT_RESET
        delay_ms(10); // reset recovery
        if st & PS_ENABLE == 0 { return self.say(format!("{} hub {}: hub port {}: device did not enable after reset", self.kind, path, p)); }
        // Behind a SuperSpeed hub everything is SuperSpeed (its bit 9 is port power); others say what it is.
        let sp = if hub_speed >= Speed::Super { Speed::Super } else if st & PS_LOW != 0 { Speed::Low } else if st & PS_HIGH != 0 { Speed::High } else { Speed::Full };
        let tt = if sp > Speed::Full { None } else if hub_speed == Speed::High { Some((addr, p)) } else { tt };
        if tt.is_some() && !H::SPLITS {
            return self.say(format!("{} port {}: {} device behind a high-speed hub needs split transactions (not supported)", self.kind, child, sp.name()));
        }
        let route = route | (p.min(15) as u32) << (4 * depth.min(4));
        self.attach(Dev::new(sp, child.clone(), root, route, Some((addr, p)), tt));
        if !first { self.say(format!("hot plug: device connected on port {}", child)); self.changed = true; }
    }

    // ------------------------------------------------------------ storage
    /// SCSI READ(10)/WRITE(10) of `n` sectors at device address `bp` on the stick at USB address `id`. True when
    /// the stick moved all of it and says so.
    pub fn rw(&mut self, id: u8, lba: u32, n: u16, bp: u64, write: bool) -> bool {
        let Some(d) = self.devices.iter_mut().find(|d| d.addr == id && d.role == Role::Storage) else { return false };
        let len = n as u32 * 512;
        scsi(&mut self.hc, &mut self.tag, d, &usbcore::rw10(lba, n, write), len, bp, write) == Some(len)
    }

    pub fn sync(&mut self, id: u8) -> bool {
        let Some(d) = self.devices.iter_mut().find(|d| d.addr == id && d.role == Role::Storage) else { return false };
        scsi(&mut self.hc, &mut self.tag, d, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, 0, false).is_some()
    }

    pub fn sticks(&self) -> Vec<Stick> {
        self.devices.iter().filter(|d| d.role == Role::Storage).filter_map(|d| match d.capacity {
            Some((b, 512)) => Some(Stick { id: d.addr, sectors: b, model: String::from(format!("{} {}", d.maker, d.name).trim()), serial: String::new() }),
            Some((_, bs)) => { self.say(format!("{} address {} has {}-byte blocks (only 512 is supported)", self.kind, d.addr, bs)); None }
            None => None,
        }).collect()
    }

    // ------------------------------------------------------------ printers
    /// The printers: (address, vendor, product, name, languages, tag, speaks IPP).
    pub fn printers(&self) -> impl Iterator<Item = (u8, u16, u16, &str, &str, u16, bool)> {
        self.devices.iter().filter_map(|d| { let p = d.printer.as_ref()?; Some((d.addr, d.vendor, d.product, p.id.name.as_str(), p.id.reads.as_str(), p.tag, p.ipp)) })
    }

    /// The print daemon's line to the printer at `addr`.
    pub fn connect(&mut self, addr: u8, chan: Chan) {
        let Some(d) = self.devices.iter_mut().find(|d| d.addr == addr) else { return };
        if let Some(mut p) = d.printer.take() { p.connect(&mut self.hc, d, chan); d.printer = Some(p); }
    }

    /// What goes to printers and comes from them. (Something moved, a line is open: then `LINE_MS` is the longest sleep.)
    pub fn print(&mut self) -> (bool, bool) {
        let (mut moved, mut open) = (false, false);
        for d in self.devices.iter_mut().filter(|d| d.printer.as_ref().is_some_and(Printer::open)) {
            let Some(mut p) = d.printer.take() else { continue };
            moved |= p.serve(&mut self.hc, d, aurora_userland::uptime_ms());
            open |= p.open();
            d.printer = Some(p);
        }
        (moved, open)
    }

    // ------------------------------------------------------------ input
    /// Completed HID reports as (role, which one, report): a keyboard's boot report, a mouse's movement (`sysabi::usb::Motion`).
    /// Hubs' reports are followed up here.
    pub fn poll(&mut self) -> Vec<(Role, [u8; 2], [u8; 8])> {
        self.hot_plug();
        let mut out = Vec::new();
        for (role, from) in self.let_go.drain(..) { out.push((role, from, [0; 8])); }
        if self.let_go_media != 0 { out.push((Role::Media, [0; 2], [0, core::mem::take(&mut self.let_go_media), 0, 0, 0, 0, 0, 0])); }
        let mut hubs = Vec::new();
        for d in self.devices.iter_mut() {
            let mut changed = 0;
            let mut pipes = core::mem::take(&mut d.pipes);
            for p in pipes.iter_mut().filter(|p| p.on) {
                if p.role == Role::Keyboard && !p.dark && p.lit != Some(self.lights) { light(&mut self.hc, d, p, self.lights); }
                let from = [d.addr, p.ep];
                for _ in 0..8 {
                    match self.hc.int_poll(d, p) {
                        None => break,
                        Some(Ok(r)) => {
                            p.errors = 0;
                            match p.role {
                                Role::Keyboard => out.push((p.role, from, r.first())),
                                Role::Mouse => {
                                    let m = match (&p.pointer, &p.media) { (Some(l), _) => l.read(r.bytes()), (None, None) => pointer::boot(r.bytes()), _ => None };
                                    if let Some(m) = m { out.push((p.role, from, m.record())); }
                                    if let Some(k) = &p.media {
                                        let now = k.read(r.bytes(), p.held);
                                        if now != p.held { out.push((Role::Media, from, [now & !p.held, p.held & !now, 0, 0, 0, 0, 0, 0])); p.held = now; }
                                    }
                                }
                                _ => changed |= u16::from_le_bytes([r.b[0], r.b[1]]),
                            }
                        }
                        Some(Err(_)) => {
                            p.errors += 1;
                            if p.errors >= INPUT_TRIES {
                                p.on = false;
                                usbcore::log(&format!("[warn] usb: {} port {}: its input failed {} times in a row; not read any more", self.kind, d.path, INPUT_TRIES));
                                break;
                            }
                            unhalt(&mut self.hc, d, p.ep);
                            self.hc.int_resume(d, p);
                            break;
                        }
                    }
                }
            }
            d.pipes = pipes;
            if changed != 0 { hubs.push((d.addr, changed)); }
        }
        for (addr, ports) in hubs { for p in 1..=15 { if ports & 1 << p != 0 { self.hub_port(addr, p, false); } } }
        out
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
