//! The page drawn: what the interpreter finds on it, put on a canvas.
use crate::canvas::{colour, mul, thin, Ink, Layer, Mask, Px};
use crate::image::{straight, swapped, turned, Look, Raw};
use crate::raster::{whole, Area, Rule, Shape};
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use hashbrown::HashMap;
use hayro_interpret::font::{Glyph, GlyphRun, HintingCache, OutlineGlyph};
use hayro_interpret::hayro_cmap::WritingMode;
use hayro_interpret::pattern::{Pattern, TilingPattern};
use hayro_interpret::util::x_y_advances;
use hayro_interpret::{BlendMode, CacheKey, ClipPath, Device, DrawMode, DrawProps, FillRule, Image, ImageData, ImageDrawProps, LumaData, MaskType, Paint, SoftMask, StrokeProps};
use kurbo::{Affine, BezPath, Cap, Join, PathEl, Point, Rect, Shape as _};

/// Bytes that the groups, masks and patterns of a page may take at once. Beyond that they are drawn without.
const ROOM: usize = 48 << 20;
/// Outlines of letters that are kept.
const LETTERS: usize = 4096;
/// Masks of a page that are kept, in case they are used again.
const MASKS: usize = 4;
/// Dashes of one line that are drawn one by one; a line with more has none.
const DASHES: f64 = 20_000.0;
/// Copies of a pattern's cell that are drawn one by one. Of more, one is drawn, and copied.
const COPIES: i64 = 12;

/// What all canvases of a document share.
#[derive(Default)]
pub struct Shared {
    letters: RefCell<HashMap<(u128, u32), Option<Rc<BezPath>>, rustc_hash::FxBuildHasher>>,
    hinting: HintingCache,
    taken: Cell<usize>,
}

/// Room for a number of bytes, given back when it is dropped.
struct Room<'s>(&'s Shared, usize);
impl Drop for Room<'_> { fn drop(&mut self) { self.0.taken.set(self.0.taken.get() - self.1); } }
impl Shared {
    fn room(&self, n: usize) -> Option<Room<'_>> {
        let t = self.taken.get().checked_add(n).filter(|t| *t <= ROOM)?;
        self.taken.set(t);
        Some(Room(self, n))
    }
}

#[derive(Clone)]
struct Clip<'s> { area: Area, mask: Option<Rc<(Mask, Room<'s>)>> }
struct Group<'s> { layer: Layer, _room: Room<'s>, opacity: u8, blend: BlendMode, mask: Option<Rc<Mask>>, clips: usize }

/// A canvas. `stop`: asked now and then; true ends the drawing where it is.
pub struct Canvas<'s> {
    shared: &'s Shared,
    stop: &'s dyn Fn() -> bool,
    stopped: Cell<bool>,
    base: Layer,
    /// Groups that are open; None: one that goes straight on what is below.
    groups: Vec<Option<Group<'s>>>,
    clips: Vec<Clip<'s>>,
    shape: Shape,
    line: Vec<u8>,
    masks: Vec<(u128, Rc<Mask>)>,
    pattern: bool,
    letter: bool,
}

fn rule(r: FillRule) -> Rule { match r { FillRule::NonZero => Rule::NonZero, FillRule::EvenOdd => Rule::EvenOdd } }

/// How long one unit is on the page, where it is longest.
pub fn scale(t: &Affine) -> f64 { let (x, y) = x_y_advances(t); x.length().max(y.length()) }

/// A path that is one rectangle along the axes, once moved by `t`.
fn as_box(path: &BezPath, t: Affine) -> Option<Rect> {
    let e = path.elements();
    if !(5..=6).contains(&e.len()) { return None; }
    let mut p = [Point::ZERO; 5];
    let mut n = 0;
    for (i, el) in e.iter().enumerate() {
        match (i, *el) {
            (0, PathEl::MoveTo(q)) | (1..=4, PathEl::LineTo(q)) => { p[n] = t * q; n += 1; }
            (4..=5, PathEl::ClosePath) if i + 1 == e.len() => {}
            _ => return None,
        }
    }
    let same = |a: f64, b: f64| (a - b).abs() < 1e-3;
    if n < 4 || (n == 5 && !(same(p[4].x, p[0].x) && same(p[4].y, p[0].y))) { return None; }
    let across = same(p[0].y, p[1].y) && same(p[1].x, p[2].x) && same(p[2].y, p[3].y) && same(p[3].x, p[0].x);
    let down = same(p[0].x, p[1].x) && same(p[1].y, p[2].y) && same(p[2].x, p[3].x) && same(p[3].y, p[0].y);
    (across || down).then(|| Rect::from_points(p[0], p[2]))
}
/// A line drawn as a box: the side that is less than a pixel wide gets one pixel for itself.
fn seen(r: Rect) -> Rect {
    let one = |a: f64, b: f64| if b - a < 1.0 { let s = libm::floor((a + b) * 0.5); (s, s + 1.0) } else { (a, b) };
    let ((x0, x1), (y0, y1)) = (one(r.x0, r.x1), one(r.y0, r.y1));
    Rect::new(x0, y0, x1, y1)
}
/// Thin lines along the axes, each on whole pixels: tables and rules look the same all over the page. None: not such a path.
fn thin_lines(path: &BezPath, t: Affine, wide: f64) -> Option<BezPath> {
    if wide >= 1.5 || path.elements().len() > 64 { return None; }
    let w = 1.0;
    // (The pixel a clip along the same line begins with.)
    let at = |v: f64| libm::floor(v + crate::raster::SLIVER);
    let mut out = BezPath::new();
    let (mut first, mut last) = (Point::ZERO, Point::ZERO);
    let mut add = |a: Point, b: Point| {
        let (a, b) = (t * a, t * b);
        let r = if (a.y - b.y).abs() < 1e-3 {
            Rect::new(at(a.x.min(b.x)), at(a.y), at(a.x.max(b.x)) + w, at(a.y) + w)
        } else if (a.x - b.x).abs() < 1e-3 {
            Rect::new(at(a.x), at(a.y.min(b.y)), at(a.x) + w, at(a.y.max(b.y)) + w)
        } else { return false };
        out.extend(r.to_path(0.1));
        true
    };
    for e in path.elements() {
        match *e {
            PathEl::MoveTo(p) => (first, last) = (p, p),
            PathEl::LineTo(p) => { if !add(last, p) { return None; } last = p; }
            PathEl::ClosePath => { if first != last && !add(last, first) { return None; } last = first; }
            _ => return None,
        }
    }
    Some(out)
}

impl<'s> Canvas<'s> {
    /// A canvas for this part of the page, all of one colour at first.
    pub fn new(shared: &'s Shared, stop: &'s dyn Fn() -> bool, area: Area, fill: Px) -> Self {
        Canvas {
            shared, stop, stopped: Cell::new(false), base: Layer::new(area, fill), groups: Vec::new(), clips: vec![Clip { area, mask: None }], shape: Shape::default(),
            line: Vec::new(), masks: Vec::new(), pattern: false, letter: false,
        }
    }
    pub fn done(self) -> Layer { self.base }
    /// Whether the drawing was ended before its time.
    pub fn stopped(&self) -> bool { self.stopped.get() }

    fn over(&self) -> bool { if !self.stopped.get() && (self.stop)() { self.stopped.set(true); } self.stopped.get() }
    fn clip(&self) -> &Clip<'s> { self.clips.last().expect("the page's own is never taken away") }
    fn child(&self, area: Area, fill: Px) -> Canvas<'s> {
        let mut c = Canvas::new(self.shared, self.stop, area, fill);
        c.stopped.set(self.stopped.get());
        c.pattern = self.pattern;
        c
    }

    /// Draws the shape that was set, where the clip and the mask let it.
    fn put(&mut self, how: Rule, ink: &Ink, blend: BlendMode, soft: Option<&Mask>) {
        let clip = self.clips.last().cloned().expect("the page's own is never taken away");
        let layer = self.groups.iter_mut().rev().flatten().next().map_or(&mut self.base, |g| &mut g.layer);
        let mask = clip.mask.as_ref().map(|m| &m.0);
        let line = &mut self.line;
        self.shape.rows(how, clip.area, |y, x, cover| {
            layer.touch(Area::new(x, y, x + cover.len() as i32, y + 1));
            if mask.is_none() && soft.is_none() { return layer.paint(y, x, cover, ink, blend); }
            line.clear();
            line.extend_from_slice(cover);
            for m in [mask, soft].into_iter().flatten() { m.thin(y, x, line); }
            layer.paint(y, x, line, ink, blend);
        });
    }

    fn mask(&mut self, m: Option<&SoftMask<'_>>) -> Option<Rc<Mask>> {
        let m = m?;
        let key = m.cache_key();
        if let Some(at) = self.masks.iter().position(|k| k.0 == key) { return Some(self.masks[at].1.clone()); }
        let area = self.base.area;
        let _room = self.shared.room(area.pixels() * 5)?;
        let behind = m.background_color().to_rgba().components();
        let light = matches!(m.mask_type(), MaskType::Luminosity);
        let mut c = self.child(area, if light { colour([behind[0], behind[1], behind[2], 1.0]) } else { [0; 4] });
        m.interpret(&mut c);
        let lum = |p: &Px| ((p[0] as u32 * 77 + p[1] as u32 * 151 + p[2] as u32 * 28 + 128) >> 8) as u8;
        let mut px: Vec<u8> = c.done().px.iter().map(|p| if light { lum(p) } else { p[3] }).collect();
        if let Some(f) = m.transfer_function() { f.apply_to(&mut px); }
        let made = Rc::new(Mask { area, px });
        if self.masks.len() == MASKS { self.masks.remove(0); }
        self.masks.push((key, made.clone()));
        Some(made)
    }

    /// What `paint` looks like in this area.
    fn ink(&mut self, paint: &Paint<'_>, at: Area) -> Option<(Ink, Option<BezPath>)> {
        match paint {
            Paint::Color(c) => Some((Ink::One(colour(c.to_rgba().components())), None)),
            Paint::Pattern(p) => {
                if at.is_empty() { return None; }
                let _room = self.shared.room(at.pixels() * 4)?;
                match &**p {
                    Pattern::Shading(s) => {
                        let how = s.encode();
                        let mut l = Layer::new(at, [0; 4]);
                        // In strips: the shading keeps four numbers for each pixel.
                        let (wide, mut y) = (at.width(), at.y0);
                        while y < at.y1 && !self.over() {
                            let end = (y + 64).min(at.y1);
                            let from = (y - at.y0) as usize * wide;
                            let mut to = l.px[from..from + (end - y) as usize * wide].iter_mut();
                            how.sample_texture(Rect::new(at.x0 as f64, y as f64, at.x1 as f64, end as f64), 1.0, |c| if let Some(t) = to.next() { *t = colour(c); });
                            y = end;
                        }
                        Some((Ink::Each(l), s.shading.clip_path.clone()))
                    }
                    Pattern::Tiling(t) => self.tiles(t, at).map(|l| (Ink::Each(l), None)),
                }
            }
        }
    }

    fn tiles(&mut self, t: &TilingPattern<'_>, at: Area) -> Option<Layer> {
        let back = t.matrix.inverse();
        if !back.is_finite() { return None; }
        let see = back.transform_rect_bbox(Rect::new(at.x0 as f64, at.y0 as f64, at.x1 as f64, at.y1 as f64));
        let (sx, sy) = ((t.x_step.abs() as f64).max(1e-6), (t.y_step.abs() as f64).max(1e-6));
        // The copies of the cell that reach into it.
        let span = |lo: f64, hi: f64, a: f64, b: f64, step: f64| (libm::floor((lo - b) / step) as i64 + 1, libm::ceil((hi - a) / step) as i64 - 1);
        let ((i0, i1), (j0, j1)) = (span(see.x0, see.x1, t.bbox.x0, t.bbox.x1, sx), span(see.y0, see.y1, t.bbox.y0, t.bbox.y1, sy));
        if i1 < i0 || j1 < j0 { return Some(Layer::new(at, [0; 4])); }
        let many = (i1 - i0 + 1).saturating_mul(j1 - j0 + 1);
        let fade = (t.opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let mut out = if many <= COPIES {
            let mut c = self.child(at, [0; 4]);
            c.pattern = true;
            for j in j0..=j1 { for i in i0..=i1 { t.interpret(&mut c, t.matrix * Affine::translate((i as f64 * sx, j as f64 * sy))); } }
            c.done()
        } else {
            // One cell, as large as it is on the page in whole pixels, with what its neighbours put into it.
            let (x, y) = x_y_advances(&t.matrix);
            let size = |step: f64, unit: f64| (step * unit + 0.5).clamp(1.0, 2048.0) as i32;
            let cell = Area::new(0, 0, size(sx, x.length()), size(sy, y.length()));
            let _room = self.shared.room(cell.pixels() * 4)?;
            let (kx, ky) = (cell.x1 as f64 / sx, cell.y1 as f64 / sy);
            let to = Affine::scale_non_uniform(kx, ky) * Affine::translate((-t.bbox.x0, -t.bbox.y0));
            let mut c = self.child(cell, [0; 4]);
            c.pattern = true;
            let reach = |size: f64, step: f64| (libm::ceil(size / step) as i64 - 1).clamp(0, 3);
            for j in -reach(t.bbox.height(), sy)..=0 { for i in -reach(t.bbox.width(), sx)..=0 { t.interpret(&mut c, to * Affine::translate((i as f64 * sx, j as f64 * sy))); } }
            let c = c.done();
            repeated(&c, to * back, at)
        };
        if fade != 255 { for p in &mut out.px { *p = thin(*p, fade); } }
        Some(out)
    }

    /// Fills the shape that was set.
    fn fill_set(&mut self, how: Rule, paint: &Paint<'_>, blend: BlendMode, soft: Option<&SoftMask<'_>>) {
        let at = self.shape.area(self.clip().area);
        if at.is_empty() { return; }
        let soft = self.mask(soft);
        let shape = matches!(paint, Paint::Pattern(_)).then(|| core::mem::take(&mut self.shape));
        let Some((ink, only)) = self.ink(paint, at) else { return };
        if let Some(only) = &only { self.push(only, Rule::NonZero); }
        if let Some(s) = shape { self.shape = s; }
        self.put(how, &ink, blend, soft.as_deref());
        if only.is_some() { self.clips.pop(); }
    }

    fn fill(&mut self, path: &BezPath, t: Affine, how: FillRule, p: &DrawProps<'_>) {
        let within = self.clip().area;
        match as_box(path, t).filter(|r| (r.width() < 1.0) != (r.height() < 1.0) && !self.letter) {
            Some(r) => self.shape.set(seen(r).path_elements(0.1), Affine::IDENTITY, within),
            None => self.shape.set(path.iter(), t, within),
        }
        self.fill_set(rule(how), &p.paint, p.blend_mode, p.soft_mask.as_ref());
    }

    fn stroke(&mut self, path: &BezPath, t: Affine, s: &StrokeProps, text: bool, p: &DrawProps<'_>) {
        let within = self.clip().area;
        let unit = scale(&t);
        if !(unit > 0.0 && unit.is_finite()) { return; }
        // At least one pixel; letters less, as they would look bold.
        let least = if text { 0.25 } else { 1.0 };
        let mut wide = (s.line_width.abs() as f64) * unit;
        if wide < least && !self.pattern { wide = least; }
        let wide = wide.max(1e-3);
        let around = wide * 0.5 * (s.miter_limit as f64).clamp(core::f64::consts::SQRT_2, 100.0);
        if Area::touched(t.transform_rect_bbox(path.control_box()).inflate(around, around)).both(within).is_empty() { return; }
        // Not more dashes than can be seen.
        let period: f64 = s.dash_array.iter().map(|n| n.abs() as f64).sum::<f64>() * unit;
        let dashed = period >= 0.1 && long(path, t) / period * s.dash_array.len() as f64 <= DASHES;
        if !dashed && !self.pattern && s.line_cap != Cap::Round {
            if let Some(lines) = thin_lines(path, t, wide) {
                self.shape.set(lines.iter(), Affine::IDENTITY, within);
                return self.fill_set(Rule::NonZero, &p.paint, p.blend_mode, p.soft_mask.as_ref());
            }
        }
        let small = wide <= 1.0;
        let cap = if small && s.line_cap == Cap::Round { Cap::Square } else { s.line_cap };
        let join = if small && s.line_join == Join::Round { Join::Bevel } else { s.line_join };
        let mut style = kurbo::Stroke::new(wide / unit).with_caps(cap).with_join(join).with_miter_limit(s.miter_limit as f64);
        if dashed { style = style.with_dashes(s.dash_offset as f64, s.dash_array.iter().map(|n| n.abs() as f64)); }
        let outline = kurbo::stroke(path.iter(), &style, &kurbo::StrokeOpts::default(), 0.05 / unit);
        self.shape.set(outline.iter(), t, within);
        self.fill_set(Rule::NonZero, &p.paint, p.blend_mode, p.soft_mask.as_ref());
    }

    fn push(&mut self, path: &BezPath, how: Rule) {
        let now = self.clip().clone();
        if now.area.is_empty() { self.clips.push(now); return; }
        if let Some(r) = as_box(path, Affine::IDENTITY) { self.clips.push(Clip { area: Area::touched(r).both(now.area), mask: now.mask }); return; }
        self.shape.set(path.iter(), Affine::IDENTITY, now.area);
        let area = self.shape.area(now.area);
        let Some(room) = self.shared.room(area.pixels()) else { self.clips.push(Clip { area, mask: now.mask }); return };
        let mut m = Mask { area, px: vec![0; area.pixels()] };
        let wide = area.width();
        self.shape.rows(how, area, |y, x, c| {
            let at = (y - area.y0) as usize * wide + (x - area.x0) as usize;
            m.px[at..at + c.len()].copy_from_slice(c);
            if let Some(o) = &now.mask { o.0.thin(y, x, &mut m.px[at..at + c.len()]); }
        });
        self.clips.push(Clip { area, mask: Some(Rc::new((m, room))) });
    }

    /// The outline of a letter, and where it goes; fitted to the rows of pixels if the letters stand upright.
    fn letter(&self, g: &OutlineGlyph, t: Affine, fit: bool) -> (Option<Rc<BezPath>>, Affine) {
        let [a, b, c, d, e, f] = t.as_coeffs();
        let (id, size) = (g.identifier().glyph_key(), d.abs() * 1000.0);
        if fit && b == 0.0 && (4.0..=128.0).contains(&size) {
            if let Some(p) = self.outline(id, size as f32, || g.hinted_outline(size as f32, &self.shared.hinting)) { return (Some(p), Affine::new([a, b, c, d, e, libm::round(f)])); }
        }
        (self.outline(id, 0.0, || Some(g.outline())), t)
    }
    fn outline(&self, id: u128, size: f32, make: impl FnOnce() -> Option<BezPath>) -> Option<Rc<BezPath>> {
        let key = (id, size.to_bits());
        if let Some(p) = self.shared.letters.borrow().get(&key) { return p.clone(); }
        let p = make().map(Rc::new);
        let mut all = self.shared.letters.borrow_mut();
        if all.len() >= LETTERS { all.clear(); }
        all.insert(key, p.clone());
        p
    }

    /// A picture as it is on the page, in `at`: its bytes for each pixel there. `t` leads from its pixels to the page.
    fn picture(&self, src: &Raw, t: Affine, at: Area, look: Look) -> Option<(Vec<u8>, Option<Room<'s>>)> {
        let room = self.shared.room(at.pixels() * src.n)?;
        let back = t.inverse();
        let [a, b, c, d, e, f] = back.as_coeffs();
        if !back.is_finite() { return None; }
        let none = |v: f64, size: usize| (v * size.max(1) as f64).abs() < 1e-3;
        let (w, h) = (at.x1.abs().max(at.x0.abs()) as usize, at.y1.abs().max(at.y0.abs()) as usize);
        let px = if none(b, w) && none(c, h) { straight(src, (a, e), (d, f), at, look) } else if none(a, w) && none(d, h) {
            let _more = self.shared.room(src.px.len())?;
            let v = swapped(src);
            straight(&Raw { px: &v, w: src.h, h: src.w, n: src.n }, (b, f), (c, e), at, look)
        } else { turned(src, back, at, look) };
        Some((px, Some(room)))
    }

    /// Sets the shape a picture has on the page, and says what of the page it is: every pixel it touches if it stands straight.
    fn frame(&mut self, t: Affine, w: u32, h: u32) -> Area {
        let r = Rect::new(0.0, 0.0, w as f64, h as f64);
        let within = self.clip().area;
        let path = r.to_path(0.1);
        match as_box(&path, t) {
            Some(b) => {
                let mut a = Area::touched(b);
                // (A line that is thinner than a sliver is still one.)
                if a.x1 <= a.x0 { a.x1 = a.x0 + 1; }
                if a.y1 <= a.y0 { a.y1 = a.y0 + 1; }
                self.shape.set(Rect::new(a.x0 as f64, a.y0 as f64, a.x1 as f64, a.y1 as f64).path_elements(0.1), Affine::IDENTITY, within);
            }
            None => self.shape.set(path.iter(), t, within),
        }
        self.shape.area(within)
    }

    fn stencil(&mut self, s: &LumaData, paint: &Paint<'_>, t: Affine, p: &ImageDrawProps<'_>) {
        let t = t * Affine::scale_non_uniform(s.scale_factors.0 as f64, s.scale_factors.1 as f64);
        let at = self.frame(t, s.width, s.height);
        if at.is_empty() { return; }
        let shape = core::mem::take(&mut self.shape);
        let look = Look { smooth: s.interpolate, open: self.letter };
        let Some((px, _room)) = self.picture(&Raw { px: &s.data, w: s.width as usize, h: s.height as usize, n: 1 }, t, at, look) else { return };
        let soft = self.mask(p.soft_mask.as_ref());
        let Some((ink, only)) = self.ink(paint, at) else { return };
        let mut m = Mask { area: at, px };
        if let Some(soft) = &soft { for (y, row) in (at.y0..at.y1).zip(m.px.chunks_exact_mut(at.width())) { soft.thin(y, at.x0, row); } }
        if let Some(only) = &only { self.push(only, Rule::NonZero); }
        self.shape = shape;
        self.put(Rule::NonZero, &ink, p.blend_mode, Some(&m));
        if only.is_some() { self.clips.pop(); }
    }

    fn raster(&mut self, i: &ImageData, alpha: Option<&LumaData>, t: Affine, p: &ImageDrawProps<'_>) {
        let (sx, sy) = i.scale_factors();
        let whole = t;
        let t = t * Affine::scale_non_uniform(sx as f64, sy as f64);
        let at = self.frame(t, i.width(), i.height());
        if at.is_empty() { return; }
        let shape = core::mem::take(&mut self.shape);
        let look = Look { smooth: i.interpolate(), open: self.letter };
        let (data, n) = match i { ImageData::Rgb(d) => (&d.data, 3), ImageData::Luma(d) => (&d.data, 1) };
        let Some((px, _room)) = self.picture(&Raw { px: data, w: i.width() as usize, h: i.height() as usize, n }, t, at, look) else { return };
        let seen = match alpha {
            Some(a) => {
                let t = whole * Affine::scale_non_uniform(a.scale_factors.0 as f64, a.scale_factors.1 as f64);
                match self.picture(&Raw { px: &a.data, w: a.width as usize, h: a.height as usize, n: 1 }, t, at, Look { smooth: a.interpolate, open: self.letter }) { Some(v) => Some(v), None => return }
            }
            None => None,
        };
        let Some(_room) = self.shared.room(at.pixels() * 4) else { return };
        let mut l = Layer { area: at, px: Vec::with_capacity(at.pixels()), used: at };
        if n == 3 { l.px.extend(px.as_chunks::<3>().0.iter().map(|c| [c[0], c[1], c[2], 255])); } else { l.px.extend(px.iter().map(|&v| [v, v, v, 255])); }
        if let Some((a, _)) = &seen { for (p, &a) in l.px.iter_mut().zip(a) { *p = thin(*p, a); } }
        let soft = self.mask(p.soft_mask.as_ref());
        self.shape = shape;
        self.put(Rule::NonZero, &Ink::Each(l), p.blend_mode, soft.as_deref());
    }
}

/// How long a path is on the page, about.
fn long(path: &BezPath, t: Affine) -> f64 {
    let (mut sum, mut last, mut first) = (0.0, Point::ZERO, Point::ZERO);
    for e in path.elements() {
        match t * *e {
            PathEl::MoveTo(p) => (first, last) = (p, p),
            PathEl::LineTo(p) => { sum += (p - last).hypot(); last = p; }
            PathEl::QuadTo(a, p) => { sum += (a - last).hypot() + (p - a).hypot(); last = p; }
            PathEl::CurveTo(a, b, p) => { sum += (a - last).hypot() + (b - a).hypot() + (p - b).hypot(); last = p; }
            PathEl::ClosePath => { sum += (first - last).hypot(); last = first; }
        }
    }
    sum
}

/// The cell of a pattern put side by side; `to` leads from the page into it.
fn repeated(cell: &Layer, to: Affine, at: Area) -> Layer {
    let mut out = Layer::new(at, [0; 4]);
    let (w, h) = (cell.area.width(), cell.area.height());
    let [a, b, c, d, _, _] = to.as_coeffs();
    // Straight and of the same size: pixel for pixel, or the cell would be blurred.
    let same = |v: f64| (v.abs() - 1.0).abs() < 0.02;
    let sharp = same(a) && same(d) && b.abs() < 1e-3 && c.abs() < 1e-3;
    let wrap = |v: f64, n: usize| { let r = v - libm::floor(v / n as f64) * n as f64; if r >= 0.0 && r < n as f64 { r } else { 0.0 } };
    for (y, row) in (at.y0..at.y1).zip(out.px.chunks_exact_mut(at.width())) {
        for (x, t) in (at.x0..at.x1).zip(row) {
            let p = to * Point::new(x as f64 + 0.5, y as f64 + 0.5);
            if !p.is_finite() { continue; }
            if sharp { *t = cell.px[wrap(p.y, h) as usize * w + wrap(p.x, w) as usize]; continue; }
            let (u, v) = (wrap(p.x - 0.5, w), wrap(p.y - 0.5, h));
            let (i, j) = (u as usize, v as usize);
            let (fu, fv) = (((u - i as f64) * 255.0) as u8, ((v - j as f64) * 255.0) as u8);
            let (i1, j1) = ((i + 1) % w, (j + 1) % h);
            let four = [(i, j, mul(255 - fu, 255 - fv)), (i1, j, mul(fu, 255 - fv)), (i, j1, mul(255 - fu, fv)), (i1, j1, mul(fu, fv))];
            for (i, j, k) in four { for (t, s) in t.iter_mut().zip(thin(cell.px[j * w + i], k)) { *t = t.saturating_add(s); } }
        }
    }
    out
}

impl<'a> Device<'a> for Canvas<'_> {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, mode: &DrawMode) {
        if self.over() { return; }
        if let DrawMode::Fill(f) | DrawMode::FillAndStroke(f, _) = mode { self.fill(path, props.transform, *f, &props); }
        if let DrawMode::Stroke(s) | DrawMode::FillAndStroke(_, s) = mode { self.stroke(path, props.transform, s, false, &props); }
    }

    fn push_clip_path(&mut self, c: &ClipPath) { self.push(&c.path, rule(c.fill)); }
    fn pop_clip(&mut self) { if self.clips.len() > 1 { self.clips.pop(); } }

    fn push_transparency_group(&mut self, opacity: f32, mask: Option<SoftMask<'a>>, blend: BlendMode, isolated: bool, _knockout: bool) {
        let opacity = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let plain = opacity == 255 && mask.is_none() && blend == BlendMode::Normal && !isolated;
        let area = self.clip().area;
        let room = if plain || area.is_empty() { None } else { self.shared.room(area.pixels() * 4) };
        let Some(_room) = room else { self.groups.push(None); return };
        let mask = self.mask(mask.as_ref());
        self.groups.push(Some(Group { layer: Layer::new(area, [0; 4]), _room, opacity, blend, mask, clips: self.clips.len() }));
        // Inside, only the area counts: the clip's own shape is applied to the group as a whole.
        self.clips.push(Clip { area, mask: None });
    }

    fn pop_transparency_group(&mut self) {
        let Some(Some(g)) = self.groups.pop() else { return };
        self.clips.truncate(g.clips);
        let a = g.layer.used;
        if a.is_empty() { return; }
        self.shape.set(Rect::new(a.x0 as f64, a.y0 as f64, a.x1 as f64, a.y1 as f64).path_elements(0.1), Affine::IDENTITY, self.clip().area);
        let mut l = g.layer;
        if g.opacity != 255 { for p in &mut l.px { *p = thin(*p, g.opacity); } }
        self.put(Rule::NonZero, &Ink::Each(l), g.blend, g.mask.as_deref());
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, mode: &DrawMode) {
        if matches!(mode, DrawMode::Invisible) || self.over() { return; }
        let (fill, stroke) = match mode { DrawMode::Fill(_) => (true, None), DrawMode::Stroke(s) => (false, Some(s)), DrawMode::FillAndStroke(_, s) => (true, Some(s)), DrawMode::Invisible => return };
        let fit = run.writing_mode() == WritingMode::Horizontal && !self.pattern;
        for g in run.glyphs() {
            match &**g {
                Glyph::Outline(o) => {
                    if fill {
                        let (Some(p), t) = self.letter(o, props.transform * g.transform(), fit) else { continue };
                        self.shape.set(p.iter(), t, self.clip().area);
                        self.fill_set(Rule::NonZero, &props.paint, props.blend_mode, props.soft_mask.as_ref());
                    }
                    if let Some(s) = stroke {
                        let Some(p) = self.outline(o.identifier().glyph_key(), 0.0, || Some(o.outline())) else { continue };
                        self.stroke(&(g.transform() * &*p), props.transform, s, true, &props);
                    }
                }
                Glyph::Type3(t) => {
                    let was = core::mem::replace(&mut self.letter, true);
                    t.interpret(self, props.transform, g.transform(), &props.paint);
                    self.letter = was;
                }
            }
        }
    }

    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        if self.over() { return; }
        let t = props.transform;
        let r = t.transform_rect_bbox(Rect::new(0.0, 0.0, image.width() as f64, image.height() as f64));
        if !t.is_finite() || Area::touched(r.inflate(1.0, 1.0)).both(self.clip().area).is_empty() { return; }
        // It need not be unpacked larger than it is on the page.
        let (x, y) = x_y_advances(&t);
        let wish = |unit: f64, n: u32| whole(libm::ceil(unit * n as f64)).max(1) as u32;
        let size = Some((wish(x.length(), image.width()), wish(y.length(), image.height())));
        match image {
            Image::Stencil(s) => s.with_stencil(|l, paint| self.stencil(&l, paint, t, &props), size),
            Image::Raster(r) => r.with_rgba(|i, a| self.raster(&i, a.as_ref(), t, &props), size),
        }
    }
}
