//! The screen. Either the linear framebuffer UEFI GOP hands over, or, when
//! the firmware only offers Blt (virtio-gpu), a RAM screen buffer that a
//! user-mode display driver shows (see `udrv` and `userland/src/bin/virtio-gpu.rs`).
use aurora_gfx::damage::{Damage, Region};
use aurora_gfx::Canvas;
use core::sync::atomic::{AtomicU32, Ordering};
use x86_64::instructions::interrupts::without_interrupts;
use alloc::string::String;
use alloc::vec::Vec;

/// Screen magnifier: factor (1 = off) and the pointer it follows, set by the desktop loop before it presents.
static ZOOM: AtomicU32 = AtomicU32::new(1);
static FOCUS: AtomicU32 = AtomicU32::new(0);

/// Sets the magnifier. Returns true when the factor changed (the caller presents the whole screen).
pub fn set_view(zoom: u32, x: i32, y: i32) -> bool {
    FOCUS.store(((x.max(0) as u32) << 16) | (y.max(0) as u32 & 0xFFFF), Ordering::Relaxed);
    ZOOM.swap(zoom.max(1), Ordering::Relaxed) != zoom.max(1)
}

/// Top-left corner of the magnified part of the screen. The point under the pointer is shown where it is, so
/// the pointer and clicks need no translation: origin = p - p / zoom.
pub fn zoom_origin(z: usize, w: usize, h: usize, x: usize, y: usize) -> (usize, usize) {
    let (x, y) = (x.min(w.saturating_sub(1)), y.min(h.saturating_sub(1)));
    ((x - x / z).min(w - w / z), (y - y / z).min(h - h / z))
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
    pub owner: u32, pub flushes: u64, pub announced: bool,
    pub phys: u64, pub w: u32, pub h: u32,
    /// Pixels from one row to the next (at least `w`; wider leaves room for an extended display).
    pub stride: u32,
}
pub static SCREEN: crate::klock::Mutex<Screen> = crate::klock::Mutex::new(Screen { damage: None, regions: Damage::new(0, 0), reset: false, owner: 0, flushes: 0, announced: false, phys: 0, w: 0, h: 0, stride: 0 });

/// An extended output (docs/GRAPHICS.md): the driver output it is on, the size it shows, and where it stands:
/// on `side` (`aurora_gfx::compositor::Side`) of output `of` (0 the primary).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtOut { pub out: u8, pub w: u32, pub h: u32, pub side: u8, pub of: u8 }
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
        of: if e.of == 0 { 0 } else { list.iter().position(|x| x.out == e.of).map_or(u8::MAX, |k| k as u8 + 1) }, id: e.out }).collect()
}
/// The same for deskipc `Outputs`.
pub fn desk_list() -> Vec<(u32, u32, u8, u8, u8)> {
    desk_outs(&exts()).iter().map(|o| (o.w as u32, o.h as u32, o.side.as_u8(), o.of, o.id)).collect()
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
    pub static FRAMES: AtomicU64 = AtomicU64::new(0);
    pub static WHOLE: AtomicU64 = AtomicU64::new(0);
    pub static PULLED: AtomicU64 = AtomicU64::new(0);
    pub static PRESENTED: AtomicU64 = AtomicU64::new(0);
    pub static DEVICE: AtomicU64 = AtomicU64::new(0);
    /// Whole-screen copies because the kernel's copy was new (first frame, new size, `desktopd` restarted).
    pub static FRESH: AtomicU64 = AtomicU64::new(0);
    /// Whole-screen presents because the magnifier is on.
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
    use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
    /// One refresh, in microseconds (60 Hz).
    pub static PERIOD_US: AtomicU64 = AtomicU64::new(16_667);
    /// A frame may go this much early: the event loop wakes on the 10 ms timer, so waiting for the exact
    /// moment would cost a whole timer step.
    const SLACK_US: u64 = 4_000;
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
            r => (unsafe { core::arch::x86_64::_rdtsc() }) / r,
        }
    }
    /// May a frame be presented now? If not, the request is counted as held.
    pub fn due(now: u64) -> bool {
        // A clock that went back (the TSC rate became known after boot) never holds a frame.
        let last = LAST.load(Relaxed);
        let ok = now < last || now - last + SLACK_US >= PERIOD_US.load(Relaxed);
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
        SLOWEST_US.fetch_max(end.saturating_sub(start), Relaxed);
    }
}

pub fn damage(x0: usize, y0: usize, x1: usize, y1: usize) {
    without_interrupts(|| {
        let mut s = SCREEN.lock();
        let r = (x0 as u32, y0 as u32, x1 as u32, y1 as u32);
        s.damage = Some(match s.damage { None => r, Some(d) => (d.0.min(r.0), d.1.min(r.1), d.2.max(r.2), d.3.max(r.3)) });
        s.regions.add(Region::new(r.0, r.1, r.2, r.3));
    })
}

impl Framebuffer {
    pub fn present(&self, cv: &Canvas) { self.present_rect(cv, 0, 0, cv.w, cv.h) }

    /// Display blanking (the power provider): the whole screen buffer to black.
    pub fn fill_black(&self) {
        for y in 0..self.h {
            let row = unsafe { core::slice::from_raw_parts_mut(self.ptr.add(y * self.stride), self.w) };
            row.fill(0);
        }
        if self.shadow { damage(0, 0, self.w as u32 as usize, self.h); }
    }

    /// Read-back for blanking: every 97th pixel of the screen buffer is black.
    pub fn is_black(&self) -> bool {
        let n = self.h * self.stride;
        (0..n).step_by(97).all(|i| unsafe { core::ptr::read_volatile(self.ptr.add(i)) } & 0x00FF_FFFF == 0 || i % self.stride >= self.w)
    }

    /// Copies the given rectangles (the damage of one frame). The magnifier redraws the whole screen once.
    pub fn present_rects(&self, cv: &Canvas, rects: &[(usize, usize, usize, usize)]) {
        if ZOOM.load(Ordering::Relaxed) > 1 { return self.present_zoomed(cv, ZOOM.load(Ordering::Relaxed) as usize); }
        for &(x0, y0, x1, y1) in rects { self.present_rect(cv, x0, y0, x1, y1); }
    }

    /// Copies only [x0,x1) x [y0,y1) - used for pointer moves.
    pub fn present_rect(&self, cv: &Canvas, x0: usize, y0: usize, x1: usize, y1: usize) {
        let z = ZOOM.load(Ordering::Relaxed) as usize;
        if z > 1 { return self.present_zoomed(cv, z); }
        let (x1, y1) = ((x1.min((self.w + ext_w()).min(self.stride))).min(cv.w), y1.min(self.h).min(cv.h));
        if x0 >= x1 || y0 >= y1 { return; }
        let w = x1 - x0;
        for y in y0..y1 {
            let src = &cv.px[y * cv.w + x0..y * cv.w + x1];
            let dst = unsafe { core::slice::from_raw_parts_mut(self.ptr.add(y * self.stride + x0), w) };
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

    /// The whole screen, enlarged `z` times (nearest neighbour) around the pointer. Any change moves the view
    /// with the pointer, so every present redraws all of it.
    fn present_zoomed(&self, cv: &Canvas, z: usize) {
        let (w, h) = (self.w.min(cv.w), self.h.min(cv.h));
        if w == 0 || h == 0 { return; }
        let f = FOCUS.load(Ordering::Relaxed) as usize;
        let (ox, oy) = zoom_origin(z, w, h, f >> 16, f & 0xFFFF);
        for y in 0..h {
            let src = &cv.px[(oy + y / z) * cv.w + ox..];
            let dst = unsafe { core::slice::from_raw_parts_mut(self.ptr.add(y * self.stride), w) };
            for (x, d) in dst.iter_mut().enumerate() {
                let s = src[x / z];
                *d = if self.rgb { ((s & 0xFF) << 16) | (s & 0xFF00) | ((s >> 16) & 0xFF) } else { s };
            }
        }
        stats::add(&stats::PRESENTED, (w * h * 4) as u64);
        stats::add(&stats::ZOOMED, 1);
        if self.shadow { damage(0, 0, w, h); }
    }
}
