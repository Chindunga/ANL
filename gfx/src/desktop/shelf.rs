//! The shelf: what a person keeps on it, whatever else is open, and the public folder. And the programs the desktop has met:
//! what each is called, and the icon it brings (`Provider::app_face`).
use super::*;
use crate::menubar::{Cmd, Item, Menu};
use crate::chrome::{ShelfLook, ShelfPlace, SHELF_FIRST, SHELF_MID, SHELF_MOST};
use crate::icons::{AppIcon, Sign};

/// Items a person can keep on the shelf.
pub(super) const KEPT_MOST: usize = 20;
/// Programs the desktop remembers. Beyond that they are shown as any program.
const FACES: usize = 200;
/// What a program is kept by, before its name.
const APP: &str = "app/";

/// A program, as it is shown.
pub(super) struct Face {
    pub name: String,
    pub title: String,
    pub sign: Sign,
    /// How the files are called that it opens (its manifest's `opens`).
    pub opens: Vec<String>,
    /// It is not installed any more, or not for who is here now.
    gone: bool,
}

pub(super) struct Shelf {
    /// What stays on it, in order.
    pub kept: Vec<ShelfItem>,
    pub faces: Vec<Face>,
    /// The button is down on one of its icons.
    pub held: Option<shelfdrag::Held>,
    /// What would take the files that are held over it.
    pub lit: Option<ShelfItem>,
    /// The open app that what is held rests on, and when its window comes.
    pub rests: Option<(ShelfItem, u64)>,
    /// Programs (`faces`) that were started and have no window yet, and when that was.
    pub starting: Vec<(u8, u64)>,
    pub slide: shelfslide::Slide,
}
impl Default for Shelf {
    fn default() -> Self { Self { kept: SHELF_FIRST.to_vec(), faces: Vec::new(), held: None, lit: None, rests: None, starting: Vec::new(), slide: Default::default() } }
}

/// What the shelf looks like: where everything is and how it is drawn, the item whose name shows over it, with whether the
/// keyboard is there, and what is still seen of icons that have gone.
#[derive(Clone, PartialEq)]
pub(super) struct Drawn { pub place: ShelfPlace, pub look: [ShelfLook; SHELF_MOST], name: Option<(f32, bool, String)>, pub gone: Vec<(ShelfItem, f32, f32, f32)> }
impl Drawn {
    /// `signs` as [`Desktop::shelf_signs`] has them, and the icons of what is gone; `w`: how wide the screen is.
    pub(super) fn draw(&self, cv: &mut Canvas, f: &mut Fonts, signs: &(Vec<(Sign, ShelfLook)>, Vec<Sign>), accent: Color, w: f32) {
        chrome::shelf(cv, f, &self.place, &signs.0, accent);
        for (&(_, x, y, side), sign) in self.gone.iter().zip(&signs.1) { if side >= 1.0 { sign.draw(cv, x, y, side); } }
        let Some((x, keys, name)) = &self.name else { return };
        let (y, face) = (self.place.y, crate::text::Face::Semibold);
        if *keys {
            let side = self.place.icon + 8.0;
            Desktop::focus_outline(cv, Rect::new(x - side / 2.0, y + SHELF_MID - side / 2.0, side, side), 10.0);
        }
        let name = f.fit(face, 15.0, name, 320.0, "\u{2026}");
        let wide = f.measure(face, 15.0, &name, 0.0) + 20.0;
        // (One at the end of a full shelf keeps it on the screen.)
        let x = x.clamp(wide * 0.5 + 4.0, (w - wide * 0.5 - 4.0).max(wide * 0.5 + 4.0));
        cv.fill_rrect(x - wide * 0.5, y - 31.0, wide, 26.0, 6.0, BLACK, if *keys { 1.0 } else { 0.72 });
        f.draw_centered(cv, face, 15.0, x, y - 13.0, &name, WHITE, 1.0);
    }
}
/// What a person has kept who never chose ([`SHELF_FIRST`]).
pub(super) const FIRST: &str = "files terminal find settings notes";

/// What can be done with an item of the shelf, from its menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do { /** Its window, or another one. */ Open, /** Keep it there, or not. */ Keep, Left, Right, /** All its windows. */ Close }

/// A list as it is kept: the words of [`ShelfItem::OWN`] and `app/<name>`, each once.
pub fn known(value: &str) -> bool {
    let words: Vec<&str> = value.split(' ').collect();
    value == "-" || words.len() <= KEPT_MOST && words.iter().enumerate().all(|(i, w)| !words[..i].contains(w)
        && (w.strip_prefix(APP).is_some_and(apppkg::valid_name) || ShelfItem::OWN.iter().any(|o| o.1 == *w && o.0 != ShelfItem::Public)))
}

impl Desktop {
    // ------------------------------------------------------------ programs

    /// The number of the program `name`, asked for anew: it may have been renewed since. None: nobody knows it.
    pub fn meet(&mut self, name: &str, p: &mut dyn Provider) -> Option<u8> {
        if name.is_empty() { return None; }
        let face = p.app_face(name);
        // (It may go by its title: the programs of the system stand in the Applications folder like that.)
        let key = face.as_ref().map_or(name, |f| f.name.as_str());
        let k = self.shelf.faces.iter().position(|f| f.name == key);
        let Some(face) = face else {
            if let Some(f) = k.and_then(|k| self.shelf.faces.get_mut(k)).filter(|f| !f.gone) { f.gone = true; self.dirty_shelf(); }
            return None;
        };
        let new = Face { sign: Sign::of(&face.icon, AppIcon::Program), title: clean_title(if face.title.is_empty() { &face.name } else { &face.title }), name: face.name, opens: face.opens, gone: false };
        match k {
            Some(k) => {
                let f = &mut self.shelf.faces[k];
                f.opens.clone_from(&new.opens);
                if (&f.title, &f.sign, f.gone) != (&new.title, &new.sign, false) {
                    *f = new;
                    // Its windows have the icon, too.
                    let its: Vec<u8> = self.clients.iter().filter(|c| c.prog == self.shelf.faces[k].name).map(|c| c.slot).collect();
                    for slot in its { self.mark(App::Client(slot)); }
                    self.dirty_shelf();
                    // (So has a question it asks.)
                    if self.prompt.is_some() || self.elevate.is_some() { self.dirty_all(); }
                }
                Some(k as u8)
            }
            None if self.shelf.faces.len() < FACES => {
                self.shelf.faces.push(new);
                if self.prompt.is_some() || self.elevate.is_some() { self.dirty_all(); }
                Some(self.shelf.faces.len() as u8 - 1)
            }
            None => None,
        }
    }
    /// Programs were installed, renewed or removed.
    pub(super) fn meet_all(&mut self, p: &mut dyn Provider) {
        for name in self.shelf.faces.iter().map(|f| f.name.clone()).collect::<Vec<_>>() { self.meet(&name, p); }
    }
    fn face_of(&self, prog: &str) -> Option<(u8, &Face)> { self.shelf.faces.iter().position(|f| f.name == prog && !prog.is_empty()).map(|k| (k as u8, &self.shelf.faces[k])) }

    /// The icon of a window.
    pub(super) fn sign_of(&self, a: App) -> Sign {
        let App::Client(slot) = a else { return Sign::Own(a.icon()) };
        self.clients.iter().find(|c| c.slot == slot).and_then(|c| self.face_of(&c.prog)).map_or(Sign::Own(AppIcon::Program), |f| f.1.sign.clone())
    }
    /// The icon of a program that is asking for something, by its name or what it is called.
    pub(super) fn sign_for(&self, app: &str) -> Sign {
        self.shelf.faces.iter().find(|f| f.name == app || f.title == app).map_or(Sign::Own(AppIcon::Program), |f| f.sign.clone())
    }
    /// What Find shows for its hits.
    pub(super) fn hit_signs(&mut self, p: &mut dyn Provider) {
        let names: Vec<String> = self.hits.iter().map(|h| if h.kind == Kind::App { h.name.clone() } else { String::new() }).collect();
        self.hit_signs = names.iter().map(|n| {
            if let Some(own) = AppIcon::builtin(n).or_else(|| AppIcon::launcher(n)) { return Sign::Own(own); }
            self.meet(n, p).map_or(Sign::Own(AppIcon::Program), |k| self.shelf.faces[k as usize].sign.clone())
        }).collect();
    }

    // ------------------------------------------------------------ what is on it

    /// Where a window's app stands on the shelf.
    pub(super) fn item_of(&self, a: App) -> ShelfItem {
        match a {
            App::Files => ShelfItem::Files, App::Terminal => ShelfItem::Terminal, App::Settings => ShelfItem::Settings, App::Notes => ShelfItem::Notes,
            App::Player => ShelfItem::Player, App::TaskManager => ShelfItem::TaskManager, App::Software => ShelfItem::Software,
            App::Client(slot) => self.clients.iter().find(|c| c.slot == slot).and_then(|c| self.face_of(&c.prog)).map_or(ShelfItem::Window(slot), |f| ShelfItem::Program(f.0)),
        }
    }
    /// Its windows, in an order that stays: the desktop's own, or a program's in the order they were opened.
    pub(super) fn windows_of(&self, it: ShelfItem) -> Vec<App> {
        App::ALL.into_iter().filter(|&a| self.idx(a).is_some()).chain(self.clients.iter().map(|c| App::Client(c.slot))).filter(|&a| self.item_of(a) == it).collect()
    }
    /// Count live windows by app identity, including minimized and other-desktop windows.
    /// A bare, unidentified surface is deliberately not grouped by its mutable title.
    fn window_count(&self, it: ShelfItem) -> usize {
        match it {
            ShelfItem::Find => usize::from(self.find_open),
            ShelfItem::Public => usize::from(self.idx(App::Files).is_some() && self.files.path.starts_with(PUBLIC)),
            it => self.wins.iter().filter(|w| self.item_of(w.app) == it).count(),
        }
    }
    fn is_open(&self, it: ShelfItem) -> bool { self.window_count(it) != 0 }
    pub(super) fn shelf_place(&self) -> ShelfPlace {
        let (mut all, mut n) = ([ShelfItem::Public; SHELF_MOST], 0);
        let mut add = |it: ShelfItem| if n < SHELF_MOST - 1 && !all[..n].contains(&it) { all[n] = it; n += 1; };
        for &it in &self.shelf.kept {
            // (One that was removed goes with its last window.)
            if matches!(it, ShelfItem::Program(k) if self.shelf.faces.get(k as usize).is_none_or(|f| f.gone)) && !self.is_open(it) { continue; }
            add(it);
        }
        for a in App::ALL.into_iter().filter(|&a| self.idx(a).is_some()) { add(self.item_of(a)); }
        for c in &self.clients { add(self.item_of(App::Client(c.slot))); }
        for s in &self.shelf.starting { add(ShelfItem::Program(s.0)); }
        // (The rest of `all` is the public folder.)
        chrome::shelf_layout(&all[..n + 1], self.w as f32, self.h as f32)
    }
    pub(super) fn shelf_now(&self) -> Drawn {
        let to = self.shelf_place();
        let (place, off, gone) = self.shelf_seen(&to);
        let mut look = [ShelfLook::default(); SHELF_MOST];
        let held = self.shelf.held.as_ref().map(|h| (h.it, h.moved));
        for ((o, off), &(it, _)) in look.iter_mut().zip(off).zip(to.items()) {
            *o = ShelfLook { instances: self.window_count(it), light: self.shelf_light(it), pressed: held == Some((it, false)), away: held == Some((it, true)), lit: self.shelf.lit == Some(it),
                dx: off.dx, dy: off.dy, less: 1.0 - off.size };
        }
        // (Under a pointer that rests there may be another one by now than when it came.)
        let over = self.shelf_over.and_then(|_| place.at(self.over_at().0)).or(self.shelf.lit).map(|i| (i, false));
        let name = self.shelf_focus.map(|i| (i, true)).or(over).and_then(|(it, keys)| {
            let k = to.items().iter().position(|i| i.0 == it)?;
            // Keep hit testing and the running indicators anchored to their slots.
            // Do not magnify dragged icons or interfere with a reorder animation.
            if self.fx.animations && self.fx.windows != Some(false) && !self.access.reduce_motion
                && self.zoom <= 1 && held.is_none()
                && self.shelf.lit.is_none() && look[k].less == 0.0 && look[k].dx == 0.0 {
                look[k].less = -0.14;
                look[k].dy -= place.icon * 0.09;
            }
            Some((to.items()[k].1 + off[k].dx, keys, self.shelf_name(it)))
        });
        Drawn { place, look, name, gone }
    }
    /// Whether a name shows over it: of what the keyboard is on, or else the pointer.
    pub(super) fn shelf_named(&self) -> bool { self.shelf_focus.is_some() || self.shelf_over.is_some() }
    /// The pointer moved, with nothing held.
    pub(super) fn shelf_hover(&mut self) -> Redraw {
        let (x, y) = self.over_at();
        // (Far from it, where it mostly is, there is nothing to work out.)
        let over = if y < chrome::shelf_top(self.h as f32) { None } else {
            let place = self.shelf_place();
            place.at(x).filter(|_| place.contains(x, y))
        };
        if over == self.shelf_over { return Redraw::Cursor; }
        self.shelf_over = over;
        self.dirty_shelf();
        Redraw::Full
    }
    /// What it is called.
    pub(super) fn shelf_name(&self, it: ShelfItem) -> String {
        match it {
            // (The names of the system's own programs are words of the desktop.)
            ShelfItem::Program(k) => self.shelf.faces.get(k as usize).map(|f| String::from(crate::theme::said(&f.title))).unwrap_or_default(),
            ShelfItem::Window(slot) => self.window_title(App::Client(slot)),
            it => String::from(it.own().map_or("", |o| crate::theme::tr(o.2))),
        }
    }
    /// The word it is kept by, also for the log.
    pub(super) fn shelf_word(&self, it: ShelfItem) -> String {
        match it {
            ShelfItem::Program(k) => self.shelf.faces.get(k as usize).map(|f| format!("{APP}{}", f.name)).unwrap_or_default(),
            ShelfItem::Window(_) => String::from("(a window)"),
            it => String::from(it.own().map_or("", |o| o.1)),
        }
    }
    fn shelf_item(&mut self, word: &str, p: &mut dyn Provider) -> Option<ShelfItem> {
        match word.strip_prefix(APP) {
            Some(name) => self.meet(name, p).map(ShelfItem::Program),
            None => ShelfItem::OWN.iter().find(|o| o.1 == word && o.0 != ShelfItem::Public).map(|o| o.0),
        }
    }

    // ------------------------------------------------------------ keeping

    pub(super) fn shelf_kept(&self) -> String {
        if self.shelf.kept.is_empty() { return String::from("-"); }
        self.shelf.kept.iter().map(|&it| self.shelf_word(it)).collect::<Vec<_>>().join(" ")
    }
    /// What the person kept (`known`; empty: what everybody starts with). What is not installed any more is left out.
    pub(super) fn shelf_set(&mut self, value: &str, p: &mut dyn Provider) {
        self.shelf_gives_up();
        // (It is another shelf: nothing glides from the one to the other.)
        self.shelf.slide = Default::default();
        self.shelf.kept = match value {
            "" => SHELF_FIRST.to_vec(),
            "-" => Vec::new(),
            v => v.split(' ').filter_map(|w| self.shelf_item(w, p)).collect(),
        };
        self.dirty_shelf();
    }
    /// The programs that somebody else had are theirs.
    pub(super) fn shelf_forget(&mut self) {
        self.shelf.held = None;
        self.shelf.starting.clear();
        self.shelf.kept = SHELF_FIRST.to_vec();
    }

    pub(super) fn shelf_do(&mut self, it: ShelfItem, what: Do, p: &mut dyn Provider) {
        let at = self.shelf.kept.iter().position(|k| *k == it);
        match what {
            Do::Open => {
                if self.shelf_focus.is_some() { self.set_shelf_focus(None); }
                // One more window of a program that runs already.
                match it { ShelfItem::Program(_) if self.is_open(it) => { self.shelf_start(it, p); } it => self.shelf_click(it, p) }
                return;
            }
            Do::Close => { for a in self.windows_of(it) { self.close(a); } return; }
            Do::Keep => match at {
                Some(k) => { self.shelf.kept.remove(k); }
                None if self.shelf.kept.len() < KEPT_MOST => self.shelf.kept.push(it),
                None => return,
            },
            Do::Left | Do::Right => {
                // (The first is on the right in a language read from there.)
                let to = at.and_then(|k| if (what == Do::Left) != self.locale.rtl { k.checked_sub(1) } else { Some(k + 1).filter(|&n| n < self.shelf.kept.len()) });
                let (Some(k), Some(n)) = (at, to) else { return };
                self.shelf.kept.swap(k, n);
            }
        }
        self.shelf_store(p);
    }
    /// What is kept now is remembered.
    pub(super) fn shelf_store(&mut self, p: &mut dyn Provider) {
        self.dirty_shelf();
        let kept = self.shelf_kept();
        self.trace.push(format!("shelf: keeps {}", kept));
        self.keep("shelf", &kept, p);
    }
    /// Whether it can move to that side.
    fn shelf_moves(&self, it: ShelfItem, left: bool) -> bool {
        let n = self.shelf.kept.len();
        self.shelf.kept.iter().position(|k| *k == it).is_some_and(|k| if left != self.locale.rtl { k > 0 } else { k + 1 < n })
    }

    // ------------------------------------------------------------ at work

    fn shelf_start(&mut self, it: ShelfItem, p: &mut dyn Provider) {
        let ShelfItem::Program(k) = it else { return };
        let Some(name) = self.shelf.faces.get(k as usize).map(|f| f.name.clone()) else { return };
        if !self.start_app(&name, "", p) { self.meet(&name, p); }
    }

    /// An item was clicked, or chosen with the keyboard: it comes to the front, or starts. Where it is in front already, its next window does.
    pub(super) fn shelf_click(&mut self, it: ShelfItem, p: &mut dyn Provider) {
        self.trace.push(format!("shelf: {}", it.own().map_or_else(|| self.shelf_word(it), |_| format!("{:?}", it))));
        match it {
            ShelfItem::Files => self.ensure_open(App::Files, p),
            ShelfItem::Terminal => self.ensure_open(App::Terminal, p),
            ShelfItem::Find => { let o = !self.find_open; self.set_find(o, p); }
            ShelfItem::Settings => self.ensure_open(App::Settings, p),
            ShelfItem::Notes => {
                if self.notes.path.is_empty() { let path = Self::join(&self.home, "notes.md"); self.open_file(&path, p); }
                else { self.ensure_open(App::Notes, p); }
            }
            ShelfItem::Player => self.ensure_open(App::Player, p),
            ShelfItem::TaskManager => self.ensure_open(App::TaskManager, p),
            ShelfItem::Software => self.ensure_open(App::Software, p),
            ShelfItem::Public => { self.navigate(PUBLIC, p); self.ensure_open(App::Files, p); }
            ShelfItem::Program(_) | ShelfItem::Window(_) => {
                let its = self.windows_of(it);
                let front = self.focused().and_then(|f| its.iter().position(|&a| a == f));
                let next = match front {
                    Some(k) => its.get((k + 1) % its.len()).copied(),
                    // The one that was used last; one that was put away only if there is no other.
                    None => self.wins.iter().rev().filter(|w| its.contains(&w.app)).min_by_key(|w| w.min).map(|w| w.app),
                };
                match next { Some(a) => self.ensure_open(a, p), None => self.shelf_start(it, p) }
            }
        }
    }

    /// What the menu of an item has.
    pub(super) fn shelf_items(&self, it: ShelfItem) -> Vec<Item> {
        let mut v = Vec::new();
        let its = if it == ShelfItem::Public { Vec::new() } else { self.windows_of(it) };
        for &a in &its {
            let mut i = Item::new("(a window)", Cmd::Window(a)).tick(self.focused() == Some(a));
            i.text = self.window_title(a);
            if let Some(there) = self.idx(a).and_then(|i| self.elsewhere(&self.wins[i])) { i.keys = there.into(); }
            v.push(i);
        }
        let act = |name: &'static str, what: Do| Item::new(name, Cmd::Shelf(it, what));
        let program = matches!(it, ShelfItem::Program(_));
        if its.is_empty() { v.push(act("Open", Do::Open)); } else if program { v.push(act("New Window", Do::Open).part()); }
        if !matches!(it, ShelfItem::Public | ShelfItem::Window(_)) {
            let kept = self.shelf.kept.contains(&it);
            v.push(act("Keep on the Shelf", Do::Keep).tick(kept).on(kept || self.shelf.kept.len() < KEPT_MOST).part());
            if kept {
                v.push(act("Move Left", Do::Left).on(self.shelf_moves(it, true)));
                v.push(act("Move Right", Do::Right).on(self.shelf_moves(it, false)));
            }
        }
        match its.len() { 0 => {} 1 => v.push(act("Close Window", Do::Close).part()), _ => v.push(act("Close All Windows", Do::Close).part()) }
        v
    }

    // ------------------------------------------------------------ keyboard

    pub(super) fn set_shelf_focus(&mut self, it: Option<ShelfItem>) {
        self.shelf_focus = it;
        self.dirty_all();
        let said = it.map_or(String::from("cleared"), |it| it.own().map_or_else(|| self.shelf_word(it), |o| String::from(o.2)));
        self.trace.push(format!("keyboard: shelf focus {}", said));
    }
    /// A key while the keyboard is on the shelf.
    pub(super) fn shelf_key(&mut self, on: ShelfItem, k: Key, p: &mut dyn Provider) -> Redraw {
        let place = self.shelf_place();
        let (all, len) = (place.items(), place.items().len());
        // (What it was on may have gone by now.)
        let at = all.iter().position(|i| i.0 == on).unwrap_or(0);
        let next = match self.over_key(k) {
            Key::Left | Key::BackTab => Some((at + len - 1) % len),
            Key::Right | Key::Tab => Some((at + 1) % len),
            Key::Home => Some(0),
            Key::End => Some(len - 1),
            Key::Escape => None,
            Key::Enter | Key::Char(' ') => {
                self.set_shelf_focus(None);
                self.shelf_click(all[at].0, p);
                self.keyboard_window = !self.find_open;
                return Redraw::Full;
            }
            _ => return Redraw::None,
        };
        self.set_shelf_focus(next.map(|i| all[i].0));
        Redraw::Full
    }
    /// Where the menu of an item comes out: over its icon.
    pub(super) fn shelf_corner(&self, it: ShelfItem) -> (f32, f32) {
        let place = self.shelf_place();
        let x = place.middle_of(it).unwrap_or(self.w as f32 * 0.5) - place.icon * 0.5;
        (if self.locale.rtl { self.w as f32 - x } else { x }, place.y - 4.0)
    }
    pub(super) fn shelf_menu(&mut self, it: ShelfItem, keyboard: bool) -> Redraw {
        let (at, name) = (self.shelf_corner(it), self.shelf_name(it));
        let items = self.shelf_items(it);
        self.shelf_over = None;
        self.dirty_shelf();
        let room = Rect::new(8.0, BAR_H + 4.0, self.w as f32 - 16.0, at.1 - BAR_H - 4.0);
        let front = self.focused();
        let m = Menu::here(&mut self.fonts, name, at, items, front, 0, room, self.locale.rtl);
        self.show_menu(m, "of the shelf", keyboard);
        Redraw::Full
    }

    /// For the screen reader. `r`: where the shelf is.
    pub(super) fn shelf_node(&self, r: Rect) -> crate::a11y::Node {
        use crate::a11y::{Node, Role, FOCUSED, OWN_NAME};
        let now = self.shelf_now();
        let (all, side) = (now.place.items(), now.place.icon);
        all.iter().enumerate().fold(Node::new(Role::Toolbar, crate::theme::tr("Shelf"), r), |shelf, (i, &(it, x))| {
            let b = Rect::new(x - side * 0.5, r.y + SHELF_MID - side * 0.5, side, side);
            let states = if self.shelf_focus == Some(it) { FOCUSED } else { 0 } | if matches!(it, ShelfItem::Window(_)) { OWN_NAME } else { 0 };
            let count = now.look[i].instances;
            let value = if count > 1 { format!("{}: {}", crate::theme::tr("running"), count) }
                else if count == 1 { String::from(crate::theme::tr("running")) }
                else if now.look[i].light > 0 { String::from(crate::theme::tr("starting")) }
                else { String::new() };
            shelf.child(Node::new(Role::Button, self.shelf_name(it), b).pos(i, all.len()).states(states).value(value))
        })
    }
}
