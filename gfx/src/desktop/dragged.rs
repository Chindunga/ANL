//! What is dragged over the desktop: files out of Files, and text out of a program's window (ABI 1.34) or the Terminal. A
//! label goes with the pointer, and what it is let go over gets it: a folder, a program, or the Terminal's line.
use super::*;
use crate::sysabi::{SURF_EV_DROP_TEXT, SURF_PTR_AWAY, SURF_PTR_OVER};

/// What is held in Files: the item under the pointer, where the button went down, whether the pointer has moved since, and
/// whether the item was chosen before.
pub(super) struct Dragged { pub path: String, pub item: usize, pub x: i32, pub y: i32, pub moved: bool, pub again: bool }

/// Text that is held: where the button went down, whether the pointer has moved since, the number a program knows it by,
/// and the program window it is over.
pub(super) struct DraggedText { text: String, x: i32, y: i32, moved: bool, token: u32, over: Option<u32> }

/// Waits for the program it was let go over: the surface, the number, and a file's path or the text.
pub(super) struct Drop { id: u32, token: u32, what: String, text: bool }

/// The label beside the pointer.
pub(super) struct Label { text: String, x: i32, y: i32, w: i32 }

/// A press that moves this far (pixels) becomes a drag.
pub(super) const DRAG_START: i32 = 8;
const LABEL_H: i32 = 26;
const LABEL_MAX: f32 = 240.0;
/// Where the label stands from the pointer's tip.
const LABEL_AT: (i32, i32) = (16, 18);

impl Desktop {
    fn next_token(&mut self) -> u32 { self.next_drop = self.next_drop.wrapping_add(1).max(1); self.next_drop }
    pub(super) fn far(&self, x: i32, y: i32) -> bool { (self.cursor.0 - x).abs() > DRAG_START || (self.cursor.1 - y).abs() > DRAG_START }

    // ------------------------------------------------------------ the label

    pub(super) fn show_label(&mut self, text: &str) {
        self.label_shows();
        let line: String = text.trim().lines().next().unwrap_or("").chars().map(|c| if c.is_control() { ' ' } else { c }).take(200).collect();
        let text = self.fonts.fit(crate::text::Face::Regular, 13.0, &line, LABEL_MAX, "\u{2026}");
        let w = libm::ceilf(self.fonts.measure(crate::text::Face::Regular, 13.0, &text, 0.0)) as i32 + 20;
        self.label = Some(Label { text, x: self.cursor.0 + LABEL_AT.0, y: self.cursor.1 + LABEL_AT.1, w });
        self.label_shows();
    }
    /// Its pixels are to be presented again.
    fn label_shows(&mut self) {
        let Some(l) = &self.label else { return };
        let r = Rect::new(l.x as f32, l.y as f32, l.w as f32, LABEL_H as f32);
        self.present_anywhere(r);
    }
    fn label_moves(&mut self) {
        self.label_shows();
        let to = (self.cursor.0 + LABEL_AT.0, self.cursor.1 + LABEL_AT.1);
        if let Some(l) = &mut self.label { (l.x, l.y) = to; }
        self.label_shows();
    }
    pub(super) fn label_goes(&mut self) { self.label_shows(); self.label = None; }
    /// It stands under a point, with its middle there.
    pub(super) fn label_under(&mut self, x: f32, y: f32) {
        self.label_shows();
        if let Some(l) = &mut self.label { (l.x, l.y) = (x as i32 - l.w / 2, y as i32); }
        self.label_shows();
    }
    /// Where something beside the pointer is drawn: on every output it reaches, the part of the picture and how far it is moved there.
    pub(super) fn on_outputs(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<((usize, usize, usize, usize), (i32, i32))> {
        let mut on = vec![((0, 0, if self.comp.fold.is_some() { self.w } else { self.comp.back.w }, self.h), (0, 0))];
        if let Some(f) = self.comp.fold {
            for p in f.parts().iter().filter(|p| p.reaches(x0, y0, x1, y1)) { let c = p.canvas(); on.push(((c.0 as usize, 0, c.2 as usize, (c.3 as usize).min(self.h)), p.shift())); }
        }
        on
    }

    pub(super) fn draw_label(&mut self) {
        let Some(l) = &self.label else { return };
        let (x0, y0, x1, y1) = (l.x, l.y, l.x + l.w, l.y + LABEL_H);
        let clip = self.comp.back.clip();
        for (c, (dx, dy)) in self.on_outputs(x0, y0, x1, y1) {
            self.comp.back.set_clip(Some(c));
            let (x, y) = ((x0 + dx) as f32, (y0 + dy) as f32);
            self.comp.back.fill_rrect(x, y, l.w as f32, LABEL_H as f32, 7.0, self.accent, 0.94);
            self.fonts.draw(&mut self.comp.back, crate::text::Face::Regular, 13.0, x + 10.0, y + 17.5, &l.text, WHITE, 1.0, 0.0);
        }
        self.comp.back.set_clip(Some(clip));
    }

    /// What is dragged is let go of without going anywhere. False: nothing is.
    pub(super) fn drag_ends(&mut self) -> bool {
        self.file_drag = None;
        self.shelf_passed_by();
        let icon = self.shelf_gives_up();
        if self.files.over.take().is_some() { self.mark_content(App::Files); }
        if let Some(id) = self.text_drag.take().and_then(|d| d.over) { self.pointer_event(id, SURF_PTR_AWAY, (0, 0)); }
        if self.label.is_none() { return icon; }
        self.label_goes();
        true
    }

    // ------------------------------------------------------------ on the way

    /// The pointer moved with something of Files held.
    pub(super) fn file_moved(&mut self) -> Redraw {
        let Some(d) = &self.file_drag else { return Redraw::Cursor };
        if !d.moved {
            if !self.far(d.x, d.y) { return Redraw::Cursor; }
            let name = d.path.rsplit('/').next().unwrap_or("").to_string();
            self.trace.push(format!("drag: {} from Files", name));
            let n = self.files.chosen().len();
            self.show_label(&if n > 1 { crate::theme::tr("{} items").replace("{}", &format!("{n}")) } else { name });
            if let Some(d) = &mut self.file_drag { d.moved = true; }
        }
        self.label_moves();
        let over = self.files_over().map(|o| o.1);
        if over != self.files.over { self.files.over = over; self.mark_content(App::Files); }
        self.shelf_passed(true);
        Redraw::Full
    }

    /// A press on what is selected in the Terminal: it is dragged if the pointer moves, and let go of if it does not.
    pub(super) fn hold_text(&mut self, text: String) {
        if text.len() > SURF_CLIP_MAX { return; }
        let token = self.next_token();
        self.text_drag = Some(DraggedText { text, x: self.cursor.0, y: self.cursor.1, moved: false, token, over: None });
    }

    /// The pointer moved with text held.
    pub(super) fn text_moved(&mut self) -> Redraw {
        let Some(d) = &self.text_drag else { return Redraw::Cursor };
        if !d.moved {
            if !self.far(d.x, d.y) { return Redraw::Cursor; }
            let (text, n) = (d.text.clone(), d.text.chars().count());
            self.trace.push(format!("drag: {} character(s) from Terminal", n));
            self.show_label(&text);
        }
        self.label_moves();
        // The program under it shows where the text would go.
        let to = self.under_pointer().and_then(|i| self.client_here(i));
        let Some(d) = &mut self.text_drag else { return Redraw::Full };
        d.moved = true;
        let before = core::mem::replace(&mut d.over, to.map(|t| t.0));
        if let Some(old) = before.filter(|o| Some(*o) != to.map(|t| t.0)) { self.pointer_event(old, SURF_PTR_AWAY, (0, 0)); }
        if let Some((id, at)) = to { self.pointer_event(id, SURF_PTR_OVER, at); }
        self.shelf_passed(false);
        Redraw::Full
    }

    /// The program of surface `id`, in whose content the button is held, gives the text the person drags out of it (ABI
    /// 1.34). The answer has the number a drop of it comes with; the rest of the press is the desktop's.
    pub fn surface_drag(&mut self, id: u32, text: String) -> (String, Redraw) {
        if self.client_title(id).is_none() { return (err(Errno::NoEnt, "no such surface"), Redraw::None); }
        if self.locked.is_some() || !self.button || self.press_client.map(|c| c.0) != Some(id) { return (err(Errno::Acces, "only while the button is held that was pressed in the window"), Redraw::None); }
        if text.is_empty() || text.len() > SURF_CLIP_MAX { return (err(Errno::Inval, "a drag has 1 to 16384 bytes of text"), Redraw::None); }
        self.press_client = None;
        // The text itself is never logged: it is the person's.
        self.trace.push(format!("drag: {} character(s) from surface {}", text.chars().count(), id));
        self.show_label(&text);
        let token = self.next_token();
        self.text_drag = Some(DraggedText { text, x: self.cursor.0, y: self.cursor.1, moved: true, token, over: None });
        self.text_moved();
        (format!("ok {}", token), Redraw::Full)
    }

    // ------------------------------------------------------------ let go

    /// The window the pointer is on, unless the bar or the shelf is.
    fn under_pointer(&self) -> Option<usize> {
        let (x, y) = (self.cursor.0 as f32, self.cursor.1 as f32);
        let ox = self.over_x(x);
        if (x >= 0.0 && x < self.w as f32 && y >= 0.0 && y < BAR_H) || self.shelf_place().contains(ox, y) { return None; }
        (0..self.wins.len()).rev().find(|&i| !self.wins[i].min && self.wins[i].r.contains(x, y))
    }
    /// The program of window `i` and the pointer's place in its content.
    fn client_here(&self, i: usize) -> Option<(u32, (i32, i32))> {
        let App::Client(slot) = self.wins[i].app else { return None };
        let c = self.clients.iter().find(|c| c.slot == slot)?;
        let at = self.client_point(slot).filter(|&(x, y)| x >= 0 && y >= 0)?;
        Some((c.id, at))
    }
    /// Offers something to a program, once, and brings its window `i` to the front.
    fn offer(&mut self, i: usize, (id, (x, y)): (u32, (i32, i32)), token: u32, what: String, text: bool) {
        if self.drops.len() >= SURF_DROPS_MAX { self.drops.remove(0); }
        self.drops.push(Drop { id, token, what, text });
        if i + 1 != self.wins.len() { self.raise(i); }
        let at = (x.clamp(0, u16::MAX as i32) as u32 | (y.clamp(0, u16::MAX as i32) as u32) << 16) as i32;
        self.surface_events.push((id, if text { SURF_EV_DROP_TEXT } else { SURF_EV_DROP }, token as i32, at));
    }

    pub(super) fn drops_of_gone(&mut self, id: u32) { self.drops.retain(|d| d.id != id); }

    /// Types the first line of a text into the Terminal. Nothing is run by it. Returns how many characters.
    pub(super) fn term_type(&mut self, text: &str, p: &dyn Provider) -> usize {
        let line: String = text.lines().next().unwrap_or("").chars().filter(|c| !c.is_control()).collect();
        for c in line.chars() { self.term.edit(Key::Char(c)); }
        self.term.scroll = 0;
        self.hide_secret(p);
        self.mark_content(App::Terminal);
        line.chars().count()
    }

    /// Types the paths of files into the Terminal.
    pub(super) fn term_paths(&mut self, all: &[String], p: &dyn Provider) {
        // A name with a quotation mark or a line break in it cannot be written on a line.
        let mut line = String::new();
        for f in all.iter().filter(|f| !f.contains(|c: char| c == '"' || c.is_control())) {
            if f.contains(char::is_whitespace) { line.push_str(&format!("\"{}\" ", f)); } else { line.push_str(&format!("{} ", f)); }
        }
        if self.term.input.chars().last().is_some_and(|c| !c.is_whitespace()) { line.insert(0, ' '); }
        self.term_type(&line, p);
    }

    /// Files dragged out of Files were let go: on the shelf, in a folder or place there, on the Terminal, whose line gets their paths, or on a
    /// program window's content.
    pub(super) fn drop_file(&mut self, path: String, p: &mut dyn Provider) {
        self.label_goes();
        let name = path.rsplit('/').next().unwrap_or("").to_string();
        // All that was chosen with it comes along.
        let all: Vec<String> = self.files.chosen().into_iter().map(|i| Self::join(&self.files.path, &self.files.items[i].name)).collect();
        if self.shelf_dropped(&all, p) { return; }
        let Some(i) = self.under_pointer() else { self.trace.push(format!("drop: {} on the desktop (nothing takes it)", name)); return };
        match self.wins[i].app {
            App::Files => {
                match self.files_over() { Some((dir, _)) => self.files_dropped(all, &dir, p), None => self.trace.push(format!("drop: {} beside the folders of Files", name)) }
                return;
            }
            App::Terminal => {
                if i + 1 != self.wins.len() { self.raise(i); }
                self.term_paths(&all, p);
                self.trace.push(format!("drop: {} on Terminal ({} path(s))", name, all.len()));
                return;
            }
            _ => {}
        }
        if self.files.items.iter().any(|i| i.folder && i.name == name) && self.files.path == aurafs_parent(&path) { self.trace.push(format!("drop: {} is a folder (programs take files)", name)); return; }
        let App::Client(_) = self.wins[i].app else { self.trace.push(format!("drop: {} on {} (it takes no drops)", name, self.wins[i].app.name())); return };
        let title = self.window_title(self.wins[i].app);
        let Some(to) = self.client_here(i) else { self.trace.push(format!("drop: {} on the title of \"{}\"", name, title)); return };
        let token = self.next_token();
        self.offer(i, to, token, path, false);
        self.trace.push(format!("drop: {} on app window \"{}\" (token {})", name, title, token));
    }

    /// Text was let go: on a program window's content, or on the Terminal.
    pub(super) fn drop_text(&mut self, p: &dyn Provider) -> Redraw {
        let Some(d) = self.text_drag.take() else { return Redraw::None };
        if !d.moved {
            // A click in what is selected lets go of it.
            self.term.sel = None;
            self.mark_content(App::Terminal);
            return Redraw::Full;
        }
        self.label_goes();
        self.shelf_passed_by();
        let n = d.text.chars().count();
        let Some(i) = self.under_pointer() else { self.trace.push(format!("drop: {} character(s) on the desktop (nothing takes them)", n)); return Redraw::Full };
        let app = self.wins[i].app;
        let line = match (app, self.client_here(i)) {
            (App::Terminal, _) => {
                if i + 1 != self.wins.len() { self.raise(i); }
                let n = self.term_type(&d.text, p);
                format!("drop: {} character(s) on Terminal", n)
            }
            (App::Client(_), Some(to)) => {
                self.offer(i, to, d.token, d.text, true);
                format!("drop: {} character(s) on app window \"{}\" (token {})", n, self.window_title(app), d.token)
            }
            _ => format!("drop: {} character(s) on {} (it takes no text)", n, app.name()),
        };
        self.trace.push(line);
        Redraw::Full
    }

    /// The program of surface `id` takes the file (ABI 1.23) or the text (ABI 1.34) dropped on its window with `token`; once.
    pub fn surface_drop(&mut self, id: u32, token: u32, text: bool) -> String {
        let Some(k) = self.drops.iter().position(|d| (d.id, d.token, d.text) == (id, token, text)) else { return err(Errno::NoEnt, "no such drop (each is taken once)") };
        let what = self.drops.remove(k).what;
        self.trace.push(format!("drop: surface {} took drop {}", id, token));
        format!("ok {}", what)
    }
}
