//! The print daemon's side of printers on USB: which there are, and a line to one. The kernel only introduces the two; the driver
//! of the printer's controller is at the other end (`usbprn.rs`), and says what the first byte of each message has
//! (`sysabi::usb::LINE_*`).
use super::{ctl, ipc};
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::sysabi::{self as s, usb::*};
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
use printproto::uri::PrinterUri;

/// A printer on USB: the kernel's number for it, its address, its name, the languages it reads.
pub struct Dev { pub no: u32, pub uri: PrinterUri, pub name: String, pub reads: String }

/// Those that are there now.
pub fn devices() -> Vec<Dev> {
    let text = |b: &[u8]| -> String { b.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect() };
    (0..ipc::USB_PRINTERS).filter_map(|i| {
        // SAFETY: the control block is mapped for good; the kernel writes it, so it is read once and then looked at.
        let p = unsafe { rv(addr_of!((*ctl()).usb[i])) };
        if p.no == 0 { return None; }
        let uri = PrinterUri::on_usb(p.way == WAY_IPP, (p.ids >> 16) as u16, p.ids as u16, p.tag as u16);
        let name = text(&p.name);
        // (Two spaces end a name in the status.)
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        Some(Dev { no: p.no, uri, name: if name.is_empty() { "Printer".into() } else { name }, reads: text(&p.reads).trim().into() })
    }).collect()
}

/// A line to one of them.
pub struct Line {
    chan: u32,
    /// It prints what it is sent, and says nothing.
    pub plain: bool,
    /// Something was sent.
    pub went: bool,
    /// The driver was asked to say when the printer has all of it, and has said so.
    asked: bool, all: bool,
    /// What a plain printer last said of itself (`PORT_*`).
    port: u8,
}

const GONE: &str = "the printer was unplugged or switched off";

impl Line {
    /// Asks the kernel for a line to printer `no`. None: it is gone, or its driver has not taken the last one yet.
    pub fn open(no: u32, plain: bool) -> Option<Line> {
        // SAFETY: as in `devices`.
        unsafe {
            wv(addr_of_mut!((*ctl()).line_no), no);
            fence(Ordering::SeqCst);
            let seq = rv(addr_of!((*ctl()).line_seq)).wrapping_add(1);
            wv(addr_of_mut!((*ctl()).line_seq), seq);
            // (It always answers. What else it says meanwhile is found in the control block.)
            let mut b = [0u8; s::MSG_MAX + 4];
            while rv(addr_of!((*ctl()).line_got)) != seq { let _ = msg_recv_wait(&mut b, 20); }
            fence(Ordering::SeqCst);
            let chan = rv(addr_of!((*ctl()).line_handle));
            (chan != ipc::NO_LINE).then_some(Line { chan, plain, went: false, asked: false, all: false, port: PORT_NO_ERROR | PORT_SELECTED })
        }
    }

    pub fn handle(&self) -> u32 { self.chan }

    fn say(&self, what: u8, b: &[u8]) -> Result<bool, String> {
        let mut m = [0u8; s::CHAN_MSG_MAX];
        m[0] = what;
        m[1..=b.len()].copy_from_slice(b);
        match chan_write(self.chan, &m[..=b.len()], &[]) { Ok(()) => Ok(true), Err(s::Errno::Again) => Ok(false), Err(_) => Err(GONE.into()) }
    }

    /// Bytes for the printer: so many went into the line.
    pub fn send(&mut self, b: &[u8]) -> Result<usize, String> {
        let n = b.len().min(s::CHAN_MSG_MAX - 1);
        if !self.say(LINE_DATA, &b[..n])? { return Ok(0); }
        self.went = true;
        Ok(n)
    }

    /// What came: the bytes are added to `got`.
    pub fn recv(&mut self, got: &mut Vec<u8>) -> Result<usize, String> {
        let mut m = [0u8; s::CHAN_MSG_MAX];
        loop {
            match chan_read(self.chan, &mut m, &mut []) {
                Ok((0, _)) => {}
                Ok((n, _)) => match m[0] {
                    LINE_DATA => { got.extend_from_slice(&m[1..n]); return Ok(n - 1); }
                    LINE_FLUSH => self.all = true,
                    LINE_STATUS if n > 1 => self.port = m[1],
                    LINE_FAULT => return Err("the printer broke off".into()),
                    _ => {}
                },
                Err(s::Errno::Again) => return Ok(0),
                Err(_) => return Err(GONE.into()),
            }
        }
    }

    /// Everything was sent: whether the printer has taken it. The driver is asked once.
    pub fn took_all(&mut self) -> Result<bool, String> {
        if !self.asked { self.asked = self.say(LINE_FLUSH, &[])?; }
        Ok(self.all)
    }

    /// What it waits for, by its own word.
    pub fn trouble(&self) -> &'static str {
        if self.port & PORT_NO_PAPER != 0 { "the printer is out of paper" }
        else if self.port & PORT_NO_ERROR == 0 { "the printer reports an error" }
        else if self.port & PORT_SELECTED == 0 { "the printer is not ready" }
        else { "" }
    }

    /// The line is closed. Not `done`: the printer has a part of something, and the driver has it forget that.
    pub fn close(self, done: bool) {
        if done {
            // (There is room soon: the driver takes what it is sent.)
            for _ in 0..50 { match self.say(LINE_BYE, &[]) { Ok(false) => sleep(10), _ => break } }
        }
        let _ = handle_close(self.chan);
    }
}
