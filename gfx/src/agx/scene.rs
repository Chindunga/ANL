//! Layers: images over each other on a target, each with a place, a size, a clip and an opacity of its own. What is to
//! change is said in a [`Change`], which is checked as a whole and then done as a whole, so a frame never shows half of it.
//! The scene knows what of the target must be drawn again after it.

use super::{colors::Alpha, commands, render::{Area, ColorSpace, Filter, Load, Pass, PassEncoder, SamplingOptions, TextureBlend},
    resources::{self, ImageHandle, ImagePool}, state::{ImageBarrier, ImageState}, Format, ImageDesc, SoftwareQueue, SubmitError};
use crate::{canvas::Canvas, compositor::WinLayer, damage::{Damage, Region}};
use alloc::vec::Vec;

/// The most layers of one scene.
pub const MAX_LAYERS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerId(u64);

/// A part of an image, and how it shows. Rectangles are (x, y, width, height) on the target and may reach out of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layer {
    /// In `ShaderRead`, of the pool the scene is drawn with, for as long as the layer is there.
    pub image: ImageHandle,
    pub src: Area,
    /// Where it goes, stretched or shrunk to this size; with none (0) it does not show.
    pub place: (i32, i32, i32, i32),
    /// It shows only in here.
    pub clip: Option<(i32, i32, i32, i32)>,
    pub opacity: u8,
    pub filter: Filter,
    pub color_space: ColorSpace,
}

impl Layer {
    /// All of an image, one pixel for one, with its corner at `x`, `y`.
    pub fn new(pool: &ImagePool, image: ImageHandle, x: i32, y: i32) -> Result<Layer, Error> {
        let d = pool.descriptor(image).map_err(Error::Image)?;
        let src = Area::new(0, 0, d.width as usize, d.height as usize).map_err(|_| Error::Place)?;
        Ok(Layer { image, src, place: (x, y, d.width as i32, d.height as i32), clip: None, opacity: 255, filter: Filter::Linear, color_space: ColorSpace::Encoded })
    }

    /// What of the target it covers.
    fn extent(&self) -> Region {
        let all = |(x, y, w, h): (i32, i32, i32, i32)| Region::from_i32(x, y, x + w, y + h);
        let r = all(self.place);
        match (self.opacity, self.clip.map(all)) {
            (0, _) => Region::default(),
            (_, None) => r,
            (_, Some(c)) => Region::new(r.x0.max(c.x0), r.y0.max(c.y0), r.x1.min(c.x1), r.y1.min(c.y1)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Limit,
    Allocation,
    /// There is no such layer (any more).
    NoLayer,
    /// A rectangle with a negative size or past what a coordinate holds, or a part that is not in the image.
    Place,
    Image(resources::Error),
    /// The colours of an image are not in sRGB, and the layer does not draw in linear light.
    Colors,
}

/// The layers, from the lowest to the uppermost, on a target of one size.
pub struct Scene { layers: Vec<(LayerId, Layer)>, next: u64, size: (u32, u32), damage: Damage }

impl Scene {
    pub fn new(w: u32, h: u32) -> Scene { Scene { layers: Vec::new(), next: 1, size: (w, h), damage: Damage::new(w, h) } }
    pub fn len(&self) -> usize { self.layers.len() }
    pub fn is_empty(&self) -> bool { self.layers.is_empty() }
    pub fn layer(&self, id: LayerId) -> Option<&Layer> { self.layers.iter().find(|l| l.0 == id).map(|l| &l.1) }

    /// Begins a change. Nothing of it shows, and nothing is said about it, before [`Change::commit`]; one that is dropped never was.
    pub fn change(&mut self) -> Result<Change<'_>, Error> {
        let mut layers = Vec::new();
        layers.try_reserve(self.layers.len()).map_err(|_| Error::Allocation)?;
        layers.extend_from_slice(&self.layers);
        Ok(Change { next: self.next, scene: self, layers, redrawn: Vec::new() })
    }

    /// Takes all layers away. This works without any memory left.
    pub fn clear(&mut self) {
        for (_, l) in &self.layers { self.damage.add(l.extent()); }
        self.layers.clear();
    }

    /// What must be drawn again since the last time, clipped to the target.
    pub fn take_damage(&mut self) -> Vec<Region> {
        let d = core::mem::replace(&mut self.damage, Damage::new(self.size.0, self.size.1));
        if d.is_full() { alloc::vec![Region::new(0, 0, self.size.0, self.size.1)] } else { d.rects().to_vec() }
    }

    /// The draws for `area`, over what is there. None: no layer shows in it. What lies under a layer that hides all of the area is
    /// left out.
    pub fn pass(&self, pool: &ImagePool, area: Region) -> Result<Option<Pass>, Error> {
        let area = area.clip(self.size.0, self.size.1);
        if area.is_empty() { return Ok(None); }
        let shows = |l: &Layer| { let e = l.extent(); !e.is_empty() && e.x0 < area.x1 && area.x0 < e.x1 && e.y0 < area.y1 && area.y0 < e.y1 };
        let hides = |l: &Layer| l.opacity == 255 && l.extent().contains(&area) && pool.descriptor(l.image).is_ok_and(|d| d.color.alpha == Alpha::Opaque);
        let from = self.layers.iter().rposition(|l| hides(&l.1)).unwrap_or(0);
        let fail = |e| if e == commands::Error::Allocation { Error::Allocation } else { Error::Place };
        let a = Area::new(area.x0 as usize, area.y0 as usize, (area.x1 - area.x0) as usize, (area.y1 - area.y0) as usize).map_err(|_| Error::Place)?;
        let mut p = PassEncoder::begin(a, Load::Preserve).map_err(fail)?;
        for (_, l) in self.layers[from..].iter().filter(|l| shows(&l.1)) {
            p.set_scissor(l.clip).map_err(fail)?;
            let blend = if hides(l) { TextureBlend::Replace } else { TextureBlend::SourceOver(l.opacity) };
            p.draw_texture(l.image, l.src, l.place, SamplingOptions { blend, filter: l.filter, color_space: l.color_space }).map_err(fail)?;
        }
        Ok(if p.len() == 0 { None } else { Some(p.finish()) })
    }

    /// Draws the layers on a screen, inside its clip.
    pub fn draw(&self, queue: &mut SoftwareQueue, pool: &ImagePool, target: &mut Canvas) -> Result<(), SubmitError> {
        let (l, t, r, b) = target.pixel_clip();
        match self.pass(pool, Region::new(l as u32, t as u32, r as u32, b as u32)) {
            Ok(Some(p)) => queue.submit_screen_pass(&p, pool, target).map(|_| ()),
            Ok(None) => Ok(()),
            Err(Error::Image(e)) => Err(SubmitError::ImageTarget(e)),
            Err(Error::Allocation) => Err(SubmitError::Allocation),
            Err(_) => Err(SubmitError::InvalidRenderArea),
        }
    }
}

/// What is to be different in a [`Scene`], all of it at once.
pub struct Change<'a> { scene: &'a mut Scene, layers: Vec<(LayerId, Layer)>, next: u64, redrawn: Vec<LayerId> }

impl Change<'_> {
    /// Another layer, over all others.
    pub fn add(&mut self, layer: Layer) -> Result<LayerId, Error> {
        if self.layers.len() >= MAX_LAYERS || self.next == u64::MAX { return Err(Error::Limit); }
        self.layers.try_reserve(1).map_err(|_| Error::Allocation)?;
        let id = LayerId(self.next);
        self.next += 1;
        self.layers.push((id, layer));
        Ok(id)
    }
    fn at(&self, id: LayerId) -> Result<usize, Error> { self.layers.iter().position(|l| l.0 == id).ok_or(Error::NoLayer) }
    /// How it is so far, to be changed.
    pub fn layer(&mut self, id: LayerId) -> Result<&mut Layer, Error> { let i = self.at(id)?; Ok(&mut self.layers[i].1) }
    pub fn remove(&mut self, id: LayerId) -> Result<(), Error> { let i = self.at(id)?; self.layers.remove(i); Ok(()) }
    /// Puts it right under another one, or over all.
    pub fn restack(&mut self, id: LayerId, under: Option<LayerId>) -> Result<(), Error> {
        let i = self.at(id)?;
        if under == Some(id) { return Ok(()); }
        if let Some(u) = under { self.at(u)?; }
        let l = self.layers.remove(i);
        let to = under.map_or(Ok(self.layers.len()), |u| self.at(u))?;
        self.layers.insert(to, l);
        Ok(())
    }
    /// Its image has other pixels now.
    pub fn redrawn(&mut self, id: LayerId) -> Result<(), Error> {
        self.at(id)?;
        self.redrawn.try_reserve(1).map_err(|_| Error::Allocation)?;
        self.redrawn.push(id);
        Ok(())
    }

    /// Does it, unless something of it can't be: then the scene stays as it was.
    pub fn commit(self, pool: &ImagePool) -> Result<(), Error> {
        for (_, l) in &self.layers {
            for (x, y, w, h) in [Some(l.place), l.clip].into_iter().flatten() {
                if w < 0 || h < 0 || x.checked_add(w).is_none() || y.checked_add(h).is_none() { return Err(Error::Place); }
            }
            let (d, _) = pool.texture(l.image).map_err(Error::Image)?;
            let (_, _, r, b) = l.src.bounds();
            if r > d.width as usize || b > d.height as usize { return Err(Error::Place); }
            if !d.color.draws_on(super::colors::ColorInfo::SRGB_OPAQUE, l.color_space) { return Err(Error::Colors); }
        }
        let Change { scene, layers, next, redrawn } = self;
        // What is different shows where it was and where it is. Those that kept their order among each other are not different;
        // of the others all are, which is more than needed but never less.
        let mut old = scene.layers.iter().filter(|l| layers.iter().any(|n| n.0 == l.0));
        for (id, l) in &layers {
            let was = scene.layers.iter().find(|o| o.0 == *id).map(|o| o.1);
            let kept = was.is_none() || old.next().is_some_and(|o| o.0 == *id);
            if kept && was == Some(*l) && !redrawn.contains(id) { continue; }
            if let Some(was) = was { scene.damage.add(was.extent()); }
            scene.damage.add(l.extent());
        }
        for (id, l) in &scene.layers { if !layers.iter().any(|n| n.0 == *id) { scene.damage.add(l.extent()); } }
        (scene.layers, scene.next) = (layers, next);
        Ok(())
    }
}

/// A window with its shadow as one image of `pool`, ready to be drawn from: straight alpha. The body begins [`margin`] pixels in.
/// One pixel for one and over the same things it looks as the compositor draws the two.
pub fn image_of(pool: &mut ImagePool, win: &WinLayer) -> Result<ImageHandle, Error> {
    let m = margin(win);
    let (w, h) = (win.body.pw + 2 * m, win.body.ph + 2 * m);
    if m > 0 && (win.shadow_w != w || win.shadow.len() < w * h) || win.mask.len() != win.body.px.len() { return Err(Error::Place); }
    let mut row = Vec::new();
    row.try_reserve_exact(w * 4).map_err(|_| Error::Allocation)?;
    let image = pool.create(ImageDesc::new(w as u32, h as u32, Format::Rgba8)).map_err(Error::Image)?;
    let filled = (|| {
        pool.barrier(image, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst })?;
        for y in 0..h {
            row.clear();
            row.extend((0..w).flat_map(|x| {
                let s = if m > 0 { u32::from(win.shadow[y * w + x]) } else { 0 };
                let at = (x >= m && x < m + win.body.pw && y >= m && y < m + win.body.ph).then(|| (y - m) * win.body.pw + x - m);
                let c = at.map_or(0, |i| u32::from(win.mask[i]));
                let [_, r, g, b] = at.map_or(0, |i| win.body.px[i]).to_be_bytes();
                if c == 255 { return [r, g, b, 255]; }
                // The body covers `c` of the shadow, which is black: its colour counts for its share of what covers.
                let a = c * 255 + s * (255 - c);
                let part = |v: u8| if a == 0 { 0 } else { ((u32::from(v) * c * 255 + a / 2) / a) as u8 };
                [part(r), part(g), part(b), ((a + 127) / 255) as u8]
            }));
            pool.upload(image, y * w * 4, &row)?;
        }
        pool.barrier(image, ImageBarrier { before: ImageState::TransferDst, after: ImageState::ShaderRead })
    })();
    if let Err(e) = filled { let _ = pool.destroy(image); return Err(Error::Image(e)); }
    Ok(image)
}
/// How far the body of such an image is from its edge.
pub fn margin(win: &WinLayer) -> usize { if win.shadow_w > 0 && !win.shadow.is_empty() { win.margin } else { 0 } }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agx::{colors::ColorInfo, Capabilities}, compositor::{self, Compositor}, desktop::{corner_mask, shadow_map}};

    struct Dice(u64);
    impl Dice {
        fn roll(&mut self, n: u64) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 % n }
        fn between(&mut self, a: i32, b: i32) -> i32 { a + self.roll((b - a + 1) as u64) as i32 }
    }

    fn image(pool: &mut ImagePool, w: u32, h: u32, color: ColorInfo, bytes: &[u8]) -> ImageHandle {
        let i = pool.create(ImageDesc::new(w, h, Format::Rgba8).with(color)).unwrap();
        pool.barrier(i, ImageBarrier { before: ImageState::Undefined, after: ImageState::TransferDst }).unwrap();
        pool.upload(i, 0, bytes).unwrap();
        pool.barrier(i, ImageBarrier { before: ImageState::TransferDst, after: ImageState::ShaderRead }).unwrap();
        i
    }
    fn anything(dice: &mut Dice, n: usize) -> Vec<u8> { (0..n).map(|_| dice.roll(256) as u8).collect() }

    /// Hundreds of scenes, each changed again and again: what is drawn again where the scene says so gives the picture that all
    /// layers drawn one by one give, and a change that is refused does nothing.
    #[test]
    fn what_is_drawn_again_is_enough() {
        let (w, h) = (90usize, 70usize);
        let (mut seen, mut refused, mut spared) = (0, 0, 0u64);
        for seed in 1..=300u64 {
            let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let (mut pool, mut q) = (ImagePool::new(Capabilities::software(1 << 24), 1 << 24), SoftwareQueue::default());
            let images: Vec<(ImageHandle, u32, u32)> = (0..5).map(|k| {
                let (iw, ih) = (1 + dice.roll(40) as u32, 1 + dice.roll(40) as u32);
                let bytes = anything(&mut dice, (iw * ih * 4) as usize);
                (image(&mut pool, iw, ih, if k < 2 { ColorInfo::SRGB_OPAQUE } else { ColorInfo::SRGB }, &bytes), iw, ih)
            }).collect();
            let gone = image(&mut pool, 1, 1, ColorInfo::SRGB, &[0; 4]);
            pool.destroy(gone).unwrap();
            let base = |w, h| { let mut c = Canvas::new(w, h, 0); for (i, p) in c.px.iter_mut().enumerate() { *p = (i as u32).wrapping_mul(0x9E37_79B9) >> 8; } c };
            let mut screen = base(w, h);
            let mut scene = Scene::new(w as u32, h as u32);
            let mut ids: Vec<LayerId> = Vec::new();
            let some = |dice: &mut Dice| {
                let (image, iw, ih) = images[dice.roll(5) as usize];
                let (x, y) = (dice.roll(iw.into()) as usize, dice.roll(ih.into()) as usize);
                let src = Area::new(x, y, 1 + dice.roll((iw as usize - x) as u64) as usize, 1 + dice.roll((ih as usize - y) as u64) as usize).unwrap();
                let rect = |dice: &mut Dice| (dice.between(-40, 100), dice.between(-40, 80), dice.between(0, 120), dice.between(0, 120));
                Layer { image, src, place: rect(dice), clip: (dice.roll(3) == 0).then(|| rect(dice)), opacity: [255, 255, 0, 40, 200][dice.roll(5) as usize],
                    filter: if dice.roll(2) == 0 { Filter::Nearest } else { Filter::Linear }, color_space: if dice.roll(2) == 0 { ColorSpace::Srgb } else { ColorSpace::Encoded } }
            };
            for _ in 0..12 {
                let before = (scene.layers.clone(), scene.next);
                let mut c = scene.change().unwrap();
                let mut new = ids.clone();
                let mut bad = false;
                for _ in 0..1 + dice.roll(3) {
                    let any = (!new.is_empty()).then(|| new[dice.roll(new.len() as u64) as usize]);
                    match (dice.roll(8), any) {
                        (0 | 1, _) | (_, None) => new.push(c.add(some(&mut dice)).unwrap()),
                        (2, Some(id)) => { c.remove(id).unwrap(); new.retain(|i| *i != id); assert_eq!(c.remove(id), Err(Error::NoLayer)); }
                        (3, Some(id)) => { let under = (dice.roll(2) == 0).then(|| new[dice.roll(new.len() as u64) as usize]); c.restack(id, under).unwrap(); }
                        (4, Some(id)) => c.redrawn(id).unwrap(),
                        (5, Some(id)) => { let l = c.layer(id).unwrap(); if !bad { l.place.0 += dice.between(-9, 9); } l.opacity = dice.roll(256) as u8; }
                        (6, Some(id)) if dice.roll(3) == 0 => {
                            let l = c.layer(id).unwrap();
                            match dice.roll(4) {
                                0 => l.image = gone,
                                1 => l.place.2 = -1,
                                2 => l.place.0 = i32::MAX,
                                _ => l.src = Area::new(0, 0, 99, 1).unwrap(),
                            }
                            // (Unless the place is what was wrong and has no size to reach too far.)
                            bad = true;
                        }
                        (_, Some(id)) => *c.layer(id).unwrap() = some(&mut dice),
                    }
                }
                match c.commit(&pool) {
                    Ok(()) => ids = new,
                    Err(_) => { assert!(bad); refused += 1; assert_eq!((scene.layers.clone(), scene.next), before); assert!(scene.take_damage().is_empty()); continue; }
                }
                // Each layer by itself, all of them, one after the other.
                let mut want = base(w, h);
                for (_, l) in &scene.layers {
                    if l.place.2 == 0 || l.place.3 == 0 { continue; }
                    let mut p = PassEncoder::begin(Area::new(0, 0, w, h).unwrap(), Load::Preserve).unwrap();
                    p.set_scissor(l.clip).unwrap();
                    p.draw_texture(l.image, l.src, l.place, SamplingOptions { blend: TextureBlend::SourceOver(l.opacity), filter: l.filter, color_space: l.color_space }).unwrap();
                    q.submit_screen_pass(&p.finish(), &pool, &mut want).unwrap();
                }
                let fresh = base(w, h);
                for r in scene.take_damage() {
                    screen.set_clip(Some((r.x0 as usize, r.y0 as usize, r.x1 as usize, r.y1 as usize)));
                    screen.blit_from(&fresh);
                    scene.draw(&mut q, &pool, &mut screen).unwrap();
                    spared += (w * h) as u64 - r.area();
                }
                screen.set_clip(None);
                assert!(screen.px == want.px, "scene {seed}");
                assert!(screen.px.iter().all(|p| p >> 24 == 0));
                seen += 1;
            }
        }
        assert!(seen > 3000 && refused > 30 && spared > 1_000_000, "{seen} {refused} {spared}");
    }

    /// The desktop's windows put together by the compositor and as layers: the same picture, but for the rounding of what is
    /// mixed twice.
    #[test]
    fn layers_look_as_the_compositor_draws_them() {
        let (w, h) = (640usize, 400usize);
        let mut dice = Dice(7);
        let mut wall = Canvas::new(w, h, 0);
        for (i, p) in wall.px.iter_mut().enumerate() { *p = ((i % w * 255 / w) as u32) << 16 | ((i / w * 255 / h) as u32) << 8 | 0x40; }
        let bodies: Vec<Canvas> = [(300usize, 200usize, 0xF4F4F4u32), (220, 260, 0x202830), (180, 90, 0xD04020)].into_iter().map(|(bw, bh, c)| {
            let mut b = Canvas::new(bw, bh, c);
            for _ in 0..30 { let (x, y, c) = (dice.between(0, bw as i32), dice.between(0, bh as i32), dice.roll(1 << 24) as u32); b.fill_rect(x, y, 40, 12, c, 1.0); }
            b
        }).collect();
        let kept: Vec<(Vec<u8>, Vec<u8>)> = bodies.iter().enumerate().map(|(i, b)| (corner_mask(b.w, b.h, crate::scale::Scale::ONE), if i == 1 { Vec::new() } else { shadow_map(b.w, b.h, i == 2, crate::scale::Scale::ONE) })).collect();
        let places = [(40, 60), (250, 30), (-60, 330)];
        let m = 52usize;
        let layer = |i: usize| WinLayer { body: &bodies[i], mask: &kept[i].0, shadow: &kept[i].1, shadow_w: bodies[i].w + 2 * m, margin: m, hole: (m + 14, m + 14, m + bodies[i].w - 14, m + bodies[i].h - 14), x: places[i].0, y: places[i].1 };
        let mut comp = Compositor::new(w, h);
        comp.recompose_all();
        comp.compose(&compositor::Scene { wallpaper: &wall, windows: (0..3).map(layer).collect(), glass_from_y: h }, &mut |_| ());

        let mut pool = ImagePool::new(Capabilities::software(1 << 24), 1 << 24);
        let mut scene = Scene::new(w as u32, h as u32);
        let bytes: Vec<u8> = wall.px.iter().flat_map(|p| { let [_, r, g, b] = p.to_be_bytes(); [r, g, b, 255] }).collect();
        let back = image(&mut pool, w as u32, h as u32, ColorInfo::SRGB_OPAQUE, &bytes);
        let images: Vec<(ImageHandle, i32)> = (0..3).map(|i| {
            (image_of(&mut pool, &layer(i)).unwrap(), margin(&layer(i)) as i32)
        }).collect();
        let mut c = scene.change().unwrap();
        c.add(Layer::new(&pool, back, 0, 0).unwrap()).unwrap();
        for ((image, m), (x, y)) in images.into_iter().zip(places) { c.add(Layer::new(&pool, image, x - m, y - m).unwrap()).unwrap(); }
        c.commit(&pool).unwrap();
        // (Nothing of what is there shows through the wallpaper.)
        let mut screen = Canvas::new(w, h, 0xFF00FF);
        scene.draw(&mut SoftwareQueue::default(), &pool, &mut screen).unwrap();
        let apart = |a: u32, b: u32| a.to_be_bytes().into_iter().zip(b.to_be_bytes()).map(|(a, b)| a.abs_diff(b)).max().unwrap();
        let worst = screen.px.iter().zip(&comp.under.px).map(|(a, b)| apart(*a, *b)).max().unwrap();
        let other = screen.px.iter().zip(&comp.under.px).filter(|(a, b)| a != b).count();
        assert!(worst <= 2 && other < w * h / 5, "{worst} apart at most, {other} pixels");
        assert!(screen.px.iter().zip(&wall.px).filter(|(a, b)| a != b).count() > w * h / 2);
    }

    #[test]
    fn a_scene_refuses_what_it_cannot_draw() {
        let mut pool = ImagePool::new(Capabilities::software(1 << 20), 1 << 20);
        let light = image(&mut pool, 2, 2, ColorInfo::LINEAR, &[9; 16]);
        let plain = image(&mut pool, 2, 2, ColorInfo::SRGB, &[9; 16]);
        let mut scene = Scene::new(10, 10);
        let l = Layer::new(&pool, light, 1, 1).unwrap();
        let mut c = scene.change().unwrap();
        let id = c.add(l).unwrap();
        assert_eq!(c.commit(&pool), Err(Error::Colors));
        assert!(scene.is_empty() && scene.layer(id).is_none());
        let mut c = scene.change().unwrap();
        c.add(Layer { color_space: ColorSpace::Srgb, ..l }).unwrap();
        c.commit(&pool).unwrap();
        // A change that is given up never was.
        let mut c = scene.change().unwrap();
        c.add(l).unwrap();
        drop(c);
        assert_eq!((scene.len(), scene.take_damage()), (1, alloc::vec![Region::new(1, 1, 3, 3)]));
        for _ in 0..MAX_LAYERS - 1 { let mut c = scene.change().unwrap(); c.add(Layer::new(&pool, plain, 0, 0).unwrap()).unwrap(); c.commit(&pool).unwrap(); }
        assert_eq!(scene.change().unwrap().add(Layer::new(&pool, plain, 0, 0).unwrap()), Err(Error::Limit));
        // An image that ended under a layer: said when it is drawn, and nothing is drawn.
        pool.destroy(plain).unwrap();
        let mut screen = Canvas::new(10, 10, 5);
        assert!(matches!(scene.draw(&mut SoftwareQueue::default(), &pool, &mut screen), Err(SubmitError::ImageTarget(resources::Error::InvalidHandle))));
        assert!(screen.px.iter().all(|p| *p == 5));
        // Nor on a canvas that is turned round.
        let mut c = Canvas::new(10, 10, 5);
        c.turn(10);
        let mut p = PassEncoder::begin(Area::new(0, 0, 10, 10).unwrap(), Load::Preserve).unwrap();
        p.draw_texture(light, l.src, l.place, SamplingOptions { blend: TextureBlend::Replace, filter: Filter::Nearest, color_space: ColorSpace::Srgb }).unwrap();
        let p = p.finish();
        assert_eq!(SoftwareQueue::default().submit_screen_pass(&p, &pool, &mut c), Err(SubmitError::InvalidTarget));
        c.turn(0);
        assert_eq!(SoftwareQueue::default().submit_screen_pass(&p, &pool, &mut c), Ok(1));
        assert_eq!(SoftwareQueue::default().submit_pass(&p, &mut c), Err(SubmitError::NoImages));
    }
}
