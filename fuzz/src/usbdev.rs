//! A host controller with devices on it that answer as they please, for the USB drivers' shared code (`usbbus`).
//! The devices know the right answer to every request; bytes of the input decide when they give another one.
//!
//! What is checked on the way: no transfer reaches outside the driver's memory, or names a device, an endpoint or
//! a packet size that does not exist; a halted pipe is only used again once it was started on both sides; a sector
//! that is reported as read (or written) is what the stick holds; and a device that goes takes nothing with it.
use crate::usbbus::{self, Bus, Dev, Fault, Hc, Report, Speed};
use crate::usbcore::{Boxes, Dma};
use crate::usbdesc::Endpoint;
use aurora_userland::drv::{self, rd32, wr32, wr8};
use aurora_userland::sysabi::{self, blk, usb};
use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};

const PAGES: usize = 96;

/// The input, read a byte at a time; zeros after its end.
pub struct Script<'a> { data: &'a [u8], at: usize }
impl Script<'_> {
    fn next(&mut self) -> u8 { let b = self.data.get(self.at).copied().unwrap_or(0); self.at += 1; b }
    fn over(&self) -> bool { self.at >= self.data.len() }
    /// Fills `b` with what is left of the input.
    fn fill(&mut self, b: &mut [u8]) { for x in b { *x = self.next(); } }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind { Keyboard, Mouse, Receiver, Stick, Hub, Odd, Printer, Plain, Talker }

/// A pipe other than endpoint 0: whether the device halted it, and whether the driver's side was started since.
#[derive(Clone, Copy, Default)]
struct Pipe { ep: u8, mps: u16, halted: bool, stale: bool }

struct Device {
    /// Its own for good: an address goes to another device when it is gone.
    born: u32, addr: u8, kind: Kind, speed: Speed, pipes: Vec<Pipe>, open: Vec<u8>,
    /// What a stick has been asked: (tag, SCSI command, bytes, bytes moved), and the sectors written to it.
    command: Option<(u32, [u8; 16], u32, u32)>, sectors: BTreeMap<u32, [u8; 512]>, attention: bool,
    /// The interrupt pipes that are listened to, and those of them that failed and were not started again.
    listening: Vec<u8>, failed: Vec<u8>,
    /// The setting of a printer that is chosen, the transfers it is at (endpoint, address, length), what it was given in one
    /// piece since it was last reset, and what it has to say.
    setting: u8, slow: Vec<(u8, u64, u32)>, given: Vec<u8>, answer: VecDeque<u8>,
    /// The lights a keyboard was told, each time.
    lit: Vec<u8>,
    /// Without paper: it takes nothing.
    empty: bool,
    /// It described itself otherwise than it is; the driver can only go by that.
    lied: bool,
    /// Whatever it is asked for fails.
    broken: bool,
}

/// What sector `lba` of a stick holds until it is written.
fn sector(lba: u32) -> [u8; 512] { std::array::from_fn(|i| (lba.wrapping_mul(31) as usize ^ i ^ i >> 8) as u8) }

/// `X`: the controller numbers its devices itself, as xHCI does.
pub struct Fake<'a, const X: bool> {
    script: Script<'a>, dma: Dma, devices: Vec<Device>,
    /// The device that was reset and has no address yet.
    fresh: Option<Device>,
}

impl<const X: bool> Fake<'_, X> {
    fn device(&mut self, speed: Speed) -> Device {
        let kind = [Kind::Stick, Kind::Keyboard, Kind::Hub, Kind::Odd, Kind::Mouse, Kind::Receiver, Kind::Printer, Kind::Plain, Kind::Talker][self.script.next() as usize % 9];
        Device { born: BORN.replace(BORN.get() + 1), addr: 0, kind, speed, pipes: Vec::new(), open: Vec::new(), command: None, lit: Vec::new(), sectors: BTreeMap::new(), attention: true, listening: Vec::new(), failed: Vec::new(), setting: 0, slow: Vec::new(), given: Vec::new(), answer: VecDeque::new(), empty: false, lied: false, broken: false }
    }
    fn at(&self, addr: u8) -> usize { self.devices.iter().position(|d| d.addr == addr).unwrap_or_else(|| panic!("no device {addr}")) }
}

fn put(pa: u64, b: &[u8]) {
    let p = drv::reach(pa, b.len()).expect("a transfer outside the driver's memory");
    // SAFETY: `reach` found these bytes in one block.
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len()) };
}
fn get(pa: u64, n: usize) -> Vec<u8> {
    let p = drv::reach(pa, n).expect("a transfer outside the driver's memory");
    // SAFETY: `reach` found these bytes in one block.
    unsafe { core::slice::from_raw_parts(p, n) }.to_vec()
}

/// The report descriptor of a mouse: report 1 with two buttons, 12-bit X and Y, and a wheel.
const MOUSE: [u8; 58] = [0x05, 1, 0x09, 2, 0xA1, 1, 0x85, 1, 0x05, 9, 0x19, 1, 0x29, 2, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 2, 0x81, 2, 0x75, 6, 0x95, 1, 0x81, 3,
    0x05, 1, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x16, 1, 0xF8, 0x26, 0xFF, 7, 0x75, 12, 0x95, 3, 0x81, 6, 0x75, 4, 0x95, 1, 0x81, 3, 0xC0, 0xC0];

/// The report descriptor of volume keys.
const KEYS: [u8; 23] = [0x05, 12, 0x09, 1, 0xA1, 1, 0x15, 0, 0x26, 0xFF, 3, 0x19, 0, 0x2A, 0xFF, 3, 0x75, 16, 0x95, 1, 0x81, 0, 0xC0];

/// The descriptors a device of this kind has.
fn configuration(kind: Kind, speed: Speed) -> Vec<u8> {
    let bulk = match speed { Speed::Low | Speed::Full => 64u16, Speed::High => 512, _ => 1024 }.to_le_bytes();
    let mut c = vec![9, 2, 0, 0, 1, 1, 0, 0x80, 50];
    match kind {
        Kind::Keyboard => { c.extend([9, 4, 0, 0, 1, 3, 1, 1, 0]); c.extend([7, 5, 0x81, 3, 8, 0, 10]); }
        Kind::Mouse => { c.extend([9, 4, 0, 0, 1, 3, 1, 2, 0]); c.extend([9, 0x21, 0x11, 1, 0, 1, 0x22, MOUSE.len() as u8, 0]); c.extend([7, 5, 0x81, 3, 8, 0, 10]); }
        // A receiver for wireless devices: a keyboard, its volume keys, a stick with the software, and a mouse.
        Kind::Receiver => {
            c[4] = 4;
            c.extend([9, 4, 0, 0, 1, 3, 1, 1, 0]); c.extend([7, 5, 0x81, 3, 8, 0, 10]);
            c.extend([9, 4, 1, 0, 1, 3, 0, 0, 0]); c.extend([9, 0x21, 0x11, 1, 0, 1, 0x22, KEYS.len() as u8, 0]); c.extend([7, 5, 0x83, 3, 8, 0, 10]);
            c.extend([9, 4, 2, 0, 2, 8, 6, 0x50, 0]); c.extend([7, 5, 0x84, 2, bulk[0], bulk[1], 0]); c.extend([7, 5, 0x04, 2, bulk[0], bulk[1], 0]);
            c.extend([9, 4, 3, 0, 1, 3, 1, 2, 0]); c.extend([9, 0x21, 0x11, 1, 0, 1, 0x22, MOUSE.len() as u8, 0]); c.extend([7, 5, 0x82, 3, 8, 0, 10]);
        }
        // One that speaks IPP in its second setting, and has a card reader; one that only listens; and one that talks back.
        Kind::Printer => {
            c[4] = 2;
            c.extend([9, 4, 0, 0, 2, 7, 1, 2, 0]); c.extend([7, 5, 0x01, 2, bulk[0], bulk[1], 0]); c.extend([7, 5, 0x81, 2, bulk[0], bulk[1], 0]);
            c.extend([9, 4, 0, 1, 2, 7, 1, 4, 0]); c.extend([7, 5, 0x02, 2, bulk[0], bulk[1], 0]); c.extend([7, 5, 0x82, 2, bulk[0], bulk[1], 0]);
            c.extend([9, 4, 1, 0, 2, 8, 6, 0x50, 0]); c.extend([7, 5, 0x84, 2, bulk[0], bulk[1], 0]); c.extend([7, 5, 0x04, 2, bulk[0], bulk[1], 0]);
        }
        Kind::Plain => { c.extend([9, 4, 0, 0, 1, 7, 1, 1, 0]); c.extend([7, 5, 0x01, 2, bulk[0], bulk[1], 0]); }
        Kind::Talker => { c.extend([9, 4, 0, 0, 2, 7, 1, 2, 0]); c.extend([7, 5, 0x01, 2, bulk[0], bulk[1], 0]); c.extend([7, 5, 0x81, 2, bulk[0], bulk[1], 0]); }
        Kind::Hub => { c.extend([9, 4, 0, 0, 1, 9, 0, 0, 0]); c.extend([7, 5, 0x81, 3, 2, 0, 12]); }
        _ => { c.extend([9, 4, 0, 0, 2, 8, 6, 0x50, 0]); c.extend([7, 5, 0x82, 2, bulk[0], bulk[1], 0]); c.extend([7, 5, 0x01, 2, bulk[0], bulk[1], 0]); }
    }
    let n = (c.len() as u16).to_le_bytes();
    (c[2], c[3]) = (n[0], n[1]);
    c
}

fn text(s: &str) -> Vec<u8> {
    let mut b = vec![2 + 2 * s.len() as u8, 3];
    b.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
    b
}

/// The honest answer to a request for data, if this kind of device has one.
fn answer(d: &Device, s: &[u8; 8], port: u32) -> Option<Vec<u8>> {
    Some(match (s[0], s[1], s[3]) {
        (0x80, 6, 1) => vec![18, 1, 0, 2, if d.kind == Kind::Hub { 9 } else { 0 }, 0, 0, if d.speed >= Speed::Super { 9 } else { d.speed.first_mps0() as u8 },
            0xF4, 0x46, 1, 0, 0, 1, 1, 2, 3, 1],
        (0x80, 6, 2) => configuration(d.kind, d.speed),
        (0x80, 6, 3) => text(if s[2] == 1 { "Aurora" } else { "Test" }),
        (0x81, 6, 0x22) if d.kind == Kind::Mouse || d.kind == Kind::Receiver && s[4] == 3 => MOUSE.to_vec(),
        (0x81, 6, 0x22) if d.kind == Kind::Receiver && s[4] == 1 => KEYS.to_vec(),
        (0xA1, 0, _) if matches!(d.kind, Kind::Printer | Kind::Plain | Kind::Talker) => [&[0, 41][..], b"MFG:Aurora;MDL:Test;CMD:PCL,PDF;SN:123;;"].concat(),
        (0xA1, 1, _) if matches!(d.kind, Kind::Plain | Kind::Talker) => vec![if d.empty { usb::PORT_NO_PAPER } else { usb::PORT_NO_ERROR | usb::PORT_SELECTED }],
        (0xA0, 6, 0x29 | 0x2A) => vec![9, s[3], 4, 0, 0, 10, 0, 0],
        (0xA3, 0, _) => port.to_le_bytes().to_vec(),
        _ => return None,
    })
}

impl<const X: bool> Hc for Fake<'_, X> {
    const NUMBERS: bool = X;
    const SPLITS: bool = X;
    fn ports(&self) -> u8 { 3 }
    fn dma(&mut self) -> &mut Dma { &mut self.dma }

    fn reset_port(&mut self, p: u8) -> Result<Speed, &'static str> {
        assert!((1..=3).contains(&p));
        let sp = match self.script.next() % 8 {
            0 => return Err(""), 1 => return Err("port did not enable"),
            2 => Speed::Low, 3 => Speed::Full, 4 => Speed::Super, 5 => Speed::SuperPlus, _ => Speed::High,
        };
        self.fresh = Some(self.device(sp));
        Ok(sp)
    }
    fn connected(&mut self, p: u8) -> bool { assert!((1..=3).contains(&p)); self.script.next() != 1 }
    fn port_events(&mut self) -> Vec<(u8, bool)> {
        let b = self.script.next();
        if b & 0xC0 == 0xC0 { vec![(b % 3 + 1, b & 4 != 0)] } else { Vec::new() }
    }

    fn address(&mut self, d: &mut Dev, a: u8) -> Result<(), &'static str> {
        if X {
            if self.script.next() == 1 { return Err("Enable Slot failed"); }
            // The lowest free slot, of which there are fewer than addresses.
            d.addr = (1..=16).find(|a| !self.devices.iter().any(|d| d.addr == *a)).ok_or("invalid slot")?;
        } else {
            self.control(d, crate::usbbus::setup(0, 5, a as u16, 0, 0), 0).ok_or("SET_ADDRESS failed")?;
            d.addr = a;
        }
        let Some(mut new) = self.fresh.take() else { d.addr = 0; return Err("nothing was reset") };
        assert!((1..=127).contains(&d.addr) && !self.devices.iter().any(|x| x.addr == d.addr), "address {} twice", d.addr);
        (new.addr, new.speed) = (d.addr, d.speed);
        self.devices.push(new);
        Ok(())
    }

    fn open(&mut self, d: &Dev, eps: &[Endpoint]) -> Result<(), &'static str> {
        if self.script.next() == 1 { return Err("Configure Endpoint failed"); }
        let i = self.at(d.addr);
        for e in eps {
            assert!(e.addr & 0xF != 0, "endpoint 0 is not one to open");
            let mps = e.packet(d.speed);
            self.devices[i].pipes.push(Pipe { ep: e.addr, mps, ..Pipe::default() });
            self.devices[i].open.push(e.addr);
        }
        Ok(())
    }
    fn hub(&mut self, d: &Dev, ports: u8, think: u8) { self.at(d.addr); assert!(ports <= 15 && think <= 3); }
    fn closed(&mut self, d: &Dev) {
        // The driver's own memory for the pipes comes back with the device.
        for p in &d.pipes { self.dma.give_back(p.handle); }
        if let Some(x) = self.devices.iter().find(|x| x.addr == d.addr) { assert!(x.slow.is_empty(), "a transfer to a device that is gone was not taken back"); }
        self.devices.retain(|x| x.addr != d.addr);
    }

    fn control(&mut self, d: &Dev, s: [u8; 8], buf: u64) -> Option<u32> {
        let len = u16::from_le_bytes([s[6], s[7]]) as usize;
        assert!(if len > 0 { buf % 4096 + len as u64 <= 4096 } else { buf == 0 }, "{len} bytes at {buf:#x}");
        if len > 0 { get(buf, len); }
        let how = self.script.next();
        let port = if s[0] == 0xA3 { self.script.next() as u32 } else { 0 };
        // A port of a hub is reset: whatever is there answers at address 0 now.
        if s[..3] == [0x23, 3, 4] && how != 1 { self.fresh = Some(self.device(d.speed)); }
        let dev = if d.addr == 0 { self.fresh.as_mut()? } else { let i = self.at(d.addr); &mut self.devices[i] };
        if s[..2] == [0x02, 1] {
            // CLEAR_FEATURE ENDPOINT_HALT. The driver has to start its own side too before it goes on.
            if how == 1 { return None; }
            let p = dev.pipes.iter_mut().find(|p| p.ep == s[4]).expect("a pipe that was never opened");
            (p.halted, p.stale) = (false, true);
            return Some(0);
        }
        if s[..2] == [0x21, 0xFF] { dev.command = None; }
        if s[..2] == [0x01, 11] { if how == 1 { return None; } assert!(dev.lied || dev.kind == Kind::Printer && s[2..5] == [1, 0, 0], "a setting nobody offers"); dev.setting = s[2]; return Some(0); }
        // Reset by its class: it forgets the job it was at.
        if s[..2] == [0x21, 2] { assert!(dev.slow.is_empty()); if how != 1 { dev.given.clear(); dev.answer.clear(); } }
        if len == 0 { return (how != 1).then_some(0); }
        if s[0] & 0x80 == 0 {
            // The one thing a device is told with data: the lights of its keyboard. How 1: it has none.
            // (The kernel of these tests takes anything for a keyboard; the real one goes by the class.)
            assert!(s == [0x21, 9, 0, 2, s[4], 0, 1, 0], "{:?} is told {s:?}", dev.kind);
            if how == 1 { return None; }
            dev.lit.push(get(buf, 1)[0]);
            return Some(1);
        }
        let honest = answer(dev, &s, 3 | (port & 0x30) << 5 | (port & 0xF) << 16 | 1 << 20);
        let mut b = honest.clone().unwrap_or_default();
        match how {
            1 => return None,
            // Other bytes than the right ones, or other words altogether.
            2 => { let (at, x) = (self.script.next() as usize, self.script.next()); if let Some(y) = b.get_mut(at) { *y = x; } }
            3 => { b = vec![0; self.script.next() as usize]; self.script.fill(&mut b); }
            4 => { let n = self.script.next() as usize; b.truncate(n); }
            _ => {}
        }
        b.truncate(len);
        if s[..2] == [0x80, 6] && s[3] == 2 { let mut h = honest.unwrap_or_default(); h.truncate(len); dev.lied = b != h; }
        put(buf, &b);
        Some(b.len() as u32)
    }

    fn bulk(&mut self, d: &mut Dev, ep: u8, buf: u64, len: u32) -> Result<u32, Fault> {
        assert!(len > 0 && len <= 4096 && buf % 4096 + len as u64 <= 4096);
        get(buf, len as usize);
        let i = self.at(d.addr);
        let dev = &mut self.devices[i];
        let p = dev.pipes.iter_mut().find(|p| p.ep == ep).expect("a pipe that was never opened");
        assert_eq!(p.mps, if ep & 0x80 != 0 { d.bin_mps } else { d.bout_mps });
        assert!(!p.stale, "the device starts with DATA0, the driver does not");
        if p.halted { return Err(Fault::Stall); }
        let how = if self.script.over() { 0 } else { self.script.next() };
        if how == 1 { return Err(Fault::Silent); }
        if how == 2 { p.halted = true; return Err(Fault::Stall); }
        // A short answer, of any length below what was asked for.
        let cut = |s: &mut Script, n: u32| if how == 3 { s.next() as u32 * n / 256 } else { n };
        if ep & 0x80 == 0 {
            if dev.command.is_none() || len == 31 {
                let w = get(buf, len as usize);
                if len != 31 || w[..4] != *b"USBC" { p.halted = true; return Err(Fault::Stall); }
                let word = |i: usize| u32::from_le_bytes([w[i], w[i + 1], w[i + 2], w[i + 3]]);
                let mut cb = [0; 16];
                cb.copy_from_slice(&w[15..31]);
                dev.command = Some((word(4), cb, word(8), 0));
                return Ok(31);
            }
            let n = cut(&mut self.script, len);
            let (_, cb, _, moved) = dev.command.as_mut().expect("a command");
            *moved = n;
            if cb[0] == 0x2A && n == len {
                let lba = u32::from_be_bytes([cb[2], cb[3], cb[4], cb[5]]);
                for (k, s) in get(buf, len as usize).chunks_exact(512).enumerate() { dev.sectors.insert(lba + k as u32, s.try_into().expect("a sector")); }
            }
            return Ok(n);
        }
        let Some((tag, cb, want, moved)) = dev.command else { p.halted = true; return Err(Fault::Stall) };
        if want > moved && len != 13 {
            let lba = u32::from_be_bytes([cb[2], cb[3], cb[4], cb[5]]);
            let mut b = match cb[0] {
                0x12 => b"\0\0\0\0\x1f\0\0\0AURORA  TEST STICK      1.0 ".to_vec(),
                0x25 if how == 4 => { let mut b = vec![0; 8]; self.script.fill(&mut b); b }
                0x25 => [0u8, 0, 0xFF, 0xFF, 0, 0, 2, 0].to_vec(),
                0x28 => (0..len / 512).flat_map(|k| dev.sectors.get(&(lba + k)).copied().unwrap_or_else(|| sector(lba + k))).collect(),
                _ => vec![0; len as usize],
            };
            b.truncate(cut(&mut self.script, len) as usize);
            put(buf, &b);
            dev.command = Some((tag, cb, want, b.len() as u32));
            return Ok(b.len() as u32);
        }
        // The status: right, refused, of another command, or cut short.
        dev.command = None;
        let first = core::mem::take(&mut dev.attention) && cb[0] == 0x25;
        let mut b = b"USBS".to_vec();
        b.extend(if how == 5 { tag.wrapping_sub(1) } else { tag }.to_le_bytes());
        b.extend((want - moved).to_le_bytes());
        b.push(match how { 6 => 2, 7 => 1, _ => first as u8 });
        if how == 8 { b.fill(0); }
        b.truncate(cut(&mut self.script, 13) as usize);
        put(buf, &b);
        Ok(b.len() as u32)
    }

    fn begin(&mut self, d: &mut Dev, s: &mut usbbus::Stream, buf: u64, len: u32) -> u32 {
        assert!(len > 0 && len <= 4096 && buf % 4096 + len as u64 <= 4096);
        get(buf, len as usize);
        let i = self.at(d.addr);
        let how = self.script.next();
        let dev = &mut self.devices[i];
        let p = dev.pipes.iter().find(|p| p.ep == s.ep).expect("a pipe that was never opened");
        assert!(p.mps == s.mps && !p.stale && (s.ep & 0xF == 1 + dev.setting || dev.lied), "a pipe that cannot be used: {:#x} in setting {} of {:?}, {} and {} bytes, stale {}", s.ep, dev.setting, dev.kind, p.mps, s.mps, p.stale);
        assert!(!dev.slow.iter().any(|x| x.0 == s.ep), "two transfers at once");
        if how == 1 { return 0; }
        if s.handle == 0 { s.handle = self.dma.page(); if s.handle == 0 { return 0; } }
        // A controller may take on less at once.
        let len = if how == 2 { len.min(7 * s.mps as u32) } else { len };
        dev.slow.push((s.ep, buf, len));
        len
    }
    fn begun(&mut self, d: &mut Dev, s: &mut usbbus::Stream) -> Option<Result<u32, Fault>> {
        let i = self.at(d.addr);
        let dev = &mut self.devices[i];
        let k = dev.slow.iter().position(|x| x.0 == s.ep).expect("nothing was begun");
        // (A pipe that is still halted refuses.)
        let halted = dev.pipes.iter().any(|p| p.ep == s.ep && p.halted);
        let how = if halted { 1 } else if self.script.over() { 0 } else { self.script.next() };
        if how % 4 == 3 { return None; }
        let (ep, buf, len) = dev.slow[k];
        assert_eq!(len, s.asked());
        let how = if ep & 0x80 != 0 && dev.broken { 1 } else { how };
        if ep & 0x80 != 0 && dev.answer.is_empty() && how > 2 || ep & 0x80 == 0 && dev.empty { return None; }
        dev.slow.remove(k);
        let halt = |dev: &mut Device| dev.pipes.iter_mut().filter(|p| p.ep == ep).for_each(|p| p.halted = true);
        if how == 1 { halt(dev); return Some(Err(Fault::Stall)); }
        if how == 2 { halt(dev); return Some(Err(Fault::Silent)); }
        if ep & 0x80 == 0 { dev.given.extend(get(buf, len as usize)); return Some(Ok(len)); }
        let n = (len as usize).min(dev.answer.len());
        let b: Vec<u8> = dev.answer.drain(..n).collect();
        put(buf, &b);
        Some(Ok(n as u32))
    }
    fn give_up(&mut self, d: &mut Dev, s: &mut usbbus::Stream) {
        let i = self.at(d.addr);
        self.devices[i].slow.retain(|x| x.0 != s.ep);
        self.dma.give_back(core::mem::take(&mut s.handle));
    }

    fn restart(&mut self, d: &mut Dev, ep: u8) {
        d.restart(ep);
        assert_eq!(d.toggle(ep), 0);
        let i = self.at(d.addr);
        if let Some(p) = self.devices[i].pipes.iter_mut().find(|p| p.ep == ep) { p.stale = false; }
    }

    fn int_start(&mut self, d: &mut Dev, p: &mut usbbus::Pipe) -> bool {
        if self.script.next() == 1 { return false; }
        let i = self.at(d.addr);
        let dev = &mut self.devices[i];
        assert!(dev.open.contains(&p.ep) && p.ep & 0x80 != 0 && p.mps > 0 && p.handle == 0 && !dev.listening.contains(&p.ep));
        p.handle = self.dma.page();
        if p.handle == 0 { return false; }
        dev.listening.push(p.ep);
        true
    }
    fn int_poll(&mut self, d: &mut Dev, p: &mut usbbus::Pipe) -> Option<Result<Report, Fault>> {
        let i = self.at(d.addr);
        let dev = &mut self.devices[i];
        assert!(dev.listening.contains(&p.ep) && !dev.failed.contains(&p.ep), "polled while it was not listening");
        match self.script.next() {
            1 => { dev.failed.push(p.ep); Some(Err(Fault::Stall)) }
            2 => { dev.failed.push(p.ep); Some(Err(Fault::Silent)) }
            3 => { let mut r = [0; 8]; self.script.fill(&mut r); Some(Ok(Report::new(&r))) }
            4 => { let mut r = vec![0; p.mps as usize]; self.script.fill(&mut r); Some(Ok(Report::new(&r))) }
            _ => None,
        }
    }
    fn int_resume(&mut self, d: &mut Dev, p: &mut usbbus::Pipe) { let i = self.at(d.addr); self.devices[i].failed.retain(|e| *e != p.ep); }
}

thread_local! {
    /// How many devices there have been.
    static BORN: Cell<u32> = const { Cell::new(1) };
    /// The `usb` mailbox, and what devd would answer: 0 when it does not run.
    static BOX: Cell<(u64, u8)> = const { Cell::new((0, 0)) };
}

/// The kernel's turn while the driver sleeps: it answers the question which role a device gets.
fn kernel() {
    let (b, role) = BOX.get();
    if b == 0 || role == 0 { return; }
    wr32(b + usb::O_ANS_ROLE as u64, role as u32 % 6);
    wr32(b + usb::O_ANS_SEQ as u64, rd32(b + usb::O_ASK_SEQ as u64));
}

/// The print daemon at the other end of a line: the job it is sending (all bytes, how many went into the channel), and what
/// came back.
#[derive(Default)]
struct Daemon { line: u32, device: u32, job: Vec<u8>, sent: usize, asked: bool, bye: bool, late: bool, back: Vec<u8>, said: Vec<u8> }

impl Daemon {
    /// A turn. False: the line is over.
    fn turn(&mut self) -> bool {
        let mut b = [0; 4096];
        loop {
            match aurora_userland::chan_read(self.line, &mut b, &mut []) {
                Ok((n, _)) => match b[0] {
                    usb::LINE_DATA => self.back.extend(&b[1..n]),
                    usb::LINE_FLUSH => self.bye = true,
                    // (After it has everything: only one that would have to answer.)
                    usb::LINE_FAULT => { self.late = core::mem::take(&mut self.bye); return false; }
                    usb::LINE_STATUS => self.said.extend(&b[1..n]),
                    x => panic!("the driver said {x}"),
                },
                Err(sysabi::Errno::Again) => break,
                Err(_) => return false,
            }
        }
        if self.bye { return false; }
        while self.sent < self.job.len() {
            let n = (self.job.len() - self.sent).min(3000);
            b[0] = usb::LINE_DATA;
            b[1..=n].copy_from_slice(&self.job[self.sent..self.sent + n]);
            if aurora_userland::chan_write(self.line, &b[..=n], &[]).is_err() { return true; }
            self.sent += n;
        }
        if !self.asked { self.asked = aurora_userland::chan_write(self.line, &[usb::LINE_FLUSH], &[]).is_ok(); }
        true
    }
}

/// One life of a driver: it finds what is plugged in, then input, hot plug and disk requests in any order.
pub fn run<const X: bool>(data: &[u8]) -> (usize, usize) {
    aurora_userland::start(kernel);
    let mut script = Script { data, at: 0 };
    let role = script.next();
    let mut dma = Dma::new(PAGES).expect("memory");
    let mut boxes = Boxes::register(&mut dma, usb::KIND_XHCI).expect("mailboxes");
    BOX.set((boxes.usb, role));
    wr32(boxes.usb + usb::O_DEVD as u64, (role != 0) as u32);
    let mut bus = Bus::new(Fake::<X> { script, dma, devices: Vec::new(), fresh: None }, "fake");
    bus.enumerate();
    let most = bus.devices.len();
    let mut right = 0;
    let mut daemon: Option<Daemon> = None;
    for turn in 1..=24u32 {
        bus.lights = if bus.hc.script.next() & 1 != 0 { usb::LIGHT_CAPS } else { 0 };
        for r in bus.poll() { boxes.report(&r); }
        boxes.describe(&bus.describe(), bus.devices.len());
        boxes.set_sticks(&bus.sticks());
        let mut on: Vec<u8> = bus.devices.iter().map(|d| d.addr).collect();
        let mut there: Vec<u8> = bus.hc.devices.iter().map(|d| d.addr).collect();
        on.sort(); there.sort();
        assert_eq!(on, there, "a device was forgotten on one side");
        // The daemon prints on a printer there is, or on none; now and then it goes away in the middle.
        boxes.set_printers(bus.printers());
        let slot = bus.hc.script.next() as usize;
        let how = bus.hc.script.next();
        if daemon.is_none() && slot < 200 {
            let (mine, theirs) = aurora_userland::chan_create().expect("a channel");
            wr32(boxes.usb + usb::O_PRN_SLOT as u64, slot as u32 % 6); wr32(boxes.usb + usb::O_PRN_LINE as u64, theirs);
            wr32(boxes.usb + usb::O_PRN_SEQ as u64, turn);
            daemon = Some(Daemon { line: mine, job: (0..how as usize * 300).map(|i| (i * 7 + i / 251 + slot) as u8).collect(), ..Daemon::default() });
        }
        if let Some((addr, chan)) = boxes.line() {
            assert!(bus.printers().any(|p| p.0 == addr), "a line to something else");
            bus.connect(addr, chan);
            let i = bus.hc.at(addr);
            bus.hc.devices[i].given.clear();
            bus.hc.devices[i].answer = (0..how as usize * 11).map(|i| i as u8).collect();
            if let Some(d) = &mut daemon { d.device = bus.hc.devices[i].born; }
        }
        for _ in 0..40 {
            let Some(d) = &mut daemon else { break };
            let on = d.turn();
            if on { bus.print(); continue; }
            let printer = bus.hc.devices.iter().find(|x| x.born == d.device);
            if d.late { assert!(printer.is_none_or(|x| x.setting == 1), "a printer that has everything, and is then given up"); }
            // Everything is there, once and in order, when the driver says so.
            if d.bye {
                if let Some(x) = printer { assert!(x.given == d.job, "the printer has {} bytes of {} ({:?}, lied {})", x.given.len(), d.job.len(), x.kind, x.lied); }
                let _ = aurora_userland::chan_write(d.line, &[usb::LINE_BYE], &[]);
                right += 1;
            }
            assert!(d.back.iter().enumerate().all(|(i, b)| *b == i as u8), "an answer with holes");
            let _ = aurora_userland::handle_close(d.line);
            daemon = None;
            bus.print();
        }
        if how & 0xF == 0 { if let Some(d) = daemon.take() { let _ = aurora_userland::handle_close(d.line); bus.print(); } }
        // A disk request, of what the kernel would ask and of what it would not.
        let s = &mut bus.hc.script;
        let (op, disk, lba, count) = (s.next() as u32 % 5, s.next() as u32 % 9, s.next() as u32, s.next() as u32 % 34);
        let m = |o: usize| boxes.blk + o as u64;
        wr32(m(blk::O_OP), op); wr32(m(blk::O_DISK), disk); wr32(m(blk::O_LBA), lba); wr32(m(blk::O_COUNT), count);
        let data = boxes.blk + blk::DATA_AT as u64;
        for k in 0..blk::DATA_BYTES as u64 / 512 { wr8(data + k * 512, (turn as u8) ^ k as u8); }
        let id = rd32(m(blk::DISK_AT + (disk as usize).min(blk::MAX_DISKS - 1) * blk::DISK_BYTES + blk::D_PORT)) as u8;
        wr32(m(blk::O_SEQ), turn);
        assert!(boxes.serve_blk(&mut |id, op| match op { Some((lba, n, bp, write)) => bus.rw(id, lba, n, bp, write), None => bus.sync(id) }));
        assert_eq!(rd32(m(blk::O_DONE)), turn);
        if rd32(m(blk::O_STATUS)) == blk::ST_OK && matches!(op, blk::OP_READ | blk::OP_WRITE) {
            let d = &bus.hc.devices[bus.hc.at(id)];
            let got = get(boxes.blk_p + blk::DATA_AT as u64, count as usize * 4096);
            for (k, s) in got.chunks_exact(512).enumerate() {
                let lba = lba * 8 + k as u32;
                assert_eq!(s, d.sectors.get(&lba).copied().unwrap_or_else(|| sector(lba)), "sector {lba} is not what the stick holds");
            }
            right += 1;
        }
        if bus.hc.script.over() && turn > 3 { break; }
    }
    // Pull everything out: every page and every address is free again.
    bus.hc.script = Script { data: &[], at: 0 };
    for p in 1..=3 { bus.unplug(&p.to_string()); }
    if let Some(d) = daemon { let _ = aurora_userland::handle_close(d.line); }
    drop(boxes);
    assert!(bus.hc.devices.is_empty() && bus.devices.is_empty());
    assert_eq!(aurora_userland::chans_open(), 0, "a line was left open");
    let mut free = 0;
    while bus.hc.dma.page() != 0 { free += 1; }
    assert_eq!(free, PAGES, "pages were lost, or given back twice");
    BOX.set((0, 0));
    aurora_userland::stop();
    (most, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Devices that mostly behave: what they hold is read and written, whatever goes wrong in between.
    #[test]
    fn sticks_that_fail_now_and_then() {
        let (mut x, mut most, mut right) = (1u32, 0, 0);
        let mut rnd = || { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x };
        for i in 0..3000 {
            // One answer in 32 is a wrong one.
            let data: Vec<u8> = (0..700).map(|_| { let r = rnd(); if r >> 8 & 31 == 0 { (r % 9) as u8 } else { 9 + (r % 100) as u8 } }).collect();
            let (n, ok) = if i % 2 == 0 { run::<true>(&data) } else { run::<false>(&data) };
            most = most.max(n);
            right += ok;
        }
        assert!(most > 6 && right > 500, "{most} devices at most, {right} requests carried out");
    }

    /// A plain printer whose answers all fail prints what it is given, and does not forget it.
    #[test]
    fn a_printer_that_cannot_answer() {
        aurora_userland::start(|| {});
        let hc = Fake::<false> { script: Script { data: &[7, 8], at: 0 }, dma: Dma::new(PAGES).expect("memory"), devices: Vec::new(), fresh: None };
        let mut bus = Bus::new(hc, "test");
        bus.enumerate();
        assert!(bus.printers().all(|p| (p.4, p.6) == ("PCL,PDF", false)) && bus.printers().count() == 1);
        let mut dma = Dma::new(1).expect("memory");
        let mut boxes = Boxes::register(&mut dma, usb::KIND_EHCI).expect("mailboxes");
        boxes.set_printers(bus.printers());
        bus.hc.devices[0].broken = true;
        // The second one finds the pipe as the first one left it.
        for seq in 1..3 {
            let (mine, theirs) = aurora_userland::chan_create().expect("a channel");
            wr32(boxes.usb + usb::O_PRN_LINE as u64, theirs);
            wr32(boxes.usb + usb::O_PRN_SEQ as u64, seq);
            let (addr, chan) = boxes.line().expect("a line");
            bus.connect(addr, chan);
            bus.hc.devices[0].given.clear();
            let mut d = Daemon { line: mine, job: vec![seq as u8; 50_000], ..Daemon::default() };
            while d.turn() { bus.print(); }
            assert!(d.bye && !d.late, "job {seq} was given up");
            for _ in 0..5 { aurora_userland::advance(1000); bus.print(); assert!(!d.turn() && !d.late); }
            let _ = aurora_userland::chan_write(d.line, &[usb::LINE_BYE], &[]);
            assert_eq!((bus.print(), bus.print()), ((true, false), (false, false)));
            assert!(bus.hc.devices[0].given == d.job, "the printer has {} bytes of job {seq}", bus.hc.devices[0].given.len());
        }
        aurora_userland::stop();
    }

    /// A printer with a card reader, that speaks IPP in its second setting: a job and an answer longer than the channel holds, at
    /// once with the reader; then one that breaks off, after which the printer is as new.
    #[test]
    fn a_printer() {
        aurora_userland::start(|| {});
        let hc = Fake::<false> { script: Script { data: &[6, 6], at: 0 }, dma: Dma::new(PAGES).expect("memory"), devices: Vec::new(), fresh: None };
        let mut bus = Bus::new(hc, "test");
        bus.enumerate();
        assert_eq!(bus.devices[0].iface, "Printer (IPP over USB) + Mass storage (SCSI, bulk-only)");
        let tag = crate::usbdesc::tag("Test");
        assert_eq!(bus.printers().collect::<Vec<_>>(), [(1, 0x46F4, 1, "Aurora Test", "PCL,PDF", tag, true)]);
        let mut dma = Dma::new(1).expect("memory");
        let mut boxes = Boxes::register(&mut dma, usb::KIND_EHCI).expect("mailboxes");
        boxes.set_printers(bus.printers());
        let at = boxes.usb + usb::PRN_AT as u64;
        assert_eq!((rd32(at + usb::P_WAY as u64), rd32(at + usb::P_IDS as u64), rd32(at + usb::P_TAG as u64)), (usb::WAY_IPP, 0x46F4_0001, tag as u32));
        assert_eq!((rd32(boxes.usb + usb::O_PRN_CHANGES as u64), boxes.line().is_none()), (1, true));
        boxes.set_printers(bus.printers());
        assert_eq!(rd32(boxes.usb + usb::O_PRN_CHANGES as u64), 1);

        let line = |bus: &mut Bus<Fake<'_, false>>, seq: u32, bytes: usize| {
            let (mine, theirs) = aurora_userland::chan_create().expect("a channel");
            wr32(boxes.usb + usb::O_PRN_LINE as u64, theirs);
            wr32(boxes.usb + usb::O_PRN_SEQ as u64, seq);
            let (addr, chan) = boxes.line().expect("a line");
            bus.connect(addr, chan);
            Daemon { line: mine, job: (0..bytes).map(|i| (i ^ i >> 8) as u8).collect(), ..Daemon::default() }
        };
        let mut d = line(&mut bus, 1, 300_000);
        bus.hc.devices[0].answer = (0..100_000).map(|i| i as u8).collect();
        let mut turns = 0;
        while d.turn() { bus.print(); turns += 1; assert!(turns < 1000); if turns % 8 == 0 { assert!(bus.rw(1, 5, 8, boxes.blk_p + blk::DATA_AT as u64, false)); } }
        assert!(d.bye && bus.hc.devices[0].given == d.job && d.said.is_empty());
        while !bus.hc.devices[0].answer.is_empty() { bus.print(); d.asked = true; d.bye = false; d.turn(); }
        bus.print(); d.turn();
        assert!(d.back.len() == 100_000 && d.back.iter().enumerate().all(|(i, b)| *b == i as u8));
        let _ = aurora_userland::chan_write(d.line, &[usb::LINE_BYE], &[]);
        assert_eq!((bus.print(), bus.print()), ((true, false), (false, false)));
        assert!(!bus.hc.devices[0].given.is_empty(), "it was reset after all was well");

        let mut d = line(&mut bus, 2, 90_000);
        for _ in 0..3 { assert!(d.turn()); bus.print(); }
        assert!(!bus.hc.devices[0].slow.is_empty());
        let _ = aurora_userland::handle_close(d.line);
        // (It takes nothing: that the daemon is gone is noticed all the same.)
        bus.hc.script = Script { data: &[3; 40], at: 0 };
        bus.print();
        assert!(!bus.hc.devices[0].slow.is_empty());
        aurora_userland::advance(1000);
        assert_eq!((bus.print(), bus.print()), ((true, false), (false, false)));
        assert!(bus.hc.devices[0].given.is_empty() && bus.hc.devices[0].slow.is_empty(), "it still has a part of the job that was cut off");
        assert!(bus.unplug("1"));
        aurora_userland::stop();
    }

    /// One that prints what it is sent runs out of paper: the daemon hears that, and at once when it goes on.
    #[test]
    fn a_printer_without_paper() {
        aurora_userland::start(|| {});
        let hc = Fake::<false> { script: Script { data: &[7, 7], at: 0 }, dma: Dma::new(PAGES).expect("memory"), devices: Vec::new(), fresh: None };
        let mut bus = Bus::new(hc, "test");
        bus.enumerate();
        assert!(bus.printers().all(|p| (p.4, p.6) == ("PCL,PDF", false)) && bus.printers().count() == 1);
        let (mine, theirs) = aurora_userland::chan_create().expect("a channel");
        let mut dma = Dma::new(1).expect("memory");
        let mut boxes = Boxes::register(&mut dma, usb::KIND_EHCI).expect("mailboxes");
        boxes.set_printers(bus.printers());
        wr32(boxes.usb + usb::O_PRN_LINE as u64, theirs);
        wr32(boxes.usb + usb::O_PRN_SEQ as u64, 1);
        let (addr, chan) = boxes.line().expect("a line");
        bus.connect(addr, chan);
        let mut d = Daemon { line: mine, job: vec![7; 100_000], ..Daemon::default() };
        let (well, empty) = (usb::PORT_NO_ERROR | usb::PORT_SELECTED, usb::PORT_NO_PAPER);
        for _ in 0..4 { assert!(d.turn()); bus.print(); }
        assert_eq!(d.said, [well]);
        bus.hc.devices[0].empty = true;
        for _ in 0..3 { aurora_userland::advance(1000); assert!(d.turn()); bus.print(); }
        d.turn();
        assert_eq!(d.said, [well, empty, empty, empty]);
        // (No second goes by.)
        bus.hc.devices[0].empty = false;
        for _ in 0..3 { bus.print(); d.turn(); }
        assert_eq!(d.said.last(), Some(&well));
        while d.turn() { bus.print(); }
        assert!(d.bye && bus.hc.devices[0].given == d.job && d.said.len() == 5, "{:?}", d.said);
        aurora_userland::stop();
    }

    /// Everything a receiver has is used at once: the keyboard, the mouse with the wheel as it describes it, and the
    /// stick. Its volume keys are not taken for a mouse, and what is held goes with it.
    #[test]
    fn a_receiver() {
        aurora_userland::start(|| {});
        // Port 1 holds a full-speed receiver, the other two nothing; every answer is honest.
        let hc = Fake::<true> { script: Script { data: &[3, 5], at: 0 }, dma: Dma::new(PAGES).expect("memory"), devices: Vec::new(), fresh: None };
        let mut bus = Bus::new(hc, "test");
        bus.enumerate();
        assert_eq!(bus.devices.len(), 1);
        let d = &bus.devices[0];
        assert_eq!(d.iface, "HID boot keyboard + HID (keys for the sound) + Mass storage (SCSI, bulk-only) + HID boot mouse with a wheel");
        assert_eq!((d.pipes.iter().map(|p| p.ep).collect::<Vec<_>>(), d.bulk_in, d.bulk_out, d.ifnum), (vec![0x81, 0x83, 0x82], 0x84, 0x04, 2));
        assert_eq!(bus.sticks().len(), 1);
        // Reports of each: no hot plug, the key `a`, nothing more; louder, then quieter instead, and the same again; then a
        // movement by 5 and -2 with one step down.
        // The keyboard's lights go out first.
        let said = [9, 9, 3, 0, 0, 4, 0, 0, 0, 0, 0, 9, 3, 0xE9, 0, 0, 0, 0, 0, 0, 0, 3, 0xEA, 0, 0, 0, 0, 0, 0, 0, 3, 0xEA, 0, 0, 0, 0, 0, 0, 0, 9, 4, 1, 1, 5, 0xE0, 0xFF, 0xFF, 0x0F, 0, 9];
        bus.hc.script = Script { data: &said, at: 0 };
        let got = bus.poll();
        assert_eq!(got.len(), 4, "{got:?}");
        assert_eq!(got[0], (crate::usbcore::Role::Keyboard, [bus.devices[0].addr, 0x81], [0, 0, 4, 0, 0, 0, 0, 0]));
        assert_eq!(got[1..3], [(crate::usbcore::Role::Media, [bus.devices[0].addr, 0x83], [usb::MEDIA_LOUDER, 0, 0, 0, 0, 0, 0, 0]), (crate::usbcore::Role::Media, [bus.devices[0].addr, 0x83], [usb::MEDIA_QUIETER, usb::MEDIA_LOUDER, 0, 0, 0, 0, 0, 0])]);
        let m = usb::Motion::parse(&got[3].2);
        assert_eq!((m.buttons, m.x, m.y, m.wheel), (1, 5, -2, 1), "{m:?}");
        // Its lights: told when they change, and when they did not, not again.
        for (lights, told) in [(0, &[0][..]), (usb::LIGHT_CAPS, &[0, 2]), (usb::LIGHT_CAPS, &[0, 2]), (0, &[0, 2, 0])] {
            bus.lights = lights;
            bus.hc.script = Script { data: &[9; 16], at: 0 };
            assert_eq!(bus.poll(), []);
            assert_eq!(bus.hc.devices[0].lit, told);
        }
        // Pulled out with keys and a button held: they are let go.
        let a = bus.devices[0].addr;
        assert!(bus.unplug("1"));
        bus.hc.script = Script { data: &[9], at: 0 };
        assert_eq!(bus.poll(), [(crate::usbcore::Role::Keyboard, [a, 0x81], [0; 8]), (crate::usbcore::Role::Mouse, [a, 0x82], [0; 8]), (crate::usbcore::Role::Media, [0; 2], [0, usb::MEDIA_QUIETER, 0, 0, 0, 0, 0, 0])]);
        for d in std::mem::take(&mut bus.devices) { bus.hc.closed(&d); }
        aurora_userland::stop();
    }

    /// A keyboard that refuses to be told of its lights is asked once, and goes on being read.
    #[test]
    fn a_keyboard_without_lights() {
        aurora_userland::start(|| {});
        let hc = Fake::<true> { script: Script { data: &[3, 1], at: 0 }, dma: Dma::new(PAGES).expect("memory"), devices: Vec::new(), fresh: None };
        let mut bus = Bus::new(hc, "test");
        bus.enumerate();
        assert_eq!(bus.devices[0].iface, "HID boot keyboard");
        bus.hc.script = Script { data: &[9, 1, 3, 0, 0, 4, 0, 0, 0, 0, 0, 9], at: 0 };
        bus.lights = usb::LIGHT_CAPS;
        assert_eq!(bus.poll().len(), 1);
        for lights in [0, usb::LIGHT_CAPS] {
            bus.lights = lights;
            bus.hc.script = Script { data: &[9; 8], at: 0 };
            assert_eq!(bus.poll(), []);
        }
        assert_eq!(bus.hc.devices[0].lit, []);
        for d in std::mem::take(&mut bus.devices) { bus.hc.closed(&d); }
        aurora_userland::stop();
    }
}
