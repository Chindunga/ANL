//! Intel High Definition Audio controller and codec driver (output).
//!
//! * Controller reset, CORB/RIRB verb transport, codec discovery (STATESTS).
//! * Codec walk: the audio function group, its output converters (DACs) and
//!   pin complexes; a DAC is chosen that a speaker / line-out / headphone pin
//!   can reach (directly or through one mixer/selector), and that path is
//!   powered (D0), unmuted at 0 dB, and the pin's output enabled (+EAPD).
//! * One output stream: 48 kHz, 16-bit, stereo PCM from a cyclic DMA
//!   buffer described by a buffer descriptor list of 4 KiB pages.
//! * The stream position (LPIB) is the master clock for media playback:
//!   `played()` counts sample frames the device has actually consumed.
//! Everything is polled from the kernel event loop (no interrupts).
use super::mmio::{r32, w32, wait};
use crate::paging::frame;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};

#[inline] fn r8(a: u64) -> u8 { unsafe { core::ptr::read_volatile(a as *const u8) } }
#[inline] fn w8(a: u64, v: u8) { unsafe { core::ptr::write_volatile(a as *mut u8, v) } }
#[inline] fn r16(a: u64) -> u16 { unsafe { core::ptr::read_volatile(a as *const u16) } }
#[inline] fn w16(a: u64, v: u16) { unsafe { core::ptr::write_volatile(a as *mut u16, v) } }

const GCAP: u64 = 0x00;
const GCTL: u64 = 0x08;
const STATESTS: u64 = 0x0E;
const CORBLBASE: u64 = 0x40;
const CORBUBASE: u64 = 0x44;
const CORBWP: u64 = 0x48;
const CORBRP: u64 = 0x4A;
const CORBCTL: u64 = 0x4C;
const CORBSIZE: u64 = 0x4E;
const RIRBLBASE: u64 = 0x50;
const RIRBUBASE: u64 = 0x54;
const RIRBWP: u64 = 0x58;
const RINTCNT: u64 = 0x5A;
const RIRBCTL: u64 = 0x5C;
const RIRBSTS: u64 = 0x5D;
const RIRBSIZE: u64 = 0x5E;

/// Pages in the cyclic DMA buffer (128 x 4 KiB = 512 KiB = 2.7 s at 48 kHz
/// stereo 16-bit), so a slow full-screen frame never starves the card.
const PAGES: usize = 128;
pub const BUF_BYTES: usize = PAGES * 4096;
const STREAM: u32 = 1;
/// 48 kHz base, x1, /1, 16 bits, 2 channels.
const FMT_48K_S16_STEREO: u16 = 0x0011;

pub struct Hda {
    base: u64,
    corb: u64, rirb: u64, corb_n: u16, rirb_rp: u16,
    sd: u64,
    bdl: u64,
    pages: Vec<u64>,
    pub codec: u8,
    pub vendor: u32,
    pub dac: u8,
    pub pin: u8,
    pub pin_kind: &'static str,
    pub log: Vec<String>,
    running: bool,
    /// Bytes handed to the device (monotonic) and the device position (monotonic).
    written: u64,
    played_bytes: u64,
    last_lpib: u32,
    pub underruns: u32,
    /// Bytes of source sound to discard after an underrun (keeps it on the clock).
    skip: u64,
}

fn widget_type(caps: u32) -> u32 { (caps >> 20) & 0xF }

impl Hda {
    /// Controller reset: CRST low, then high; codecs announce themselves in
    /// STATESTS. Returns the codec mask.
    fn reset(base: u64) -> Option<u16> {
        w32(base + GCTL, r32(base + GCTL) & !1);
        wait(5_000_000, || r32(base + GCTL) & 1 == 0);
        w32(base + GCTL, r32(base + GCTL) | 1);
        if !wait(5_000_000, || r32(base + GCTL) & 1 == 1) { return None; }
        wait(2_000_000, || r16(base + STATESTS) != 0);
        let codecs = r16(base + STATESTS);
        w16(base + STATESTS, codecs);
        Some(codecs)
    }

    /// After S3: the platform reset the controller. Reprogram it, reusing the
    /// same DMA pages.
    pub fn resume(&mut self) -> bool {
        let Some(codecs) = Self::reset(self.base) else { return false };
        self.running = false;
        self.rings();
        if codecs == 0 { self.dac = 0; return false; }
        self.codec = codecs.trailing_zeros() as u8;
        self.setup_codec();
        self.setup_stream();
        self.log.clear();
        self.ready()
    }

    pub fn init(base: u64) -> Option<Hda> {
        let gcap = r16(base + GCAP);
        let (iss, oss) = (((gcap >> 8) & 0xF) as u64, ((gcap >> 12) & 0xF) as u64);
        if oss == 0 { return None; }
        let codecs = Self::reset(base)?;
        let mut h = Hda {
            base, corb: frame(), rirb: frame(), corb_n: 256, rirb_rp: 0,
            sd: base + 0x80 + iss * 0x20, bdl: frame(), pages: (0..PAGES).map(|_| frame()).collect(),
            codec: 0, vendor: 0, dac: 0, pin: 0, pin_kind: "none", log: Vec::new(),
            running: false, written: 0, played_bytes: 0, last_lpib: 0, underruns: 0, skip: 0,
        };
        h.rings();
        h.log.push(format!("HDA {}.{}: {} output / {} input streams, codec mask {:#06b}",
            r8(base + 0x03), r8(base + 0x02), oss, iss, codecs));
        if codecs == 0 { h.log.push(String::from("no codec answered")); return Some(h); }
        h.codec = codecs.trailing_zeros() as u8;
        h.setup_codec();
        h.setup_stream();
        Some(h)
    }

    fn rings(&mut self) {
        let b = self.base;
        w8(b + CORBCTL, 0); w8(b + RIRBCTL, 0);
        wait(1_000_000, || r8(b + CORBCTL) & 2 == 0 && r8(b + RIRBCTL) & 2 == 0);
        // Largest ring each side supports (256, 16 or 2 entries).
        let pick = |cap: u8| -> (u8, u16) { if cap & 0x40 != 0 { (2, 256) } else if cap & 0x20 != 0 { (1, 16) } else { (0, 2) } };
        let (cs, cn) = pick(r8(b + CORBSIZE));
        let (rs, _) = pick(r8(b + RIRBSIZE));
        self.corb_n = cn;
        w8(b + CORBSIZE, cs); w8(b + RIRBSIZE, rs);
        w32(b + CORBLBASE, self.corb as u32); w32(b + CORBUBASE, (self.corb >> 32) as u32);
        w32(b + RIRBLBASE, self.rirb as u32); w32(b + RIRBUBASE, (self.rirb >> 32) as u32);
        // Reset the read pointer (bit 15), then clear it again.
        w16(b + CORBRP, 0x8000);
        wait(100_000, || r16(b + CORBRP) & 0x8000 != 0);
        w16(b + CORBRP, 0);
        wait(100_000, || r16(b + CORBRP) & 0x8000 == 0);
        w16(b + CORBWP, 0);
        w16(b + RIRBWP, 0x8000);
        w16(b + RINTCNT, 0xFF);
        self.rirb_rp = 0;
        w8(b + CORBCTL, 2); w8(b + RIRBCTL, 2);
    }

    /// Sends one verb to (codec, node) and returns the response.
    fn verb(&mut self, nid: u8, verb: u32) -> Option<u32> {
        let b = self.base;
        let wp = (r16(b + CORBWP) & 0xFF) as u16;
        let next = (wp + 1) % self.corb_n;
        let cmd = (self.codec as u32) << 28 | (nid as u32) << 20 | (verb & 0xF_FFFF);
        unsafe { core::ptr::write_volatile((self.corb + next as u64 * 4) as *mut u32, cmd) };
        fence(Ordering::SeqCst);
        w16(b + CORBWP, next);
        let rp = self.rirb_rp;
        if !wait(20_000_000, || (r16(b + RIRBWP) & 0xFF) != rp) {
            self.log.push(format!("verb {:#x} to node {} timed out", verb, nid));
            return None;
        }
        self.rirb_rp = (r16(b + RIRBWP) & 0xFF) as u16;
        let resp = unsafe { core::ptr::read_volatile((self.rirb + self.rirb_rp as u64 * 8) as *const u32) };
        w8(b + RIRBSTS, 0x05); // acknowledge (QEMU pauses the CORB once RINTCNT responses are pending)
        Some(resp)
    }
    /// The codec's vendor and device id (root node parameter 0): one verb, one CORB read and one RIRB write.
    pub fn codec_id(&mut self) -> Option<u32> { self.verb(0, 0xF00 << 8) }
    fn param(&mut self, nid: u8, p: u8) -> u32 { self.verb(nid, 0xF00 << 8 | p as u32).unwrap_or(0) }

    fn connections(&mut self, nid: u8) -> Vec<u8> {
        let len = self.param(nid, 0x0E);
        let (n, long) = ((len & 0x7F) as u8, len & 0x80 != 0);
        let mut out = Vec::new();
        let mut i = 0u8;
        while i < n {
            let r = self.verb(nid, 0xF02 << 8 | i as u32).unwrap_or(0);
            if long { for k in 0..2 { if i + k < n { out.push((r >> (16 * k as u32)) as u8); } } i += 2; }
            else { for k in 0..4 { if i + k < n { out.push((r >> (8 * k as u32)) as u8); } } i += 4; }
        }
        out
    }

    fn unmute_out(&mut self, nid: u8) {
        let caps = self.param(nid, 0x09);
        if caps & (1 << 2) == 0 { return; } // no output amplifier
        let amp = { let a = self.param(nid, 0x12); if a == 0 { self.param(1, 0x12) } else { a } };
        let gain = amp & 0x7F; // the 0 dB step
        let _ = self.verb(nid, 0x3 << 16 | 0xB000 | gain); // output, left+right, unmuted
    }

    fn setup_codec(&mut self) {
        self.vendor = self.param(0, 0x00);
        let sub = self.param(0, 0x04);
        let (start, count) = (((sub >> 16) & 0xFF) as u8, (sub & 0xFF) as u8);
        let mut afg = 0u8;
        for n in start..start.saturating_add(count) { if self.param(n, 0x05) & 0xFF == 1 { afg = n; break; } }
        if afg == 0 { self.log.push(String::from("codec has no audio function group")); return; }
        let _ = self.verb(afg, 0x705 << 8); // AFG to D0
        let sub = self.param(afg, 0x04);
        let (ws, wn) = (((sub >> 16) & 0xFF) as u8, (sub & 0xFF) as u8);
        let mut dacs = Vec::new();
        let mut pins = Vec::new();
        let mut caps = Vec::new();
        for n in ws..ws.saturating_add(wn) {
            let c = self.param(n, 0x09);
            caps.push((n, c));
            match widget_type(c) {
                0 => dacs.push(n),
                4 => {
                    let pc = self.param(n, 0x0C);
                    if pc & (1 << 4) == 0 { continue; } // not output capable
                    let cfg = self.verb(n, 0xF1C << 8).unwrap_or(0);
                    let conn = cfg >> 30;            // 1 = no connection
                    let dev = (cfg >> 20) & 0xF;     // 0 line out, 1 speaker, 2 headphone
                    let rank = match (conn, dev) { (1, _) => 9, (_, 1) => 0, (_, 2) => 1, (_, 0) => 2, _ => 5 };
                    pins.push((rank, n, dev));
                }
                _ => {}
            }
        }
        pins.sort();
        // Pick the best pin that reaches a DAC directly or through one mixer / selector.
        for &(_, pin, dev) in &pins {
            let mut via = None;
            let mut found = None;
            for c in self.connections(pin) {
                if dacs.contains(&c) { found = Some(c); break; }
                let t = caps.iter().find(|x| x.0 == c).map(|x| widget_type(x.1));
                if matches!(t, Some(2) | Some(3)) {
                    if let Some(d) = self.connections(c).into_iter().find(|d| dacs.contains(d)) { found = Some(d); via = Some(c); break; }
                }
            }
            let Some(dac) = found else { continue };
            self.dac = dac; self.pin = pin;
            self.pin_kind = match dev { 1 => "speaker", 2 => "headphones", 0 => "line out", _ => "output" };
            for n in [dac, pin].into_iter().chain(via) {
                let _ = self.verb(n, 0x705 << 8); // D0
                self.unmute_out(n);
            }
            if let Some(m) = via { let _ = self.verb(m, 0x3 << 16 | 0x7000); } // mixer inputs unmuted (all, 0 dB index 0)
            let _ = self.verb(pin, 0x707 << 8 | 0x40 | 0x80); // pin out enable (+headphone amp)
            let _ = self.verb(pin, 0x70C << 8 | 0x02); // EAPD on
            let _ = self.verb(dac, 0x706 << 8 | STREAM << 4); // stream 1, channel 0
            let _ = self.verb(dac, 0x2 << 16 | FMT_48K_S16_STEREO as u32);
            self.log.push(format!("codec {} ({:04x}:{:04x}): DAC node {} -> {} pin node {}{}",
                self.codec, self.vendor >> 16, self.vendor & 0xFFFF, dac, self.pin_kind, pin,
                via.map(|m| format!(" via node {}", m)).unwrap_or_default()));
            return;
        }
        // No pin found: drive the first DAC anyway (some virtual codecs need no pin).
        if let Some(&dac) = dacs.first() {
            self.dac = dac;
            let _ = self.verb(dac, 0x705 << 8);
            self.unmute_out(dac);
            let _ = self.verb(dac, 0x706 << 8 | STREAM << 4);
            let _ = self.verb(dac, 0x2 << 16 | FMT_48K_S16_STEREO as u32);
            self.log.push(format!("codec {} ({:04x}:{:04x}): DAC node {}, no output pin", self.codec, self.vendor >> 16, self.vendor & 0xFFFF, dac));
        } else {
            self.log.push(String::from("codec has no output converter"));
        }
    }

    fn setup_stream(&mut self) {
        let sd = self.sd;
        // Stream reset.
        w8(sd, r8(sd) | 1);
        wait(1_000_000, || r8(sd) & 1 == 1);
        w8(sd, r8(sd) & !1);
        wait(1_000_000, || r8(sd) & 1 == 0);
        for (i, &p) in self.pages.iter().enumerate() {
            let e = self.bdl + i as u64 * 16;
            unsafe {
                core::ptr::write_volatile(e as *mut u64, p);
                core::ptr::write_volatile((e + 8) as *mut u32, 4096);
                core::ptr::write_volatile((e + 12) as *mut u32, 0);
                core::ptr::write_bytes(p as *mut u8, 0, 4096);
            }
        }
        fence(Ordering::SeqCst);
        w8(sd + 2, (STREAM << 4) as u8); // stream number in CTL bits 23:20
        w32(sd + 0x08, BUF_BYTES as u32);
        w16(sd + 0x0C, (PAGES - 1) as u16);
        w16(sd + 0x12, FMT_48K_S16_STEREO);
        w32(sd + 0x18, self.bdl as u32);
        w32(sd + 0x1C, (self.bdl >> 32) as u32);
        self.written = 0; self.played_bytes = 0; self.last_lpib = 0; self.skip = 0; self.underruns = 0;
    }

    pub fn ready(&self) -> bool { self.dac != 0 }

    fn lpib(&self) -> u32 { r32(self.sd + 0x04) % BUF_BYTES as u32 }

    /// Advances the monotonic device position from LPIB. Poll at least once
    /// per half ring (~1.36 s at 48 kHz stereo) to distinguish wrap from a
    /// stale/backward register read, which can occur around stream restart.
    fn track(&mut self) {
        let l = self.lpib();
        let d = (l + BUF_BYTES as u32 - self.last_lpib) % BUF_BYTES as u32;
        if d >= BUF_BYTES as u32 / 2 { return; }
        self.last_lpib = l;
        self.played_bytes += d as u64;
        // Underrun: the card read past what was written. Skip the write
        // position forward so new sound lands ahead of the card again.
        if self.played_bytes > self.written {
            self.underruns += 1;
            let w = (self.played_bytes + 4095) & !4095;
            self.skip += w - self.written;
            self.written = w;
        }
    }

    /// Sample frames (48 kHz) the device has consumed since `start`.
    pub fn played(&mut self) -> u64 { if self.running { self.track(); } self.played_bytes / 4 }

    /// Fills free buffer space from `src` (interleaved stereo i16; returns how
    /// many samples it wrote, 0 = silence from here on).
    pub fn feed(&mut self, src: &mut dyn FnMut(&mut [i16]) -> usize) {
        self.feed_pages(PAGES - 1, src);
    }

    /// Limit queued pages for sources that decode on demand in the desktop loop.
    pub fn feed_pages(&mut self, pages: usize, src: &mut dyn FnMut(&mut [i16]) -> usize) {
        if self.running { self.track(); }
        // Keep one page of headroom between the write and the read position.
        let free = (pages.min(PAGES - 1) as u64 * 4096).saturating_sub(self.written - self.played_bytes);
        let mut left = (free / 4096) as usize;
        let mut tmp = [0i16; 2048];
        while self.skip > 0 {
            let n = (self.skip as usize / 2).min(tmp.len());
            if src(&mut tmp[..n]) == 0 { self.skip = 0; break; }
            self.skip -= n as u64 * 2;
        }
        while left > 0 {
            let page = ((self.written / 4096) as usize) % PAGES;
            let n = src(&mut tmp);
            for s in tmp[n..].iter_mut() { *s = 0; }
            unsafe { core::ptr::copy_nonoverlapping(tmp.as_ptr() as *const u8, self.pages[page] as *mut u8, 4096) };
            self.written += 4096;
            left -= 1;
        }
        fence(Ordering::SeqCst);
    }

    /// Pages queued and not yet played (a page partly played counts as queued).
    pub fn queued_pages(&mut self) -> usize {
        if self.running { self.track(); }
        (self.written.saturating_sub(self.played_bytes) as usize).div_ceil(4096)
    }

    pub fn start(&mut self) {
        if self.running { return; }
        // The new stream starts at descriptor zero. In particular QEMU can
        // retain the previous LPIB until RUN reloads the descriptor list.
        self.last_lpib = 0;
        w8(self.sd, r8(self.sd) | 2);
        self.running = true;
    }
    pub fn pause(&mut self) {
        if !self.running { return; }
        self.track();
        w8(self.sd, r8(self.sd) & !2);
        wait(1_000_000, || r8(self.sd) & 2 == 0);
        self.running = false;
    }
    /// Stops and rewinds the stream (the next `feed` starts a new clock).
    pub fn stop(&mut self) {
        self.pause();
        self.setup_stream();
        let dac = self.dac;
        if dac != 0 { let _ = self.verb(dac, 0x2 << 16 | FMT_48K_S16_STEREO as u32); }
    }
    pub fn running(&self) -> bool { self.running }
}
