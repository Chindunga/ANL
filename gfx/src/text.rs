//! Text rendering with fontdue and a glyph cache.
use crate::canvas::{Canvas, Color};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use fontdue::{Font, FontSettings, Metrics};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Face { Regular = 0, Semibold = 1, Mono = 2 }

pub struct Fonts {
    faces: Vec<Font>,
    cache: BTreeMap<(u8, char, u32), (Metrics, Vec<u8>)>,
}

impl Fonts {
    pub fn new(regular: &[u8], semibold: &[u8], mono: &[u8]) -> Self {
        let load = |b: &[u8]| Font::from_bytes(b, FontSettings::default()).expect("font");
        Self { faces: alloc::vec![load(regular), load(semibold), load(mono)], cache: BTreeMap::new() }
    }

    fn ensure(&mut self, f: Face, ch: char, size: f32) -> (u8, char, u32) {
        let key = (f as u8, ch, (size * 10.0) as u32);
        let faces = &self.faces;
        self.cache.entry(key).or_insert_with(|| faces[f as usize].rasterize(ch, size));
        key
    }

    /// Width in pixels, with optional extra tracking per glyph.
    pub fn measure(&mut self, f: Face, size: f32, s: &str, tracking: f32) -> f32 {
        let mut w = 0.0;
        for ch in s.chars() {
            let k = self.ensure(f, ch, size);
            w += self.cache[&k].0.advance_width + tracking;
        }
        w
    }

    /// Draws `s` with its baseline at `baseline`. Returns the advance.
    pub fn draw(&mut self, cv: &mut Canvas, f: Face, size: f32, x: f32, baseline: f32,
                s: &str, c: Color, a: f32, tracking: f32) -> f32 {
        let mut pen = x;
        for ch in s.chars() {
            let k = self.ensure(f, ch, size);
            let (m, bmp) = &self.cache[&k];
            let gx = (pen + m.xmin as f32 + 0.5) as i32;
            let gy = (baseline - m.height as f32 - m.ymin as f32 + 0.5) as i32;
            for yy in 0..m.height {
                for xx in 0..m.width {
                    let cov = bmp[yy * m.width + xx];
                    if cov > 0 {
                        let t = cov as f32 / 255.0;
                        // Slight coverage lift keeps small UI text crisp.
                        let t = (t * 1.15).min(1.0);
                        cv.blend(gx + xx as i32, gy + yy as i32, c, a * t);
                    }
                }
            }
            pen += m.advance_width + tracking;
        }
        pen - x
    }

    pub fn draw_centered(&mut self, cv: &mut Canvas, f: Face, size: f32, cx: f32, baseline: f32,
                         s: &str, c: Color, a: f32) {
        let w = self.measure(f, size, s, 0.0);
        self.draw(cv, f, size, cx - w * 0.5, baseline, s, c, a, 0.0);
    }

    pub fn draw_right(&mut self, cv: &mut Canvas, f: Face, size: f32, right: f32, baseline: f32,
                      s: &str, c: Color, a: f32) -> f32 {
        let w = self.measure(f, size, s, 0.0);
        self.draw(cv, f, size, right - w, baseline, s, c, a, 0.0);
        w
    }
}
