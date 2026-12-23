//! virtio-gpu display driver (virtio 1.0 over PCI, 2D), running in ring 3.
//!
//! The kernel starts it for PCI 1af4:1050 when the firmware gave no
//! framebuffer. It gets only that device: its configuration registers, its
//! memory BARs, some DMA memory and the desktop's RAM screen buffer. It
//! makes one 2D resource backed directly by the screen buffer, shows it on
//! scanout 0, and from then on copies each drawn area to the host
//! (TRANSFER_TO_HOST_2D) and flushes it (RESOURCE_FLUSH). The control queue
//! is polled; no interrupts. After wake from sleep it sets the device up again.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd16, rd32, rd8, wr16, wr32, wr64, wr8, Damage};
use aurora_userland::*;
entry!(main);

// virtio PCI capability types and device status bits.
const CAP_COMMON: u32 = 1;
const CAP_NOTIFY: u32 = 2;
const CAP_DEVICE: u32 = 4;
const ACK: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;
// virtio-gpu commands and responses.
const GET_DISPLAY_INFO: u32 = 0x0100;
const RESOURCE_CREATE_2D: u32 = 0x0101;
const SET_SCANOUT: u32 = 0x0103;
const RESOURCE_FLUSH: u32 = 0x0104;
const TRANSFER_TO_HOST_2D: u32 = 0x0105;
const RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const OK_NODATA: u32 = 0x1100;
const OK_DISPLAY_INFO: u32 = 0x1101;
const B8G8R8X8_UNORM: u32 = 2;
const RESOURCE: u32 = 1;
const QSIZE: u16 = 64;

struct Gpu {
    common: u64, notify: u64,
    desc: u64, avail: u64, used: u64, qphys: u64, size: u16, next: u16, seen: u16,
    req: u64, req_phys: u64, resp: u64, resp_phys: u64,
    screen: u64, w: u32, h: u32,
    /// Pixels from one screen-buffer row to the next; resource 1 is this wide, and scanout 0 shows its left
    /// `w` columns.
    stride: u32,
    /// The device configuration (for `num_scanouts`), 0 if the device has none.
    device: u64,
    /// Scanouts beyond the first that mirror the desktop.
    mirrors: u32,
    /// Outputs whose host display is connected (hot-plug detect), as last read.
    on: u16,
    /// Outputs with a newly connected monitor, waiting for devd's answer; their sizes.
    pending: u16,
    modes: [(u32, u32); 16],
    /// Outputs that extend the desktop (they show the screen buffer right of the primary output), and the x of
    /// each one's column in it.
    ext: u16,
    ext_x: [u32; 16],
    /// Outputs devd left dark (they stay dark after a wake).
    dark: u16,
}

fn fail(what: &str) -> i32 { Line::new().s("[fail] virtio-gpu: ").s(what).say(); 1 }

/// Walks the PCI capability list for the virtio structures.
fn find(bars: &mut [Option<u64>; 6]) -> Option<(u64, u64, u32, u64)> {
    if (drv::cfg_read(0x04) >> 16) & 0x10 == 0 { return None; }
    let (mut common, mut notify, mut mul, mut device) = (0, 0, 0, 0);
    let mut p = (drv::cfg_read(0x34) & 0xFC) as u8;
    let mut guard = 0;
    while p != 0 && guard < 48 {
        guard += 1;
        let h = drv::cfg_read(p);
        if h & 0xFF == 0x09 {
            let ty = h >> 24;
            let bar = (drv::cfg_read(p + 4) & 0xFF) as usize;
            let off = drv::cfg_read(p + 8) as u64;
            if bar < 6 && matches!(ty, CAP_COMMON | CAP_NOTIFY | CAP_DEVICE) {
                if bars[bar].is_none() { bars[bar] = drv::map_bar(bar); }
                if let Some(va) = bars[bar] {
                    match ty {
                        CAP_COMMON => common = va + off,
                        CAP_NOTIFY => { notify = va + off; mul = drv::cfg_read(p + 16); }
                        _ => device = va + off,
                    }
                }
            }
        }
        p = ((h >> 8) & 0xFC) as u8;
    }
    if common == 0 || notify == 0 { None } else { Some((common, notify, mul, device)) }
}

impl Gpu {
    fn status(&self) -> u8 { rd8(self.common + 0x14) }
    fn set_status(&self, v: u8) { wr8(self.common + 0x14, v) }

    /// Reset, feature negotiation (VERSION_1 only) and the control queue.
    fn setup(&mut self, mul: u32) -> Result<(), &'static str> {
        let c = self.common;
        self.set_status(0);
        let mut n = 0;
        while self.status() != 0 { n += 1; if n > 1_000_000 { return Err("device did not reset"); } core::hint::spin_loop(); }
        self.set_status(ACK);
        self.set_status(ACK | DRIVER);
        wr32(c, 1);
        if rd32(c + 4) & 1 == 0 { return Err("not a virtio 1.0 device (no VERSION_1)"); }
        wr32(c + 8, 0); wr32(c + 0xC, 0);
        wr32(c + 8, 1); wr32(c + 0xC, 1);
        self.set_status(ACK | DRIVER | FEATURES_OK);
        if self.status() & FEATURES_OK == 0 { return Err("device refused the features"); }
        wr16(c + 0x16, 0);
        let max = rd16(c + 0x18);
        if max == 0 { return Err("no control queue"); }
        self.size = max.min(QSIZE);
        wr16(c + 0x18, self.size);
        wr16(c + 0x1A, 0xFFFF);
        // One page each: descriptors, available ring, used ring.
        unsafe { core::ptr::write_bytes(self.desc as *mut u8, 0, 3 * 4096) };
        wr64(c + 0x20, self.qphys);
        wr64(c + 0x28, self.qphys + 4096);
        wr64(c + 0x30, self.qphys + 8192);
        let off = rd16(c + 0x1E) as u64;
        self.notify += off * mul as u64;
        wr16(c + 0x1C, 1);
        wr16(self.avail, 1); // no interrupts: we poll the used ring
        self.next = 0; self.seen = 0;
        self.set_status(ACK | DRIVER | FEATURES_OK | DRIVER_OK);
        Ok(())
    }

    /// Sends the request in `req` and waits for the response in `resp`.
    fn cmd(&mut self, len: u32, resp_len: u32) -> u32 {
        let d = self.desc;
        wr64(d, self.req_phys); wr32(d + 8, len); wr16(d + 12, 1); wr16(d + 14, 1);
        wr64(d + 16, self.resp_phys); wr32(d + 24, resp_len); wr16(d + 28, 2); wr16(d + 30, 0);
        wr32(self.resp, 0);
        wr16(self.avail + 4 + 2 * (self.next % self.size) as u64, 0);
        self.next = self.next.wrapping_add(1);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        wr16(self.avail + 2, self.next);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        wr16(self.notify, 0);
        let t0 = uptime_ms();
        let mut spins = 0u32;
        while rd16(self.used + 2) == self.seen {
            spins += 1;
            if spins % 256 == 0 { yield_now(); }
            if uptime_ms() > t0 + 2000 { return 0; }
            core::hint::spin_loop();
        }
        self.seen = self.seen.wrapping_add(1);
        rd32(self.resp)
    }

    fn hdr(&self, ty: u32) {
        unsafe { core::ptr::write_bytes(self.req as *mut u8, 0, 128) };
        wr32(self.req, ty);
    }
    fn put(&self, at: u64, v: u32) { wr32(self.req + at, v) }

    fn rect(&self, at: u64, x: u32, y: u32, w: u32, h: u32) { self.put(at, x); self.put(at + 4, y); self.put(at + 8, w); self.put(at + 12, h); }

    /// Display 0's preferred size, if the host reports one.
    fn display_info(&mut self) -> Option<(u32, u32, bool)> {
        self.hdr(GET_DISPLAY_INFO);
        if self.cmd(24, 24 + 16 * 24) != OK_DISPLAY_INFO { return None; }
        Some((rd32(self.resp + 24 + 8), rd32(self.resp + 24 + 12), rd32(self.resp + 24 + 16) != 0))
    }

    /// Resource 1 = the screen buffer itself (no copy in this process).
    fn scanout(&mut self) -> Result<(), &'static str> {
        self.hdr(RESOURCE_CREATE_2D);
        self.put(24, RESOURCE); self.put(28, B8G8R8X8_UNORM); self.put(32, self.stride); self.put(36, self.h);
        if self.cmd(40, 24) != OK_NODATA { return Err("RESOURCE_CREATE_2D refused"); }
        let phys = drv::phys(self.screen);
        if phys == 0 { return Err("no physical address for the screen buffer"); }
        self.hdr(RESOURCE_ATTACH_BACKING);
        self.put(24, RESOURCE); self.put(28, 1);
        wr64(self.req + 32, phys); self.put(40, self.stride * self.h * 4); self.put(44, 0);
        if self.cmd(48, 24) != OK_NODATA { return Err("RESOURCE_ATTACH_BACKING refused"); }
        self.hdr(SET_SCANOUT);
        self.rect(24, 0, 0, self.w, self.h); self.put(40, 0); self.put(44, RESOURCE);
        if self.cmd(48, 24) != OK_NODATA { return Err("SET_SCANOUT refused"); }
        Ok(())
    }

    /// Every other scanout the device has shows the same resource (mirrored displays). The area shown is the
    /// host display's size when it reports one, otherwise the whole desktop. Returns how many it set up.
    fn mirror(&mut self, info: &mut [(u32, u32, bool); 16]) -> u32 {
        let n = if self.device != 0 { rd32(self.device + 8).min(16) } else { 1 };
        let mut done = 0;
        for i in 1..n {
            let (hw, hh, _) = info[i as usize];
            let (w, h) = if hw > 0 && hh > 0 { (hw.min(self.w), hh.min(self.h)) } else { (self.w, self.h) };
            self.hdr(SET_SCANOUT);
            self.rect(24, 0, 0, w, h); self.put(40, i); self.put(44, RESOURCE);
            if self.cmd(48, 24) == OK_NODATA { done += 1; info[i as usize] = (w, h, info[i as usize].2); }
        }
        self.mirrors = done;
        done
    }

    /// Every display the host reports: (width, height, enabled) for scanouts 0 to 15.
    fn displays(&mut self) -> [(u32, u32, bool); 16] {
        let mut out = [(0, 0, false); 16];
        self.hdr(GET_DISPLAY_INFO);
        if self.cmd(24, 24 + 16 * 24) != OK_DISPLAY_INFO { return out; }
        for (i, d) in out.iter_mut().enumerate() {
            let at = self.resp + 24 + i as u64 * 24;
            *d = (rd32(at + 8), rd32(at + 12), rd32(at + 16) != 0);
        }
        out
    }

    /// Shows the desktop on output `i` at the monitor's size (or the desktop's, whichever is smaller), or
    /// turns the output off (`show` false: no resource).
    fn set_output(&mut self, i: u32, show: bool, hw: u32, hh: u32) -> (u32, u32) {
        let (w, h) = if !show { (0, 0) } else if hw > 0 && hh > 0 { (hw.min(self.w), hh.min(self.h)) } else { (self.w, self.h) };
        self.hdr(SET_SCANOUT);
        self.rect(24, 0, 0, w, h); self.put(40, i); self.put(44, if show { RESOURCE } else { 0 });
        let _ = self.cmd(48, 24);
        (w, h)
    }

    /// Display hot plug (HDMI/DisplayPort hot-plug detect, virtio-gpu's display event): reads which host
    /// displays are connected after the device signalled a change, and acts on the difference. A disconnected
    /// output is turned off at once; for a connected one the kernel asks devd what it shows. Output 0, the
    /// primary, keeps the desktop whatever happens to its monitor.
    fn hot_plug(&mut self) {
        if self.device == 0 || rd32(self.device) & 1 == 0 { return; }
        wr32(self.device + 4, 1);
        let n = rd32(self.device + 8).min(16);
        let info = self.displays();
        let mut now = 0u16;
        for (i, d) in info.iter().enumerate().take(n as usize) { if d.2 { now |= 1 << i; } }
        for i in 1..n {
            let bit = 1u16 << i;
            let (w, h, _) = info[i as usize];
            if now & bit != 0 && self.on & bit == 0 {
                Line::new().s("[ ok ] virtio-gpu: a display was connected to scanout ").u(i as u64).s(" (").u(w as u64).s("x").u(h as u64).s("); asking what it shows").say();
                self.pending |= bit;
                self.modes[i as usize] = (w, h);
                drv::display_changed(i, true, w, h);
            } else if now & bit == 0 && self.on & bit != 0 {
                self.pending &= !bit;
                self.ext &= !bit;
                self.dark &= !bit;
                self.set_output(i, false, 0, 0);
                Line::new().s("[ ok ] virtio-gpu: the display on scanout ").u(i as u64).s(" was disconnected; scanout turned off").say();
                drv::display_changed(i, false, 0, 0);
            } else if now & bit != 0 && self.pending & bit == 0 && self.ext & bit == 0 && self.modes[i as usize] != (w, h) && w > 0 && h > 0 {
                // Same monitor, new mode: follow it.
                self.modes[i as usize] = (w, h);
                let (sw, sh) = self.set_output(i, true, w, h);
                let _ = self.update(0, 0, self.stride, self.h);
                Line::new().s("[ ok ] virtio-gpu: the display on scanout ").u(i as u64).s(" changed mode; showing ").u(sw as u64).s("x").u(sh as u64).say();
            }
        }
        self.on = now;
    }

    /// Carries out devd's answers: for monitors that were connected, and for outputs whose role the user
    /// switched (`display <n> extend|mirror|dark`).
    fn answers(&mut self) {
        for i in 1..16u32 {
            let bit = 1u16 << i;
            let ans = if self.pending & bit != 0 {
                let Some(a) = drv::display_answer(i) else { continue };
                self.pending &= !bit;
                a
            } else if self.on & bit != 0 {
                let Some(a) = drv::display_new_answer(i) else { continue };
                a
            } else { continue };
            self.show(i, ans);
        }
    }

    /// Output `i` extends the desktop, mirrors it or goes dark.
    fn show(&mut self, i: u32, ans: drv::Show) {
        let bit = 1u16 << i;
        let (hw, hh) = self.modes[i as usize];
        self.ext &= !bit;
        self.dark &= !bit;
        if let drv::Show::Extend(x) = ans {
            // An older kernel answers without a column: right of the primary output.
            let x = if x < self.w || x >= self.stride { self.w } else { x };
            let (w, h) = self.extend(i, x);
            self.ext |= bit;
            self.ext_x[i as usize] = x;
            let _ = self.update(0, 0, self.stride, self.h);
            Line::new().s("[ ok ] virtio-gpu: scanout ").u(i as u64).s(" extends the desktop (").u(w as u64).s("x").u(h as u64)
                .s(" at x=").u(x as u64).s(" in the screen buffer)").say();
            return;
        }
        let show = ans == drv::Show::Mirror;
        let (w, h) = self.set_output(i, show, hw, hh);
        if show {
            let _ = self.update(0, 0, self.stride, self.h);
            Line::new().s("[ ok ] virtio-gpu: scanout ").u(i as u64).s(" mirrors the desktop (").u(w as u64).s("x").u(h as u64).s(")").say();
        } else {
            self.dark |= bit;
            Line::new().s("[ ok ] virtio-gpu: scanout ").u(i as u64).s(" left dark, as devd chose").say();
        }
    }

    /// Output `i` shows the screen buffer from column `x` (right of the primary output): the monitor's size,
    /// within the room the buffer has (the kernel sized the extended desktop the same way). Returns the size
    /// shown.
    fn extend(&mut self, i: u32, x: u32) -> (u32, u32) {
        let (hw, hh) = self.modes[i as usize];
        let (w, h) = (hw.min(self.stride - x), hh.min(self.h));
        self.hdr(SET_SCANOUT);
        self.rect(24, x, 0, w, h); self.put(40, i); self.put(44, RESOURCE);
        let _ = self.cmd(48, 24);
        (w, h)
    }

    /// Copies one area of the screen buffer to the host and shows it.
    fn update(&mut self, x0: u32, y0: u32, x1: u32, y1: u32) -> bool {
        // Up to the stride: an extended output shows the part right of the primary one.
        let (x1, y1) = (x1.min(self.stride), y1.min(self.h));
        if x0 >= x1 || y0 >= y1 { return true; }
        let (w, h) = (x1 - x0, y1 - y0);
        self.hdr(TRANSFER_TO_HOST_2D);
        self.rect(24, x0, y0, w, h);
        wr64(self.req + 40, (y0 as u64 * self.stride as u64 + x0 as u64) * 4);
        self.put(48, RESOURCE);
        if self.cmd(56, 24) != OK_NODATA { return false; }
        self.hdr(RESOURCE_FLUSH);
        self.rect(24, x0, y0, w, h); self.put(40, RESOURCE);
        self.cmd(48, 24) == OK_NODATA
    }
}

fn bring_up(g: &mut Gpu, notify0: u64, mul: u32, first: bool) -> Result<(), &'static str> {
    g.notify = notify0;
    let t0 = uptime_ms();
    g.setup(mul)?;
    let shown = g.display_info();
    g.scanout()?;
    let mut info = g.displays();
    g.on = 0;
    for (i, d) in info.iter().enumerate() { if d.2 { g.on |= 1 << i; } g.modes[i] = (d.0, d.1); }
    g.pending = 0;
    if g.device != 0 { wr32(g.device + 4, rd32(g.device)); }
    let mirrors = g.mirror(&mut info);
    // After a wake: outputs that extended the desktop do so again, and dark ones stay dark.
    for i in 1..16u32 {
        if g.ext & (1 << i) != 0 { g.extend(i, g.ext_x[i as usize]); }
        if g.dark & (1 << i) != 0 { g.set_output(i, false, 0, 0); }
    }
    if !g.update(0, 0, g.stride, g.h) { return Err("first frame not accepted"); }
    drv::shown();
    if mirrors > 0 {
        let mut l = Line::new();
        l.s("[ ok ] virtio-gpu: ").u(mirrors as u64 + 1).s(" scanouts; the desktop is mirrored on");
        for (i, d) in info.iter().enumerate().skip(1).take(mirrors as usize) {
            l.s(" scanout ").u(i as u64).s(" (").u(d.0 as u64).s("x").u(d.1 as u64).s(if d.2 { ", host display on)" } else { ", no host display)" });
        }
        l.say();
    }
    let mut l = Line::new();
    l.s("[ ok ] virtio-gpu: ");
    if !first { l.s("set up again after wake: "); }
    l.s("scanout 0 shows resource 1 (").u(g.w as u64).s("x").u(g.h as u64).s(" B8G8R8X8) backed by the kernel screen buffer");
    if let Some((w, h, on)) = shown { l.s("; host display 0 ").u(w as u64).s("x").u(h as u64).s(if on { " enabled" } else { " off" }); }
    l.s("; first frame in ").u(uptime_ms() - t0).s(" ms").say();
    if first {
        // Monitors connected at start-up: devd decides them as it does monitors plugged in later (they are
        // mirrored until it answers).
        for (i, d) in info.iter().enumerate().skip(1) {
            let (w, h) = g.modes[i];
            if !d.2 || w == 0 || h == 0 { continue; }
            Line::new().s("[ ok ] virtio-gpu: a display was connected at start to scanout ").u(i as u64).s(" (").u(w as u64).s("x").u(h as u64).s("); asking what it shows").say();
            g.pending |= 1 << i;
            drv::display_changed(i as u32, true, w, h);
        }
    }
    Ok(())
}

fn main() -> i32 {
    let Some(dev) = drv::dev() else { return fail("started without a device grant") };
    if (dev.vendor, dev.device) != (0x1AF4, 0x1050) { return fail("granted device is not a virtio GPU"); }
    // Memory decoding and bus mastering; INTx off (polled).
    drv::cfg_write(0x04, (drv::cfg_read(0x04) & 0xFFFF) | 0x2 | 0x4 | 0x400);
    let mut bars = [None; 6];
    let Some((common, notify, mul, device)) = find(&mut bars) else { return fail("no virtio 1.0 PCI capabilities") };
    let Some((qva, qphys)) = drv::dma(3) else { return fail("no DMA memory for the queue") };
    let Some((rva, rphys)) = drv::dma(2) else { return fail("no DMA memory for commands") };
    let Some((screen, w, h, stride)) = drv::screen_strided() else { return fail("no screen buffer (the firmware framebuffer is in use)") };
    let mut nbars = 0;
    for b in bars.iter() { if b.is_some() { nbars += 1; } }
    Line::new().s("[ ok ] virtio-gpu: pid ").u(pid()).s(", device bus ").u(dev.bus as u64).s(" slot ").u(dev.dev as u64).s(" fn ").u(dev.func as u64)
        .s(", virtio 1.0 capabilities in ").u(nbars).s(" BAR(s), control queue polled, cpu").u(cpu()).say();
    let mut g = Gpu { common, notify, desc: qva, avail: qva + 4096, used: qva + 8192, qphys, size: QSIZE, next: 0, seen: 0,
        req: rva, req_phys: rphys, resp: rva + 4096, resp_phys: rphys + 4096, screen, w, h, stride, device, mirrors: 0,
        on: 0, pending: 0, modes: [(0, 0); 16], ext: 0, ext_x: [0; 16], dark: 0 };
    if let Err(e) = bring_up(&mut g, notify, mul, true) { return fail(e); }
    let (mut updates, mut pixels) = (0u64, 0u64);
    let mut reported = false;
    let mut next_look = 0u64;
    loop {
        // Display hot plug, four times a second (the control queue is polled; so is the event register).
        if uptime_ms() >= next_look {
            next_look = uptime_ms() + 250;
            g.hot_plug();
            g.answers();
        }
        // Rectangle by rectangle: a frame that changed a corner and the clock sends two small updates.
        match drv::damage_next() {
            Damage::Nothing => sleep(10),
            Damage::Reset => {
                if let Err(e) = bring_up(&mut g, notify, mul, false) { return fail(e); }
            }
            Damage::Rect(x0, y0, x1, y1) => {
                if !g.update(x0, y0, x1, y1) { return fail("update not accepted (device stopped answering)"); }
                updates += 1;
                pixels += (x1.saturating_sub(x0) as u64) * (y1.saturating_sub(y0) as u64);
                if updates == 200 && !reported {
                    reported = true;
                    Line::new().s("[ ok ] virtio-gpu: 200 screen updates sent (").u(pixels / 1000).s(" kpixels)").say();
                }
            }
        }
    }
}
