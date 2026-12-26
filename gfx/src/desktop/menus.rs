//! The bar's menus at work: what each has for the window in front, the pointer and the keyboard in them, and what an
//! item does. Almost every item is something a key, a button or a click does too.
use super::place::Spot;
use super::*;
use crate::menubar::{self, Cmd, Item, Menu};

const EDIT: usize = 1;

impl Desktop {
    /// Which menus the bar has. A program's window has File and Edit of its own.
    pub(super) fn menu_titles(&self) -> Vec<usize> {
        let front = self.focused();
        let edits = matches!(front, Some(App::Terminal | App::Files | App::Notes));
        (0..menubar::TITLES.len()).filter(|&t| match t { 0 => !matches!(front, Some(App::Client(_))), EDIT => edits, _ => true }).collect()
    }

    fn menu_items(&self, title: usize) -> Vec<Item> {
        let front = self.focused();
        let at = front.and_then(|a| self.idx(a));
        let is = |a: App| front == Some(a);
        let mut v = Vec::new();
        match menubar::TITLES[title] {
            "File" => {
                v.push(Item::new("New Text Document", Cmd::NewText));
                if is(App::Files) {
                    let chosen = self.files.sel.is_some();
                    let bin = self.in_trash(&self.files.path);
                    v.push(Item::new("New Folder\u{2026}", Cmd::File(Ask::Folder)).keys("Ctrl+N").on(!bin));
                    v.push(Item::new("Open", Cmd::Open).keys("Enter").on(chosen).part());
                    v.push(Item::new("Rename\u{2026}", Cmd::File(Ask::Rename)).keys("F2").on(chosen && self.files.more.is_empty()));
                    v.push(Item::new("Print\u{2026}", Cmd::Print).keys("Ctrl+P").on(self.files.printable().is_some()));
                    if self.trash_open() { v.push(Item::new("Put Back", Cmd::PutBack).on(chosen).part()); }
                    if self.trash_takes() { v.push(Item::new("Move to Trash", Cmd::Trash).keys("Delete").on(chosen).part()); }
                    let good = Item::new("Delete\u{2026}", Cmd::File(Ask::Delete)).keys(if self.trash_takes() { "Shift+Delete" } else { "Delete" }).on(chosen);
                    v.push(if self.trash_takes() || self.trash_open() { good } else { good.part() });
                    if self.trash_open() { v.push(Item::new("Empty Trash\u{2026}", Cmd::File(Ask::Empty)).on(!self.files.items.is_empty())); }
                }
                if is(App::Notes) {
                    let on = !self.notes.path.is_empty();
                    v.push(Item::new("Edit in Text Editor", Cmd::EditNotes).keys("Ctrl+E").on(on));
                    v.push(Item::new("Print\u{2026}", Cmd::Print).keys("Ctrl+P").on(on).part());
                }
            }
            "Edit" => match front {
                Some(App::Terminal) => {
                    v.push(Item::new("Copy", Cmd::Copy).keys("Ctrl+Shift+C").on(self.term.span().is_some()));
                    v.push(Item::new("Paste", Cmd::Paste).keys("Ctrl+V").on(!self.clipboard.is_empty()));
                    v.push(Item::new("Select All", Cmd::SelectAll).on(!self.term.lines.is_empty()));
                }
                Some(App::Files) => {
                    let chosen = self.files.sel.is_some();
                    v.push(Item::new("Cut", Cmd::Cut).keys("Ctrl+X").on(chosen));
                    v.push(Item::new("Copy", Cmd::Copy).keys("Ctrl+C").on(chosen));
                    v.push(Item::new("Paste", Cmd::Paste).keys("Ctrl+V").on(self.files_can_paste()));
                    v.push(Item::new("Select All", Cmd::SelectAll).keys("Ctrl+A").on(!self.files.items.is_empty()));
                    v.push(Item::new("Copy Path", Cmd::CopyPath).part());
                }
                Some(App::Notes) => v.push(Item::new("Copy All", Cmd::CopyAll).on(!self.notes.text.is_empty() && self.notes.text.len() <= SURF_CLIP_MAX)),
                _ => {}
            },
            "View" => {
                if is(App::Terminal) { v.push(Item::new("Clear", Cmd::Clear).keys("Ctrl+L")); }
                if is(App::TaskManager) { v.extend(TaskView::ALL.map(|t| Item::new(t.label(), Cmd::Tasks(t)).tick(self.tasks.view == t))); }
                v.push(Item::new("Dark Appearance", Cmd::Dark).tick(self.dark).part());
                v.push(Item::new("Zoom In", Cmd::Zoom(1)).keys("Super+=").on(self.zoom < ZOOM_MAX).part());
                v.push(Item::new("Zoom Out", Cmd::Zoom(-1)).keys("Super+-").on(self.zoom > 1));
                v.push(Item::new("Actual Size", Cmd::Zoom(0)).keys("Super+0").on(self.zoom > 1));
            }
            "Go" => {
                if is(App::Files) { v.push(Item::new("Enclosing Folder", Cmd::Up).keys("Backspace").on(self.files.path != "/")); }
                for (_, places) in apps::RAIL_ITEMS.iter() {
                    for (k, (name, path, _)) in places.iter().enumerate() {
                        let it = Item::new(name, Cmd::Folder(path));
                        v.push(if k == 0 { it.part() } else { it });
                    }
                }
                v.push(Item::new("Applications", Cmd::Folder(apppkg::SYSTEM_APPS)));
                v.push(Item::new("Software", Cmd::App(App::Software)).part());
                v.push(Item::new("Settings", Cmd::App(App::Settings)));
                v.push(Item::new("Task Manager", Cmd::App(App::TaskManager)).keys("Ctrl+Shift+Esc"));
                v.push(Item::new("Notifications", Cmd::Notifications).keys("Super+N").part());
                v.push(Item::new("Wi-Fi Networks", Cmd::Wifi));
                v.push(Item::new("Lock Screen", Cmd::Lock).keys("Super+L"));
            }
            "Window" => {
                let any = front.is_some();
                let placed = at.and_then(|i| self.wins[i].placed).map(|p| p.1);
                let sizes = front.is_some_and(|a| self.size_range(a).is_some());
                v.push(Item::new("Minimise", Cmd::Minimise).keys(if placed.is_none() { "Super+Down" } else { "" }).on(any));
                v.push(Item::new(if placed == Some(Spot::Full) { "Restore" } else { "Maximise" }, Cmd::Maximise).keys("Super+Up").on(sizes));
                v.push(Item::new("Left Half", Cmd::Half(false)).keys("Super+Left").on(any).tick(placed == Some(Spot::Left)));
                v.push(Item::new("Right Half", Cmd::Half(true)).keys("Super+Right").on(any).tick(placed == Some(Spot::Right)));
                v.push(Item::new("Move", Cmd::Move).keys("Alt+F7").on(any));
                v.push(Item::new("Size", Cmd::Size).keys("Alt+F8").on(sizes));
                v.push(Item::new("Next Window", Cmd::Next).keys("Alt+Tab").on(self.wins.iter().filter(|w| !w.min).count() > 1));
                v.push(Item::new("Close Window", Cmd::Close).keys("Alt+F4").on(any));
                // The built-in apps in their order, then program windows in the order they opened.
                let apps = App::ALL.into_iter().filter(|&a| self.idx(a).is_some()).map(|a| (a, String::from(crate::theme::tr(a.name()))));
                let programs = self.clients.iter().map(|c| (App::Client(c.slot), c.title.clone()));
                for (k, (a, title)) in apps.chain(programs).enumerate() {
                    let mut it = Item::new("(a window)", Cmd::Window(a)).tick(is(a));
                    it.text = title;
                    it.part = k == 0;
                    v.push(it);
                }
            }
            _ => {
                v.push(Item::new("Keyboard Shortcuts", Cmd::Keys));
                v.push(Item::new("Find", Cmd::Find).keys("Super+Space"));
                v.push(Item::new("Accessibility", Cmd::Page(4)).part());
                v.push(Item::new("About AuroraOS", Cmd::Page(0)));
            }
        }
        v
    }

    /// The bar's menu under this point.
    pub(super) fn menu_under(&self, x: f32, y: f32) -> Option<usize> { self.bar_menus.iter().find(|m| m.1.contains(x, y)).map(|m| m.0) }

    /// Opens a menu; from the keyboard its first item is chosen already.
    pub(super) fn open_menu(&mut self, title: usize, keyboard: bool, p: &mut dyn Provider) {
        let Some(spot) = self.bar_menus.iter().find(|m| m.0 == title).map(|m| m.1) else { return };
        if self.menu.is_none() {
            if self.centre.open { self.set_centre(false); }
            if self.wifi.is_some() { self.set_wifi(false, p); }
            if self.find_open { self.set_find(false, p); }
            if self.shelf_focus.is_some() { self.set_shelf_focus(None); }
            if self.switcher.is_some() { self.hide_switcher(); }
        }
        let held = self.menu.as_ref().is_some_and(|m| m.held);
        self.drop_menu();
        let items = self.menu_items(title);
        let front = self.focused();
        let mut m = Menu::new(&mut self.fonts, title, spot, items, front, self.w as f32, self.h as f32);
        m.held = held;
        if keyboard { m.sel = m.step(false); }
        self.trace.push(format!("menu: {} ({} item(s))", menubar::TITLES[title], m.items.len()));
        self.present_rect(m.extent());
        self.menu = Some(m);
    }

    fn drop_menu(&mut self) { if let Some(m) = self.menu.take() { self.present_rect(m.extent()); } }

    pub(super) fn close_menu(&mut self) {
        if self.menu.is_none() { return; }
        self.drop_menu();
        self.trace.push(String::from("menu: closed"));
    }

    /// A menu goes when another window comes to the front, or something else asks for the keys.
    pub(super) fn settle_menu(&mut self) {
        let Some(m) = &self.menu else { return };
        if m.front != self.focused() || self.find_open || self.centre.open || self.wifi.is_some() || self.sheet.is_some() || self.asking.is_some() || self.prompt.is_some() || self.elevate.is_some() { self.close_menu(); }
    }

    fn menu_sel(&mut self, sel: Option<usize>) -> Redraw {
        let Some(m) = self.menu.as_mut().filter(|m| m.sel != sel) else { return Redraw::None };
        m.sel = sel;
        let r = m.extent();
        self.present_rect(r);
        Redraw::Full
    }

    /// Every event while a menu is open. None: the menu is gone, and the event is for the desktop.
    pub(super) fn menu_event(&mut self, ev: Event, p: &mut dyn Provider) -> Option<Redraw> {
        let m = self.menu.as_ref()?;
        let title = m.title;
        Some(match ev {
            Event::Pointer { x, y } => {
                self.cursor = self.onto_outputs(x, y);
                let (x, y) = (self.cursor.0 as f32, self.cursor.1 as f32);
                match self.menu_under(x, y) {
                    Some(t) if t != title => { self.open_menu(t, false, p); return Some(Redraw::Full); }
                    Some(_) => return Some(Redraw::Cursor),
                    None => {}
                }
                let m = self.menu.as_ref()?;
                // Beside the menu, what the keyboard chose stays.
                let sel = if m.panel.contains(x, y) { m.at(x, y).filter(|&i| m.items[i].on) } else { m.sel };
                if self.menu_sel(sel) == Redraw::Full { Redraw::Full } else { Redraw::Cursor }
            }
            Event::Button(down) => {
                if down == self.button { return Some(Redraw::None); }
                self.button = down;
                let (x, y) = (self.cursor.0 as f32, self.cursor.1 as f32);
                let on = m.at(x, y).filter(|&i| m.items[i].on);
                if !down {
                    let held = self.menu.as_mut().is_some_and(|m| core::mem::take(&mut m.held));
                    return Some(match on { Some(i) if held => self.menu_pick(i, p), _ => Redraw::None });
                }
                if m.panel.contains(x, y) { return Some(on.map_or(Redraw::None, |i| self.menu_pick(i, p))); }
                match self.menu_under(x, y) { Some(t) if t != title => self.open_menu(t, false, p), _ => self.close_menu() }
                Redraw::Full
            }
            Event::Wheel(_) | Event::Held(_) | Event::With { .. } => Redraw::None,
            Event::Key(k) => match k {
                Key::Escape | Key::FocusMenus => { self.close_menu(); Redraw::Full }
                Key::Left | Key::Right | Key::Tab | Key::BackTab => {
                    let n = self.bar_menus.len();
                    let i = self.bar_menus.iter().position(|m| m.0 == title).unwrap_or(0);
                    let to = if matches!(k, Key::Left | Key::BackTab) { (i + n - 1) % n } else { (i + 1) % n };
                    self.open_menu(self.bar_menus[to].0, true, p);
                    Redraw::Full
                }
                Key::Up | Key::Down => { let s = m.step(k == Key::Up); self.menu_sel(s) }
                Key::Home => { let s = m.items.iter().position(|i| i.on); self.menu_sel(s) }
                Key::End => { let s = m.items.iter().rposition(|i| i.on); self.menu_sel(s) }
                Key::Enter | Key::Char(' ') => { let s = m.sel; s.map_or(Redraw::None, |i| self.menu_pick(i, p)) }
                Key::Char(c) => { let s = m.typed(c).or(m.sel); self.menu_sel(s) }
                Key::Lock | Key::ToggleFind | Key::TaskManager | Key::FocusShelf | Key::CycleWindow(_) | Key::CloseWindow | Key::MaximizeWindow | Key::Place(_) | Key::Display(_) | Key::MoveWindow | Key::SizeWindow | Key::Ctrl(_) | Key::Copy | Key::Rename => { self.close_menu(); return None; }
                _ => Redraw::None,
            },
        })
    }

    fn menu_pick(&mut self, i: usize, p: &mut dyn Provider) -> Redraw {
        let Some(m) = self.menu.as_ref() else { return Redraw::None };
        let (Some(it), same) = (m.items.get(i).cloned(), m.front == self.focused()) else { return Redraw::None };
        self.drop_menu();
        if !same { return Redraw::Full; }
        self.trace.push(format!("menu: chose {}", it.name));
        self.menu_do(it.cmd, p);
        Redraw::Full
    }

    fn menu_do(&mut self, cmd: Cmd, p: &mut dyn Provider) {
        let front = self.focused();
        let at = front.and_then(|a| self.idx(a));
        match cmd {
            Cmd::NewText => { self.start_app(EDITOR, "", p); }
            Cmd::Open => if let Some(i) = self.files.sel { self.open_item(i, p); },
            Cmd::EditNotes => { self.edit_notes(p); }
            Cmd::Print => { self.open_sheet(p); }
            Cmd::File(ask) => { self.file_ask(ask, p); }
            Cmd::Trash => { self.file_delete(false, p); }
            Cmd::PutBack => { self.files_put_back(p); }
            Cmd::Cut => { self.files_carry(true); }
            Cmd::Copy if front == Some(App::Files) => { self.files_carry(false); }
            Cmd::Copy => { self.term_select_key(Key::Copy); }
            Cmd::SelectAll if front == Some(App::Files) => { self.key(Key::Ctrl('a'), p); }
            Cmd::SelectAll => self.term_select_all(),
            Cmd::Paste if front == Some(App::Files) => { self.files_paste(p); }
            Cmd::Paste => { self.key(Key::Ctrl('v'), p); }
            Cmd::Clear => { self.key(Key::Ctrl('l'), p); }
            Cmd::CopyPath => {
                let path = match self.files.sel.and_then(|i| self.files.items.get(i)) { Some(it) => Self::join(&self.files.path, &it.name), None => self.files.path.clone() };
                self.copy_own(App::Files, path);
            }
            Cmd::CopyAll => { let text = self.notes.text.clone(); self.copy_own(App::Notes, text); }
            Cmd::Tasks(v) => { self.task_tab(v, p); self.mark(App::TaskManager); }
            Cmd::Dark => { self.set_theme(!self.dark); }
            Cmd::Zoom(d) => { self.zoom_key(d, p); }
            Cmd::Up => { let up = aurafs_parent(&self.files.path); self.navigate(&up, p); }
            Cmd::Folder(path) => { let path = apps::expand(path, &self.home); self.navigate(&path, p); self.ensure_open(App::Files, p); }
            Cmd::App(a) => self.ensure_open(a, p),
            Cmd::Page(i) => { self.ensure_open(App::Settings, p); self.settings_page(i, p); }
            Cmd::Minimise => if let Some(i) = at { self.minimise(i); },
            Cmd::Maximise => if let Some(i) = at { self.toggle_max(i); },
            Cmd::Half(right) => if let Some(i) = at { self.half(i, right); },
            Cmd::Move => { self.start_placing(false); }
            Cmd::Size => { self.start_placing(true); }
            Cmd::Close => if let Some(a) = front { self.close(a); },
            Cmd::Next => { self.key(Key::CycleWindow(false), p); }
            Cmd::Window(a) => if self.idx(a).is_some() { self.ensure_open(a, p); },
            Cmd::Find => self.set_find(true, p),
            Cmd::Notifications => self.centre_keys(),
            Cmd::Wifi => self.set_wifi(true, p),
            Cmd::Lock => self.lock("menu", p),
            Cmd::Keys => { self.keys_list = Some(0); self.present_rect(menubar::keys_extent(self.w as f32, self.h as f32)); }
        }
    }

    /// What the person copies in a built-in app. Never logged, only how much it is.
    pub(super) fn copy_own(&mut self, from: App, text: String) {
        if text.len() > SURF_CLIP_MAX {
            self.notify(crate::theme::tr("Not copied"), crate::theme::tr("That is more than the clipboard holds."), true);
            return;
        }
        self.trace.push(format!("clipboard: {} character(s) from {}", text.chars().count(), from.name()));
        self.drop_carried();
        self.clipboard = text;
        self.clip_from = String::from(from.name());
        self.clip_at = self.now;
    }

    /// Every event while the list of keys is shown: Escape, Enter or a click takes it away.
    pub(super) fn keys_event(&mut self, ev: Event, p: &mut dyn Provider) -> Option<Redraw> {
        let sel = self.keys_list?;
        let last = menubar::KEYS.len() - 1;
        let to = match ev {
            Event::Pointer { x, y } => { self.cursor = self.onto_outputs(x, y); return Some(Redraw::Cursor); }
            Event::Button(down) => {
                if down == self.button { return Some(Redraw::None); }
                self.button = down;
                if !down { return Some(Redraw::None); }
                None
            }
            Event::Wheel(_) | Event::Held(_) | Event::With { .. } => return Some(Redraw::None),
            Event::Key(k) => match k {
                Key::Up | Key::BackTab => Some(sel.saturating_sub(1)),
                Key::Down | Key::Tab => Some((sel + 1).min(last)),
                Key::Home => Some(0),
                Key::End => Some(last),
                Key::Escape | Key::Enter | Key::Char(' ') | Key::Lock => None,
                _ => return Some(Redraw::None),
            },
        };
        self.keys_list = to;
        self.present_rect(menubar::keys_extent(self.w as f32, self.h as f32));
        if ev == Event::Key(Key::Lock) { self.lock("Super+L", p); }
        Some(Redraw::Full)
    }

    /// The open menu, or the list of keys, for the screen reader.
    pub(super) fn menu_node(&self) -> Option<crate::a11y::Node> {
        use crate::a11y::{Node, Role, CHECKED, DISABLED, FOCUSED, SELECTED};
        let (w, h) = (self.w as f32, self.h as f32);
        if let Some(sel) = self.keys_list {
            let n = menubar::KEYS.len();
            let list = menubar::KEYS.iter().enumerate().fold(Node::new(Role::List, "", menubar::keys_rect(w, h)), |l, (i, (keys, what))|
                l.child(Node::new(Role::ListItem, crate::theme::tr(what), menubar::keys_row(w, h, i)).value(*keys).pos(i, n).states(if i == sel { FOCUSED | SELECTED } else { 0 })));
            return Some(Node::new(Role::Dialog, crate::theme::tr("Keyboard Shortcuts"), menubar::keys_rect(w, h)).child(list));
        }
        let m = self.menu.as_ref()?;
        let n = m.items.len();
        let mut menu = Node::new(Role::Menu, crate::theme::tr(menubar::TITLES[m.title]), m.panel).states(if m.sel.is_none() { FOCUSED } else { 0 });
        for (i, it) in m.items.iter().enumerate() {
            let states = if it.tick { CHECKED } else { 0 } | if it.on { 0 } else { DISABLED } | if m.sel == Some(i) { FOCUSED } else { 0 };
            menu = menu.child(Node::new(Role::MenuItem, it.text.clone(), m.row(i)).value(it.keys).pos(i, n).states(states));
        }
        Some(menu)
    }
}
