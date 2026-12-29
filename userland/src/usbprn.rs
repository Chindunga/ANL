//! A printer on the bus and the print daemon's line to it.
//!
//! The daemon speaks with the printer over a channel the kernel made between the two (`sysabi::usb::LINE_*`): what comes
//! through it goes to the printer's bulk pipe, a page at a time, and what the printer answers goes back. A printer that is
//! out of paper takes nothing for as long as it lasts, so nothing here waits for one: each turn looks at what became of
//! the transfer on its way and begins the next.
use alloc::string::String;
use alloc::vec::Vec;
use super::{setup, unhalt, Dev, Fault, Hc};
use crate::usbcore::{bytes, Chan, Said};
use crate::usbdesc::{self, Endpoint, Interface, PrinterId, Speed};
use aurora_userland::sysabi::usb::*;

/// A pipe for bulk transfers that take their time, one after the other.
pub struct Stream {
    /// The endpoint's address (bit 7 = IN) and packet size.
    pub ep: u8, pub mps: u16,
    /// Controller-private, as a pipe's: a CPU address in the DMA arena, or 0.
    pub handle: u64,
    /// The bytes of the transfer that is on its way, or 0, and the page they are in (CPU address).
    asked: u32, page: u64,
}

impl Stream {
    fn new(e: &Endpoint, speed: Speed) -> Stream { Stream { ep: e.addr, mps: e.packet(speed), handle: 0, asked: 0, page: 0 } }

    /// The bytes of the transfer that is on its way.
    pub fn asked(&self) -> u32 { self.asked }

    fn begin<H: Hc>(&mut self, hc: &mut H, d: &mut Dev, len: usize) -> bool {
        let pa = hc.dma().pa(self.page);
        self.asked = if self.page == 0 { 0 } else { hc.begin(d, self, pa, len as u32) };
        self.asked > 0
    }
    /// What became of the transfer on its way, once it is over.
    fn over<H: Hc>(&mut self, hc: &mut H, d: &mut Dev) -> Option<Result<u32, Fault>> {
        if self.asked == 0 { return None; }
        // (The controller's driver reads `asked` once more.)
        let r = hc.begun(d, self)?;
        let asked = core::mem::take(&mut self.asked);
        Some(r.map(|n| n.min(asked)))
    }
    fn end<H: Hc>(&mut self, hc: &mut H, d: &mut Dev) {
        hc.give_up(d, self);
        hc.dma().give_back(core::mem::take(&mut self.page));
        self.asked = 0;
    }
}

/// So many bytes for the printer are taken from the channel ahead; the rest waits there, and then in the daemon.
const AHEAD: usize = 16 << 10;
/// While a printer takes nothing the daemon is told so this often, with the reason if a plain one has one (and is seen to have
/// gone: what it said last waits behind what the printer does not take). One that has nothing to say is asked again after this long.
const LOOK_MS: u64 = 1000;
const QUIET_MS: u64 = 20;
/// An answer that fails so often in a row ends the line.
const TRIES: u8 = 3;

/// The daemon's line while it is open.
struct Line {
    chan: Chan,
    /// Bytes the printer has not taken yet, of so many that came and so many that went.
    out: Vec<u8>, came: u64, went: u64,
    /// The daemon waits to hear that so many went.
    flush: Option<u64>,
    /// What the printer said last, until the channel has room for it, and when it is listened to again
    /// (`u64::MAX`: no more).
    back: Option<Vec<u8>>, listen: u64, faults: u8,
    /// When the daemon is next told how the printer is, and whether it was in need of something the last time.
    look: u64, needs: bool,
    bye: bool,
}

impl Line {
    /// The daemon said it is done, and the printer has all of it.
    fn clean(&self) -> bool { self.bye && self.out.is_empty() }
}

/// The line is over because of the printer.
fn fault(l: &Line) -> Option<bool> { l.chan.say(LINE_FAULT, &[]); None }

/// What a printer is and how it is reached.
pub struct Printer {
    number: u8, alt: u8,
    /// It speaks IPP over USB.
    pub ipp: bool,
    pub id: PrinterId,
    /// Made from its serial number; 0 when it has none.
    pub tag: u16,
    out: Stream, back: Option<Stream>,
    line: Option<Line>,
}

impl Printer {
    pub fn new(i: &Interface, speed: Speed, id: PrinterId, tag: u16) -> Option<Printer> {
        let (out, back) = (Stream::new(&i.bulk_out()?, speed), i.bulk_in().map(|e| Stream::new(&e, speed)));
        Some(Printer { number: i.number, alt: i.alt, ipp: i.proto == usbdesc::IPP_USB, id, tag, out, back, line: None })
    }

    /// The device was opened with the endpoints of this setting: has it use it. (Setting 0 is what it begins with, and some
    /// devices take no request for it.)
    pub fn choose<H: Hc>(&self, hc: &mut H, d: &Dev) -> bool {
        self.alt == 0 || hc.control(d, setup(0x01, 11, self.alt as u16, self.number as u16, 0), 0).is_some()
    }

    pub fn open(&self) -> bool { self.line.is_some() }

    /// The daemon speaks with it from now on. A line that was open is cut.
    pub fn connect<H: Hc>(&mut self, hc: &mut H, d: &mut Dev, chan: Chan) {
        if let Some(l) = self.line.take() { self.hang_up(hc, d, l.clean()); }
        self.out.page = hc.dma().page();
        if let Some(b) = &mut self.back { b.page = hc.dma().page(); }
        self.line = Some(Line { chan, out: Vec::new(), came: 0, went: 0, flush: None, back: None, listen: 0, faults: 0, look: 0, needs: false, bye: false });
    }

    /// Its turn. True when something moved.
    pub fn serve<H: Hc>(&mut self, hc: &mut H, d: &mut Dev, now: u64) -> bool {
        let Some(mut l) = self.line.take() else { return false };
        match self.turn(hc, d, &mut l, now) {
            Some(moved) => { self.line = Some(l); moved }
            None => { let clean = l.clean(); drop(l); self.hang_up(hc, d, clean); true }
        }
    }

    /// None: the line is over.
    fn turn<H: Hc>(&mut self, hc: &mut H, d: &mut Dev, l: &mut Line, now: u64) -> Option<bool> {
        let mut moved = false;
        while l.out.len() < AHEAD && !l.bye {
            match l.chan.take() {
                Said::Nothing => break,
                Said::Gone => return None,
                Said::Words(w) => match w.split_first() {
                    Some((&LINE_DATA, b)) => { l.out.extend_from_slice(b); l.came += b.len() as u64; }
                    Some((&LINE_FLUSH, _)) => l.flush = Some(l.came),
                    Some((&LINE_BYE, _)) => l.bye = true,
                    _ => {}
                },
            }
            moved = true;
        }
        match self.out.over(hc, d) {
            Some(Ok(n)) => {
                l.out.drain(..n as usize);
                l.went += u64::from(n);
                moved = true;
                // (It goes on: that is told at once.)
                if core::mem::take(&mut l.needs) { l.look = 0; }
            }
            // (How much of it the printer has is not known: it cannot go on from there.)
            Some(Err(_)) => return fault(l),
            None => {}
        }
        if self.out.asked == 0 && !l.out.is_empty() {
            let n = l.out.len().min(4096);
            // SAFETY: `page` is a page of the driver's DMA memory that nothing else uses, and no transfer is on its way.
            if self.out.page != 0 { unsafe { core::ptr::copy_nonoverlapping(l.out.as_ptr(), self.out.page as *mut u8, n) }; }
            if !self.out.begin(hc, d, n) { return fault(l); }
            if l.look > 0 { l.look = now + LOOK_MS; }
        }
        // (The first time at once.)
        if l.look == 0 || self.out.asked > 0 && now >= l.look {
            l.look = now + LOOK_MS;
            if self.ipp { l.chan.say(LINE_STATUS, &[])?; } else {
                let st = self.status(hc, d);
                l.needs = st != PORT_NO_ERROR | PORT_SELECTED;
                // (No room: again at the next turn, or the daemon believes what was said before.)
                if !l.chan.say(LINE_STATUS, &[st])? && !l.needs { l.look = 0; }
            }
        }
        if l.flush.is_some_and(|n| l.went >= n) && l.chan.say(LINE_FLUSH, &[])? { l.flush = None; }
        // (After `LINE_BYE` it only takes what is left.)
        if l.bye { return if l.out.is_empty() { None } else { Some(moved) }; }
        let Some(b) = &mut self.back else { return Some(moved) };
        match b.over(hc, d) {
            Some(Ok(0)) => l.listen = now + QUIET_MS,
            Some(Ok(n)) => {
                (l.faults, moved) = (0, true);
                if self.ipp { l.back = Some(bytes(b.page, n as usize)); } else { l.listen = now + QUIET_MS; }
            }
            Some(Err(_)) => {
                l.faults += 1;
                if l.faults < TRIES { unhalt(hc, d, b.ep); }
                else if self.ipp { return fault(l); }
                // What a plain printer says is not used: what it was given is not lost because of it.
                else { l.listen = u64::MAX; }
            }
            None => {}
        }
        if let Some(v) = &l.back { if l.chan.say(LINE_DATA, v)? { l.back = None; } }
        // One packet at a time: a printer need not say that an answer ends where a packet does.
        if b.asked == 0 && l.back.is_none() && now >= l.listen && !b.begin(hc, d, b.mps as usize) {
            if self.ipp { return fault(l); }
            l.listen = u64::MAX;
        }
        Some(moved)
    }

    /// The port status; without an answer it is a printer with nothing wrong.
    fn status<H: Hc>(&self, hc: &mut H, d: &Dev) -> u8 {
        let (va, pa) = { let m = hc.dma(); let v = m.page(); (v, m.pa(v)) };
        if va == 0 { return PORT_NO_ERROR | PORT_SELECTED; }
        let got = hc.control(d, setup(0xA1, 1, 0, self.number as u16, 1), pa);
        let st = if got == Some(1) { bytes(va, 1)[0] & (PORT_NO_ERROR | PORT_SELECTED | PORT_NO_PAPER) } else { PORT_NO_ERROR | PORT_SELECTED };
        hc.dma().give_back(va);
        st
    }

    /// The line is closed. Not `clean`: the printer has a part of something, and forgets it.
    fn hang_up<H: Hc>(&mut self, hc: &mut H, d: &mut Dev, clean: bool) {
        self.out.end(hc, d);
        if let Some(b) = &mut self.back { b.end(hc, d); }
        if clean || !hc.connected(d.root) { return; }
        hc.control(d, setup(0x21, 2, 0, self.number as u16, 0), 0); // SOFT_RESET
        unhalt(hc, d, self.out.ep);
        if let Some(b) = &self.back { unhalt(hc, d, b.ep); }
    }

    /// The device was pulled out. The daemon sees its line closed.
    pub fn gone<H: Hc>(mut self, hc: &mut H, d: &mut Dev) { if self.line.take().is_some() { self.hang_up(hc, d, true); } }

    /// How it is spoken to, for the list of devices.
    pub fn about(&self) -> String {
        if self.ipp { return String::from(" (IPP over USB)"); }
        if self.id.reads.is_empty() { String::from(" (it does not say what it reads)") } else { alloc::format!(" (reads {})", self.id.reads) }
    }
}
