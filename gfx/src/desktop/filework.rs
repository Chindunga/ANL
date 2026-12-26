//! What Files does with files: a new folder, another name, copying, moving and deleting. The provider does the work with
//! the person's rights; what takes longer goes on while the desktop does, and Files shows how far it is.
use super::*;
use crate::apps::FilesWork;
use crate::filesheet::{self, Ask, Sheet, Stop};
use crate::provider::FileDo;
use crate::theme::tr;

/// How often Files asks how far it is.
const LOOK_MS: u64 = 300;

/// What was copied or cut in Files, until it is put somewhere or something else is copied.
pub(super) struct Carried { path: String, name: String, folder: bool, cut: bool }

/// The volume a path is on.
fn volume(p: &str) -> &str { p.strip_prefix("/media/").map_or("/", |r| r.split('/').next().unwrap_or(r)) }
fn within(path: &str, folder: &str) -> bool { path == folder || path.strip_prefix(folder).is_some_and(|r| r.starts_with('/')) }

/// `name`, or if that is taken "name copy", "name copy 2"...: of a file the ending stays the ending.
fn free_name(name: &str, folder: bool, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) { return String::from(name); }
    let (stem, end) = match name.rfind('.') { Some(i) if i > 0 && !folder => name.split_at(i), _ => (name, "") };
    // A copy of a copy is the next one.
    let stem = match stem.rsplit_once(" copy") { Some((s, n)) if n.is_empty() || n.strip_prefix(' ').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) => s, _ => stem };
    (1u32..).map(|n| if n == 1 { format!("{stem} copy{end}") } else { format!("{stem} copy {n}{end}") }).find(|n| !taken(n)).unwrap_or_default()
}

impl Desktop {
    /// The path, name and kind of the item chosen in Files.
    fn file_chosen(&self) -> Option<(String, String, bool)> { let it = self.files.items.get(self.files.sel?)?; Some((Self::join(&self.files.path, &it.name), it.name.clone(), it.folder)) }
    /// Names are compared without regard to case: some volumes know no difference.
    fn file_taken(&self, name: &str) -> bool { let n = name.to_lowercase(); self.files.items.iter().any(|i| i.name.to_lowercase() == n) }
    pub(super) fn files_can_paste(&self) -> bool { self.carried.is_some() && self.files.work.is_none() }

    /// Asks for a name, or whether to delete.
    pub(super) fn file_ask(&mut self, ask: Ask, p: &mut dyn Provider) -> Redraw {
        let dir = self.files.path.clone();
        let sheet = match (ask, self.file_chosen()) {
            (Ask::Folder, _) => { let name = free_name(tr("New Folder"), true, |n| self.file_taken(n)); Sheet::new(ask, &dir, "", true, &name) }
            (Ask::Rename, Some((_, name, folder))) => Sheet::new(ask, &dir, &name, folder, &name),
            (Ask::Delete, Some((_, name, folder))) => Sheet::new(ask, &dir, &name, folder, ""),
            _ => return Redraw::None,
        };
        if self.wifi.is_some() { self.set_wifi(false, p); }
        if self.centre.open { self.set_centre(false); }
        self.trace.push(format!("files: asks ({:?})", ask));
        self.asking = Some(sheet);
        self.asking_changed();
        Redraw::Full
    }
    fn asking_changed(&mut self) { self.present_rect(filesheet::extent(self.w as f32, self.h as f32)); }
    fn asking_close(&mut self) -> Redraw { if self.asking.take().is_some() { self.asking_changed(); } Redraw::Full }

    /// While the sheet is up it takes every event.
    pub(super) fn asking_event(&mut self, ev: Event, p: &mut dyn Provider) -> Redraw {
        let (w, h) = (self.w as f32, self.h as f32);
        let Some(s) = self.asking.as_mut() else { return Redraw::None };
        match ev {
            Event::Pointer { x, y } => { self.cursor = self.onto_outputs(x, y); return Redraw::Cursor; }
            Event::Button(down) => {
                if down == self.button { return Redraw::None; }
                self.button = down;
                if !down { return Redraw::None; }
                match filesheet::hit(w, h, s, self.cursor.0 as f32, self.cursor.1 as f32) {
                    Some(Some(Stop::Name)) => { s.at = Stop::Name; s.marked = 0; s.caret = s.name.len(); }
                    Some(Some(Stop::Go)) => return self.asking_go(p),
                    Some(None) => return Redraw::None,
                    // (Beside it: what was typed is not lost by a slip.)
                    None => return Redraw::None,
                    Some(Some(Stop::Cancel)) => return self.asking_close(),
                }
            }
            Event::Held(_) | Event::Wheel(_) => return Redraw::None,
            Event::Key(Key::Lock) => { self.lock("Super+L", p); return Redraw::Full; }
            Event::Key(k) => match (k, s.at) {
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
            Ask::Delete => { self.asking_close(); self.file_begin(FileDo::Remove, &Self::join(&dir, &old), "", p); return Redraw::Full; }
            _ if name.trim().is_empty() => Err(String::from(tr("Type a name first."))),
            _ if name.contains('/') || name == "." || name == ".." => Err(String::from(tr("That can’t be a name."))),
            Ask::Rename if name == old => return self.asking_close(),
            Ask::Rename => p.file_do(FileDo::Move, &Self::join(&dir, &old), &Self::join(&dir, &name)),
            Ask::Folder => p.file_do(FileDo::Folder, &Self::join(&dir, &name), ""),
        };
        self.trace.push(format!("files: {} {}: {}", if ask == Ask::Folder { "new folder" } else { "rename" }, if ask == Ask::Folder { &name } else { &old }, if done.is_ok() { "done" } else { "failed" }));
        match done {
            Ok(_) => { self.asking_close(); self.files_again(Some(&name), p); }
            Err(e) => { if let Some(s) = self.asking.as_mut() { s.msg = e; s.at = Stop::Name; } self.asking_changed(); }
        }
        Redraw::Full
    }

    /// Reads the folder again, with the same place in it, and chooses what is called `name`.
    fn files_again(&mut self, name: Option<&str>, p: &mut dyn Provider) {
        let (path, scroll) = (self.files.path.clone(), self.files.scroll);
        let was = self.files.sel.and_then(|i| self.files.items.get(i)).map(|i| i.name.clone());
        self.navigate(&path, p);
        self.files.sel = name.or(was.as_deref()).and_then(|n| self.files.items.iter().position(|i| i.name == n));
        let r = self.wins.iter().find(|w| w.app == App::Files).map_or(Rect::new(0.0, 0.0, 770.0, 486.0), |w| w.r);
        let g = apps::files_layout(&self.files.items, r.w, r.h, scroll);
        let at = self.files.sel.and_then(|i| g.slots.iter().position(|s| s.item == i));
        self.files.scroll = at.map_or(g.scroll, |i| g.reveal(i));
    }

    /// Copies or cuts what is chosen. It is one clipboard: the text that was on it goes.
    pub(super) fn files_carry(&mut self, cut: bool) -> Redraw {
        let Some((path, name, folder)) = self.file_chosen() else { return Redraw::None };
        self.clipboard.clear();
        self.trace.push(format!("clipboard: a {} from Files ({})", if folder { "folder" } else { "file" }, if cut { "cut" } else { "copied" }));
        self.carried = Some(Carried { path, name, folder, cut });
        self.files.cut = if cut { self.carried.as_ref().map(|c| c.path.clone()) } else { None };
        self.mark_content(App::Files);
        Redraw::Full
    }
    /// Something else was copied, or the screen locks.
    pub(super) fn drop_carried(&mut self) { if self.carried.take().is_some() && self.files.cut.take().is_some() { self.mark_content(App::Files); } }

    /// Puts what was copied or cut into the folder that is open.
    pub(super) fn files_paste(&mut self, p: &mut dyn Provider) -> Redraw {
        let Some(c) = self.carried.as_ref() else { return Redraw::None };
        let (path, name, folder, cut, dir) = (c.path.clone(), c.name.clone(), c.folder, c.cut, self.files.path.clone());
        if cut && aurafs_parent(&path) == dir { self.drop_carried(); return Redraw::Full; }
        let what = if cut { FileDo::Move } else { FileDo::Copy };
        if folder && within(&dir, &path) { self.file_failed(what, tr("A folder can’t go into itself.")); return Redraw::Full; }
        let to = if cut { name } else { free_name(&name, folder, |n| self.file_taken(n)) };
        if self.file_begin(what, &path, &Self::join(&dir, &to), p) && cut { self.drop_carried(); }
        Redraw::Full
    }

    /// A file or folder of Files was let go in its window, over a folder or a place: on the same volume it moves there,
    /// onto another one it is copied.
    pub(super) fn files_dropped(&mut self, path: &str, dir: &str, p: &mut dyn Provider) {
        let name = path.rsplit('/').next().unwrap_or("");
        let what = if volume(path) == volume(dir) { FileDo::Move } else { FileDo::Copy };
        if aurafs_parent(path) == dir || path == dir { return; }
        if within(dir, path) { return self.file_failed(what, tr("A folder can’t go into itself.")); }
        let done = self.file_begin(what, path, &Self::join(dir, name), p) && self.files.work.is_none();
        if done { self.file_said(what, name); }
    }
    /// The folder a drag is over in Files: (its path, where it is in the window).
    pub(super) fn files_over(&self) -> Option<(String, Rect)> {
        let (x, y) = (self.cursor.0 as f32, self.cursor.1 as f32);
        let w = self.wins.iter().rev().find(|w| !w.min && w.r.contains(x, y)).filter(|w| w.app == App::Files)?;
        let (lx, ly) = (x - w.r.x, y - w.r.y);
        if lx < RAIL_W { return apps::rail_rows(&self.files.devices, w.r.h).iter().find(|r| r.rect().contains(lx, ly)).map(|r| (apps::expand(&r.path, &self.home), r.rect())); }
        let g = apps::files_layout(&self.files.items, w.r.w, w.r.h, self.files.scroll);
        let i = g.at(lx, ly).filter(|&i| self.files.items[i].folder)?;
        g.slots.iter().find(|s| s.item == i).map(|s| (Self::join(&self.files.path, &self.files.items[i].name), Rect::new(s.x, s.y, s.w, s.h)))
    }

    /// Asks for the work. True: it is done, or it goes on. Why not is said.
    fn file_begin(&mut self, what: FileDo, path: &str, to: &str, p: &mut dyn Provider) -> bool {
        let name = String::from(path.rsplit('/').next().unwrap_or(""));
        let verb = match what { FileDo::Copy => "Copying", FileDo::Move => "Moving", _ => "Deleting" };
        self.trace.push(format!("files: {} {}", verb.to_lowercase(), name));
        let r = p.file_do(what, path, to);
        match r {
            Ok(goes_on) => {
                self.files.work = Some(FilesWork { what, text: format!("{} {}", tr(verb), name), name, path: String::from(path), to: String::from(to), how: String::new(), part: None, look: self.now + LOOK_MS, stopping: false });
                if goes_on { self.mark_content(App::Files); } else { self.file_done(Ok(()), false, p); }
                true
            }
            Err(e) => { self.file_ended(what, &name, "failed"); self.file_failed(what, &e); false }
        }
    }
    fn file_ended(&mut self, what: FileDo, name: &str, how: &str) { self.trace.push(format!("files: {} {}: {}", match what { FileDo::Copy => "copy", FileDo::Move => "move", _ => "delete" }, name, how)); }
    fn file_failed(&mut self, what: FileDo, why: &str) { self.notify(tr(match what { FileDo::Copy => "Not copied", FileDo::Move => "Not moved", _ => "Not deleted" }), why, true); }
    fn file_said(&mut self, what: FileDo, name: &str) { self.notify(tr(match what { FileDo::Copy => "Copied", FileDo::Move => "Moved", _ => "Deleted" }), name, false); }

    pub(super) fn files_stop(&mut self, p: &mut dyn Provider) {
        let Some(k) = self.files.work.as_mut().filter(|k| !k.stopping) else { return };
        k.stopping = true;
        p.file_stop();
        self.mark_content(App::Files);
    }

    pub(super) fn files_tick(&mut self, now: u64, p: &mut dyn Provider) -> bool {
        // (Not while the screen is locked: nobody is signed in to ask for.)
        if self.locked.is_some() { return false; }
        let Some(k) = self.files.work.as_mut().filter(|k| now >= k.look) else { return false };
        k.look = now + LOOK_MS;
        match p.file_work() {
            Ok(Some(w)) => {
                k.part = (w.of > 0).then(|| (w.bytes as f32 / w.of as f32).min(1.0));
                k.how = if w.of > 0 { format!("{} / {}", apps::size_text(w.bytes), apps::size_text(w.of)) }
                    else if w.files == 0 && w.bytes == 0 { String::new() }
                    else { format!("{} items{}", w.files, if w.bytes > 0 { format!(", {}", apps::size_text(w.bytes)) } else { String::new() }) };
                self.mark_content(App::Files);
            }
            Ok(None) => self.file_done(Ok(()), true, p),
            Err(e) => self.file_done(Err(e), true, p),
        }
        true
    }

    /// The work is over. `long`: it went on for a while, so the person may be at something else by now.
    fn file_done(&mut self, r: Result<(), String>, long: bool, p: &mut dyn Provider) {
        let Some(k) = self.files.work.take() else { return };
        self.file_ended(k.what, &k.name, match &r { Ok(()) => "done", Err(_) if k.stopping => "stopped", Err(_) => "failed" });
        // What is in the folder that is open has changed, or how much is in one of those in it, or there is no such any more.
        let here = self.files.path.clone();
        if k.what != FileDo::Copy && r.is_ok() && within(&here, &k.path) { let up = aurafs_parent(&k.path); self.navigate(&up, p); }
        else {
            let new = (aurafs_parent(&k.to) == here && r.is_ok()).then(|| String::from(k.to.rsplit('/').next().unwrap_or("")));
            self.files_again(new.as_deref(), p);
        }
        match r {
            Err(e) if !k.stopping => self.file_failed(k.what, &e),
            Ok(()) if long && self.keyboard_app() != Some(App::Files) => self.file_said(k.what, &k.name),
            _ => {}
        }
    }

    /// The sheet for the screen reader.
    pub(super) fn asking_node(&self) -> Option<crate::a11y::Node> {
        use crate::a11y::{Live, Node, Role, FOCUSED, OWN_NAME, OWN_VALUE};
        let s = self.asking.as_ref()?;
        let (w, h) = (self.w as f32, self.h as f32);
        let (cancel, go) = filesheet::buttons(w, h);
        let panel = filesheet::panel_rect(w, h);
        let on = |stop: Stop| if s.at == stop { FOCUSED } else { 0 };
        let mut d = if s.ask == Ask::Delete { Node::new(Role::Dialog, format!("{} {}", s.question(), tr("This can’t be undone.")), panel).states(OWN_NAME) }
            else { Node::new(Role::Dialog, s.title(), panel).child(Node::new(Role::TextField, tr("Name"), filesheet::field(w, h)).value(s.name.clone()).states(OWN_VALUE | on(Stop::Name))) };
        d = d.child(Node::new(Role::Button, tr("Cancel"), cancel).states(on(Stop::Cancel))).child(Node::new(Role::Button, s.go(), go).states(on(Stop::Go)));
        if !s.msg.is_empty() { d = d.child(Node::new(Role::Status, s.msg.clone(), panel).live(Live::Said)); }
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
