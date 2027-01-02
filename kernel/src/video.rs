//! The screen. Either the linear framebuffer UEFI GOP hands over, or, when
//! the firmware only offers Blt (virtio-gpu), a RAM screen buffer that a
//! user-mode display driver shows (see `udrv` and `userland/src/bin/virtio-gpu.rs`).
use aurora_gfx::damage::{Damage, Region};
use aurora_gfx::enlarge::{self, Area, Part};
use aurora_gfx::Canvas;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, Ordering::Relaxed};
use x86_64::instructions::interrupts::without_interrupts;
use alloc::string::String;
use alloc::vec::Vec;

/// Screen magnifier: factor (1 = off) and the top left corner (x << 16 | y) of what it shows, as the desktop says
/// (`Desktop::view`); set by the desktop loop before it presents.
static ZOOM: AtomicU32 = AtomicU32::new(1);
static VIEW: AtomicU32 = AtomicU32::new(0);
/// Pixels are mixed at the edges, not repeated.
static SMOOTH: AtomicBool = AtomicBool::new(true);
/// The enlarged part that is on the screen (0: something else is). While it stays, only what changed is enlarged again.
static SHOWN: AtomicU64 = AtomicU64::new(0);

/// Sets the magnifier. Returns true when the factor changed (the caller presents the whole screen).
pub fn set_view((zoom, smooth): (u32, bool), (x, y): (i32, i32)) -> bool {
    SMOOTH.store(smooth, Ordering::Relaxed);
    VIEW.store(((x.clamp(0, 0xFFFF) as u32) << 16) | y.clamp(0, 0xFFFF) as u32, Ordering::Relaxed);
    let other = ZOOM.swap(zoom.max(1), Ordering::Relaxed) != zoom.max(1);
    if other { SHOWN.store(0, Ordering::Relaxed); }
    other
}

pub struct Framebuffer { pub ptr: *mut u32, pub w: usize, pub h: usize, pub stride: usize, pub rgb: bool, pub shadow: bool }

/// What the kernel and the display driver share about a RAM screen buffer.
pub struct Screen {
    /// Union of the areas drawn since the driver last asked: (x0, y0, x1, y1). `screen` op 1 (the first
    /// interface; drivers that still use it update this whole rectangle).
    pub damage: Option<(u32, u32, u32, u32)>,
    /// The same areas as up to `damage::MAX_RECTS` rectangles, handed out one at a time by `screen` op 3.
    pub regions: Damage,
    /// Set after wake from sleep: the driver must set the device up again.
    pub reset: bool,
    /// Driver pid that showed the buffer, and how many updates it has taken.
    /// Driver reports, valid for the current display owner only.
    pub gpu_ops: Option<(u64, u64)>,
    pub gpu_report: GpuReport,
    pub gpu_pending: Option<(u64, u64, u64)>,
    pub owner: u32, pub flushes: u64, pub announced: bool,
    pub phys: u64, pub w: u32, pub h: u32,
    /// Pixels from one row to the next (at least `w`; wider leaves room for an extended display).
    pub stride: u32,
}
#[derive(Clone, Copy)]
pub struct GpuReport {
    pub generation: u64, pub at_ms: u64,
    pub waits: Option<(u64, u64)>, pub backing: Option<u64>,
}
impl GpuReport {
    const EMPTY: Self = Self { generation: 0, at_ms: 0, waits: None, backing: None };
}
impl Screen {
    pub fn clear_gpu_report(&mut self) {
        self.gpu_report = GpuReport { generation: self.gpu_report.generation.wrapping_add(1), ..GpuReport::EMPTY };
        self.gpu_pending = None;
        self.gpu_ops = None;
    }
}

pub static SCREEN: crate::klock::Mutex<Screen> = crate::klock::Mutex::new(Screen { damage: None, regions: Damage::new(0, 0), reset: false, gpu_ops: None, gpu_report: GpuReport::EMPTY, gpu_pending: None, owner: 0, flushes: 0, announced: false, phys: 0, w: 0, h: 0, stride: 0 });

/// An extended output (docs/GRAPHICS.md): the driver output it is on, the size it shows, and where it stands:
/// on `side` (`aurora_gfx::compositor::Side`) of output `of` (0 the primary), moved `along` pixels along that edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtOut { pub out: u8, pub w: u32, pub h: u32, pub side: u8, pub of: u8, pub along: i16 }
/// The extended outputs, in the order the desktop places them (an output after the one it stands beside).
/// Each shows its own column of the RAM screen buffer right of the primary output, in this order, so together
/// they are at most `stride - w` wide.
pub static EXTS: crate::klock::Mutex<Vec<ExtOut>> = crate::klock::Mutex::new(Vec::new());
pub fn exts() -> Vec<ExtOut> { without_interrupts(|| EXTS.lock().clone()) }
/// Width of the extended outputs together (0: none).
pub fn ext_w() -> usize { without_interrupts(|| EXTS.lock().iter().map(|e| e.w as usize).sum()) }
/// The outputs as the desktop takes them (`Out.of` counts in the list: 1 the first extended output).
pub fn desk_outs(list: &[ExtOut]) -> Vec<aurora_gfx::desktop::Out> {
    list.iter().map(|e| aurora_gfx::desktop::Out { w: e.w as usize, h: e.h as usize, side: aurora_gfx::compositor::Side::from_u8(e.side),
        of: if e.of == 0 { 0 } else { list.iter().position(|x| x.out == e.of).map_or(u8::MAX, |k| k as u8 + 1) }, id: e.out, along: e.along }).collect()
}
/// The same for deskipc `Outputs`.
pub fn desk_list() -> Vec<(u32, u32, u8, u8, u8, i32)> {
    desk_outs(&exts()).iter().map(|o| (o.w as u32, o.h as u32, o.side.as_u8(), o.of, o.id, o.along as i32)).collect()
}
/// Where `list` stands beside a primary `w` x `h` output (Err: why it cannot).
pub fn place(w: usize, h: usize, list: &[ExtOut]) -> Result<Vec<aurora_gfx::compositor::Part>, String> {
    aurora_gfx::desktop::place_outputs(w, h, &desk_outs(list))
}
/// A pointer position moved onto the nearest output.
pub fn pointer_onto_outputs(x: i32, y: i32, w: usize, h: usize) -> (i32, i32) {
    let parts = place(w, h, &exts()).unwrap_or_default();
    aurora_gfx::compositor::clamp_to_parts(x, y, w as i32, h as i32, &parts)
}

/// What each step of presentation copied, for `display` and the tests: frames rendered, frames whose damage
/// was the whole screen, bytes copied from `desktopd` into the kernel's copy, from that copy to the screen,
/// and from a RAM screen to the device (what the display driver was told to send).
pub mod stats {
    use core::sync::atomic::{AtomicU64, Ordering};
    pub static BOOT_BUFFER: AtomicU64 = AtomicU64::new(0);
    pub static FRAMES: AtomicU64 = AtomicU64::new(0);
    pub static WHOLE: AtomicU64 = AtomicU64::new(0);
    pub static PULLED: AtomicU64 = AtomicU64::new(0);
    pub static PRESENTED: AtomicU64 = AtomicU64::new(0);
    pub static DEVICE: AtomicU64 = AtomicU64::new(0);
    /// Whole-screen copies because the kernel's copy was new (first frame, new size, `desktopd` restarted).
    pub static FRESH: AtomicU64 = AtomicU64::new(0);
    /// Whole-screen presents because the magnifier shows another part.
    pub static ZOOMED: AtomicU64 = AtomicU64::new(0);
    /// Timer steps sent to `desktopd`, and those not sent because it had asked for none yet.
    pub static TICKS_SENT: AtomicU64 = AtomicU64::new(0);
    pub static TICKS_SKIPPED: AtomicU64 = AtomicU64::new(0);
    pub fn add(c: &AtomicU64, n: u64) { c.fetch_add(n, Ordering::Relaxed); }
    pub fn get(c: &AtomicU64) -> u64 { c.load(Ordering::Relaxed) }
}

/// Frame pacing: the desktop's frames are presented at most once per refresh of the display. A frame asked
/// for sooner waits for the next one, and the changes made meanwhile go out together in it (the compositor
/// keeps adding to the damage until it renders). The pointer and video pictures are not held back.
pub mod pace {
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
    /// One refresh, in microseconds: 60 Hz unless the monitor says something else (`follow`).
    pub static PERIOD_US: AtomicU64 = AtomicU64::new(PERIOD);
    const PERIOD: u64 = 16_667;
    /// A frame may go this much early (or a quarter of a refresh, if that is less): the event loop wakes on the 10 ms timer, so
    /// waiting for the exact moment would cost a whole timer step.
    const SLACK_US: u64 = 4_000;
    /// More frames than this in a second are not worth drawing; a faster monitor gets one for every second or third picture it shows.
    const FASTEST_MHZ: u32 = 120_000;
    /// And to save power.
    const SPARING_MHZ: u32 = 75_000;
    static MONITOR_MHZ: AtomicU32 = AtomicU32::new(0);
    static MOST_MHZ: AtomicU32 = AtomicU32::new(FASTEST_MHZ);
    static LAST: AtomicU64 = AtomicU64::new(0);
    static HELD_SINCE: AtomicU64 = AtomicU64::new(0);
    /// Frames presented; requests that waited for the next refresh (and were merged into it); frames that
    /// waited longer than two refreshes; the longest a frame took to compose and present (us).
    pub static FRAMES: AtomicU64 = AtomicU64::new(0);
    pub static HELD: AtomicU64 = AtomicU64::new(0);
    pub static LATE: AtomicU64 = AtomicU64::new(0);
    pub static SLOWEST_US: AtomicU64 = AtomicU64::new(0);

    /// Microseconds since boot (TSC; the 10 ms timer if the TSC rate is unknown).
    pub fn now_us() -> u64 {
        match crate::proc::tsc_per_us() {
            0 => crate::arch::idt::TICKS.load(Relaxed) * 10_000,
            r => crate::arch::cpu::rdtsc() / r,
        }
    }
    /// The monitor shows so many pictures in a second, in thousandths (0: not known).
    pub fn follow(mhz: u32) { MONITOR_MHZ.store(mhz, Relaxed); set(); }
    /// To save power, or not any more.
    pub fn spare(on: bool) { MOST_MHZ.store(if on { SPARING_MHZ } else { FASTEST_MHZ }, Relaxed); set(); }
    fn set() {
        let mhz = MONITOR_MHZ.load(Relaxed);
        let each = if (10_000..=1_000_000).contains(&mhz) { mhz / mhz.div_ceil(MOST_MHZ.load(Relaxed)) } else { 0 };
        PERIOD_US.store(1_000_000_000u64.checked_div(each as u64).unwrap_or(PERIOD), Relaxed);
    }
    /// May a frame be presented now? If not, the request is counted as held.
    pub fn due(now: u64) -> bool {
        // A clock that went back (the TSC rate became known after boot) never holds a frame.
        let (last, period) = (LAST.load(Relaxed), PERIOD_US.load(Relaxed));
        let ok = now < last || now - last + SLACK_US.min(period / 4) >= period;
        if !ok {
            HELD.fetch_add(1, Relaxed);
            if HELD_SINCE.load(Relaxed) == 0 { HELD_SINCE.store(now.max(1), Relaxed); }
        }
        ok
    }
    /// A frame was presented at `start`, taking until `end`.
    pub fn presented(start: u64, end: u64) {
        let held = HELD_SINCE.swap(0, Relaxed);
        if held != 0 && start.saturating_sub(held) > 2 * PERIOD_US.load(Relaxed) { LATE.fetch_add(1, Relaxed); }
        LAST.store(start, Relaxed);
        FRAMES.fetch_add(1, Relaxed);
        super::tell_driver();
        SLOWEST_US.fetch_max(end.saturating_sub(start), Relaxed);
    }
}

/// Something changed since the display driver was last woken.
static UNTOLD: AtomicBool = AtomicBool::new(false);
/// Wakes the display driver if the screen changed: after each frame and each pass of the kernel's loop, not for each
/// rectangle, or it would start with half a frame. (It sleeps until then; it used to look 100 times a second.)
pub fn tell_driver() {
    if !UNTOLD.swap(false, Relaxed) { return; }
    let owner = without_interrupts(|| SCREEN.lock().owner);
    if owner != 0 { crate::proc::nudge(owner); }
}

pub fn damage(x0: usize, y0: usize, x1: usize, y1: usize) {
    UNTOLD.store(true, Relaxed);
    without_interrupts(|| {
        let mut s = SCREEN.lock();
        let r = (x0 as u32, y0 as u32, x1 as u32, y1 as u32);
        s.damage = Some(match s.damage { None => r, Some(d) => (d.0.min(r.0), d.1.min(r.1), d.2.max(r.2), d.3.max(r.3)) });
        s.regions.add(Region::new(r.0, r.1, r.2, r.3));
    })
}

/// Pixels as the bytes they are, to copy a program's picture into.
pub fn pixel_bytes(px: &mut [u32]) -> &mut [u8] {
    // SAFETY: the same memory for the same time; bytes need no alignment, and any four bytes are a pixel.
    unsafe { core::slice::from_raw_parts_mut(px.as_mut_ptr() as *mut u8, px.len() * 4) }
}

impl Framebuffer {
    /// `w` pixels of row `y` from column `x`: the callers clip both to the buffer (`h` rows, `stride` pixels apart).
    #[allow(clippy::mut_from_ref)]
    fn row(&self, x: usize, y: usize, w: usize) -> &mut [u32] {
        assert!(y < self.h && x + w <= self.stride);
        // SAFETY: inside the framebuffer (just checked), which stays mapped. Presenting is the kernel task's alone,
        // one row at a time; the display and a display driver only read it.
        unsafe { core::slice::from_raw_parts_mut(self.ptr.add(y * self.stride + x), w) }
    }

    pub fn present(&self, cv: &Canvas) { self.present_rect(cv, 0, 0, cv.pw, cv.ph) }

    /// Display blanking (the power provider): the whole screen buffer to black.
    pub fn fill_black(&self) {
        SHOWN.store(0, Ordering::Relaxed);
        for y in 0..self.h {
            let row = self.row(0, y, self.w);
            row.fill(0);
        }
        if self.shadow { damage(0, 0, self.w as u32 as usize, self.h); }
    }

    /// Read-back for blanking: every 97th pixel of the screen buffer is black.
    pub fn is_black(&self) -> bool {
        let n = self.h * self.stride;
        // SAFETY: `i` stays below the buffer's length.
        (0..n).step_by(97).all(|i| unsafe { core::ptr::read_volatile(self.ptr.add(i)) } & 0x00FF_FFFF == 0 || i % self.stride >= self.w)
    }

    /// Copies the given rectangles (the damage of one frame).
    pub fn present_rects(&self, cv: &Canvas, rects: &[(usize, usize, usize, usize)]) {
        if ZOOM.load(Ordering::Relaxed) > 1 { return self.present_zoomed(cv, ZOOM.load(Ordering::Relaxed) as usize, rects); }
        for &(x0, y0, x1, y1) in rects { self.present_rect(cv, x0, y0, x1, y1); }
    }

    /// Copies only [x0,x1) x [y0,y1) - used for pointer moves.
    pub fn present_rect(&self, cv: &Canvas, x0: usize, y0: usize, x1: usize, y1: usize) {
        let z = ZOOM.load(Ordering::Relaxed) as usize;
        if z > 1 { return self.present_zoomed(cv, z, &[(x0, y0, x1, y1)]); }
        let (x1, y1) = ((x1.min((self.w + ext_w()).min(self.stride))).min(cv.pw), y1.min(self.h).min(cv.ph));
        if x0 >= x1 || y0 >= y1 { return; }
        let w = x1 - x0;
        for y in y0..y1 {
            let src = &cv.px[y * cv.pw + x0..y * cv.pw + x1];
            let dst = self.row(x0, y, w);
            if self.rgb {
                for (d, s) in dst.iter_mut().zip(src) {
                    *d = ((s & 0xFF) << 16) | (s & 0xFF00) | ((s >> 16) & 0xFF);
                }
            } else {
                dst.copy_from_slice(src);
            }
        }
        stats::add(&stats::PRESENTED, (w * (y1 - y0) * 4) as u64);
        if self.shadow { damage(x0, y0, x1, y1); }
    }

    /// The screen enlarged `z` times, from the view's corner on: all of it when the view is another than the one shown, else
    /// where the given rectangles can be seen.
    fn present_zoomed(&self, cv: &Canvas, z: usize, rects: &[(usize, usize, usize, usize)]) {
        let (w, h) = (self.w.min(cv.pw), self.h.min(cv.ph));
        if w == 0 || h == 0 { return; }
        // The corner comes from the desktop's process: never so far that the last row or column were past the screen.
        let v = VIEW.load(Ordering::Relaxed) as usize;
        let smooth = SMOOTH.load(Ordering::Relaxed);
        let part = Part { w, h, stride: cv.pw, x: (v >> 16).min(w - w.div_ceil(z)), y: (v & 0xFFFF).min(h - h.div_ceil(z)), times: z, smooth };
        let now = (z as u64) << 33 | (smooth as u64) << 32 | (part.x as u64) << 16 | part.y as u64;
        if SHOWN.swap(now, Ordering::Relaxed) != now {
            stats::add(&stats::ZOOMED, 1);
            return self.enlarge(cv, part, part.all());
        }
        for &r in rects { if let Some(seen) = part.seen(r) { self.enlarge(cv, part, seen); } }
    }

    fn enlarge(&self, cv: &Canvas, part: Part, area: Area) {
        let (x0, y0, x1, y1) = area;
        let done = enlarge::rows(&cv.px, part, area, |y, row| {
            let dst = self.row(x0, y, x1 - x0);
            if self.rgb { for (d, s) in dst.iter_mut().zip(row) { *d = ((s & 0xFF) << 16) | (s & 0xFF00) | ((s >> 16) & 0xFF); } } else { dst.copy_from_slice(row); }
        });
        // No memory for a few rows: all of it with the next frame.
        if !done { SHOWN.store(0, Ordering::Relaxed); return; }
        stats::add(&stats::PRESENTED, ((x1 - x0) * (y1 - y0) * 4) as u64);
        if self.shadow { damage(x0, y0, x1, y1); }
    }
}

/// GPU layers (docs/GRAPHICS.md, GPU composition stage 3). While a window is dragged, `desktopd` lifts it off the
/// desktop layer onto a layer of its own (premultiplied B8G8R8A8: the window, its shadow and the pointer). The
/// kernel keeps that layer in a buffer the display driver maps (screen op 10). The driver says it composes
/// layers (op 7) and blends the layer over the desktop on the GPU, so a move changes only the layer's place:
/// nothing under the window is composed, copied or sent to the device again.
///
/// The buffer: one header page (u32 words, below), then the pixels, packed rows of the layer's width. The kernel
/// writes it, the driver reads it: `H_GEN` is odd while the kernel writes, so a driver that reads it even, then
/// the header (and transfers the pixels), then the same `H_GEN` again, read a consistent layer.
pub mod layer {
    use super::{damage, SCREEN};
    use alloc::format;
    use alloc::string::String;
    use core::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering::{Relaxed, SeqCst}};
    use x86_64::instructions::interrupts::without_interrupts;

    pub const H_GEN: usize = 0;
    pub const H_ON: usize = 1;
    pub const H_X: usize = 2;
    pub const H_Y: usize = 3;
    pub const H_W: usize = 4;
    pub const H_H: usize = 5;
    /// Changes when the pixels do.
    pub const H_PIX: usize = 6;

    /// The buffer's address (identity mapped, so also its physical address) and its room in pixels; 0 when the
    /// screen is the firmware's framebuffer.
    pub static BUF: AtomicU64 = AtomicU64::new(0);
    pub static CAP: AtomicU64 = AtomicU64::new(0);
    /// The display driver that composes layers (op 7); it must also be the one showing the screen.
    pub static DRIVER: AtomicU32 = AtomicU32::new(0);
    /// Layers put up, moves and paints the GPU composed, and layer pixels copied from `desktopd` (bytes).
    pub static LIFTS: AtomicU64 = AtomicU64::new(0);
    pub static MOVES: AtomicU64 = AtomicU64::new(0);
    pub static PAINTS: AtomicU64 = AtomicU64::new(0);
    pub static BYTES: AtomicU64 = AtomicU64::new(0);

    /// `pulled_at_up` and `pulled_seen`: what had been copied from `desktopd` when the layer went up, and at the
    /// last frame it stayed up (the frame that takes it down copies the window back, which is not "meanwhile").
    struct State { on: bool, seq: u32, x: i32, y: i32, w: u32, h: u32, moves: u32, paints: u32, pulled_at_up: u64, pulled_seen: u64 }
    /// Comes before SCHED: `update` holds it while it copies the window's pixels out of `desktopd`.
    static STATE: crate::klock::Mutex<State> = crate::klock::outer(State { on: false, seq: 0, x: 0, y: 0, w: 0, h: 0, moves: 0, paints: 0, pulled_at_up: 0, pulled_seen: 0 });

    /// May `desktopd` lift windows onto a layer now?
    pub fn ok() -> bool {
        let d = DRIVER.load(Relaxed);
        BUF.load(Relaxed) != 0 && d != 0 && without_interrupts(|| SCREEN.lock().owner) == d && crate::proc::alive(d)
    }

    fn put(i: usize, v: u32) { crate::drivers::mmio::w32(BUF.load(Relaxed) + i as u64 * 4, v) }
    fn get(i: usize) -> u32 { crate::drivers::mmio::r32(BUF.load(Relaxed) + i as u64 * 4) }
    fn begin() { put(H_GEN, get(H_GEN).wrapping_add(1) | 1); fence(SeqCst); }
    fn end() { fence(SeqCst); put(H_GEN, get(H_GEN).wrapping_add(1)); }

    /// The screen area the layer covers, for the driver to compose again.
    fn damage_at(x: i32, y: i32, w: u32, h: u32) {
        let (sw, sh) = without_interrupts(|| { let s = SCREEN.lock(); (s.w as i32, s.h as i32) });
        let (x0, y0, x1, y1) = (x.max(0), y.max(0), x.saturating_add(w.min(i32::MAX as u32) as i32).min(sw), y.saturating_add(h.min(i32::MAX as u32) as i32).min(sh));
        if x0 < x1 && y0 < y1 { damage(x0 as usize, y0 as usize, x1 as usize, y1 as usize); }
    }

    /// The layer `desktopd` reported after a frame (seq, x, y, w, h; its pixels at `addr` in process `pid`), or
    /// none. Returns a line for the test log when a layer goes up or comes down.
    pub fn update(pid: u32, want: Option<(u32, i32, i32, u32, u32)>, addr: u64) -> Option<String> {
        if BUF.load(Relaxed) == 0 { return None; }
        let mut st = STATE.lock();
        let pulled_now = super::stats::get(&super::stats::PULLED);
        let fits = |x: i32, y: i32, w: u32, h: u32| w > 0 && h > 0 && (w as u64) * (h as u64) <= CAP.load(Relaxed)
            && i32::try_from(w).ok().and_then(|w| x.checked_add(w)).is_some()
            && i32::try_from(h).ok().and_then(|h| y.checked_add(h)).is_some();
        if let Some((seq, x, y, w, h)) = want.filter(|l| ok() && fits(l.1, l.2, l.3, l.4)) {
            let old = st.on.then_some((st.x, st.y, st.w, st.h));
            if !st.on || seq != st.seq || (w, h) != (st.w, st.h) {
                let n = w as usize * h as usize * 4;
                // SAFETY: the layer buffer holds a header page and `CAP` pixels, and `fits` checked the size; it is
                // never freed, and `STATE` makes this the only writer.
                let px = unsafe { core::slice::from_raw_parts_mut((BUF.load(Relaxed) + 4096) as *mut u8, n) };
                begin();
                let copied = crate::proc::peek(pid, addr, px);
                if copied {
                    put(H_X, x as u32); put(H_Y, y as u32); put(H_W, w); put(H_H, h); put(H_PIX, seq); put(H_ON, 1);
                } else { put(H_ON, 0); }
                end();
                if !copied { drop(st); return update(pid, None, 0); }
                BYTES.fetch_add(n as u64, Relaxed);
                PAINTS.fetch_add(1, Relaxed);
                st.paints = st.paints.saturating_add(1);
            } else if (x, y) != (st.x, st.y) {
                begin(); put(H_X, x as u32); put(H_Y, y as u32); end();
                MOVES.fetch_add(1, Relaxed);
                st.moves = st.moves.saturating_add(1);
            } else { st.pulled_seen = pulled_now; return None; }
            st.pulled_seen = pulled_now;
            if let Some((ox, oy, ow, oh)) = old { damage_at(ox, oy, ow, oh); }
            damage_at(x, y, w, h);
            let up = !st.on;
            (st.on, st.seq, st.x, st.y, st.w, st.h) = (true, seq, x, y, w, h);
            if up {
                LIFTS.fetch_add(1, Relaxed);
                st.moves = 0; st.paints = 1;
                st.pulled_at_up = pulled_now;
                return Some(format!("layer: up, {}x{} at {},{}, composed over the desktop by the display driver (pid {})", w, h, x, y, DRIVER.load(Relaxed)));
            }
            return None;
        }
        if !st.on { return None; }
        begin(); put(H_ON, 0); end();
        st.on = false;
        damage_at(st.x, st.y, st.w, st.h);
        let pulled = st.pulled_seen.saturating_sub(st.pulled_at_up);
        Some(format!("layer: down after {} move(s) and {} paint(s) composed by the GPU; {} KiB of the desktop copied from desktopd meanwhile", st.moves, st.paints, pulled / 1024))
    }
}
