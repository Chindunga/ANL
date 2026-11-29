//! The screen. Either the linear framebuffer UEFI GOP hands over, or, when
//! the firmware only offers Blt (virtio-gpu), a RAM screen buffer that a
//! user-mode display driver shows (see `udrv` and `userland/src/bin/virtio-gpu.rs`).
use aurora_gfx::Canvas;
use x86_64::instructions::interrupts::without_interrupts;

pub struct Framebuffer { pub ptr: *mut u32, pub w: usize, pub h: usize, pub stride: usize, pub rgb: bool, pub shadow: bool }

/// What the kernel and the display driver share about a RAM screen buffer.
pub struct Screen {
    /// Union of the areas drawn since the driver last asked: (x0, y0, x1, y1).
    pub damage: Option<(u32, u32, u32, u32)>,
    /// Set after wake from sleep: the driver must set the device up again.
    pub reset: bool,
    /// Driver pid that showed the buffer, and how many updates it has taken.
    pub owner: u32, pub flushes: u64, pub announced: bool,
    pub phys: u64, pub w: u32, pub h: u32,
}
pub static SCREEN: spin::Mutex<Screen> = spin::Mutex::new(Screen { damage: None, reset: false, owner: 0, flushes: 0, announced: false, phys: 0, w: 0, h: 0 });

pub fn damage(x0: usize, y0: usize, x1: usize, y1: usize) {
    without_interrupts(|| {
        let mut s = SCREEN.lock();
        let r = (x0 as u32, y0 as u32, x1 as u32, y1 as u32);
        s.damage = Some(match s.damage { None => r, Some(d) => (d.0.min(r.0), d.1.min(r.1), d.2.max(r.2), d.3.max(r.3)) });
    })
}

impl Framebuffer {
    pub fn present(&self, cv: &Canvas) { self.present_rect(cv, 0, 0, cv.w, cv.h) }

    /// Copies only [x0,x1) x [y0,y1) - used for pointer moves.
    pub fn present_rect(&self, cv: &Canvas, x0: usize, y0: usize, x1: usize, y1: usize) {
        let (x1, y1) = (x1.min(self.w).min(cv.w), y1.min(self.h).min(cv.h));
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
        if self.shadow { damage(x0, y0, x1, y1); }
    }
}
