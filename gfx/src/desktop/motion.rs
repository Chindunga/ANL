//! Windows that open, close, go down to the shelf and come up again do it with a short movement. While one lasts the window
//! is a layer of an AGX scene: a picture of it with its shadow, made once (and again when its content changes), is drawn
//! between the windows and the shelf, and what the desktop knows of the window is already as it will be: it takes keys and
//! presses at once.
//!
//! Where the display driver composes GPU layers (`gpulayer.rs`) the window is on one of these, and the computer need not be fast.
//!
//! There is one at a time, and it goes by the clock, so a slow frame shortens the way and never the wait. It is for computers
//! that draw the desktop fast enough (`Pace`) and need not save power; `theme effects windows on|off` says it for good.

use super::*;
use crate::agx::{resources::{ImageHandle, ImagePool}, scene::{self, Layer, LayerId}, Capabilities, SoftwareQueue};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way { Open, Close, Down, Up }

impl Way {
    fn lasts(self) -> u64 { match self { Way::Open => 160, Way::Close => 120, Way::Down | Way::Up => 200 } }
    /// The window is there when it is over: until then the layer stands for it.
    fn comes(self) -> bool { matches!(self, Way::Open | Way::Up) }
    fn word(self) -> &'static str { match self { Way::Open => "opened", Way::Close => "closed", Way::Down => "went down", Way::Up => "came up" } }
}

/// The picture of a window may have this many bytes: larger windows (on displays past 1080p) come and go at once.
const ROOM: usize = 12 << 20;

/// How long frames take: only a computer that puts a million pixels together in this many milliseconds moves windows by itself.
const QUICK_MS: u64 = 8;
#[derive(Default)]
struct Pace { seen: u64, px: u64, ms: u64 }

/// Where the window moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    /// In the desktop layer, below the bar and the shelf: for one that these lie over.
    Under,
    /// Over the finished desktop, of which nothing is put together again meanwhile. (That the shelf's glass has a little of a
    /// shadow in its blur is not seen for so short a time.)
    Over,
    /// The same on a GPU layer.
    Float,
}

struct Run {
    way: Way,
    app: App,
    /// The window's place, and the point of the shelf it goes to or comes from with how large an icon is there (in pixels).
    r: Rect,
    shelf: (f32, f32, f32),
    /// The picture with its layer, its edge around the window, and which drawing of the window it shows.
    shown: Option<(ImageHandle, LayerId, i32)>,
    gen: u32,
    how: How,
    /// Its picture and place on a GPU layer.
    float: Option<(Vec<u32>, gpulayer::Layer)>,
    /// Where it was drawn last, in pixels: left, top, width, height.
    at: (i32, i32, i32, i32),
    /// When it began (0: it begins with the first tick after the first frame), and in how many frames it has been.
    since: u64,
    frames: u32,
}

pub(super) struct Motion { pool: ImagePool, queue: SoftwareQueue, scene: scene::Scene, run: Option<Run>, pace: Pace, pub(super) held: bool, /** The computer saves power. */ pub(super) sparing: bool }

impl Motion {
    pub(super) fn new(w: usize, h: usize) -> Motion {
        Motion { pool: ImagePool::new(Capabilities::software(ROOM), ROOM), queue: SoftwareQueue::default(), scene: scene::Scene::new(w as u32, h as u32), run: None, pace: Pace::default(), held: false, sparing: false }
    }
    pub(super) fn on(&self) -> bool { self.run.is_some() }
    /// The window is on a GPU layer.
    pub(super) fn floats(&self) -> bool { self.run.as_ref().is_some_and(|r| r.how == How::Float) }
    pub(super) fn layer(&self) -> Option<(gpulayer::Layer, &[u32])> { self.run.as_ref()?.float.as_ref().map(|(px, l)| (*l, &px[..])) }
    /// The window that is not among the others for now, though it is open.
    pub(super) fn coming(&self) -> Option<App> { self.run.as_ref().filter(|r| r.way.comes()).map(|r| r.app) }
    /// Draws the window that moves, inside the canvas's clip, if it goes `over` the desktop or if it does not. (An image that is gone
    /// draws nothing: the frame after puts it right.)
    pub(super) fn draw(&mut self, cv: &mut Canvas, over: bool) {
        if self.run.as_ref().is_some_and(|r| r.how == if over { How::Over } else { How::Under }) { let _ = self.scene.draw(&mut self.queue, &self.pool, cv); }
    }
    /// Where that is over the desktop, in points.
    pub(super) fn over(&self, s: Scale) -> Vec<crate::compositor::Clip> {
        self.run.iter().filter(|r| r.how == How::Over && r.shown.is_some()).map(|r| {
            let r = in_points(s, Region::from_i32(r.at.0, r.at.1, r.at.0.saturating_add(r.at.2), r.at.1.saturating_add(r.at.3)));
            (r.x0 as usize, r.y0 as usize, r.x1 as usize, r.y1 as usize)
        }).collect()
    }
}

/// Slower towards the end.
fn eased(p: f32) -> f32 { crate::icons::settle_motion(p) }

/// Where the picture of a window at `r` with `m` pixels around it is after the part `p` of its way, and how much it covers. All of
/// it in pixels.
fn at(way: Way, r: Rect, m: f32, shelf: (f32, f32, f32), p: f32) -> ((i32, i32, i32, i32), u8) {
    let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
    // How far it is from its own place: 0 there, 1 at the other end.
    let far = if way.comes() { 1.0 - eased(p) } else { let p = p.clamp(0.0, 1.0); p * p };
    let (scale, x, y, shows) = match way {
        Way::Open => (1.0 - 0.08 * far, cx, cy, 1.0 - far),
        Way::Close => (1.0 - 0.05 * far, cx, cy, 1.0 - far),
        Way::Down | Way::Up => {
            let small = (shelf.2 / r.w.max(r.h).max(1.0)).min(1.0);
            (1.0 - (1.0 - small) * far, cx + (shelf.0 - cx) * far, cy + (shelf.1 - cy) * far, ((1.0 - far) * 1.6).min(1.0))
        }
    };
    let (w, h) = ((r.w + 2.0 * m) * scale, (r.h + 2.0 * m) * scale);
    let px = |v: f32| libm::roundf(v) as i32;
    ((px(x - w * 0.5), px(y - h * 0.5), px(w).max(1), px(h).max(1)), px(shows * 255.0).clamp(0, 255) as u8)
}

/// The points that these pixels are in.
fn in_points(s: Scale, r: Region) -> Region {
    let from = |v: u32| s.point(v as i32) as u32;
    let to = |v: u32| s.point_after(v as i32) as u32;
    Region::new(from(r.x0), from(r.y0), to(r.x1), to(r.y1))
}

/// A window as the compositor takes it, once it has been drawn.
pub(super) fn layer_of(win: &Win) -> Option<WinLayer<'_>> {
    let body = win.body.as_ref()?;
    let (m, r) = (shadow_margin(body.scale()), body.scale().after(WIN_R as i32) as usize);
    Some(WinLayer {
        body, mask: &win.mask, shadow: &win.shadow, shadow_w: body.pw + 2 * m,
        margin: m, hole: (m + r, m + r, m + body.pw - r, m + body.ph - r), x: win.r.x as i32, y: win.r.y as i32,
    })
}

impl Desktop {
    /// Whether a window would move now, drawn by the processor.
    pub(super) fn moves_windows(&self) -> bool { self.may_move() && (self.fx.windows == Some(true) || self.motion.pace.quick()) }
    fn may_move(&self) -> bool {
        self.fx.animations && !self.access.reduce_motion && self.fx.windows.unwrap_or(!self.motion.held && !self.motion.sparing)
            && self.comp.fold.is_none() && self.zoom <= 1 && self.locked.is_none()
    }
    /// Whether one would, on a GPU layer: that is over everything, so nothing else may be over the windows.
    fn floats_windows(&self) -> bool { self.layers_ok && self.may_move() && !self.covered() && self.toast.is_none() && !self.shots.waits() }
    /// Test images: windows move only when they are told to, however fast the computer is.
    pub fn hold_motion(&mut self) { self.motion.held = true; }
    /// The last frame took `ms` milliseconds.
    pub fn paced(&mut self, ms: u64) { let all = self.comp.composed_px; self.motion.pace.frame(ms, all); }

    /// Window `i`, the one in front, begins to move. One that goes is drawn as it looks now, so this comes before it is taken away.
    pub(super) fn move_window(&mut self, way: Way, i: usize) {
        self.settle_motion_now();
        if self.wins.iter().rposition(|w| !w.min) != Some(i) { return; }
        let how = if !self.stands_clear(i, 0.0) { How::Under } else if self.floats_windows() && !self.fades.on() { How::Float } else { How::Over };
        if how != How::Float && !self.moves_windows() { return; }
        let (app, r, gen) = (self.wins[i].app, self.wins[i].r, self.wins[i].gen);
        let place = self.shelf_place();
        let x = place.middle_of(self.item_of(app)).unwrap_or(self.w as f32 * 0.5);
        let x = if self.locale.rtl { self.w as f32 - x } else { x };
        // (Its size may be another one than last time.)
        self.motion.scene = scene::Scene::new(self.screen.0 as u32, self.screen.1 as u32);
        let k = self.scale.times();
        let mut run = Run { way, app, r, shelf: (x * k, (place.y + chrome::SHELF_MID) * k, place.icon * k), shown: None, gen, how, float: None, at: (0, 0, 0, 0), since: 0, frames: 0 };
        if !way.comes() {
            if how == How::Float { run.float = self.floating(i); } else { run.shown = self.picture_of(i, None); }
            if run.float.is_none() && run.shown.is_none() { return; }
        }
        self.motion.run = Some(run);
    }

    /// Makes the picture of window `i` and its layer (in place of `old`). None: there is no room for it, or nothing to see yet.
    fn picture_of(&mut self, i: usize, old: Option<(ImageHandle, LayerId, i32)>) -> Option<(ImageHandle, LayerId, i32)> {
        let Motion { pool, scene, .. } = &mut self.motion;
        if let Some((image, ..)) = old {
            scene.clear();
            let _ = pool.destroy(image);
        }
        let (win, s) = (layer_of(&self.wins[i])?, self.scale);
        let m = scene::margin(&win) as i32;
        let image = scene::image_of(pool, &win).ok()?;
        let mut layer = || {
            let layer = Layer { opacity: 0, ..Layer::new(pool, image, s.first(win.x) - m, s.first(win.y) - m).ok()? };
            let mut c = scene.change().ok()?;
            let id = c.add(layer).ok()?;
            c.commit(pool).ok()?;
            Some(id)
        };
        let Some(id) = layer() else { let _ = pool.destroy(image); return None };
        Some((image, id, m))
    }

    /// Before a frame is drawn: the layer goes where it is by now, or the movement is over, because it has arrived or because
    /// what moves is not what is there any more.
    pub(super) fn settle_motion(&mut self) {
        let Some(run) = &self.motion.run else { return };
        let (way, app, r) = (run.way, run.app, run.r);
        let p = if run.since == 0 { 0.0 } else { self.now.saturating_sub(run.since) as f32 / way.lasts() as f32 };
        let win = if way.comes() { self.wins.iter().rposition(|w| !w.min).filter(|&i| self.wins[i].app == app && self.wins[i].r == r) } else { None };
        let float = run.how == How::Float;
        let goes_on = if float { self.floats_windows() } else { self.moves_windows() };
        if p >= 1.0 || !goes_on || way.comes() && win.is_none() { return self.settle_motion_now(); }
        if let Some(i) = win {
            if self.wins[i].dirty || self.wins[i].body.is_none() { self.render_body(i); }
            self.fit_shadow(i, true);
            let run = self.motion.run.as_mut().unwrap();
            let gen = self.wins[i].gen;
            if run.shown.is_none() && run.float.is_none() || run.gen != gen {
                run.gen = gen;
                let old = run.shown.take();
                let (shown, float) = if float { (None, self.floating(i)) } else { (self.picture_of(i, old), None) };
                if shown.is_none() && float.is_none() { return self.settle_motion_now(); }
                let run = self.motion.run.as_mut().unwrap();
                (run.shown, run.float) = (shown, float);
            }
        }
        let s = self.scale;
        let own = Rect::new(s.first(r.x as i32) as f32, s.first(r.y as i32) as f32, s.px(r.w as usize) as f32, s.px(r.h as usize) as f32);
        if float { return self.float_goes(p, own); }
        let Motion { pool, scene, run: Some(run), .. } = &mut self.motion else { return };
        let Some((_, id, m)) = run.shown else { return };
        run.frames += 1;
        let (place, opacity) = at(way, own, m as f32, run.shelf, p);
        let moved = scene.change().is_ok_and(|mut c| {
            let Ok(l) = c.layer(id) else { return false };
            (l.place, l.opacity) = (place, opacity);
            c.commit(pool).is_ok()
        });
        if !moved { return self.settle_motion_now(); }
        run.at = place;
        for r in scene.take_damage() { if run.how == How::Over { self.comp.present(in_points(s, r)) } else { self.comp.recompose(in_points(s, r)) } }
    }

    /// The same on a GPU layer: it is told where the window is by now, and the pointer over it.
    fn float_goes(&mut self, p: f32, own: Rect) {
        let Some(l) = self.motion.layer().map(|l| l.0) else { return };
        let pointer = self.pointer_part(l.parts[1]);
        // (The pointer leaves the desktop's picture.)
        if let (0, Some(at)) = (self.motion.run.as_ref().map_or(0, |r| r.frames), self.saved_at) { let r = self.sprite_from(at, at); self.comp.also(r); }
        let Some(run) = self.motion.run.as_mut() else { return };
        let Some((_, l)) = &mut run.float else { return };
        run.frames += 1;
        let m = (l.parts[0].from.2 as f32 - own.w) * 0.5;
        let ((x, y, w, h), opacity) = at(run.way, own, m, run.shelf, p);
        (l.parts[0].to, l.parts[0].opacity, l.parts[1]) = ((x, y, w as u32, h as u32), opacity, pointer);
    }

    /// The end of a movement: the window is where it belongs, or gone.
    pub(super) fn settle_motion_now(&mut self) {
        let Some(run) = self.motion.run.take() else { return };
        let Motion { pool, scene, .. } = &mut self.motion;
        // (Without asking for memory: a layer that stayed without its image would be in the way of every movement after this one.)
        scene.clear();
        if let Some((image, ..)) = run.shown { let _ = pool.destroy(image); }
        for r in scene.take_damage() { let r = in_points(self.scale, r); if run.how == How::Over { self.comp.present(r) } else { self.comp.recompose(r) } }
        // (The pointer is in the desktop's picture again.)
        if run.how == How::Float { let at = self.sprite_origin(); let r = self.sprite_from(at, at); self.comp.present(r); }
        if run.way.comes() { if let Some(i) = self.idx(run.app) { self.dirty_region(self.win_extent(i)); } }
        self.trace.push(format!("wm: {} {} in {} step(s){}", run.app.name(), run.way.word(), run.frames, if run.how == How::Float { " on a GPU layer" } else { "" }));
    }

    /// The next frame of a movement is due with every tick while there is one.
    pub(super) fn motion_tick(&mut self) -> bool {
        let Some(run) = self.motion.run.as_mut() else { return false };
        // The way begins when the first frame has shown what it begins with: that one takes the longest.
        if run.since == 0 && run.frames > 0 { run.since = self.now.saturating_sub(FRAME_MS).max(1); }
        if run.how == How::Under { self.comp.recompose_later() } else { self.comp.layer_moved() }
        true
    }
    pub(super) fn motion_wake(&self) -> Option<u64> { self.motion.run.as_ref().map(|r| if r.since == 0 { 0 } else { self.now + FRAME_MS }) }
}

impl Pace {
    /// A frame that took `ms`; `all` pixels have been put together since the start. Small ones say little.
    fn frame(&mut self, ms: u64, all: u64) {
        let px = all.saturating_sub(self.seen);
        self.seen = all;
        if px < 200_000 { return; }
        (self.px, self.ms) = (self.px + px, self.ms + ms);
        // What was long ago counts less and less.
        if self.px > 32_000_000 { (self.px, self.ms) = (self.px / 2, self.ms / 2); }
    }
    fn quick(&self) -> bool { self.px >= 2_000_000 && self.ms * 1_000_000 <= QUICK_MS * self.px }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_fast_computer_moves_windows_by_itself() {
        let mut p = Pace::default();
        assert!(!p.quick());
        // A few whole screens of a million pixels, five milliseconds each; the clock's small frames do not count.
        let mut all = 0;
        for _ in 0..3 { all += 1_000_000; p.frame(5, all); all += 9_000; p.frame(9, all); }
        assert!(p.quick());
        // It has other work for a while: then not, and later again.
        for _ in 0..20 { all += 1_000_000; p.frame(40, all); }
        assert!(!p.quick());
        for _ in 0..200 { all += 1_000_000; p.frame(4, all); }
        assert!(p.quick());
    }

    #[test]
    fn ways_begin_and_end_where_they_should() {
        let (r, m, shelf) = (Rect::new(100.0, 80.0, 600.0, 400.0), 52.0, (640.0, 760.0, SHELF_ICON));
        let own = (48, 28, 704, 504);
        for way in [Way::Open, Way::Up] {
            assert_eq!(at(way, r, m, shelf, 1.0), (own, 255));
            assert_eq!(at(way, r, m, shelf, 0.0).1, 0);
        }
        for way in [Way::Close, Way::Down] {
            assert_eq!(at(way, r, m, shelf, 0.0), (own, 255));
            assert_eq!(at(way, r, m, shelf, 1.0).1, 0);
        }
        // Down to the shelf: an icon's size, over the icon.
        let ((x, y, w, h), _) = at(Way::Down, r, 0.0, shelf, 1.0);
        assert!(w == SHELF_ICON as i32 && h < w && (x + w / 2 - 640).abs() <= 1 && (y + h / 2 - 760).abs() <= 1);
        // Nothing jumps: a sixtieth of a second is never more than a sixth of the way.
        for way in [Way::Open, Way::Close, Way::Down, Way::Up] {
            let steps = way.lasts() / FRAME_MS;
            let all: Vec<_> = (0..=steps).map(|k| at(way, r, m, shelf, (k * FRAME_MS) as f32 / way.lasts() as f32)).collect();
            for v in all.windows(2) { assert!((v[0].0.1 - v[1].0.1).abs() < 220, "{way:?}: {v:?}"); }
        }
    }
}
