//! A quick look at a file, with the space bar in Files: a picture, the beginning of a text, or what the file or folder is.
//! The arrow keys go on to the next one, and the look follows; nothing is opened by it. What a file is called and what is in it
//! is never logged.

use super::*;
use crate::a11y::{Node, Role, FOCUSED, OWN_NAME, OWN_VALUE};
use crate::filelist;
use crate::icons::{AppIcon, FileIcon};
use crate::provider::{Glance, Item};
use crate::text::Face;
use crate::theme::told;

/// So long the keyboard rests on a picture before it is read, once the look is open.
const REST_MS: u64 = 120;
const HEAD: f32 = 52.0;
const FOOT: f32 = 58.0;
const SHADOW: (f32, f32) = (14.0, 40.0);
/// Beside the words of a text, on both sides, and how high a line of a program is.
const MARGIN: f32 = 24.0;
const CODE_LINE: f32 = 18.0;

enum Body {
    /// What it is: its icon.
    Sign,
    /// The picture is on its way.
    Coming,
    Picture(Canvas, (u32, u32)),
    /// `lines`: as they are drawn in a room of `for_room` (its width, and how large the letters are).
    Text { text: String, lines: Vec<String>, for_room: (f32, f32) },
    /// Why there is nothing.
    Not(String),
}

pub(super) struct Look {
    path: String,
    item: Item,
    /// How much is in a folder; None: it cannot be opened, or is none.
    holds: Option<usize>,
    what: (FileIcon, &'static str),
    body: Body,
    /// The first line of the text that shows.
    top: usize,
    /// When it is to be read.
    ask: Option<u64>,
}

impl Look {
    /// The same file as it was.
    fn same(&self, o: &Look) -> bool { self.path == o.path && self.holds == o.holds && (self.item.size, self.item.changed, self.item.public) == (o.item.size, o.item.changed, o.item.public) }
    /// It has something that can be shown: the name says so.
    fn has_more(&self) -> bool {
        use FileIcon::*;
        !self.item.folder && (is_picture(&self.item.name) || matches!(self.what.0, Text | Code | Settings | Table | Document) && self.what.1 != "PDF")
    }
    /// Letters of one width, as programs and lists have them.
    fn is_code(&self) -> bool { matches!(self.what.0, FileIcon::Code | FileIcon::Settings | FileIcon::Table) || self.what.1 == "Log" }
    fn letters(&self) -> (Face, f32) { if self.is_code() { (Face::Mono, T_MONO) } else { (Face::Regular, 14.0) } }
    /// The line that is first when the last one shows, with letters of size `s`.
    fn last(&self, room: Rect, s: f32) -> usize {
        let Body::Text { lines, .. } = &self.body else { return 0 };
        if self.is_code() { lines.len().saturating_sub((((room.h - 20.0) / (CODE_LINE * s)) as usize).max(1)) } else { apps::last_first(lines, room.h - 28.0, s) }
    }
    /// What it is, how large, from when and who can read it.
    fn facts(&self, when: &str) -> Vec<String> {
        let mut v = vec![String::from(tr(self.what.1))];
        if let Body::Picture(_, (w, h)) = &self.body { if *w > 0 && *h > 0 { v.push(format!("{} \u{d7} {}", w, h)); } }
        if !self.item.folder { v.push(apps::size_text(self.item.size)); }
        if when != "\u{2013}" { v.push(String::from(when)); }
        v.push(String::from(tr(if self.item.system { apps::ACCESS[0] } else if self.item.public { apps::ACCESS[1] } else { apps::ACCESS[2] }.0)));
        v
    }
    /// Under its icon.
    fn said(&self) -> String {
        match (&self.body, self.holds) {
            (Body::Not(why), _) => { let t = told(why); let mut c = t.chars(); c.next().map_or(String::new(), |a| a.to_uppercase().chain(c).collect()) }
            (_, Some(0)) => told("Empty"),
            (_, Some(n)) => crate::theme::items(n as u64),
            _ if self.item.folder => String::from(tr("Private")),
            _ => String::from(tr(self.what.1)),
        }
    }
}

/// The panel on a screen of `w` x `h`.
pub(crate) fn place(w: f32, h: f32) -> Rect {
    let (pw, ph) = ((w - 40.0).clamp(200.0, 760.0), (h - BAR_H - 110.0).clamp(200.0, 560.0));
    Rect::new(((w - pw) * 0.5) as i32 as f32, (BAR_H + 4.0 + (h - BAR_H - 4.0 - ph) * 0.36) as i32 as f32, pw, ph)
}
fn extent(w: f32, h: f32) -> Rect { place(w, h).with_shadow(SHADOW.0, SHADOW.1) }
/// Where what is in the file shows.
fn room(p: Rect) -> Rect { Rect::new(p.x + 16.0, p.y + HEAD, p.w - 32.0, p.h - HEAD - FOOT) }
/// The buttons: Close, and Open.
fn close_at(p: Rect) -> Rect { Rect::new(p.x + p.w - 42.0, p.y + 13.0, 26.0, 26.0) }
fn open_at(p: Rect) -> Rect { Rect::new(p.x + p.w - 126.0, p.y + p.h - 46.0, 110.0, 34.0) }

impl Desktop {
    /// What was chosen last in Files, for a look.
    fn glance_new(&self) -> Option<Look> {
        let i = self.files.sel?;
        let item = self.files.items.get(i)?.clone();
        let programs = self.files.path == "/bin";
        let app = item.name.ends_with(".app");
        let what = (FileIcon::for_name(&item.name, programs).0, filelist::kind(&item.name, item.folder && !app, programs));
        let holds = self.files.sub.get(i).copied().flatten().filter(|_| item.folder && !app);
        Some(Look { path: Self::join(&self.files.path, &item.name), item, holds, what, body: Body::Sign, top: 0, ask: None })
    }
    pub(super) fn glance_on(&self) -> Option<Region> { self.glance.as_ref().map(|_| self.on_screen(extent(self.w as f32, self.h as f32))) }
    fn glance_changed(&mut self) { self.present_rect(extent(self.w as f32, self.h as f32)); }

    /// Opens the look at what is chosen in Files, or takes it away.
    pub(super) fn glance_turn(&mut self, p: &mut dyn Provider) -> Redraw {
        if self.glance.is_some() { self.glance_close(p); return Redraw::Full; }
        if self.focused() != Some(App::Files) { return Redraw::None; }
        let Some(g) = self.glance_new() else { return Redraw::None };
        self.trace.push(format!("files: a quick look at {}", if g.item.folder { "a folder" } else if is_picture(&g.item.name) { "a picture" } else { "a file" }));
        self.glance = Some(g);
        self.glance_read(p);
        self.glance_changed();
        Redraw::Full
    }
    /// It goes, and with it what was still being read.
    pub(super) fn glance_close(&mut self, p: &mut dyn Provider) {
        let Some(g) = self.glance.take() else { return };
        if matches!(g.body, Body::Coming) { let _ = p.glance("", 0, 0); }
        self.trace.push(String::from("files: the quick look is closed"));
        self.glance_changed();
    }

    /// Has the file read for it.
    fn glance_read(&mut self, p: &mut dyn Provider) {
        let r = room(place(self.w as f32, self.h as f32));
        let (w, h) = (self.scale.px(r.w as usize) as u32, self.scale.px(r.h as usize) as u32);
        let Some(g) = self.glance.as_mut() else { return };
        g.ask = None;
        if !g.has_more() { return; }
        g.body = match p.glance(&g.path, w, h) {
            Ok(Glance::Picture) => Body::Coming,
            // (A tab is as wide as four letters.)
            Ok(Glance::Text(t)) if !t.trim().is_empty() => Body::Text { text: t.replace('\r', "").replace('\t', "    "), lines: Vec::new(), for_room: (0.0, 0.0) },
            Ok(_) => Body::Sign,
            Err(e) => Body::Not(e),
        };
        self.glance_flow();
    }
    /// Breaks its text into lines for the room there is.
    fn glance_flow(&mut self) {
        let r = room(place(self.w as f32, self.h as f32));
        let now = (r.w, self.fonts.reading(|f| f.scale));
        let Some(g) = self.glance.as_mut() else { return };
        let (face, size) = g.letters();
        if let Body::Text { text, lines, for_room } = &mut g.body {
            if *for_room == now { return; }
            (*lines, *for_room) = (self.fonts.reading(|f| f.wrap(face, size, text, r.w - 2.0 * MARGIN - 8.0)), now);
        }
        g.top = g.top.min(g.last(r, now.1));
    }

    /// The picture that was asked for, `w` x `h` pixels of one that is `of` in its file, or why there is none.
    pub fn glanced(&mut self, pic: Result<(&[u32], usize, usize), String>, of: (u32, u32)) -> Redraw {
        let scale = self.scale;
        let Some(g) = self.glance.as_mut().filter(|g| matches!(g.body, Body::Coming)) else { return Redraw::None };
        g.body = match pic {
            Ok((px, w, h)) if w > 0 && h > 0 && px.len() == w * h => {
                let mut cv = Canvas::of_pixels(w, h, scale, 0);
                cv.px.copy_from_slice(px);
                self.trace.push(format!("files: the picture is there, {}x{}", w, h));
                Body::Picture(cv, of)
            }
            Ok(_) => Body::Not(String::from("it came incomplete")),
            Err(e) => Body::Not(e),
        };
        self.glance_changed();
        Redraw::Full
    }

    /// The look is at what is chosen now, as it is now. Says whether something of it changed.
    pub(super) fn glance_follow(&mut self, p: &mut dyn Provider) -> bool {
        let Some(g) = &self.glance else { return false };
        let new = if self.focused() == Some(App::Files) { self.glance_new() } else { None };
        let Some(mut new) = new else { self.glance_close(p); return true; };
        if new.same(g) {
            if g.ask.is_none_or(|at| self.now < at) { return false; }
            self.glance_read(p);
        } else {
            if matches!(g.body, Body::Coming) { let _ = p.glance("", 0, 0); }
            if new.path == g.path { new.top = g.top; }
            let later = is_picture(&new.item.name);
            if later { new.ask = Some(self.now + REST_MS); }
            self.glance = Some(new);
            if !later { self.glance_read(p); }
        }
        self.glance_changed();
        true
    }
    pub(super) fn glance_wake(&self) -> Option<u64> { self.glance.as_ref()?.ask }

    /// Every event while it shows. None: it is for what lies behind (then the look is gone).
    pub(super) fn glance_event(&mut self, ev: Event, p: &mut dyn Provider) -> Option<Redraw> {
        self.glance.as_ref()?;
        let panel = place(self.w as f32, self.h as f32);
        let size = self.fonts.reading(|f| f.scale);
        let page = |g: &Look| ((room(panel).h / (size * if g.is_code() { CODE_LINE } else { 22.0 })) as isize - 2).max(1);
        match ev {
            Event::Pointer { x, y } => { self.cursor = self.onto_outputs(x, y); return Some(Redraw::Cursor); }
            Event::Button(down) => {
                if down == self.button || !down { self.button = down; return Some(Redraw::None); }
                self.button = down;
                let (x, y) = self.over_at();
                if open_at(panel).contains(x, y) { return Some(self.glance_open(p)); }
                if panel.contains(x, y) && !close_at(panel).contains(x, y) { return Some(Redraw::None); }
                self.glance_close(p);
            }
            Event::Wheel(n) => return Some(self.glance_scroll(n.clamp(-100, 100) as isize * 3)),
            Event::Held(_) | Event::With { .. } | Event::Menu => return Some(Redraw::None),
            Event::Key(k) => match k {
                Key::Escape | Key::Char(' ') => self.glance_close(p),
                Key::Enter => return Some(self.glance_open(p)),
                Key::PageUp | Key::PageDown => { let by = self.glance.as_ref().map_or(0, page); return Some(self.glance_scroll(if k == Key::PageUp { -by } else { by })); }
                Key::Up | Key::Down | Key::Left | Key::Right | Key::Home | Key::End => { let r = self.key(k, p); return Some(if self.glance_follow(p) { Redraw::Full } else { r }); }
                _ => { self.glance_close(p); return None; }
            },
        }
        Some(Redraw::Full)
    }
    fn glance_open(&mut self, p: &mut dyn Provider) -> Redraw {
        self.glance_close(p);
        if let Some(i) = self.files.sel { self.open_item(i, p); }
        Redraw::Full
    }
    fn glance_scroll(&mut self, by: isize) -> Redraw {
        let r = room(place(self.w as f32, self.h as f32));
        let Some(g) = self.glance.as_mut() else { return Redraw::None };
        let to = g.top.saturating_add_signed(by).min(g.last(r, self.fonts.reading(|f| f.scale)));
        if to == g.top { return Redraw::None; }
        g.top = to;
        self.glance_changed();
        Redraw::Full
    }

    /// For the screen reader: what it is, and how a text begins.
    pub(super) fn glance_node(&self) -> Option<Node> {
        let g = self.glance.as_ref()?;
        let p = place(self.w as f32, self.h as f32);
        let mut about = g.facts(&self.files.when(g.item.changed)).join(", ");
        match &g.body {
            Body::Text { text, .. } => { about.push_str(". "); about.extend(text.chars().take(300).map(|c| if c == '\n' { ' ' } else { c })); }
            Body::Not(_) => { about.push_str(". "); about.push_str(&g.said()); }
            _ => if let Some(n) = g.holds { about.push_str(", "); about.push_str(&if n == 0 { told("Empty") } else { crate::theme::items(n as u64) }); },
        }
        let role = if matches!(g.body, Body::Picture(..)) { Role::Image } else { Role::Label };
        Some(Node::new(Role::Dialog, tr("Quick Look"), p)
            .child(Node::new(role, g.item.name.clone(), room(p)).value(about).states(FOCUSED | OWN_NAME | OWN_VALUE))
            .child(Node::new(Role::Button, tr("Close"), close_at(p)))
            .child(Node::new(Role::Button, tr("Open"), open_at(p))))
    }

    pub(super) fn draw_glance(&mut self) {
        self.glance_flow();
        let (p, pal) = (place(self.w as f32, self.h as f32), self.pal());
        let Some(g) = &self.glance else { return };
        let when = self.files.when(g.item.changed);
        let icon = AppIcon::launcher(&g.item.name).filter(|_| self.files.path.ends_with("/Applications"));
        let (cv, f) = (&mut self.comp.back, &mut self.fonts);
        cv.shadow(p.x, p.y + SHADOW.0, p.w, p.h, 18.0, SHADOW.1, BLACK, 0.5);
        cv.panel(p.x, p.y, p.w, p.h, 18.0, 0.97, 0.14);
        let name = f.fit(Face::Semibold, T_TITLE, &g.item.name, p.w - 88.0, "\u{2026}");
        f.draw(cv, Face::Semibold, T_TITLE, p.x + 22.0, p.y + 32.0, &name, ON_GLASS, 1.0, 0.0);
        let c = close_at(p);
        cv.raised(c.x, c.y, c.w, c.h, 13.0, 0.10);
        let (cx, cy) = (c.x + 13.0, c.y + 13.0);
        cv.line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, 1.7, ON_GLASS, 0.9);
        cv.line(cx - 4.0, cy + 4.0, cx + 4.0, cy - 4.0, 1.7, ON_GLASS, 0.9);
        let b = open_at(p);
        let ink = cv.accented(b.x, b.y, b.w, b.h, 10.0, self.accent, 0.38);
        f.draw_in(cv, Face::Semibold, T_BODY, (b.x, b.w), b.y + 22.0, tr("Open"), ink, 1.0);
        // (One by one: each is a text of its own, with its own direction.)
        let mut x = p.x + 22.0;
        for (i, t) in g.facts(&when).iter().enumerate() {
            if i > 0 { x += f.draw(cv, Face::Regular, T_SMALL, x, b.y + 21.0, "  \u{b7}  ", ON_GLASS_DIM, 1.0, 0.0); }
            let left = b.x - 16.0 - x;
            if left < 24.0 { break; }
            let t = f.fit(Face::Regular, T_SMALL, t, left, "\u{2026}");
            x += f.draw(cv, Face::Regular, T_SMALL, x, b.y + 21.0, &t, ON_GLASS_DIM, 1.0, 0.0);
        }
        let r = room(p);
        match &g.body {
            Body::Picture(pic, _) => cv.centred(pic, (r.x, r.y, r.w, r.h)),
            Body::Text { lines, .. } => {
                cv.card(r.x, r.y, r.w, r.h, 10.0, &pal);
                let was = cv.clip();
                cv.set_clip(Some((r.x as usize, r.y as usize + 1, (r.x + r.w) as usize, (r.y + r.h) as usize - 1)));
                f.reading(|f| {
                    let (s, shown) = (f.scale, lines.len());
                    let last = g.last(r, s);
                    if g.is_code() {
                        cv.upright(r.x, r.w, |cv, x| for (i, l) in lines.iter().skip(g.top).enumerate() {
                            let y = r.y + 10.0 + (14.0 + i as f32 * CODE_LINE) * s;
                            if y > r.y + r.h - 4.0 { break; }
                            f.draw(cv, Face::Mono, T_MONO, x + MARGIN, y, l, pal.ink2, 1.0, 0.0);
                        });
                    } else { apps::written(cv, f, lines, g.top, r, r.y + 28.0 * s, self.accent, &pal); }
                    apps::draw_handle(cv, apps::bar_handle(Rect::new(r.x + r.w - 12.0, r.y + 8.0, 6.0, r.h - 16.0), shown as f32, (shown - last) as f32, g.top as f32), pal.ink3);
                });
                cv.set_clip(Some(was));
            }
            _ => {
                let side = (r.h * 0.42).clamp(48.0, 128.0);
                let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.44);
                match (icon, g.item.name.ends_with(".app")) {
                    (Some(i), _) => icons::app(cv, i, cx, cy, side),
                    (_, true) => icons::file(cv, FileIcon::Program, cx, cy, side),
                    _ if g.item.folder => icons::folder_rich(cv, cx - side * 0.6, cy - side * 0.48, side * 1.2, side * 0.96, &g.item.name, self.accent, g.holds.unwrap_or(0)),
                    _ => icons::file(cv, g.what.0, cx, cy, side),
                }
                for (i, l) in f.wrap(Face::Regular, T_BODY, &g.said(), r.w - 60.0).iter().take(3).enumerate() {
                    f.draw_centered(cv, Face::Regular, T_BODY, cx, cy + side * 0.5 + 34.0 + i as f32 * 20.0, l, ON_GLASS, 1.0);
                }
            }
        }
    }
}
