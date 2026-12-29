//! Pictures of the screen (docs/GRAPHICS.md): all of a display, the window in front, or an area, chosen on a picture that
//! stands still. They go to the person's Pictures a piece at a time. No program can ask for one.
use super::*;
use crate::{shot::Png, text::Face, theme::tr};

/// How far an arrow key moves the area or its edges.
const STEP: i32 = 8;
/// A smaller one was a click.
const LEAST: i32 = 4;
/// Pictures that wait until the one before is written.
const WAITING: usize = 4;

/// The area being chosen, on the primary output.
struct Pick {
    /// What the output showed.
    px: Vec<u32>,
    /// From its upper left pixel to beyond the lower right one. None: nothing yet.
    area: Option<Area>,
    /// The pixel it is being dragged from.
    from: Option<(i32, i32)>,
}
type Area = (i32, i32, i32, i32);

#[derive(Default)]
pub(super) struct Shots {
    /// The next picture that is drawn is kept.
    asked: Option<Shot>,
    pick: Option<Pick>,
    /// Being written, the first of them up to `at`.
    out: Vec<Png>,
    at: u32,
}

impl Shots {
    /// A picture was asked for, and the next frame takes it.
    pub(super) fn waits(&self) -> bool { self.asked.is_some() }
    /// Nothing is being chosen any more.
    pub(super) fn no_pick(&mut self) { self.pick = None; }
    pub(super) fn picking(&self) -> bool { self.pick.is_some() }
    /// Something is to be written.
    pub(super) fn busy(&self) -> bool { !self.out.is_empty() }
}

impl Desktop {
    /// Where what is chosen, or what to do, is written.
    fn pick_panel(&self) -> Rect {
        let w = (self.w as f32 - 40.0).min(620.0);
        Rect::new(((self.w as f32 - w) * 0.5) as i32 as f32, self.h as f32 - 64.0, w, 40.0)
    }

    pub(super) fn shoot(&mut self, what: Shot) -> Redraw {
        // The next picture is without what the last one put there.
        self.pick_over();
        if self.toast.as_ref().is_some_and(|t| t.title == tr("Screenshot")) { self.toast = None; self.toast_damage(); }
        if what == Shot::Area && (self.elevate.is_some() || self.prompt.is_some()) { return Redraw::Full; }
        if self.shots.out.len() >= WAITING { self.trace.push(String::from("screenshot: too many at once")); return Redraw::Full; }
        self.shots.asked = Some(what);
        self.comp.present(Region::new(0, 0, 1, 1));
        Redraw::Full
    }

    /// The area is not being chosen any more.
    pub(super) fn pick_over(&mut self) { if self.shots.pick.take().is_some() { self.comp.present_full(); } }

    /// Another person, or the sign-in screen: nothing is chosen there. What is written already goes on for `same`.
    pub(super) fn shots_forget(&mut self, same: bool, p: &mut dyn Provider) {
        (self.shots.asked, self.shots.pick) = (None, None);
        if !same && self.shots.busy() {
            self.shots.out.clear();
            self.shots.at = 0;
            let _ = p.picture_part(0, &[], false);
        }
    }

    /// Everything is drawn but the pointer: keeps what was asked for. While a window is on a layer of its own it is not
    /// in this picture; it is back when it is let go.
    pub(super) fn keep_shot(&mut self) {
        if self.lift.is_some() { return; }
        let Some(what) = self.shots.asked.take() else { return };
        let front = self.wins.last().filter(|w| !w.min).and_then(|w| Some((w.body.as_ref()?, &w.mask)));
        let png = match (what, front) {
            (Shot::Window, Some((b, mask))) => copied(&b.px, b.pw, (0, 0, b.pw, b.ph)).and_then(|mut px| {
                for (p, m) in px.iter_mut().zip(mask) { *p = *p & 0xFF_FFFF | (*m as u32) << 24; }
                Png::new(b.pw, b.ph, px, true)
            }),
            (Shot::Area, _) => {
                let px = copied(&self.comp.back.px, self.comp.back.pw, (0, 0, self.screen.0, self.screen.1));
                if let Some(px) = px {
                    self.shots.pick = Some(Pick { px, area: None, from: None });
                    self.trace.push(String::from("screenshot: choosing an area"));
                    self.comp.present_full();
                    self.draw_pick();
                    return;
                }
                None
            }
            // All of the display the pointer is on.
            _ => {
                let k = self.display_at(self.cursor.0 as f32, self.cursor.1 as f32).0;
                let r = match k.checked_sub(1).and_then(|k| Some((self.parts.get(k)?, self.outs_px.get(k)?))) {
                    Some((p, o)) => { let x = self.scale.px(p.cx as usize); (x, 0, x + o.w, o.h) }
                    None => (0, 0, self.screen.0, self.screen.1),
                };
                copied(&self.comp.back.px, self.comp.back.pw, r).and_then(|px| Png::new(r.2 - r.0, r.3 - r.1, px, false))
            }
        };
        self.shot_out(png);
    }

    fn shot_out(&mut self, png: Option<Png>) {
        match png {
            Some(p) => { self.trace.push(format!("screenshot: {}x{}", p.w, p.h)); self.shots.out.push(p); }
            None => self.notify(tr("Screenshot not saved"), tr("There is not enough memory."), true),
        }
    }

    /// Writes the next piece.
    pub(super) fn shots_tick(&mut self, p: &mut dyn Provider) -> bool {
        if p.user_name() != self.user { return false; }
        let Some(png) = self.shots.out.first_mut() else { return false };
        let piece = png.piece();
        if piece.is_empty() && !png.done() { return false; }
        let done = png.done();
        let r = p.picture_part(self.shots.at, &piece, done);
        self.shots.at += piece.len() as u32;
        if r.is_ok() && !done { return false; }
        self.shots.out.remove(0);
        let bytes = core::mem::take(&mut self.shots.at);
        match r {
            Ok(path) => {
                let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
                self.trace.push(format!("screenshot: saved, {} byte(s), {}", bytes, name));
                // The folder above says how many files there are in it.
                if self.files.path == dir || dir.rsplit_once('/').is_some_and(|(up, _)| self.files.path == up) { self.files_again(&[], p); }
                let text = format!("{}  \u{b7}  {}", apps::files_title(dir, &self.home, &self.files.devices), name);
                self.notify_with(tr("Screenshot"), &text, false, vec![Act::Open(path.clone()), Act::Show(path.clone())]);
            }
            Err(e) => {
                self.trace.push(format!("screenshot: not saved: {}", e));
                self.notify(tr("Screenshot not saved"), &e, true);
            }
        }
        true
    }

    /// Every event while an area is chosen. None: that is over, and the event is for the desktop.
    pub(super) fn pick_event(&mut self, ev: Event) -> Option<Redraw> {
        self.shots.pick.as_ref()?;
        // A question on the screen comes first.
        if self.elevate.is_some() || self.prompt.is_some() { self.pick_over(); return None; }
        let (w, h) = (self.w as i32, self.h as i32);
        let old = self.pick_damage();
        match ev {
            Event::Pointer { x, y } => {
                self.cursor = self.onto_outputs(x, y);
                let to = (self.cursor.0.clamp(0, w - 1), self.cursor.1.clamp(0, h - 1));
                let pick = self.shots.pick.as_mut()?;
                let Some(from) = pick.from else { return Some(Redraw::Cursor) };
                pick.area = Some((from.0.min(to.0), from.1.min(to.1), from.0.max(to.0) + 1, from.1.max(to.1) + 1));
            }
            Event::Button(down) => {
                if down == self.button { return Some(Redraw::None); }
                self.button = down;
                let at = (self.cursor.0.clamp(0, w - 1), self.cursor.1.clamp(0, h - 1));
                let pick = self.shots.pick.as_mut()?;
                if down {
                    // A new one, in place of what the keys chose.
                    (pick.from, pick.area) = (Some(at), None);
                } else if pick.from.take().is_some() {
                    match pick.area {
                        Some(r) if r.2 - r.0 >= LEAST && r.3 - r.1 >= LEAST => return Some(self.pick_take()),
                        _ => pick.area = None,
                    }
                }
            }
            Event::Menu => { self.pick_give_up(); return Some(Redraw::Full); }
            Event::Wheel(_) | Event::Held(_) | Event::With { .. } => return Some(Redraw::None),
            Event::Key(k) => match k {
                Key::Escape => { self.pick_give_up(); return Some(Redraw::Full); }
                Key::Enter | Key::Char(' ') => {
                    let pick = self.shots.pick.as_ref()?;
                    return Some(if pick.area.is_some() && pick.from.is_none() { self.pick_take() } else { Redraw::None });
                }
                Key::Up | Key::Down | Key::Left | Key::Right | Key::Home | Key::End | Key::PageUp | Key::PageDown => {
                    let sizes = self.shift;
                    let pick = self.shots.pick.as_mut()?;
                    if pick.from.is_some() { return Some(Redraw::None); }
                    let to = match pick.area { None => (w / 4, h / 4, w - w / 4, h - h / 4), Some(r) => moved(r, k, sizes, (w, h)) };
                    if Some(to) == pick.area { return Some(Redraw::None); }
                    pick.area = Some(to);
                }
                // Something else is asked for.
                Key::Lock | Key::ToggleFind | Key::TaskManager | Key::FocusShelf | Key::FocusMenus | Key::CycleWindow(_) | Key::Notifications => { self.pick_give_up(); return None; }
                _ => return Some(Redraw::None),
            },
        }
        for r in [old, self.pick_damage()] { let r = self.pixels(r); self.comp.present(r); }
        Some(Redraw::Full)
    }

    fn pick_give_up(&mut self) {
        self.trace.push(String::from("screenshot: given up"));
        self.pick_over();
    }

    /// The area as it is goes into a picture.
    fn pick_take(&mut self) -> Redraw {
        let Some(pick) = &self.shots.pick else { return Redraw::None };
        let png = pick.area.and_then(|r| {
            let r = (r.0.max(0) as usize, r.1.max(0) as usize, (r.2.max(0) as usize).min(self.w), (r.3.max(0) as usize).min(self.h));
            let (s, (pw, ph)) = (self.scale, self.screen);
            let r = (s.px(r.0).min(pw), s.px(r.1).min(ph), s.px(r.2).min(pw), s.px(r.3).min(ph));
            Png::new(r.2.saturating_sub(r.0), r.3.saturating_sub(r.1), copied(&pick.px, pw, r)?, false)
        });
        self.pick_over();
        self.shot_out(png);
        Redraw::Full
    }

    /// What the area takes on the screen, with its edge and the line of text.
    fn pick_damage(&self) -> Rect {
        let p = self.pick_panel();
        let Some((x0, y0, x1, y1)) = self.shots.pick.as_ref().and_then(|p| p.area) else { return p };
        let (x0, y0, x1, y1) = (x0 as f32 - 2.0, y0 as f32 - 2.0, x1 as f32 + 2.0, y1 as f32 + 2.0);
        let (l, t) = (p.x.min(x0), p.y.min(y0));
        Rect::new(l, t, (p.x + p.w).max(x1) - l, (p.y + p.h).max(y1) - t)
    }

    fn pick_text(&self) -> String {
        match self.shots.pick.as_ref().and_then(|p| Some((p.area?, p.from.is_some()))) {
            // Letting go takes it.
            Some((r, true)) => format!("{} \u{d7} {}", r.2 - r.0, r.3 - r.1),
            Some((r, _)) => format!("{} \u{d7} {}  \u{b7}  {}", r.2 - r.0, r.3 - r.1, tr("Enter takes it, Escape gives up.")),
            None => String::from(tr("Drag over the area, or choose it with the arrow keys. Escape gives up.")),
        }
    }

    /// The still picture, darker but for the area.
    pub(super) fn draw_pick(&mut self) {
        let Some(pick) = &self.shots.pick else { return };
        let ((w, h), cw, s) = (self.screen, self.comp.back.pw, self.scale);
        let area = pick.area.map(|(x0, y0, x1, y1)| (s.after(x0), s.after(y0), s.after(x1), s.after(y1)));
        for (y, row) in pick.px.chunks_exact(w).enumerate().take(h) {
            let to = &mut self.comp.back.px[y * cw..y * cw + w];
            for (d, s) in to.iter_mut().zip(row) { *d = (s >> 1 & 0x7F_7F7F) + (s >> 3 & 0x1F_1F1F); }
            if let Some((x0, _, x1, _)) = area.filter(|r| r.1 <= y as i32 && (y as i32) < r.3) {
                let (a, b) = ((x0.max(0) as usize).min(w), (x1.max(0) as usize).min(w));
                to[a..b].copy_from_slice(&row[a..b]);
            }
        }
        if let Some((x0, y0, x1, y1)) = pick.area {
            // Around it, so that what is in it is all of it. Light and dark: one of them shows on anything.
            for (d, c) in [(1, WHITE), (2, BLACK)] {
                let (x, y, w, h) = (x0 - d, y0 - d, x1 - x0 + 2 * d, y1 - y0 + 2 * d);
                let cv = &mut self.comp.back;
                for r in [(x, y, w, 1), (x, y + h - 1, w, 1), (x, y, 1, h), (x + w - 1, y, 1, h)] { cv.fill_rect(r.0, r.1, r.2, r.3, c, 0.9); }
            }
        }
        let (r, text) = (self.pick_panel(), self.pick_text());
        let text = self.fonts.fit(Face::Semibold, 13.0, &text, r.w - 16.0, "\u{2026}");
        self.comp.back.fill_rrect(r.x, r.y, r.w, r.h, 10.0, BLACK, 0.88);
        self.fonts.draw_centered(&mut self.comp.back, Face::Semibold, 13.0, r.x + r.w * 0.5, r.y + 25.0, &text, WHITE, 1.0);
    }

    /// For the screen reader: what the keys do, and after each step where the area is and how large.
    pub(super) fn pick_nodes(&self) -> Vec<crate::a11y::Node> {
        use crate::a11y::{Live, Node, Role};
        let Some(pick) = &self.shots.pick else { return Vec::new() };
        let r = self.pick_panel();
        let mut v = vec![Node::new(Role::Status, tr("Drag over the area, or choose it with the arrow keys. Escape gives up."), r).live(Live::Said)];
        if let Some(a) = pick.area.filter(|_| pick.from.is_none()) {
            v.push(Node::new(Role::Status, format!("{}, {}, {} \u{d7} {}", a.0, a.1, a.2 - a.0, a.3 - a.1), r).live(Live::Said));
        }
        v
    }
}

/// The part `r` (x0, y0, x1, y1) of a picture `w` wide. None: there is no memory for it.
fn copied(px: &[u32], w: usize, r: (usize, usize, usize, usize)) -> Option<Vec<u32>> {
    let (x0, y0, x1, y1) = r;
    let mut v = Vec::new();
    v.try_reserve_exact((x1.checked_sub(x0)?) * (y1.checked_sub(y0)?)).ok()?;
    for y in y0..y1 { v.extend_from_slice(px.get(y * w + x0..y * w + x1)?); }
    Some(v)
}

/// The area `r` after a key, within `b`: moved, or with `sizes` its lower right corner. Home, End and the page keys take
/// it to an edge.
fn moved(r: Area, k: Key, sizes: bool, b: (i32, i32)) -> Area {
    let (x0, y0, x1, y1) = r;
    let far = b.0.max(b.1);
    let (dx, dy) = match k {
        Key::Left => (-STEP, 0), Key::Right => (STEP, 0), Key::Up => (0, -STEP), Key::Down => (0, STEP),
        Key::Home => (-far, 0), Key::End => (far, 0), Key::PageUp => (0, -far), _ => (0, far),
    };
    if sizes { return (x0, y0, (x1 + dx).clamp((x0 + STEP).min(b.0), b.0), (y1 + dy).clamp((y0 + STEP).min(b.1), b.1)); }
    let (dx, dy) = (dx.clamp(-x0, b.0 - x1), dy.clamp(-y0, b.1 - y1));
    (x0 + dx, y0 + dy, x1 + dx, y1 + dy)
}
