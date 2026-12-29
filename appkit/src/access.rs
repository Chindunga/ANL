//! What is in the window, for the screen reader (1.3): each control's role, name, value and state. The runner tells the
//! system whenever it changes (ABI 1.30). Text fields and areas say how much they hold and where the caret is, never
//! what: what is typed may be a secret. Names and values that can be the person's own content are marked, so that they
//! are said and not logged.
use crate::area;
use crate::edit::text_of;
use crate::ui::{byte_at, Kind, Rect, Ui, AREA_PAD, AREA_TOP, FIELD_PAD};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use gfx::a11y::{self, Node, Role, CHECKED, DISABLED, FOCUSED, OWN_NAME, OWN_VALUE, SELECTED, UNCHECKED};

fn at(r: Rect) -> gfx::desktop::Rect { gfx::desktop::Rect::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32) }

impl Ui {
    /// The window's controls as the screen reader is told of them (1.3).
    pub fn access(&self) -> Vec<Node> {
        // An open menu or list of choices has every key.
        let open = self.popup.as_ref().map(|p| p.owner);
        (0..self.widgets.len()).filter(|&i| self.visible(self.widgets[i].id) && !matches!(self.widgets[i].kind, Kind::MenuBar { outside: true, .. })).map(|i| {
            let mut n = self.describe(i, self.focus == Some(i) && open.is_none(), open == Some(i));
            if let Some((_, about)) = self.about.iter().find(|a| a.0 == self.widgets[i].id) { n.name = format!("{} {}", about, n.name); n.states |= OWN_NAME; }
            n
        }).collect()
    }
    /// The same as the system takes it (`SURF_ACCESS`).
    pub fn access_text(&self) -> String { a11y::encode(&self.access()) }

    fn describe(&self, i: usize, focused: bool, open: bool) -> Node {
        let w = &self.widgets[i];
        let on = if focused { FOCUSED } else { 0 } | if w.enabled { 0 } else { DISABLED };
        let node = |role, name: &str| Node::new(role, name, at(w.rect));
        match &w.kind {
            Kind::Label => node(Role::Label, &w.text).states(OWN_NAME),
            Kind::Button => node(Role::Button, &w.text).states(on),
            Kind::CheckBox { checked } => node(Role::CheckBox, &w.text).states(on | if *checked { CHECKED } else { UNCHECKED }),
            Kind::Image { .. } => node(Role::Image, &w.text).states(OWN_NAME),
            // With the keyboard it has its caret in it, which the magnifier follows.
            Kind::TextField { .. } | Kind::TextArea { editable: true, .. } => {
                let n = node(Role::TextField, &w.text).value(self.amount(i)).states(on);
                if open { return n.child(self.text_menu_node()); }
                match self.caret_rect(i).filter(|_| focused) { Some(r) => n.child(Node::caret(at(r))), None => n }
            }
            // What is only read is read out a line at a time, as it scrolls.
            Kind::TextArea { text, top, .. } => {
                let ls = self.area_lines(i);
                let n = (*top).min(ls.len() - 1);
                let n = node(Role::TextField, &w.text).value(format!("line {} of {}: {}", n + 1, ls.len(), text[ls[n].0..ls[n].1].trim_end())).states(on | OWN_VALUE);
                if open { n.child(self.text_menu_node()) } else { n }
            }
            Kind::List { items, selected, .. } => {
                let (_, rows, top) = self.extent(i).unwrap_or((0, 0, 0));
                let mut list = node(Role::List, &w.text).value(format!("{} items", items.len())).states(on & DISABLED | if selected.is_none() { on } else { 0 });
                // The rows that show, and the one selected wherever it is.
                for (k, t) in items.iter().enumerate().filter(|(k, _)| (top..top + rows).contains(k) || *selected == Some(*k)) {
                    let sel = *selected == Some(k);
                    let r = Rect::new(w.rect.x, w.rect.y + (k as i32 - top as i32) * self.row_h(), w.rect.w, self.row_h());
                    list = list.child(Node::new(Role::ListItem, t.as_str(), at(r)).pos(k, items.len()).states(OWN_NAME | if sel { SELECTED | on } else { 0 }));
                }
                list
            }
            Kind::Choice { items, selected } => {
                let mut c = node(Role::Choice, &w.text).value(selected.and_then(|s| items.get(s)).cloned().unwrap_or_default()).states(on | OWN_VALUE);
                if open { for n in self.open_items() { c = c.child(n.states(OWN_NAME)); } }
                c
            }
            Kind::MenuBar { menus, at: now, .. } => {
                let mut bar = node(Role::MenuBar, &w.text);
                for (k, m) in menus.iter().enumerate() {
                    let mut n = Node::new(Role::Menu, m.title.as_str(), at(self.title_rect(i, k))).pos(k, menus.len()).states(if *now == k { on } else { 0 });
                    if open && self.popup.as_ref().is_some_and(|p| p.menu == k) {
                        n = self.with_open_items(n);
                    }
                    bar = bar.child(n);
                }
                bar
            }
        }
    }

    /// A menu with the items that show; the keyboard is on it while it is on none of them.
    fn with_open_items(&self, mut n: Node) -> Node {
        let items = self.open_items();
        if items.iter().all(|n| n.states & FOCUSED == 0) { n = n.states(FOCUSED); }
        for c in items { n = n.child(c); }
        n
    }
    fn text_menu_node(&self) -> Node { self.with_open_items(Node::new(Role::Menu, self.tr("Edit"), at(self.popup.as_ref().map_or(Rect::default(), |p| p.area())))) }

    /// Where the caret of a text control shows in the window; None when it is scrolled away.
    pub(crate) fn caret_rect(&self, i: usize) -> Option<Rect> {
        let r = self.widgets[i].rect;
        match &self.widgets[i].kind {
            Kind::TextField { text, caret } => {
                let (row, from) = self.row(i, (0, text.len()));
                Some(Rect::new(r.x + (FIELD_PAD + from + row.x(byte_at(text, *caret))) as i32, r.y, 2, r.h))
            }
            Kind::TextArea { text, caret, top, .. } => {
                let (ls, at) = (self.area_lines(i), byte_at(text, *caret));
                let l = area::line_of(&ls, at);
                let row = l.checked_sub(*top).filter(|&k| k < self.area_shape(i).1)?;
                let (line, from) = self.row(i, ls[l]);
                Some(Rect::new(r.x + AREA_PAD + (from + line.x(at - ls[l].0)) as i32, r.y + AREA_TOP + row as i32 * self.line_h(), 2, self.line_h()))
            }
            _ => None,
        }
    }

    /// How much text a control holds, where the caret is unless it is at the end, and how much is selected.
    fn amount(&self, i: usize) -> String {
        let Some((text, caret)) = text_of(&self.widgets[i].kind) else { return String::new() };
        let len = text.chars().count();
        let mut v = a11y::secret_value(len);
        if let Some((a, b)) = self.selection(self.widgets[i].id) { return format!("{}, {} selected", v, b - a); }
        if text.contains('\n') {
            let ls = self.area_lines(i);
            v.push_str(&format!(", line {} of {}", area::line_of(&ls, byte_at(text, caret)) + 1, ls.len()));
        }
        if caret < len { v.push_str(&format!(", caret at {}", caret)); }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, Key, Way};
    use crate::menu::Menu;
    use crate::theme::Theme;
    use gfx::intl;
    use alloc::vec;

    fn key(u: &mut Ui, k: Key) { u.event(&Event::Key(k)); }
    /// What the reader says for the control with the keyboard, and what of it is logged.
    fn said(u: &Ui) -> (String, String) {
        let t = a11y::decode(&u.access_text(), 320, 400).expect("the system takes it");
        assert!(t.iter().map(Node::count_focused).sum::<usize>() <= 1);
        t.iter().find_map(Node::focused).map(|n| (n.announce(&intl::DEFAULT), n.announce_logged(&intl::DEFAULT))).unwrap_or_default()
    }
    fn both(s: &str) -> (String, String) { (s.into(), s.into()) }

    #[test]
    fn a_button_says_what_it_answers() {
        let mut u = Ui::new(200, 100, crate::theme::Theme::default());
        u.button(1, Rect::new(0, 0, 80, 28), "Cancel");
        u.set_about(1, "Replace a.txt?");
        assert_eq!((u.access()[0].name.as_str(), u.access()[0].states & OWN_NAME), ("Replace a.txt? Cancel", OWN_NAME));
        u.set_about(1, "");
        assert_eq!((u.access()[0].name.as_str(), u.access()[0].states & OWN_NAME), ("Cancel", 0));
    }

    #[test]
    fn the_caret_is_where_it_is_drawn() {
        let caret = |u: &Ui| a11y::decode(&u.access_text(), 320, 400).unwrap().iter().find_map(|n| n.focused()?.children.iter().find(|c| c.is_caret()).map(|c| c.bounds));
        let mut u = Ui::new(320, 400, Theme::default());
        u.text_field(1, Rect::new(10, 50, 100, 28), "Name");
        u.text_area(2, Rect::new(10, 100, 200, 52), "Notes");
        assert_eq!(caret(&u), None, "no control has the keyboard");
        u.focus(Some(1));
        let empty = caret(&u).unwrap();
        assert!(empty.x > 10.0 && empty.x < 24.0 && (empty.y, empty.h) == (50.0, 28.0), "{empty:?}");
        key(&mut u, Key::Char('w'));
        assert!(caret(&u).unwrap().x > empty.x);
        for _ in 0..60 { key(&mut u, Key::Char('w')); }
        let end = caret(&u).unwrap();
        assert!(end.x > 90.0 && end.x < 110.0, "in the field however long the text: {end:?}");
        // In an area it goes down with the lines until they scroll.
        u.focus(Some(2));
        let (first, mut last) = (caret(&u).unwrap(), 0.0);
        assert!(first.y >= 100.0 && first.x < 30.0);
        for _ in 0..5 { key(&mut u, Key::Enter); last = caret(&u).unwrap().y; }
        assert!(last > first.y && last + first.h <= 152.0, "{first:?} {last}");
    }

    #[test]
    fn each_control_is_said() {
        let mut u = Ui::new(320, 400, Theme::default());
        u.menu_bar(1, Rect::new(0, 0, 320, 28), vec![Menu::new("File", &["New\tCtrl+N", "-", "Quit"]), Menu::new("Edit", &["Copy"])]);
        u.label(2, Rect::new(10, 30, 200, 20), "Hello, Ada");
        u.text_field(3, Rect::new(10, 50, 200, 28), "Name");
        u.check_box(4, Rect::new(10, 80, 200, 28), "Dark", false);
        u.button(5, Rect::new(10, 110, 200, 28), "Save");
        u.list(6, Rect::new(10, 140, 200, 72), (0..9).map(|n| format!("Letter {n}")).collect());
        u.set_caption(6, "Letters");
        u.text_area(7, Rect::new(10, 220, 200, 52), "Notes");
        u.text_view(8, Rect::new(10, 280, 200, 52), "Dear Ada,\nall is well.\nYours\n");
        u.set_caption(8, "The letter");
        u.choice(9, Rect::new(10, 340, 200, 28), vec!["Small".into(), "Large".into()], Some(1), "Size");
        u.set_item_enabled(1, 0, 0, false);
        assert_eq!(said(&u), both(""), "no control has the keyboard");
        u.focus(Some(3));
        assert_eq!(said(&u), both("Name, text field, 0 characters"));
        for c in "secret".chars() { key(&mut u, Key::Char(c)); }
        key(&mut u, Key::Left);
        assert_eq!(said(&u), both("Name, text field, 6 characters, caret at 5"));
        for _ in 0..2 { key(&mut u, Key::Select(Way::Left)); }
        assert_eq!(said(&u), both("Name, text field, 6 characters, 2 selected"));
        assert!(!u.access_text().contains("secret"), "what was typed is not told");
        key(&mut u, Key::Tab);
        assert_eq!(said(&u), both("Dark, check box, not checked"));
        key(&mut u, Key::Char(' '));
        assert_eq!(said(&u), both("Dark, check box, checked"));
        key(&mut u, Key::Tab);
        assert_eq!(said(&u), both("Save, button"));
        key(&mut u, Key::Tab);
        assert_eq!(said(&u), both("Letters, list, 9 items"));
        for _ in 0..5 { key(&mut u, Key::Down); }
        assert_eq!(said(&u), ("Letter 4, list item, selected, 5 of 9".into(), "list item, selected, 5 of 9".into()));
        key(&mut u, Key::Tab);
        for c in "one\ntwo".chars() { key(&mut u, if c == '\n' { Key::Enter } else { Key::Char(c) }); }
        assert_eq!(said(&u), both("Notes, text field, 7 characters, line 2 of 2"));
        key(&mut u, Key::Tab);
        assert_eq!(said(&u), ("The letter, text field, line 1 of 4: Dear Ada,".into(), "The letter, text field".into()));
        key(&mut u, Key::Down);
        assert_eq!(said(&u).0, "The letter, text field, line 2 of 4: all is well.");
        key(&mut u, Key::Tab);
        assert_eq!(said(&u), ("Size, choice, Large".into(), "Size, choice".into()));
        key(&mut u, Key::Enter);
        assert_eq!(said(&u), ("Large, list item, 2 of 2".into(), "list item, 2 of 2".into()));
        key(&mut u, Key::Escape);
        // A menu, then what is in it: the line between groups does not count.
        key(&mut u, Key::Tab);
        assert_eq!(said(&u), both("File, menu, 1 of 2"));
        key(&mut u, Key::Enter);
        assert_eq!(said(&u), both("Quit, menu item, 2 of 2"));
        key(&mut u, Key::Home);
        key(&mut u, Key::Right);
        assert_eq!(said(&u), both("Copy, menu item, 1 of 1"));
        // Every control is told, also those that cannot be used.
        u.set_enabled(5, false);
        let t = u.access();
        assert_eq!(t.len(), 9);
        assert_eq!(t[4].announce(&intl::DEFAULT), "Save, button, not available");
        assert_eq!((t[1].name.as_str(), t[1].states), ("Hello, Ada", OWN_NAME));
    }
}
