//! What Files does with files: a new folder, another name, copying, moving and deleting. The provider does the work with
//! the person's rights; what takes longer goes on while the desktop does, and Files shows how far it is.
use super::*;
use crate::apps::{FilesWork, Turn};
use crate::filesheet::{self, Ask, Sheet, Stop};
use crate::provider::{FileDo, TRASH};
use crate::theme::tr;

/// How often Files asks how far it is.
const LOOK_MS: u64 = 300;

/// How long after it was read a folder that changed is read again, at the least.
const FRESH_MS: u64 = 400;

/// How many things that are done at once are done between two pictures.
const AT_ONCE: usize = 16;

/// What was copied or cut in Files, until it is put somewhere or something else is copied: paths, and whether each is a folder.
pub(super) struct Carried { items: Vec<(String, bool)>, cut: bool }

/// Something Files did that can be taken back: where each thing was, and where it is now.
pub(super) struct Did { what: FileDo, pairs: Vec<(String, String)> }
/// How many of them are remembered.
const DID_MAX: usize = 50;

/// The volume a path is on.
fn volume(p: &str) -> &str { p.strip_prefix("/media/").map_or("/", |r| r.split('/').next().unwrap_or(r)) }
fn last(path: &str) -> &str { path.rsplit('/').next().unwrap_or("") }
fn within(path: &str, folder: &str) -> bool { path == folder || path.strip_prefix(folder).is_some_and(|r| r.starts_with('/')) }

/// `name`, or if that is taken "name copy", "name copy 2"...: of a file the ending stays the ending.
fn free_name(name: &str, folder: bool, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) { return String::from(name); }
    let (stem, end) = match name.rfind('.') { Some(i) if i > 0 && !folder => name.split_at(i), _ => (name, "") };
    // A copy of a copy is the next one.
    let stem = match stem.rsplit_once(" copy") { Some((s, n)) if n.is_empty() || n.strip_prefix(' ').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) => s, _ => stem };
    (1u32..).map(|n| if n == 1 { format!("{stem} copy{end}") } else { format!("{stem} copy {n}{end}") }).find(|n| !taken(n)).unwrap_or_default()
}

/// How it is called: while it goes on, in the log, when it failed, and when it is done.
fn words(what: FileDo) -> (&'static str, &'static str, &'static str, &'static str) {
    match what {
        FileDo::Copy | FileDo::Folder => ("Copying", "copy", "Not copied", "Copied"),
        FileDo::Move => ("Moving", "move", "Not moved", "Moved"),
        FileDo::Remove => ("Deleting", "delete", "Not deleted", "Deleted"),
        FileDo::Trash => ("Deleting", "trash", "Not deleted", "In the Trash"),
        FileDo::PutBack => ("Putting back", "put back", "Not put back", "Put back"),
    }
}

impl Desktop {
    /// The names of what is chosen in Files, and which are folders.
    fn files_chosen(&self) -> Vec<(String, bool)> { self.files.chosen().into_iter().map(|i| &self.files.items[i]).map(|i| (i.name.clone(), i.folder)).collect() }
    /// Names are compared without regard to case: some volumes know no difference.
    fn file_taken(&self, name: &str) -> bool { let n = name.to_lowercase(); self.files.items.iter().any(|i| i.name.to_lowercase() == n) }
    pub(super) fn files_can_paste(&self) -> bool { self.carried.is_some() && self.files.work.is_none() && !self.in_trash(&self.files.path) }

    fn trash(&self) -> String { apps::expand(TRASH, &self.home) }
    pub(super) fn in_trash(&self, path: &str) -> bool { within(path, &self.trash()) }
    pub(super) fn trash_open(&self) -> bool { self.files.path == self.trash() }
    /// Whether what is deleted in the open folder goes to the trash can: not on another disk, and not in the can itself.
    pub(super) fn trash_takes(&self) -> bool { volume(&self.files.path) == "/" && !self.in_trash(&self.files.path) }

    /// The one chosen file, if it is a picture.
    pub(super) fn files_picture(&self) -> Option<String> {
        let it = self.files.printable().filter(|i| is_picture(&i.name))?;
        Some(Self::join(&self.files.path, &it.name))
    }
    /// The one chosen file, if it is text (what opens in Notes).
    pub(super) fn files_text(&self) -> Option<String> {
        let it = self.files.printable().filter(|i| shelfdrag::is_words(&i.name))?;
        Some(Self::join(&self.files.path, &it.name))
    }

    /// The pointer moved, or the folder scrolled under it, while a box is drawn: what it touches is chosen, and with Ctrl
    /// or Shift what was before.
    pub(super) fn band_moved(&mut self) -> Redraw {
        let Some(r) = self.wins.iter().find(|w| w.app == App::Files).map(|w| w.r) else { self.files.band = None; return Redraw::Full };
        let g = apps::files_layout(&self.files, r.w, r.h, self.files.scroll);
        let (lx, ly) = self.point_in(App::Files, r, self.cursor.0 as f32, self.cursor.1 as f32);
        let Some(b) = self.files.band.as_mut() else { return Redraw::None };
        let (x, y) = (lx.clamp(RAIL_W + 1.0, r.w - 1.0), ly.clamp(g.top + 1.0, g.top + g.view - 1.0));
        let to = (x, y + g.scroll);
        if to == b.to || !b.moved && (to.0 - b.from.0).abs() <= DRAG_START as f32 && (to.1 - b.from.1).abs() <= DRAG_START as f32 { return Redraw::Cursor; }
        (b.to, b.moved) = (to, true);
        let (down, touched) = (b.to.1 >= b.from.1, b.rect(g.scroll));
        let mut on: Vec<usize> = g.slots.iter().filter(|s| s.x < touched.x + touched.w && touched.x < s.x + s.w && s.y < touched.y + touched.h && touched.y < s.y + s.h).map(|s| s.item).collect();
        // The keyboard goes on from the one the pointer came to last.
        if down { on.reverse(); }
        on.extend(b.was.iter().filter(|i| !g.slots.iter().any(|s| s.item == **i && on.contains(i))).copied().collect::<Vec<_>>());
        let first = (!on.is_empty()).then(|| on.remove(0));
        self.files.choose(first);
        self.files.more = on;
        self.mark_content(App::Files);
        Redraw::Full
    }
    /// How far the folder scrolls each time while a box is drawn with the pointer above or below what shows of it.
    pub(super) fn band_pull(&self) -> f32 {
        if !self.button || !self.files.band.as_ref().is_some_and(|b| b.moved) { return 0.0; }
        let Some(r) = self.wins.iter().find(|w| w.app == App::Files).map(|w| w.r) else { return 0.0 };
        let g = apps::files_layout(&self.files, r.w, r.h, self.files.scroll);
        let y = self.cursor.1 as f32 - r.y;
        let over = if y < g.top { y - g.top } else { (y - g.top - g.view).max(0.0) };
        // The further beyond, the faster; none where it ends.
        let by = (over * 0.4).clamp(-60.0, 60.0);
        (g.scroll + by).clamp(0.0, (g.height - g.view).max(0.0)) - g.scroll
    }
    pub(super) fn band_tick(&mut self) -> bool {
        let by = self.band_pull();
        if by == 0.0 { return false; }
        self.files.scroll += by;
        self.band_moved();
        true
    }

    /// Asks for a name, or whether to delete.
    pub(super) fn file_ask(&mut self, ask: Ask, p: &mut dyn Provider) -> Redraw {
        let dir = self.files.path.clone();
        let mut chosen = self.files_chosen();
        let sheet = match ask {
            Ask::Folder if !self.in_trash(&dir) => { let name = free_name(tr("New Folder"), true, |n| self.file_taken(n)); Sheet::new(ask, &dir, "", true, &name) }
            Ask::Rename if chosen.len() == 1 => { let (name, folder) = chosen.remove(0); Sheet::new(ask, &dir, &name, folder, &name) }
            Ask::Delete if !chosen.is_empty() => { let folder = chosen[0].1; Sheet::deleting(ask, &dir, chosen.into_iter().map(|c| c.0).collect(), folder) }
            Ask::Empty => {
                let all: Vec<String> = p.list(&self.trash()).map(|v| v.into_iter().map(|i| i.name).collect()).unwrap_or_default();
                if all.is_empty() { return Redraw::None; }
                Sheet::deleting(ask, &self.trash(), all, true)
            }
            _ => return Redraw::None,
        };
        self.asks(sheet, p);
        Redraw::Full
    }
    fn asks(&mut self, sheet: Sheet, p: &mut dyn Provider) {
        let ask = sheet.ask;
        if self.wifi.is_some() { self.set_wifi(false, p); }
        self.set_sound(false);
        if self.centre.open { self.set_centre(false); }
        self.trace.push(format!("files: asks ({:?})", ask));
        self.asking = Some(sheet);
        self.asking_changed();
    }
    fn asking_changed(&mut self) { self.present_rect(filesheet::extent(self.w as f32, self.h as f32)); }
    fn asking_close(&mut self) -> Redraw { if self.asking.take().is_some() { self.asking_changed(); } Redraw::Full }

    /// While the sheet is up it takes every event.
    pub(super) fn asking_event(&mut self, ev: Event, p: &mut dyn Provider) -> Redraw {
        let (w, h) = (self.w as f32, self.h as f32);
        let (px, py) = self.over_at();
        let right = self.locale.rtl;
        let Some(s) = self.asking.as_mut() else { return Redraw::None };
        match ev {
            Event::Pointer { x, y } => { self.cursor = self.onto_outputs(x, y); return Redraw::Cursor; }
            Event::Button(down) => {
                if down == self.button { return Redraw::None; }
                self.button = down;
                if !down { return Redraw::None; }
                match filesheet::hit(w, h, s, px, py) {
                    Some(Some(Stop::Name)) => { s.at = Stop::Name; s.marked = 0; s.caret = s.name.len(); }
                    Some(Some(Stop::Go)) => return self.asking_go(p),
                    Some(None) => return Redraw::None,
                    // (Beside it: what was typed is not lost by a slip.)
                    None => return Redraw::None,
                    Some(Some(Stop::Cancel)) => return self.asking_close(),
                }
            }
            Event::Held(_) | Event::With { .. } | Event::Wheel(_) | Event::Menu => return Redraw::None,
            Event::Key(Key::Lock) => { self.lock("Super+L", p); return Redraw::Full; }
            // (In the name it is the name's own language that says where Left is.)
            Event::Key(k) => match (if s.at == Stop::Name { k } else { k.read(right) }, s.at) {
                (Key::Escape, _) | (Key::Enter | Key::Char(' '), Stop::Cancel) => return self.asking_close(),
                (Key::Enter, _) | (Key::Char(' '), Stop::Go) => return self.asking_go(p),
                (Key::Tab, _) | (Key::Down | Key::Right, Stop::Cancel | Stop::Go) => s.step(false),
                (Key::BackTab, _) | (Key::Up | Key::Left, Stop::Cancel | Stop::Go) => s.step(true),
                (k, Stop::Name) => if !s.typed(k) { return Redraw::None; },
                _ => return Redraw::None,
            },
        }
        self.asking_changed();
        Redraw::Full
    }

    /// Does what the sheet is about. What does not work stays on it, with the reason.
    fn asking_go(&mut self, p: &mut dyn Provider) -> Redraw {
        let Some(s) = self.asking.as_ref() else { return Redraw::None };
        let (ask, dir, old, name) = (s.ask, s.dir.clone(), s.old.clone(), s.name.clone());
        let done = match ask {
            Ask::Delete | Ask::Empty => {
                let all = s.all.iter().map(|n| (Self::join(&dir, n), String::new())).collect();
                self.asking_close();
                self.files_do(FileDo::Remove, all, false, p);
                return Redraw::Full;
            }
            _ if name.trim().is_empty() => Err(String::from(tr("Type a name first."))),
            _ if name.contains('/') || name == "." || name == ".." => Err(String::from(tr("That can’t be a name."))),
            Ask::Rename if name == old => return self.asking_close(),
            Ask::Rename => p.file_do(FileDo::Move, &Self::join(&dir, &old), &Self::join(&dir, &name)),
            Ask::Folder => p.file_do(FileDo::Folder, &Self::join(&dir, &name), ""),
        };
        self.trace.push(format!("files: {} {}: {}", if ask == Ask::Folder { "new folder" } else { "rename" }, if ask == Ask::Folder { &name } else { &old }, if done.is_ok() { "done" } else { "failed" }));
        match done {
            Ok(_) => {
                let new = Self::join(&dir, &name);
                self.files_did(if ask == Ask::Folder { FileDo::Folder } else { FileDo::Move }, vec![(if ask == Ask::Folder { String::new() } else { Self::join(&dir, &old) }, new)], Turn::New);
                self.asking_close();
                self.files_again(core::slice::from_ref(&name), p);
            }
            Err(e) => { if let Some(s) = self.asking.as_mut() { s.msg = e; s.at = Stop::Name; } self.asking_changed(); }
        }
        Redraw::Full
    }

    /// Reads the folder again, with the same place in it, and chooses what is called one of `names`; without any, what
    /// was chosen before.
    pub(super) fn files_again(&mut self, names: &[String], p: &mut dyn Provider) {
        let (path, scroll) = (self.files.path.clone(), self.files.scroll);
        let was: Vec<String> = if names.is_empty() { self.files_chosen().into_iter().map(|c| c.0).collect() } else { names.to_vec() };
        self.navigate(&path, p);
        let mut on: Vec<usize> = (0..self.files.items.len()).filter(|&i| was.contains(&self.files.items[i].name)).collect();
        let first = (!on.is_empty()).then(|| on.remove(0));
        self.files.choose(first);
        self.files.more = on;
        let r = self.wins.iter().find(|w| w.app == App::Files).map_or(Rect::new(0.0, 0.0, 770.0, 486.0), |w| w.r);
        let g = apps::files_layout(&self.files, r.w, r.h, scroll);
        let at = self.files.sel.and_then(|i| g.slots.iter().position(|s| s.item == i));
        self.files.scroll = at.map_or(g.scroll, |i| g.reveal(i));
    }

    /// Shows folders another way, and keeps that for the person.
    pub(super) fn files_view(&mut self, view: filelist::View, p: &mut dyn Provider) {
        if view == self.files.view { return; }
        self.files_shown(view);
        self.keep("files", &view.text(), p);
    }
    pub(super) fn files_shown(&mut self, view: filelist::View) {
        if view == self.files.view { return; }
        let turned = view.how != self.files.view.how;
        self.files.show(view);
        // What the keyboard is on is in sight; without it the folder begins at its beginning.
        if let Some(r) = self.wins.iter().find(|w| w.app == App::Files).map(|w| w.r) {
            let g = apps::files_layout(&self.files, r.w, r.h, if turned { 0.0 } else { self.files.scroll });
            self.files.scroll = self.files.sel.and_then(|i| g.slots.iter().position(|s| s.item == i)).map_or(0.0, |i| g.reveal(i));
        }
        self.trace.push(format!("files: view {}", view.text()));
        self.mark(App::Files);
    }

    /// Something in the folder that shows, or in one that is counted, is not as it was. A program that goes on writing there
    /// has it read again now and then, the more seldom the more there is to read.
    pub fn files_changed(&mut self) {
        let folders = self.files.sub.iter().flatten().count();
        self.files.stale.get_or_insert(self.files.read_at + FRESH_MS + (self.files.items.len() + 8 * folders) as u64);
    }
    /// When it is to be read again: not while nobody sees it, nor while its items are held by their place in it.
    pub(super) fn files_due(&self) -> Option<u64> {
        let seen = self.idx(App::Files).is_some_and(|i| !self.wins[i].min && self.wins[i].desk == self.desk);
        let held = self.button || self.files.band.is_some() || self.file_drag.is_some() || self.files.work.is_some();
        self.files.stale.filter(|_| seen && !held && self.locked.is_none())
    }
    /// Reads the folder again, with the same things chosen and the same place in it. Whether that shows anything new.
    pub(super) fn files_fresh(&mut self, p: &mut dyn Provider) -> bool {
        // (Signed out meanwhile, or somebody else signed in.)
        if p.user_name() != self.user { self.files.stale = None; return false; }
        // Without the folder, or the disk it is on, the next one up that is there.
        let (path, trash) = (self.files.path.clone(), self.trash());
        let mut at = path.clone();
        while at != "/" && at != trash && p.is_dir(&at).is_none() { at = aurafs_parent(&at); }
        if at != path { self.navigate(&at, p); return true; }
        let named = |f: &apps::FilesState, i: Option<usize>| i.and_then(|i| f.items.get(i)).map(|i| i.name.clone());
        let (sel, from) = (named(&self.files, self.files.sel), named(&self.files, self.files.from));
        let more: Vec<String> = self.files.more.iter().filter_map(|&i| named(&self.files, Some(i))).collect();
        let f = &mut self.files;
        let had = (core::mem::take(&mut f.items), core::mem::take(&mut f.sub), core::mem::take(&mut f.devices), core::mem::take(&mut f.rail_counts));
        let said = (f.error.take(), core::mem::take(&mut f.free), core::mem::take(&mut f.note));
        self.files_read(p);
        let f = &mut self.files;
        let place = |n: &String| f.items.iter().position(|i| i.name == *n);
        let mut on: Vec<usize> = more.iter().filter_map(place).collect();
        let (sel, from) = (sel.as_ref().and_then(place), from.as_ref().and_then(place));
        f.sel = sel.or_else(|| if on.is_empty() { None } else { Some(on.remove(0)) });
        (f.more, f.from) = (on, from.or(f.sel));
        let other = had.0 != f.items || had.1 != f.sub || had.2 != f.devices || had.3 != f.rail_counts || said.0 != f.error;
        if !other && said.1 == f.free && said.2 == f.note { return false; }
        if let Some(r) = self.wins.iter().find(|w| w.app == App::Files).map(|w| w.r) { self.files.scroll = apps::files_layout(&self.files, r.w, r.h, self.files.scroll).scroll; }
        if other { self.trace.push(format!("files: read again ({} items)", self.files.items.len())); }
        self.mark(App::Files);
        true
    }

    /// Copies or cuts what is chosen. It is one clipboard: the text that was on it goes.
    pub(super) fn files_carry(&mut self, cut: bool) -> Redraw {
        let chosen = self.files_chosen();
        let Some(first) = chosen.first() else { return Redraw::None };
        let what = if chosen.len() > 1 { format!("{} items", chosen.len()) } else { String::from(if first.1 { "a folder" } else { "a file" }) };
        self.clipboard.clear();
        self.trace.push(format!("clipboard: {} from Files ({})", what, if cut { "cut" } else { "copied" }));
        let items: Vec<(String, bool)> = chosen.into_iter().map(|(n, d)| (Self::join(&self.files.path, &n), d)).collect();
        self.files.cut = if cut { items.iter().map(|i| i.0.clone()).collect() } else { Vec::new() };
        self.carried = Some(Carried { items, cut });
        self.mark_content(App::Files);
        Redraw::Full
    }
    /// Something else was copied, or the screen locks.
    pub(super) fn drop_carried(&mut self) {
        self.carried = None;
        if !core::mem::take(&mut self.files.cut).is_empty() { self.mark_content(App::Files); }
    }

    /// Puts what was copied or cut into the folder that is open.
    pub(super) fn files_paste(&mut self, p: &mut dyn Provider) -> Redraw {
        let dir = self.files.path.clone();
        let Some(c) = self.carried.as_ref().filter(|_| !self.in_trash(&dir)) else { return Redraw::None };
        let (items, cut) = (c.items.clone(), c.cut);
        // Cut and put where it was: nothing moves.
        if cut && items.iter().all(|i| aurafs_parent(&i.0) == dir) { self.drop_carried(); return Redraw::Full; }
        let what = if cut { FileDo::Move } else { FileDo::Copy };
        if items.iter().any(|(path, folder)| *folder && within(&dir, path)) { self.file_failed(what, tr("A folder can’t go into itself.")); return Redraw::Full; }
        // A copy gets a name that neither the folder has nor another of these copies.
        let mut new: Vec<String> = Vec::new();
        let mut all = Vec::new();
        for (path, folder) in items {
            let name = if cut { String::from(last(&path)) } else { free_name(last(&path), folder, |n| self.file_taken(n) || new.contains(&n.to_lowercase())) };
            new.push(name.to_lowercase());
            all.push((path, Self::join(&dir, &name)));
        }
        if self.files_do(what, all, false, p) && cut { self.drop_carried(); }
        Redraw::Full
    }

    /// What was dragged in Files was let go in its window, over a folder or a place: on the same volume it moves there,
    /// onto another one it is copied. Onto the trash can it is deleted.
    pub(super) fn files_dropped(&mut self, all: Vec<String>, dir: &str, p: &mut dyn Provider) {
        let Some(first) = all.first() else { return };
        if aurafs_parent(first) == dir || all.iter().any(|i| i == dir) { return; }
        if self.in_trash(dir) { self.file_delete(false, p); return; }
        let what = if volume(first) == volume(dir) { FileDo::Move } else { FileDo::Copy };
        if all.iter().any(|i| within(dir, i)) { return self.file_failed(what, tr("A folder can’t go into itself.")); }
        self.make_place(dir, p);
        let all = all.into_iter().map(|i| { let to = Self::join(dir, last(&i)); (i, to) }).collect();
        self.files_do(what, all, true, p);
    }

    /// Deletes what is chosen: into the trash can, or for good after a question.
    pub(super) fn file_delete(&mut self, for_good: bool, p: &mut dyn Provider) -> Redraw {
        if for_good || !self.trash_takes() { return self.file_ask(Ask::Delete, p); }
        self.each_chosen(FileDo::Trash, p)
    }
    pub(super) fn files_put_back(&mut self, p: &mut dyn Provider) -> Redraw { if self.trash_open() { self.each_chosen(FileDo::PutBack, p) } else { Redraw::None } }
    fn each_chosen(&mut self, what: FileDo, p: &mut dyn Provider) -> Redraw {
        let all: Vec<(String, String)> = self.files_chosen().into_iter().map(|c| (Self::join(&self.files.path, &c.0), String::new())).collect();
        if all.is_empty() { return Redraw::None; }
        self.files_do(what, all, false, p);
        Redraw::Full
    }
    /// The folder a drag is over in Files: (its path, where it is in the window).
    pub(super) fn files_over(&self) -> Option<(String, Rect)> {
        let (x, y) = (self.cursor.0 as f32, self.cursor.1 as f32);
        let w = self.wins.iter().rev().find(|w| !w.min && w.r.contains(x, y)).filter(|w| w.app == App::Files)?;
        let (lx, ly) = self.point_in(w.app, w.r, x, y);
        if lx < RAIL_W { return apps::rail_rows(&self.files.devices, w.r.h).iter().find(|r| r.rect().contains(lx, ly)).map(|r| (apps::expand(&r.path, &self.home), r.rect())); }
        let g = apps::files_layout(&self.files, w.r.w, w.r.h, self.files.scroll);
        let i = g.at(lx, ly).filter(|&i| self.files.items[i].folder)?;
        g.slots.iter().find(|s| s.item == i).map(|s| (Self::join(&self.files.path, &self.files.items[i].name), Rect::new(s.x, s.y, s.w, s.h)))
    }

    /// Has it done with each of `all` (which, where to), one after the other. `say`: how it went is said also to who is
    /// at Files. True: some of it is done, or it goes on.
    fn files_do(&mut self, what: FileDo, mut all: Vec<(String, String)>, say: bool, p: &mut dyn Provider) -> bool {
        if self.files.work.is_some() { self.file_failed(what, tr("Files is still at something else.")); return false; }
        let n = all.len();
        all.reverse();
        let turn = core::mem::take(&mut self.turning);
        self.files.work = Some(FilesWork { what, todo: all, all: n, say, turn, ..FilesWork::default() });
        self.files_next(p) < n
    }

    /// Remembers what was done, so that it can be taken back. What is deleted for good cannot.
    fn files_did(&mut self, what: FileDo, pairs: Vec<(String, String)>, turn: Turn) {
        if pairs.is_empty() || what == FileDo::Remove { return; }
        if turn == Turn::New { self.undone.clear(); }
        let to = if turn == Turn::Undo { &mut self.undone } else { &mut self.did };
        to.push(Did { what, pairs });
        if to.len() > DID_MAX { to.remove(0); }
    }
    pub(super) fn files_can(&self, turn: Turn) -> bool { self.files.work.is_none() && !if turn == Turn::Undo { &self.did } else { &self.undone }.is_empty() }
    pub(super) fn files_forget(&mut self) { self.did.clear(); self.undone.clear(); }

    /// Takes back the last thing Files did, or the last that was taken back. What was copied or made goes into the trash
    /// can: something may have been changed in it since.
    pub(super) fn files_turn(&mut self, turn: Turn, p: &mut dyn Provider) -> Redraw {
        if !self.files_can(turn) { return Redraw::None; }
        let Some(d) = if turn == Turn::Undo { &mut self.did } else { &mut self.undone }.pop() else { return Redraw::None };
        let (what, all): (FileDo, Vec<(String, String)>) = match d.what {
            FileDo::Move => (FileDo::Move, d.pairs.into_iter().rev().map(|(from, to)| (to, from)).collect()),
            FileDo::Trash => (FileDo::PutBack, d.pairs.into_iter().rev().map(|(_, to)| (to, String::new())).collect()),
            _ => (FileDo::Trash, d.pairs.into_iter().rev().map(|(_, to)| (to, String::new())).collect()),
        };
        let Some(first) = all.first() else { return Redraw::None };
        // Where it happens may not be the folder that shows.
        let here = |path: &str| aurafs_parent(path) == self.files.path;
        let say = !here(&first.0) && !here(&first.1);
        self.trace.push(format!("files: {} {} item(s)", if turn == Turn::Undo { "undo" } else { "redo" }, all.len()));
        // Another disk has no trash can: a copy there is deleted, if the person wants that.
        if what == FileDo::Trash && volume(&first.0) != "/" {
            let dir = aurafs_parent(&first.0);
            let folder = p.is_dir(&first.0) == Some(true);
            self.asks(Sheet::deleting(Ask::Delete, &dir, all.iter().map(|a| String::from(last(&a.0))).collect(), folder), p);
            return Redraw::Full;
        }
        self.turning = turn;
        self.files_do(what, all, say, p);
        Redraw::Full
    }

    /// Goes on with what waits. How many failed, once all is done.
    fn files_next(&mut self, p: &mut dyn Provider) -> usize {
        for _ in 0..AT_ONCE {
            let Some(k) = self.files.work.as_mut() else { return 0 };
            let Some((path, to)) = k.todo.pop() else { return self.files_done(p) };
            let what = k.what;
            let (doing, _, _, _) = words(what);
            let of = if k.all > 1 { format!(" ({}/{})", k.all - k.todo.len(), k.all) } else { String::new() };
            (k.name, k.path, k.to, k.part) = (String::from(last(&path)), path.clone(), to.clone(), None);
            k.text = format!("{} {}{}", tr(doing), k.name, of);
            k.how.clear();
            let t = format!("files: {} {}", doing.to_lowercase(), k.name);
            self.trace.push(t);
            match p.file_do(what, &path, &to) {
                Ok(true) => {
                    if let Some(k) = self.files.work.as_mut() { (k.going, k.long, k.look) = (true, true, self.now + LOOK_MS); }
                    self.mark_content(App::Files);
                    return 0;
                }
                r => self.file_one(r.map(|_| ()), p),
            }
        }
        // The rest with the next picture.
        if let Some(k) = self.files.work.as_mut() { k.look = self.now; }
        self.mark_content(App::Files);
        0
    }

    /// One of them is done, or was not.
    fn file_one(&mut self, r: Result<(), String>, p: &dyn Provider) {
        let Some(k) = self.files.work.as_mut() else { return };
        k.going = false;
        let how = match &r { Ok(()) => "done", Err(_) if k.stopping => "stopped", Err(_) => "failed" };
        let t = format!("files: {} {}: {}", words(k.what).1, k.name, how);
        match r {
            Ok(()) => {
                if k.what != FileDo::Copy { k.gone.push(k.path.clone()); }
                // In the trash can, and from there, it may have got another name.
                if matches!(k.what, FileDo::Trash | FileDo::PutBack) { k.to = p.file_went(); }
                k.done.push((k.path.clone(), k.to.clone()));
                if aurafs_parent(&k.to) == self.files.path { k.made.push(String::from(last(&k.to))); }
            }
            Err(_) if k.stopping => {}
            Err(e) => k.failed.push((k.path.clone(), e)),
        }
        self.trace.push(t);
    }

    fn file_failed(&mut self, what: FileDo, why: &str) { self.notify(tr(words(what).2), why, true); }

    /// All of it is over: how many failed.
    fn files_done(&mut self, p: &mut dyn Provider) -> usize {
        let Some(mut k) = self.files.work.take() else { return 0 };
        // Where the first of them is now, wherever that was.
        let now_at = k.done.first().map(|d| d.1.clone());
        self.files_did(k.what, core::mem::take(&mut k.done), k.turn);
        // What is in the folder that is open has changed, or how much is in one of those in it, or there is no such any more.
        let here = self.files.path.clone();
        match k.gone.iter().find(|g| within(&here, g)) { Some(g) => { let up = aurafs_parent(g); self.navigate(&up, p); } None => self.files_again(&k.made, p) }
        let n = k.failed.len();
        if let Some((path, why)) = k.failed.first() {
            // What the trash can does not take can be deleted for good, if the person wants that.
            if k.what == FileDo::Trash && self.locked.is_none() && self.keyboard_app() == Some(App::Files) {
                let dir = aurafs_parent(path);
                let folder = self.files.items.iter().any(|i| i.folder && i.name == last(path));
                let mut s = Sheet::deleting(Ask::Delete, &dir, k.failed.iter().map(|f| String::from(last(&f.0))).collect(), folder);
                s.msg = why.clone();
                self.asks(s, p);
                return n;
            }
            let more = if n > 1 { format!(" (+{})", n - 1) } else { String::new() };
            let text = if k.all > 1 { format!("{}: {}{}", last(path), why, more) } else { why.clone() };
            // (Names of files are not for the sign-in screen, where warnings show.)
            self.notify(tr(words(k.what).2), &text, self.locked.is_none());
        } else if !k.stopping && (k.say || k.long && (self.locked.is_some() || self.keyboard_app() != Some(App::Files))) {
            let text = if k.all > 1 { tr("{} items").replace("{}", &format!("{}", k.all)) } else { k.name };
            let gone = matches!(k.what, FileDo::Remove | FileDo::Trash);
            let acts = now_at.filter(|_| !gone).map(Act::Show).into_iter().collect();
            self.notify_with(tr(words(k.what).3), &text, false, acts);
        }
        n
    }

    pub(super) fn files_stop(&mut self, p: &mut dyn Provider) {
        let Some(k) = self.files.work.as_mut().filter(|k| !k.stopping) else { return };
        k.stopping = true;
        k.todo.clear();
        if k.going { p.file_stop(); }
        self.mark_content(App::Files);
    }

    pub(super) fn files_tick(&mut self, now: u64, p: &mut dyn Provider) -> bool {
        let Some(k) = self.files.work.as_mut().filter(|k| now >= k.look) else { return false };
        k.look = now + LOOK_MS;
        // It goes on behind the sign-in screen, but not for somebody else who signed in to the session.
        if p.user_name() != self.user { return false; }
        if !k.going { self.files_next(p); return true; }
        match p.file_work() {
            Ok(Some(w)) => {
                k.part = (w.of > 0).then(|| (w.bytes as f32 / w.of as f32).min(1.0));
                k.how = if w.of > 0 { format!("{} / {}", apps::size_text(w.bytes), apps::size_text(w.of)) }
                    else if w.files == 0 && w.bytes == 0 { String::new() }
                    else { format!("{}{}", tr("{} items").replace("{}", &format!("{}", w.files)), if w.bytes > 0 { format!(", {}", apps::size_text(w.bytes)) } else { String::new() }) };
                self.mark_content(App::Files);
            }
            r => { self.file_one(r.map(|_| ()), p); self.files_next(p); }
        }
        true
    }

    /// The sheet for the screen reader.
    pub(super) fn asking_node(&self) -> Option<crate::a11y::Node> {
        use crate::a11y::{Live, Node, Role, FOCUSED, OWN_NAME, OWN_VALUE};
        let s = self.asking.as_ref()?;
        let (w, h) = (self.w as f32, self.h as f32);
        let (cancel, go) = filesheet::buttons(w, h);
        let panel = filesheet::panel_rect(w, h);
        let on = |stop: Stop| if s.at == stop { FOCUSED } else { 0 };
        let mut d = if !s.all.is_empty() { Node::new(Role::Dialog, format!("{} {}", s.question(), tr("This can’t be undone.")), panel).states(OWN_NAME) }
            else { Node::new(Role::Dialog, s.title(), panel).child(Node::new(Role::TextField, tr("Name"), filesheet::field(w, h)).value(s.name.clone()).states(OWN_VALUE | on(Stop::Name))) };
        d = d.child(Node::new(Role::Button, tr("Cancel"), cancel).states(on(Stop::Cancel))).child(Node::new(Role::Button, s.go(), go).states(on(Stop::Go)));
        if !s.msg.is_empty() { d = d.child(Node::new(Role::Status, crate::theme::told(&s.msg), panel).live(Live::Said)); }
        Some(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_get_names_that_are_free() {
        let there = ["Film.mp4", "Film copy.mp4", "Film copy 2.mp4", "Trip 1.2", ".profile", "a copyright.txt"];
        let name = |n: &str, folder| free_name(n, folder, |n| there.contains(&n));
        for (n, folder, free) in [("New.txt", false, "New.txt"), ("Film.mp4", false, "Film copy 3.mp4"), ("Film copy.mp4", false, "Film copy 3.mp4"), ("Trip 1.2", true, "Trip 1.2 copy"),
            (".profile", false, ".profile copy"), ("a copyright.txt", false, "a copyright copy.txt")] {
            assert_eq!(name(n, folder), free);
        }
        assert_eq!((volume("/home/a/b"), volume("/media/stick/x"), volume("/media/stick")), ("/", "stick", "stick"));
        assert!(within("/a/b", "/a") && within("/a", "/a") && !within("/ab", "/a"));
    }
}
