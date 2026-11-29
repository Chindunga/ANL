//! Linear framebuffer handed over by UEFI GOP.
use aurora_gfx::Canvas;

pub struct Framebuffer { pub ptr: *mut u32, pub w: usize, pub h: usize, pub stride: usize, pub rgb: bool }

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
    }
}
