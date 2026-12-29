//! Intel High Definition Audio driver (output), running in ring 3.
//!
//! The kernel starts it for the first HD Audio controller, from the signed copy built into the kernel
//! image. It gets only that controller: its register BAR, its configuration registers and DMA memory,
//! which the IOMMU confines the device to.
//!
//! * Controller reset, CORB/RIRB verb transport, codec discovery (STATESTS).
//! * Codec walk: the audio function group, its output converters (DACs) and pin complexes; a DAC is
//!   chosen that a speaker / line-out / headphone pin can reach (directly or through one mixer or
//!   selector), and that path is powered (D0), unmuted and the pin's output enabled (+EAPD).
//! * The volume: the amplifier of that path with the widest range below 0 dB takes it (`amp.rs`), the others stay at 0 dB.
//!   A driver that starts anew finds it in the mailbox, so nothing is louder than before for a moment.
//! * One output stream: 48 kHz, 16-bit stereo PCM from the cyclic ring in the mailbox
//!   (`sysabi::snd`), described by a buffer descriptor list of 4 KiB pages. The kernel writes the sound;
//!   the controller stores its play position in the mailbox (DMA position buffer), which is the clock
//!   the kernel's media player follows.
//!
//! * One capture stream (the first input stream): 48 kHz, 16-bit stereo PCM from an ADC that a microphone or
//!   line-in pin reaches (directly or through one selector or mixer), into the capture ring of the mailbox.
//!   The controller stores its position in the same position buffer, so the kernel knows how much is new.
//!
//! The driver serves start, pause, stop, volume, capture start and stop, and codec-id commands. When the kernel raises the epoch (after
//! wake from sleep or from D3hot) it sets the controller and codec up again. Polled; no interrupts.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd16, rd32, rd8, wr16, wr32, wr8};
use aurora_userland::*;
use core::fmt::Write;
use core::sync::atomic::{fence, Ordering::SeqCst};
use sysabi::snd::*;
#[path = "../amp.rs"]
mod amp;
use amp::Amp;
entry!(main);

const GCAP: u64 = 0x00;
const GCTL: u64 = 0x08;
const STATESTS: u64 = 0x0E;
const INTCTL: u64 = 0x20;
const DPLBASE: u64 = 0x70;
const DPUBASE: u64 = 0x74;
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
const STREAM: u32 = 1;
/// Stream tag of the capture stream (tags are per direction, but distinct ones are clearer in a trace).
const STREAM_IN: u32 = 2;
/// Pin control: output on, with the headphone amplifier.
const PIN_OUT: u32 = 0x40 | 0x80;
/// 48 kHz base, x1, /1, 16 bits, 2 channels.
const FMT_48K_S16_STEREO: u16 = 0x0011;

/// Spins until `f` holds or `ms` milliseconds pass.
fn wait(ms: u64, f: impl Fn() -> bool) -> bool {
    let end = uptime_ms() + ms;
    let mut n = 0u32;
    loop {
        if f() { return true; }
        n = n.wrapping_add(1);
        if n % 256 == 0 && uptime_ms() >= end { return f(); }
        core::hint::spin_loop();
    }
}

/// The setup log, written straight into the mailbox (newline-separated ASCII).
struct Log { at: u64, len: usize }
impl Write for Log {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            if self.len >= LOG_BYTES { break; }
            wr8(self.at + self.len as u64, if b == b'\n' || (0x20..0x7F).contains(&b) { b } else { b'?' });
            self.len += 1;
        }
        Ok(())
    }
}

struct Page { va: u64, pa: u64 }

struct Hda {
    base: u64,
    corb: Page, rirb: Page, bdl: Page, cap_bdl: Page,
    adc: u8, in_pin: u8, cap_kind: u32,
    corb_n: u16, rirb_rp: u16,
    iss: u64, oss: u64,
    codec: u8, vendor: u32, dac: u8, pin: u8, pin_kind: u32,
    /// The path's output amplifiers by their nodes, which of them the volume is set with, and the volume they have.
    amps: [Option<(u8, Amp)>; 3], loud: Option<usize>, volume: u32,
    /// Mailbox (address here and for the device).
    mb: u64, mb_p: u64,
    log: Log,
}

fn widget_type(caps: u32) -> u32 { (caps >> 20) & 0xF }

impl Hda {
    fn sd(&self) -> u64 { self.base + 0x80 + self.iss * 0x20 }
    /// The first input stream's descriptor.
    fn cap_sd(&self) -> u64 { self.base + 0x80 }

    /// Stop every implemented DMA engine before acknowledging suspend or changing
    /// the link and ring addresses. PCI mastering stays disabled through reset.
    fn quiesce(&self) -> bool {
        let b = self.base;
        let mut stopped = true;
        if rd32(b + GCTL) & 1 != 0 {
            wr32(b + INTCTL, 0);
            let bi = u64::from((rd16(b + GCAP) >> 3) & 0x1F);
            let count = (self.iss + self.oss + bi).min(30);
            for n in 0..count {
                let sd = b + 0x80 + n * 0x20;
                wr8(sd, rd8(sd) & !2);
            }
            stopped &= wait(100, || (0..count).all(|n| rd8(b + 0x80 + n * 0x20) & 2 == 0));
            wr8(b + CORBCTL, 0);
            wr8(b + RIRBCTL, 0);
            stopped &= wait(100, || rd8(b + CORBCTL) & 2 == 0 && rd8(b + RIRBCTL) & 2 == 0);
            wr32(b + DPLBASE, 0);
        }
        let cmd = drv::cfg_read(0x04);
        let off = drv::cfg_write(0x04, cmd & 0xFFFF & !4) && drv::cfg_read(0x04) & 4 == 0;
        stopped && off
    }

    /// Controller reset: CRST low, then high; codecs announce themselves in STATESTS. Returns the codec mask.
    fn reset(&mut self) -> Option<u16> {
        let b = self.base;
        if !self.quiesce() { return None; }
        wr16(b + STATESTS, rd16(b + STATESTS));
        wr32(b + GCTL, rd32(b + GCTL) & !1);
        if !wait(100, || rd32(b + GCTL) & 1 == 0) { return None; }
        sleep(10); // keep the link in reset past the controller's minimum reset interval
        wr32(b + GCTL, rd32(b + GCTL) | 1);
        if !wait(100, || rd32(b + GCTL) & 1 == 1) { return None; }
        sleep(10); // allow codecs to become ready, even if STATESTS was set immediately
        wait(50, || rd16(b + STATESTS) & 0x7FFF != 0);
        let codecs = rd16(b + STATESTS) & 0x7FFF;
        wr16(b + STATESTS, codecs);
        Some(codecs)
    }

    fn rings(&mut self) {
        let b = self.base;
        wr8(b + CORBCTL, 0); wr8(b + RIRBCTL, 0);
        wait(20, || rd8(b + CORBCTL) & 2 == 0 && rd8(b + RIRBCTL) & 2 == 0);
        // Largest ring each side supports (256, 16 or 2 entries).
        let pick = |cap: u8| -> (u8, u16) { if cap & 0x40 != 0 { (2, 256) } else if cap & 0x20 != 0 { (1, 16) } else { (0, 2) } };
        let (cs, cn) = pick(rd8(b + CORBSIZE));
        let (rs, _) = pick(rd8(b + RIRBSIZE));
        self.corb_n = cn;
        wr8(b + CORBSIZE, cs); wr8(b + RIRBSIZE, rs);
        wr32(b + CORBLBASE, self.corb.pa as u32); wr32(b + CORBUBASE, (self.corb.pa >> 32) as u32);
        wr32(b + RIRBLBASE, self.rirb.pa as u32); wr32(b + RIRBUBASE, (self.rirb.pa >> 32) as u32);
        // Reset the read pointer (bit 15), then clear it again.
        wr16(b + CORBRP, 0x8000);
        wait(5, || rd16(b + CORBRP) & 0x8000 != 0);
        wr16(b + CORBRP, 0);
        wait(5, || rd16(b + CORBRP) & 0x8000 == 0);
        wr16(b + CORBWP, 0);
        wr16(b + RIRBWP, 0x8000);
        // Ask for a response-status bit per verb and acknowledge it after reading.
        // DMA-only RIRB mode leaves QEMU's internal response counter full after
        // repeated setup/codec commands, preventing further CORB progress.
        // INTCTL remains zero so this is still a polled driver.
        wr16(b + RINTCNT, 1);
        wr8(b + RIRBSTS, 0x05);
        self.rirb_rp = 0;
        wr8(b + RIRBCTL, 3);
        wr8(b + CORBCTL, 2);
        // The controller writes each stream's position into the mailbox (bit 0 enables it).
        let pos = self.mb_p + POSITION_AT as u64;
        wr32(b + DPUBASE, (pos >> 32) as u32);
        wr32(b + DPLBASE, pos as u32 | 1);
    }

    /// Sends one verb to (codec, node) and returns the response.
    fn verb(&mut self, nid: u8, verb: u32) -> Option<u32> {
        let b = self.base;
        let wp = rd16(b + CORBWP) & 0xFF;
        let next = (wp + 1) % self.corb_n;
        let cmd = (self.codec as u32) << 28 | (nid as u32) << 20 | (verb & 0xF_FFFF);
        wr32(self.corb.va + next as u64 * 4, cmd);
        fence(SeqCst);
        wr16(b + CORBWP, next);
        let rp = self.rirb_rp;
        if !wait(50, || (rd16(b + RIRBWP) & 0xFF) != rp) {
            let _ = writeln!(self.log, "verb {:#x} to node {} timed out", verb, nid);
            return None;
        }
        self.rirb_rp = rd16(b + RIRBWP) & 0xFF;
        fence(SeqCst);
        let addr = self.rirb.va + self.rirb_rp as u64 * 8;
        let resp = rd32(addr);
        let ex = rd32(addr + 4);
        wr8(b + RIRBSTS, 0x05); // acknowledge and allow the next CORB command
        // Do not treat unsolicited events or another codec's reply as this verb's result.
        (ex & 0x1F == u32::from(self.codec)).then_some(resp)
    }
    fn param(&mut self, nid: u8, p: u8) -> u32 { self.verb(nid, 0xF00 << 8 | p as u32).unwrap_or(0) }

    fn connections(&mut self, nid: u8, out: &mut [u8; 32]) -> usize {
        let len = self.param(nid, 0x0E);
        let (n, long) = (((len & 0x7F) as usize).min(32), len & 0x80 != 0);
        let mut got = 0;
        let mut i = 0usize;
        while i < n {
            let r = self.verb(nid, 0xF02 << 8 | i as u32).unwrap_or(0);
            if long { for k in 0..2 { if i + k < n { out[got] = (r >> (16 * k as u32)) as u8; got += 1; } } i += 2; }
            else { for k in 0..4 { if i + k < n { out[got] = (r >> (8 * k as u32)) as u8; got += 1; } } i += 4; }
        }
        got
    }

    /// The output amplifiers of `path` (0: no node), and the volume on them.
    fn setup_amps(&mut self, path: [u8; 3]) {
        for (k, nid) in path.into_iter().enumerate() {
            self.amps[k] = None;
            if nid == 0 || self.param(nid, 0x09) & (1 << 2) == 0 { continue; }
            let caps = { let a = self.param(nid, 0x12); if a == 0 { self.param(1, 0x12) } else { a } };
            self.amps[k] = Some((nid, Amp::parse(caps)));
        }
        let range = |k: usize| self.amps[k].map_or(0, |a| a.1.range());
        self.loud = (0..3).rev().max_by_key(|&k| range(k)).filter(|&k| range(k) > 0);
        self.set_volume();
        if let Some((nid, a)) = self.loud.and_then(|k| self.amps[k]) { let _ = writeln!(self.log, "volume: {} steps at node {}", a.steps(), nid); }
    }

    /// Sets every amplifier of the path by the mailbox's volume.
    fn set_volume(&mut self) {
        self.volume = rd32(self.mb + O_VOLUME as u64);
        let percent = self.volume & 0xFF;
        let off = self.volume & MUTED != 0 || percent == 0;
        for (k, a) in self.amps.into_iter().enumerate() {
            let Some((nid, a)) = a else { continue };
            let step = if self.loud == Some(k) { if off && !a.mutes { 0 } else { a.step(percent) } } else { a.step(100) };
            let _ = self.verb(nid, 0x3 << 16 | 0xB000 | ((off && a.mutes) as u32) << 7 | step); // output, left+right
        }
        // Where no amplifier has a mute of its own the pin is turned off.
        if self.pin != 0 && !self.amps.iter().flatten().any(|a| a.1.mutes) {
            let _ = self.verb(self.pin, 0x707 << 8 | if off { 0 } else { PIN_OUT });
        }
    }

    fn setup_codec(&mut self) {
        self.dac = 0; self.pin = 0; self.pin_kind = PIN_NONE;
        (self.amps, self.loud) = ([None; 3], None);
        self.vendor = self.param(0, 0x00);
        let sub = self.param(0, 0x04);
        let (start, count) = (((sub >> 16) & 0xFF) as u8, (sub & 0xFF) as u8);
        let mut afg = 0u8;
        for n in start..start.saturating_add(count) { if self.param(n, 0x05) & 0xFF == 1 { afg = n; break; } }
        if afg == 0 { let _ = writeln!(self.log, "codec has no audio function group"); return; }
        let _ = self.verb(afg, 0x705 << 8); // AFG to D0
        let sub = self.param(afg, 0x04);
        let (ws, wn) = (((sub >> 16) & 0xFF) as u8, ((sub & 0xFF) as u8).min(128));
        let mut dacs = [0u8; 32];
        let mut nd = 0;
        // (rank, node, device kind)
        let mut pins = [(0u8, 0u8, 0u32); 32];
        let mut np = 0;
        let mut caps = [(0u8, 0u32); 128];
        let mut nc = 0;
        for n in ws..ws.saturating_add(wn) {
            let c = self.param(n, 0x09);
            caps[nc] = (n, c); nc += 1;
            match widget_type(c) {
                0 if nd < dacs.len() => { dacs[nd] = n; nd += 1; }
                4 if np < pins.len() => {
                    let pc = self.param(n, 0x0C);
                    if pc & (1 << 4) == 0 { continue; } // not output capable
                    let cfg = self.verb(n, 0xF1C << 8).unwrap_or(0);
                    let conn = cfg >> 30;            // 1 = no connection
                    let dev = (cfg >> 20) & 0xF;     // 0 line out, 1 speaker, 2 headphone
                    let rank = match (conn, dev) { (1, _) => 9, (_, 1) => 0, (_, 2) => 1, (_, 0) => 2, _ => 5 };
                    pins[np] = (rank, n, dev); np += 1;
                }
                _ => {}
            }
        }
        let dacs = &dacs[..nd];
        let caps = &caps[..nc];
        pins[..np].sort_unstable();
        // Pick the best pin that reaches a DAC directly or through one mixer / selector.
        for &(_, pin, dev) in &pins[..np] {
            let mut via = None;
            let mut found = None;
            let mut conn = [0u8; 32];
            let n = self.connections(pin, &mut conn);
            for &c in &conn[..n] {
                if dacs.contains(&c) { found = Some(c); break; }
                let t = caps.iter().find(|x| x.0 == c).map(|x| widget_type(x.1));
                if matches!(t, Some(2) | Some(3)) {
                    let mut inner = [0u8; 32];
                    let m = self.connections(c, &mut inner);
                    if let Some(&d) = inner[..m].iter().find(|d| dacs.contains(d)) { found = Some(d); via = Some(c); break; }
                }
            }
            let Some(dac) = found else { continue };
            self.dac = dac; self.pin = pin;
            self.pin_kind = match dev { 1 => PIN_SPEAKER, 2 => PIN_HEADPHONES, 0 => PIN_LINE_OUT, _ => PIN_OUTPUT };
            for n in [Some(dac), Some(pin), via].into_iter().flatten() {
                let _ = self.verb(n, 0x705 << 8); // D0
            }
            if let Some(m) = via { let _ = self.verb(m, 0x3 << 16 | 0x7000); } // mixer inputs unmuted (all, 0 dB index 0)
            let _ = self.verb(pin, 0x707 << 8 | PIN_OUT);
            let _ = self.verb(pin, 0x70C << 8 | 0x02); // EAPD on
            let _ = self.verb(dac, 0x706 << 8 | STREAM << 4); // stream 1, channel 0
            let _ = self.verb(dac, 0x2 << 16 | FMT_48K_S16_STEREO as u32);
            let kind = match self.pin_kind { PIN_SPEAKER => "speaker", PIN_HEADPHONES => "headphones", PIN_LINE_OUT => "line out", _ => "output" };
            let (codec, vendor) = (self.codec, self.vendor);
            let _ = write!(self.log, "codec {} ({:04x}:{:04x}): DAC node {} -> {} pin node {}", codec, vendor >> 16, vendor & 0xFFFF, dac, kind, pin);
            if let Some(m) = via { let _ = write!(self.log, " via node {}", m); }
            let _ = writeln!(self.log);
            self.setup_amps([dac, via.unwrap_or(0), pin]);
            return;
        }
        // No pin found: drive the first DAC anyway (some virtual codecs need no pin).
        if let Some(&dac) = dacs.first() {
            self.dac = dac;
            self.pin_kind = PIN_OUTPUT;
            let _ = self.verb(dac, 0x705 << 8);
            let _ = self.verb(dac, 0x706 << 8 | STREAM << 4);
            let _ = self.verb(dac, 0x2 << 16 | FMT_48K_S16_STEREO as u32);
            let (codec, vendor) = (self.codec, self.vendor);
            let _ = writeln!(self.log, "codec {} ({:04x}:{:04x}): DAC node {}, no output pin", codec, vendor >> 16, vendor & 0xFFFF, dac);
            self.setup_amps([dac, 0, 0]);
        } else {
            let _ = writeln!(self.log, "codec has no output converter");
        }
    }

    /// The capture path: an ADC (audio input converter) that a microphone, line-in or other input pin reaches,
    /// directly or through one selector or mixer. Powered, input amplifiers unmuted at 0 dB, pin input enabled.
    fn setup_capture(&mut self) {
        self.adc = 0; self.in_pin = 0; self.cap_kind = CAP_NONE;
        if self.iss == 0 { let _ = writeln!(self.log, "controller has no input stream: no recording"); return; }
        let sub = self.param(0, 0x04);
        let (start, count) = (((sub >> 16) & 0xFF) as u8, (sub & 0xFF) as u8);
        let mut afg = 0u8;
        for n in start..start.saturating_add(count) { if self.param(n, 0x05) & 0xFF == 1 { afg = n; break; } }
        if afg == 0 { return; }
        let sub = self.param(afg, 0x04);
        let (ws, wn) = (((sub >> 16) & 0xFF) as u8, ((sub & 0xFF) as u8).min(128));
        let mut adcs = [0u8; 16];
        let mut na = 0;
        // (rank, node, kind)
        let mut pins = [(0u8, 0u8, 0u32); 32];
        let mut np = 0;
        let mut kinds = [(0u8, 0u32); 128];
        let mut nk = 0;
        for n in ws..ws.saturating_add(wn) {
            let c = self.param(n, 0x09);
            kinds[nk] = (n, widget_type(c)); nk += 1;
            match widget_type(c) {
                1 if na < adcs.len() => { adcs[na] = n; na += 1; }
                4 if np < pins.len() => {
                    if self.param(n, 0x0C) & (1 << 5) == 0 { continue; } // not input capable
                    let cfg = self.verb(n, 0xF1C << 8).unwrap_or(0);
                    let conn = cfg >> 30;
                    let dev = (cfg >> 20) & 0xF; // 0xA mic in, 0x8 line in
                    let (rank, kind) = match (conn, dev) { (1, _) => (9, CAP_INPUT), (_, 0xA) => (0, CAP_MIC), (_, 0x8) => (1, CAP_LINE_IN), _ => (5, CAP_INPUT) };
                    pins[np] = (rank, n, kind); np += 1;
                }
                _ => {}
            }
        }
        pins[..np].sort_unstable();
        let kinds = &kinds[..nk];
        for &adc in &adcs[..na] {
            let mut conn = [0u8; 32];
            let n = self.connections(adc, &mut conn);
            for (i, &c) in conn[..n].iter().enumerate() {
                // Directly to a pin, or through one selector or mixer whose inputs include a pin.
                let mut path: Option<(u8, Option<(u8, usize)>)> = None;
                if let Some(p) = pins[..np].iter().find(|p| p.1 == c) { path = Some((p.1, None)); }
                else if matches!(kinds.iter().find(|k| k.0 == c).map(|k| k.1), Some(2) | Some(3)) {
                    let mut inner = [0u8; 32];
                    let m = self.connections(c, &mut inner);
                    for p in pins[..np].iter() {
                        if let Some(j) = inner[..m].iter().position(|x| *x == p.1) { path = Some((p.1, Some((c, j)))); break; }
                    }
                }
                let Some((pin, via)) = path else { continue };
                let kind = pins[..np].iter().find(|p| p.1 == pin).map(|p| p.2).unwrap_or(CAP_INPUT);
                self.adc = adc; self.in_pin = pin; self.cap_kind = kind;
                for nid in [Some(adc), Some(pin), via.map(|v| v.0)].into_iter().flatten() { let _ = self.verb(nid, 0x705 << 8); }
                let _ = self.verb(adc, 0x701 << 8 | i as u32); // the ADC listens to this input
                if let Some((sel, j)) = via { let _ = self.verb(sel, 0x701 << 8 | j as u32); }
                for nid in [Some(adc), via.map(|v| v.0), Some(pin)].into_iter().flatten() {
                    let caps = self.param(nid, 0x09);
                    if caps & (1 << 1) == 0 { continue; } // no input amplifier
                    let amp = { let a = self.param(nid, 0x0D); if a == 0 { self.param(1, 0x0D) } else { a } };
                    let _ = self.verb(nid, 0x3 << 16 | 0x7000 | (amp & 0x7F)); // input, left+right, unmuted, 0 dB
                }
                let _ = self.verb(pin, 0x707 << 8 | 0x20); // pin input enable
                let _ = self.verb(adc, 0x706 << 8 | STREAM_IN << 4);
                let _ = self.verb(adc, 0x2 << 16 | FMT_48K_S16_STEREO as u32);
                let what = match kind { CAP_MIC => "microphone", CAP_LINE_IN => "line in", _ => "input" };
                let _ = write!(self.log, "capture: {} pin node {} -> ADC node {}", what, pin, adc);
                if let Some((v, _)) = via { let _ = write!(self.log, " via node {}", v); }
                let _ = writeln!(self.log);
                return;
            }
        }
        let _ = writeln!(self.log, "capture: no ADC reaches an input pin: no recording");
    }

    /// The capture stream: reset, descriptor list over the capture ring (cleared), format, tag.
    fn setup_cap_stream(&mut self) {
        if self.adc == 0 { return; }
        let sd = self.cap_sd();
        wr8(sd, rd8(sd) & !2);
        wait(20, || rd8(sd) & 2 == 0);
        wr8(sd, rd8(sd) | 1);
        wait(20, || rd8(sd) & 1 == 1);
        wr8(sd, rd8(sd) & !1);
        wait(20, || rd8(sd) & 1 == 0);
        for i in 0..CAP_RING_PAGES as u64 {
            let e = self.cap_bdl.va + i * 16;
            let p = self.mb_p + CAP_RING_AT as u64 + i * 4096;
            wr32(e, p as u32); wr32(e + 4, (p >> 32) as u32);
            wr32(e + 8, 4096);
            wr32(e + 12, 0);
        }
        unsafe { core::ptr::write_bytes((self.mb + CAP_RING_AT as u64) as *mut u8, 0, CAP_RING_BYTES) };
        fence(SeqCst);
        wr8(sd + 2, (STREAM_IN << 4) as u8);
        wr32(sd + 0x08, CAP_RING_BYTES as u32);
        wr16(sd + 0x0C, (CAP_RING_PAGES - 1) as u16);
        wr16(sd + 0x12, FMT_48K_S16_STEREO);
        wr32(sd + 0x18, self.cap_bdl.pa as u32);
        wr32(sd + 0x1C, (self.cap_bdl.pa >> 32) as u32);
        wr32(self.mb + POSITION_AT as u64, 0);
    }

    /// Stream reset, then the descriptor list over the ring's pages, which start silent.
    fn setup_stream(&mut self) {
        let sd = self.sd();
        wr8(sd, rd8(sd) & !2);
        wait(20, || rd8(sd) & 2 == 0);
        wr8(sd, rd8(sd) | 1);
        wait(20, || rd8(sd) & 1 == 1);
        wr8(sd, rd8(sd) & !1);
        wait(20, || rd8(sd) & 1 == 0);
        for i in 0..RING_PAGES as u64 {
            let e = self.bdl.va + i * 16;
            let p = self.mb_p + RING_AT as u64 + i * 4096;
            wr32(e, p as u32); wr32(e + 4, (p >> 32) as u32);
            wr32(e + 8, 4096);
            wr32(e + 12, 0);
        }
        unsafe { core::ptr::write_bytes((self.mb + RING_AT as u64) as *mut u8, 0, RING_BYTES) };
        fence(SeqCst);
        wr8(sd + 2, (STREAM << 4) as u8); // stream number in CTL bits 23:20
        wr32(sd + 0x08, RING_BYTES as u32);
        wr16(sd + 0x0C, (RING_PAGES - 1) as u16);
        wr16(sd + 0x12, FMT_48K_S16_STEREO);
        wr32(sd + 0x18, self.bdl.pa as u32);
        wr32(sd + 0x1C, (self.bdl.pa >> 32) as u32);
        // The position slot of this stream starts at zero.
        wr32(self.mb + (POSITION_AT + 8 * (self.iss as usize)) as u64, 0);
    }

    /// Everything from controller reset; true when an output is ready.
    fn init(&mut self) -> bool {
        self.log.len = 0;
        self.dac = 0; self.adc = 0; self.pin = 0; self.in_pin = 0;
        self.pin_kind = PIN_NONE; self.cap_kind = CAP_NONE; self.vendor = 0;
        let gcap = rd16(self.base + GCAP);
        self.iss = ((gcap >> 8) & 0xF) as u64;
        self.oss = ((gcap >> 12) & 0xF) as u64;
        if self.oss == 0 { let _ = writeln!(self.log, "controller has no output stream"); return false; }
        let Some(codecs) = self.reset() else { let _ = writeln!(self.log, "controller reset failed"); return false };
        self.rings();
        fence(SeqCst);
        let cmd = drv::cfg_read(0x04);
        if !drv::cfg_write(0x04, (cmd & 0xFFFF) | 0x06 | 0x400) || drv::cfg_read(0x04) & 4 == 0 {
            let _ = writeln!(self.log, "controller bus mastering could not be enabled"); return false;
        }
        let (maj, min, oss, iss) = (rd8(self.base + 0x03), rd8(self.base + 0x02), self.oss, self.iss);
        let _ = writeln!(self.log, "HDA {}.{}: {} output / {} input streams, codec mask {:#06b}", maj, min, oss, iss, codecs);
        // A controller may not re-announce a still-present codec after driver replacement.
        // Verify the advertised codec(s), then try the remaining bus addresses if necessary.
        let mut found = false;
        for mask in [codecs, !codecs & 0x7FFF] {
            for addr in 0..15u8 {
                if mask & (1u16 << addr) == 0 { continue; }
                self.codec = addr;
                let id = self.param(0, 0x00);
                if id != 0 && id != u32::MAX && id >> 16 != 0xFFFF {
                    found = true;
                    break;
                }
            }
            if found { break; }
        }
        if !found { let _ = writeln!(self.log, "no codec answered"); return false; }
        self.setup_codec();
        self.setup_stream();
        self.setup_capture();
        self.setup_cap_stream();
        self.dac != 0
    }

    /// Publishes what the kernel reads about the setup.
    fn publish(&self) {
        let m = |o: usize| self.mb + o as u64;
        wr32(m(O_CODEC), self.vendor);
        wr32(m(O_PIN), if self.dac != 0 { self.pin_kind } else { PIN_NONE });
        wr32(m(O_STREAM), self.iss as u32);
        wr32(m(O_LOG_LEN), self.log.len as u32);
        wr32(m(O_CAP_PIN), if self.adc != 0 { self.cap_kind } else { CAP_NONE });
        wr32(m(O_CAP_STREAM), 0);
        wr32(m(O_STEPS), self.loud.and_then(|k| self.amps[k]).map_or(0, |a| a.1.steps()));
    }

    /// The kernel may have set another volume while the codec was set up, when it could not tell this driver.
    fn catch_up(&mut self) { if self.dac != 0 && rd32(self.mb + O_VOLUME as u64) != self.volume { self.set_volume(); } }

    fn serve(&mut self, op: u32) -> (u32, u32) {
        let sd = self.sd();
        match op {
            OP_START => { wr8(sd, rd8(sd) | 2); (ST_OK, 0) }
            OP_STOP => {
                self.setup_stream();
                let dac = self.dac;
                if dac != 0 { let _ = self.verb(dac, 0x2 << 16 | FMT_48K_S16_STEREO as u32); }
                (ST_OK, 0)
            }
            OP_CAP_START if self.adc != 0 => {
                self.setup_cap_stream();
                let adc = self.adc;
                if self.verb(adc, 0x706 << 8 | STREAM_IN << 4).is_none()
                    || self.verb(adc, 0x2 << 16 | FMT_48K_S16_STEREO as u32).is_none() {
                    return (ST_IO, 0);
                }
                let csd = self.cap_sd();
                wr8(csd, rd8(csd) | 2);
                (if wait(20, || rd8(csd) & 2 != 0) { ST_OK } else { ST_IO }, 0)
            }
            OP_CAP_STOP if self.adc != 0 => {
                let csd = self.cap_sd();
                wr8(csd, rd8(csd) & !2);
                (if wait(20, || rd8(csd) & 2 == 0) { ST_OK } else { ST_IO }, 0)
            }
            OP_VOLUME if self.dac != 0 => { self.set_volume(); (ST_OK, 0) }
            OP_CODEC_ID => match self.verb(0, 0xF00 << 8) { Some(id) => (ST_OK, id), None => (ST_IO, 0) },
            _ => (ST_INVALID, 0),
        }
    }
}

fn main() -> i32 {
    if drv::dev().is_none() { return 1; }
    let Some(base) = drv::map_bar(0) else { return 2 };
    let Some((mb, mb_p)) = drv::dma(PAGES) else { return 3 };
    let page = || drv::dma(1).map(|(va, pa)| Page { va, pa });
    let (Some(corb), Some(rirb), Some(bdl), Some(cap_bdl)) = (page(), page(), page(), page()) else { return 3 };
    if !drv::snd_register(mb) { return 4; }
    if rd32(mb + O_MAGIC as u64) != MAGIC { return 4; }
    let mut h = Hda { base, corb, rirb, bdl, cap_bdl, adc: 0, in_pin: 0, cap_kind: CAP_NONE, corb_n: 256, rirb_rp: 0, iss: 0, oss: 0,
        codec: 0, vendor: 0, dac: 0, pin: 0, pin_kind: PIN_NONE, amps: [None; 3], loud: None, volume: 0, mb, mb_p, log: Log { at: mb + LOG_AT as u64, len: 0 } };
    let m = |o: usize| mb + o as u64;
    let up = h.init();
    // Report setup failures even if no kernel recording request reaches the new instance.
    let log = unsafe { core::slice::from_raw_parts((mb + LOG_AT as u64) as *const u8, h.log.len) };
    if let Ok(text) = core::str::from_utf8(log) {
        for line in text.lines() { Line::new().s("hda: ").s(line).say(); }
    }
    h.publish();
    let mut epoch = rd32(m(O_EPOCH));
    wr32(m(O_ACK), epoch);
    fence(SeqCst);
    // Ready even with no output: the kernel learns that from `PIN` and reports it.
    let _ = up;
    wr32(m(O_READY), 1);
    fence(SeqCst);
    h.catch_up();
    let (mut idle, mut loops) = (0u32, 0u32);
    drv::pm_take();
    loop {
        // Confirm that DMA ended before allowing sleep, not just that the mailbox is inactive.
        let pm = match drv::pm_poll() {
            Some((sysabi::DRV_PM_SUSPEND, seq)) => {
                wr32(m(O_READY), 0);
                drv::pm_answer(seq, h.quiesce());
                Some(drv::pm_wait_resume())
            }
            Some((_, seq)) => Some(seq),
            None => None,
        };
        let e = rd32(m(O_EPOCH));
        if e != epoch || pm.is_some() {
            epoch = e;
            wr32(m(O_READY), 0);
            let up = h.init();
            h.publish();
            wr32(m(O_ACK), e);
            fence(SeqCst);
            wr32(m(O_READY), 1);
            fence(SeqCst);
            h.catch_up();
            if let Some(s) = pm { drv::pm_answer(s, up || h.adc != 0); }
        }
        let seq = rd32(m(O_SEQ));
        let mut work = false;
        if seq != rd32(m(O_DONE)) {
            fence(SeqCst);
            let (st, result) = h.serve(rd32(m(O_OP)));
            wr32(m(O_STATUS), st);
            wr32(m(O_RESULT), result);
            fence(SeqCst);
            wr32(m(O_DONE), seq);
            work = true;
        }
        loops = loops.wrapping_add(1);
        if loops % 4096 == 0 { wr32(m(O_HEARTBEAT), rd32(m(O_HEARTBEAT)).wrapping_add(1)); }
        // Commands are rare and the kernel wakes the driver out of its sleep when it posts one (or raises the
        // epoch), so it sleeps long: the media decoder needs the CPU more than this loop does. A wake that
        // races with going to sleep costs one sleep at most.
        if work { idle = 0; } else if idle < 64 { idle += 1; yield_now(); } else { sleep(500); }
    }
}
