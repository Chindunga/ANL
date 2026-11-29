//! UHCI (USB 1.1, Intel PIIX/ICH) host controller driver.
//! * I/O-port registers, 1024-entry frame list, queue heads and transfer
//!   descriptors (TDs) in physical memory below 4 GiB.
//! * Schedule: every frame points at the interrupt QH chain (one QH per HID
//!   device), which ends in the control/bulk QH used for synchronous transfers.
//! * Low- and full-speed devices, directly or behind full-speed hubs.
use super::usb::{delay_ms, Dev, Hc, Speed};
use crate::paging::{frame, free_frame};
use x86_64::instructions::port::Port;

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
const ERRORS: u32 = 0x76 << 16; // stalled, buffer, babble, CRC/timeout, bitstuff (NAK is not an error)
const PID_SETUP: u32 = 0x2D;
const PID_IN: u32 = 0x69;
const PID_OUT: u32 = 0xE1;

pub struct Uhci {
    io: u16,
    fl: u64,
    /// First QH every frame visits (anchor of the interrupt chain).
    qh_int: u64,
    /// QH for control and bulk transfers.
    qh_async: u64,
    nports: u8,
}

fn rd(a: u64) -> u32 { unsafe { core::ptr::read_volatile(a as *const u32) } }
fn wr(a: u64, v: u32) { unsafe { core::ptr::write_volatile(a as *mut u32, v) } }

impl Uhci {
    fn r16(&self, o: u16) -> u16 { unsafe { Port::<u16>::new(self.io + o).read() } }
    fn w16(&self, o: u16, v: u16) { unsafe { Port::<u16>::new(self.io + o).write(v) } }
    fn w32p(&self, o: u16, v: u32) { unsafe { Port::<u32>::new(self.io + o).write(v) } }

    /// `io` is the I/O BAR (BAR 4). The caller has turned BIOS legacy support off.
    pub fn init(io: u16) -> Option<Uhci> {
        let mut u = Uhci { io, fl: frame(), qh_int: 0, qh_async: 0, nports: 0 };
        // Global reset, then host controller reset.
        u.w16(CMD, 0x0004); delay_ms(20); u.w16(CMD, 0); delay_ms(10);
        u.w16(CMD, 0x0002);
        let mut n = 0;
        while u.r16(CMD) & 2 != 0 { delay_ms(1); n += 1; if n > 50 { return None; } }
        let qhs = frame();
        u.qh_int = qhs; u.qh_async = qhs + 32;
        wr(u.qh_int, u.qh_async as u32 | Q); wr(u.qh_int + 4, T);
        wr(u.qh_async, T); wr(u.qh_async + 4, T);
        for i in 0..1024u64 { wr(u.fl + i * 4, u.qh_int as u32 | Q); }
        u.w16(INTR, 0);
        u.w16(FRNUM, 0);
        u.w32p(FLBASE, u.fl as u32);
        unsafe { Port::<u8>::new(io + SOF).write(0x40) };
        u.w16(STS, 0x3F);
        u.w16(CMD, 0x00C1); // run, configured, 64-byte max packet
        // Ports answer with bit 7 set; the root hub has at least two.
        let mut p = 0;
        while p < 8 && u.r16(PORTSC + p * 2) & 0x0080 != 0 && u.r16(PORTSC + p * 2) != 0xFFFF { p += 1; }
        u.nports = (p as u8).max(2);
        Some(u)
    }

    fn td(a: u64, link: u32, ls: bool, pid: u32, addr: u8, ep: u8, toggle: u32, len: u32, buf: u64) {
        let maxlen = if len == 0 { 0x7FF } else { len - 1 };
        wr(a, link);
        wr(a + 4, 3 << 27 | (ls as u32) << 26 | ACTIVE);
        wr(a + 8, maxlen << 21 | toggle << 19 | ((ep & 0xF) as u32) << 15 | (addr as u32) << 8 | pid);
        wr(a + 12, buf as u32);
    }

    /// Runs a TD chain on the async QH and waits for it. Returns bytes moved
    /// by the TDs whose PID is `count_pid`.
    fn run(&mut self, page: u64, n: usize, count_pid: u32, ms: u64) -> Option<u32> {
        wr(self.qh_async + 4, page as u32);
        let t0 = crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::SeqCst);
        let mut ok = false;
        loop {
            let last = rd(page + (n as u64 - 1) * 32 + 4);
            if last & ACTIVE == 0 { ok = last & ERRORS == 0; break; }
            if (0..n).any(|i| { let s = rd(page + i as u64 * 32 + 4); s & ACTIVE == 0 && s & ERRORS != 0 }) { break; }
            if crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::SeqCst) > t0 + ms / 10 + 1 { break; }
            core::hint::spin_loop();
        }
        wr(self.qh_async + 4, T);
        delay_ms(1);
        if !ok { return None; }
        let mut total = 0;
        for i in 0..n {
            let a = page + i as u64 * 32;
            if rd(a + 8) & 0xFF == count_pid { total += (rd(a + 4) + 1) & 0x7FF; }
        }
        Some(total)
    }
}

impl Hc for Uhci {
    fn ports(&self) -> u8 { self.nports }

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

    fn control(&mut self, d: &Dev, s: [u8; 8], buf: u64) -> Option<u32> {
        let page = frame();
        let sbuf = page + 0xF00;
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), sbuf as *mut u8, 8) };
        let len = u16::from_le_bytes([s[6], s[7]]) as u32;
        let dir_in = s[0] & 0x80 != 0;
        let ls = d.speed == Speed::Low;
        let mps = d.mps0.max(8) as u32;
        let mut n = 0usize;
        let mut push = |pid: u32, tog: u32, l: u32, b: u64, n: &mut usize| {
            let a = page + *n as u64 * 32;
            Self::td(a, (a + 32) as u32 | VF, ls, pid, d.addr, 0, tog, l, b);
            *n += 1;
        };
        push(PID_SETUP, 0, 8, sbuf, &mut n);
        let (mut off, mut tog) = (0u32, 1u32);
        while off < len && n < 100 {
            let l = (len - off).min(mps);
            push(if dir_in { PID_IN } else { PID_OUT }, tog, l, buf + off as u64, &mut n);
            off += l; tog ^= 1;
        }
        push(if dir_in && len > 0 { PID_OUT } else { PID_IN }, 1, 0, 0, &mut n);
        let a = page + (n as u64 - 1) * 32;
        wr(a, T);
        let r = self.run(page, n, if dir_in { PID_IN } else { PID_OUT }, 500);
        free_frame(page);
        r.map(|t| if len == 0 { 0 } else { t })
    }

    fn bulk(&mut self, d: &mut Dev, ep: u8, buf: u64, len: u32) -> Option<u32> {
        let page = frame();
        let dir_in = ep & 0x80 != 0;
        let mps = (if dir_in { d.bin_mps } else { d.bout_mps }).max(8) as u32;
        let mut tog = d.toggle(ep);
        let (mut off, mut n) = (0u32, 0usize);
        loop {
            let l = (len - off).min(mps);
            let a = page + n as u64 * 32;
            Self::td(a, (a + 32) as u32 | VF, d.speed == Speed::Low, if dir_in { PID_IN } else { PID_OUT }, d.addr, ep, tog, l, buf + off as u64);
            n += 1; off += l; tog ^= 1;
            if off >= len || n >= 120 { break; }
        }
        wr(page + (n as u64 - 1) * 32, T);
        let r = self.run(page, n, if dir_in { PID_IN } else { PID_OUT }, 2000);
        if r.is_some() { d.advance(ep, n as u32); }
        free_frame(page);
        r
    }

    fn int_start(&mut self, d: &mut Dev) -> bool {
        // Page layout: QH at 0, TD at 32, report buffer at 64.
        let page = frame();
        Self::td(page + 32, T, d.speed == Speed::Low, PID_IN, d.addr, d.int_ep, d.toggle(d.int_ep | 0x80), d.int_mps as u32, page + 64);
        wr(page + 4, (page + 32) as u32);
        // Insert right after the anchor QH.
        wr(page, rd(self.qh_int));
        wr(self.qh_int, page as u32 | Q);
        d.int_handle = page;
        true
    }

    fn int_poll(&mut self, d: &mut Dev) -> Option<[u8; 8]> {
        let page = d.int_handle;
        let td = page + 32;
        let st = rd(td + 4);
        if st & ACTIVE != 0 { return None; }
        let ok = st & ERRORS == 0;
        let mut r = [0u8; 8];
        if ok {
            let n = (((st + 1) & 0x7FF) as usize).min(8);
            unsafe { core::ptr::copy_nonoverlapping((page + 64) as *const u8, r.as_mut_ptr(), n) };
            d.advance(d.int_ep | 0x80, 1);
        }
        Self::td(td, T, d.speed == Speed::Low, PID_IN, d.addr, d.int_ep, d.toggle(d.int_ep | 0x80), d.int_mps as u32, page + 64);
        wr(page + 4, td as u32);
        if ok { Some(r) } else { None }
    }
}
