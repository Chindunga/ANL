//! The bar's menus at work: what each has for the window in front, the pointer and the keyboard in them, and what an
//! item does. Almost every item is something a key, a button or a click does too.
use super::{desks::To, place::Spot};
use crate::sysabi::{SURF_KEY_MENU, SURF_PTR_MENU};
use super::*;
use crate::menubar::{self, Cmd, Item, Menu, HERE, OWN};
use crate::sysabi::SURF_EV_MENU;
use crate::progmenu::ProgMenu;
use alloc::borrow::Cow;

const FILE: usize = 0;
const EDIT: usize = 1;
const VIEW: usize = 2;
const GO: usize = 3;
const WINDOW: usize = 4;
const HELP: usize = 5;

/// What the other button was pressed on.
#[derive(Clone, Copy)]
enum On { /** What is chosen in Files. */ Items, /** Beside them. */ Folder, Terminal, Notes, /** A title bar, or a window without a menu of its own. */ Window, Desktop }

impl Desktop {
    /// The program window in front, if it has menus of its own.
    fn own_menus(&self) -> Option<&Client> {
        let Some(App::Client(slot)) = self.focused() else { return None };
        self.clients.iter().find(|c| c.slot == slot && !c.menus.is_empty())
    }

    /// The menus of surface `id` for the bar (ABI 1.35), in place of what it had. An open one stays open with what it has now.
    pub fn surface_menus(&mut self, id: u32, text: &str) -> (String, Redraw) {
        let Some(k) = self.clients.iter().position(|c| c.id == id) else { return (err(Errno::NoEnt, "no such surface"), Redraw::None) };
        let Some(menus) = crate::progmenu::decode(text) else { return (err(Errno::Inval, "not a description of menus"), Redraw::None) };
        let app = App::Client(self.clients[k].slot);
        let c = &mut self.clients[k];
        if c.menus == menus { return (format!("ok {}", c.menus_n), Redraw::None); }
        let before = core::mem::replace(&mut c.menus, menus);
        c.menus_n = c.menus_n.wrapping_add(1);
        let answer = format!("ok {}", c.menus_n);
        if self.focused() != Some(app) { return (answer, Redraw::None); }
        self.dirty_region(Region::new(0, 0, self.w as u32, BAR_H as u32));
        // (The menus' places are found when the bar is drawn; a title that moved takes its menu with it then.)
        if let Some(title) = self.menu.as_ref().map(|m| m.title).filter(|&t| t >= OWN && t != HERE) {
            // Only which items can be chosen and which have a tick: anything else is another menu.
            let alike = |a: &ProgMenu, b: &ProgMenu| a.title == b.title && a.items.len() == b.items.len() && a.items.iter().zip(&b.items).all(|(a, b)| (&a.name, &a.keys, a.part) == (&b.name, &b.keys, b.part));
            let same = matches!((before.get(title - OWN), self.clients[k].menus.get(title - OWN)), (Some(a), Some(b)) if alike(a, b));
            let items = self.menu_items(title);
            if !same { self.close_menu(); }
            else if let Some(m) = self.menu.as_mut() {
                for (it, new) in m.items.iter_mut().zip(items) { (it.on, it.tick) = (new.on, new.tick); }
                if m.sel.is_some_and(|s| !m.items[s].on) { m.sel = None; }
                let r = m.extent();
                self.present_anywhere(r);
            }
        }
        (answer, Redraw::Full)
    }

    /// Which menus the bar has, and what they are called. A program's window has its own, or none for File and Edit.
    pub(super) fn menu_titles(&self) -> Vec<(usize, String)> {
        let name = |t: usize| (t, String::from(crate::theme::tr(menubar::TITLES[t])));
        if let Some(c) = self.own_menus() {
            return c.menus.iter().enumerate().map(|(k, m)| (OWN + k, m.title.clone())).chain([name(WINDOW), name(HELP)]).collect();
        }
        let front = self.focused();
        let edits = matches!(front, Some(App::Terminal | App::Files | App::Notes));
        (0..menubar::TITLES.len()).filter(|&t| match t { 0 => !matches!(front, Some(App::Client(_))), EDIT => edits, _ => true }).map(name).collect()
    }

    fn menu_items(&self, title: usize) -> Vec<Item> {
        if title >= OWN {
            let k = title - OWN;
            // What a program calls its items is not logged: it may be the name of a file.
            return self.own_menus().and_then(|c| c.menus.get(k)).map_or(Vec::new(), |m| m.items.iter().enumerate().map(|(i, it)|
                Item { name: "(an item of the program)", text: it.name.clone(), keys: Cow::Owned(it.keys.clone()), cmd: Cmd::Own(k, i), on: it.on, tick: it.tick, part: it.part }).collect());
        }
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
                    v.push(Item::new("Quick Look", Cmd::Glance).keys("Space").on(chosen));
                    v.push(Item::new("Edit in Text Editor", Cmd::EditFile).keys("Ctrl+E").on(self.files_text().is_some()));
                    v.push(Item::new("Rename\u{2026}", Cmd::File(Ask::Rename)).keys("F2").on(chosen && self.files.more.is_empty()));
                    v.push(Item::new("Print\u{2026}", Cmd::Print).keys("Ctrl+P").on(self.files.printable().is_some()));
                    if self.files_picture().is_some() { v.push(Item::new("Use as Wallpaper", Cmd::Wallpaper)); }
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
                    v.push(Item::new("Undo", Cmd::Undo).keys("Ctrl+Z").on(self.files_can(apps::Turn::Undo)));
                    v.push(Item::new("Redo", Cmd::Redo).keys("Ctrl+Y").on(self.files_can(apps::Turn::Redo)));
                    v.push(Item::new("Cut", Cmd::Cut).keys("Ctrl+X").on(chosen).part());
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
                if is(App::Files) {
                    let view = self.files.view;
                    v.push(Item::new("Folders as Cards", Cmd::Files(View { rows: false, ..view })).tick(!view.rows));
                    v.push(Item::new("Everything as a List", Cmd::Files(View { rows: true, ..view })).tick(view.rows));
                    for by in By::ALL {
                        let it = Item::new(by.choice(), Cmd::Files(if by == view.by { view } else { view.sorted(by) })).tick(by == view.by);
                        v.push(if by == By::Name { it.part() } else { it });
                    }
                    v.push(Item::new("The Other Way Round", Cmd::Files(view.sorted(view.by))));
                }
                v.push(Item::new("Dark Appearance", Cmd::Dark).keys(self.key_for("dark")).tick(self.dark).part());
                v.push(Item::new("Zoom In", Cmd::Zoom(1)).keys(self.key_for("zoom-in")).on(self.zoom < ZOOM_MAX).part());
                v.push(Item::new("Zoom Out", Cmd::Zoom(-1)).keys(self.key_for("zoom-out")).on(self.zoom > 1));
                v.push(Item::new("Actual Size", Cmd::Zoom(0)).keys(self.key_for("zoom-off")).on(self.zoom > 1));
                v.push(Item::new("Smooth Edges When Enlarged", Cmd::Smooth).tick(self.access.smooth));
                v.push(Item::new("Take Screenshot", Cmd::Shot(Shot::Screen)).keys(self.key_for("screenshot")).part());
                v.push(Item::new("Screenshot of the Window", Cmd::Shot(Shot::Window)).keys(self.key_for("screenshot-window")).on(front.is_some()));
                v.push(Item::new("Screenshot of an Area\u{2026}", Cmd::Shot(Shot::Area)).keys(self.key_for("screenshot-area")));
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
                v.push(Item::new("Task Manager", Cmd::App(App::TaskManager)).keys(self.key_for("tasks")));
                v.push(Item::new("Notifications", Cmd::Notifications).keys(self.key_for("notifications")).part());
                v.push(Item::new("Wi-Fi Networks", Cmd::Wifi));
                v.push(Item::new("Volume", Cmd::Volume));
                v.push(Item::new("Lock Screen", Cmd::Lock).keys(self.key_for("lock")));
                v.push(Item::new("Sign Out", Cmd::SignOut));
            }
            "Window" => {
                let any = front.is_some();
                let placed = at.and_then(|i| self.wins[i].placed).map(|p| p.1);
                let sizes = front.is_some_and(|a| self.size_range(a).is_some());
                v.push(Item::new("Minimise", Cmd::Minimise).keys(if placed.is_none() { "Super+Down" } else { "" }).on(any));
                v.push(Item::new(if placed == Some(Spot::Full) { "Restore" } else { "Maximise" }, Cmd::Maximise).keys(self.key_for("maximise")).on(sizes));
                v.push(Item::new("Left Half", Cmd::Half(false)).keys(self.key_for("left")).on(any).tick(placed == Some(Spot::Left)));
                v.push(Item::new("Right Half", Cmd::Half(true)).keys(self.key_for("right")).on(any).tick(placed == Some(Spot::Right)));
                v.push(Item::new("Move", Cmd::Move).keys(self.key_for("move")).on(any));
                v.push(Item::new("Size", Cmd::Size).keys(self.key_for("size")).on(sizes));
                v.push(Item::new("Next Window", Cmd::Next).keys(self.key_for("windows")).on(self.wins.iter().filter(|w| !w.min).count() > 1));
                v.push(Item::new("Close Window", Cmd::Close).keys(self.key_for("close")).on(any));
                let (first, last) = (self.desk == 0, self.desk + 1 == desks::DESKS);
                v.push(Item::new("Previous Desktop", Cmd::Desk(To::Before)).keys(self.key_for("desktop-before")).on(!first).part());
                v.push(Item::new("Next Desktop", Cmd::Desk(To::Next)).keys(self.key_for("desktop-next")).on(!last));
                v.push(Item::new("Move to Previous Desktop", Cmd::Desk(To::TakeBefore)).keys(self.key_for("take-before")).on(any && !first));
                v.push(Item::new("Move to Next Desktop", Cmd::Desk(To::TakeNext)).keys(self.key_for("take-next")).on(any && !last));
                // The built-in apps in their order, then program windows in the order they opened.
                let apps = App::ALL.into_iter().filter(|&a| self.idx(a).is_some()).map(|a| (a, String::from(crate::theme::tr(a.name()))));
                let programs = self.clients.iter().map(|c| (App::Client(c.slot), c.title.clone()));
                for (k, (a, title)) in apps.chain(programs).enumerate() {
                    let mut it = Item::new("(a window)", Cmd::Window(a)).tick(is(a));
                    it.text = title;
                    if let Some(there) = self.idx(a).and_then(|i| self.elsewhere(&self.wins[i])) { it.keys = Cow::Borrowed(there); }
                    it.part = k == 0;
                    v.push(it);
                }
            }
            _ => {
                v.push(Item::new("Keyboard Shortcuts", Cmd::Keys));
                v.push(Item::new("Find", Cmd::Find).keys(self.key_for("find")));
                v.push(Item::new("Accessibility", Cmd::Page(4)).part());
                v.push(Item::new("About AuroraOS", Cmd::Page(0)));
            }
        }
        v
    }

    /// The bar's menu under this point.
    /// (`x` counts as for what lies over the windows: `over_x`.)
    pub(super) fn menu_under(&self, x: f32, y: f32) -> Option<usize> { self.bar_menus.iter().find(|m| m.1.contains(x, y)).map(|m| m.0) }

    /// Opens a menu; from the keyboard its first item is chosen already.
    pub(super) fn open_menu(&mut self, title: usize, keyboard: bool, p: &mut dyn Provider) {
        let Some((spot, name)) = self.bar_menus.iter().find(|m| m.0 == title).map(|m| (self.over_place(m.1), m.2.clone())) else { return };
        if self.menu.is_none() {
            if self.centre.open { self.set_centre(false); }
            if self.wifi.is_some() { self.set_wifi(false, p); }
            self.set_sound(false);
            if self.find_open { self.set_find(false, p); }
            if self.shelf_focus.is_some() { self.set_shelf_focus(None); }
            if self.switcher.is_some() { self.hide_switcher(); }
        }
        let held = self.menu.as_ref().is_some_and(|m| m.held);
        self.drop_menu();
        let items = self.menu_items(title);
        let front = self.focused();
        let mut m = Menu::new(&mut self.fonts, title, name, spot, items, front, self.w as f32, self.h as f32, self.locale.rtl);
        m.held = held;
        self.show_menu(m, menubar::TITLES.get(title).copied().unwrap_or("of the program"), keyboard);
    }
    pub(super) fn show_menu(&mut self, mut m: Menu, name: &str, keyboard: bool) {
        if keyboard { m.sel = m.step(false); }
        self.trace.push(format!("menu: {} ({} item(s))", name, m.items.len()));
        self.present_anywhere(m.extent());
        self.menu = Some(m);
    }

    /// What can be done with what is there: items of the bar's menus, in parts.
    fn items_on(&self, on: On) -> Vec<Item> {
        let parts: &[(usize, &[&str])] = match on {
            On::Items => &[(FILE, &["Open", "Quick Look", "Edit in Text Editor", "Put Back"]), (EDIT, &["Cut", "Copy", "Copy Path"]), (FILE, &["Rename\u{2026}", "Print\u{2026}", "Use as Wallpaper"]), (FILE, &["Move to Trash", "Delete\u{2026}"])],
            On::Folder => &[(FILE, &["New Folder\u{2026}", "New Text Document"]), (EDIT, &["Paste", "Select All", "Copy Path"]), (EDIT, &["Undo", "Redo"]), (FILE, &["Empty Trash\u{2026}"])],
            On::Terminal => &[(EDIT, &["Copy", "Paste", "Select All"]), (VIEW, &["Clear"])],
            On::Notes => &[(EDIT, &["Copy All"]), (FILE, &["Edit in Text Editor", "Print\u{2026}"])],
            On::Window => &[(WINDOW, &["Minimise", "Maximise", "Restore", "Left Half", "Right Half"]), (WINDOW, &["Move", "Size"]), (WINDOW, &["Move to Previous Desktop", "Move to Next Desktop"]), (WINDOW, &["Close Window"])],
            On::Desktop => &[(FILE, &["New Text Document"]), (GO, &["Home", "Applications", "Software", "Settings"]), (VIEW, &["Dark Appearance"])],
        };
        let mut v: Vec<Item> = Vec::new();
        for (menu, names) in parts {
            let all = self.menu_items(*menu);
            let first = v.len();
            v.extend(names.iter().filter_map(|n| all.iter().find(|i| i.name == *n && i.on)).cloned().map(|i| Item { part: false, ..i }));
            if let Some(i) = v.get_mut(first) { i.part = true; }
        }
        v
    }

    /// The menu for `on` at a point of the desktop. (The name it has in the log is not what it is about.)
    fn menu_on(&mut self, on: On, at: (f32, f32), keyboard: bool) -> Redraw {
        let items = self.items_on(on);
        let front = self.focused();
        let (name, log) = match on {
            On::Items => (self.files.several().or_else(|| self.files.sel.map(|i| self.files.items[i].name.clone())).unwrap_or_default(), "of what is chosen"),
            On::Folder => (apps::files_title(&self.files.path, &self.home, &self.files.devices), "of the folder"),
            On::Desktop => (String::from(crate::theme::tr("Desktop")), "of the desktop"),
            On::Terminal | On::Notes | On::Window => (front.map(|a| self.window_title(a)).unwrap_or_default(), if matches!(on, On::Window) { "of the window" } else { "of the text" }),
        };
        if items.is_empty() { return Redraw::Full; }
        let (k, room) = self.display_at(at.0, at.1);
        let m = Menu::here(&mut self.fonts, name, at, items, front, k, room, self.locale.rtl);
        self.show_menu(m, log, keyboard);
        Redraw::Full
    }

    /// The other button was pressed: the menu for what is under the pointer, which is chosen by it.
    pub(super) fn menu_here(&mut self) -> Redraw {
        let (x, y) = (self.cursor.0 as f32, self.cursor.1 as f32);
        // Not in the middle of a drag, and what is open over the windows has no such menu.
        if self.button || self.find_open || self.centre.open || self.wifi.is_some() || self.sound.open { return Redraw::None; }
        if self.switcher.is_some() { self.hide_switcher(); }
        self.stop_placing(true);
        if self.shelf_focus.is_some() { self.set_shelf_focus(None); }
        let (wf, ox) = (self.w as f32, self.over_x(x));
        if x >= 0.0 && x < wf && y >= 0.0 && y < BAR_H { return Redraw::None; }
        let place = self.shelf_place();
        if place.contains(ox, y) { return place.at(ox).map_or(Redraw::None, |it| self.shelf_menu(it, false)); }
        let Some(i) = (0..self.wins.len()).rev().find(|&i| !self.wins[i].min && self.wins[i].r.contains(x, y)) else { return self.menu_on(On::Desktop, (x, y), false) };
        if i + 1 != self.wins.len() { self.raise(i); }
        let Some((app, r)) = self.wins.last().map(|w| (w.app, w.r)) else { return Redraw::None };
        let (lx, ly) = self.point_in(app, r, x, y);
        if ly < TITLE_H { return self.menu_on(On::Window, (x, y), false); }
        let on = match app {
            App::Files if lx >= RAIL_W && self.files.error.is_none() => {
                let g = apps::files_layout(&self.files, r.w, r.h, self.files.scroll);
                if ly >= g.top + g.view || ly < g.top { return Redraw::Full; }
                let hit = g.at(lx, ly);
                // What is chosen already stays so, with all that is chosen besides.
                if hit.is_none() || hit.is_some_and(|i| !self.files.is_chosen(i)) { self.files.choose(hit); self.files_chose(); }
                self.control_reset(app);
                if hit.is_some() { On::Items } else { On::Folder }
            }
            App::Terminal => On::Terminal,
            App::Notes => On::Notes,
            App::Client(slot) => {
                let id = self.clients.iter().find(|c| c.slot == slot).map(|c| c.id);
                if let (Some(id), Some(pt)) = (id, self.client_point(slot)) { self.pointer_event(id, SURF_PTR_MENU, pt); }
                return Redraw::Full;
            }
            _ => return Redraw::Full,
        };
        self.menu_on(on, (x, y), false)
    }

    /// The Menu key: the same for what the keyboard is on.
    pub(super) fn menu_key(&mut self) -> Redraw {
        if self.find_open { return Redraw::None; }
        if self.switcher.is_some() { self.hide_switcher(); }
        if let Some(it) = self.shelf_focus { return self.shelf_menu(it, true); }
        let Some((app, r)) = self.wins.last().filter(|w| !w.min).map(|w| (w.app, w.r)) else { return Redraw::None };
        let (on, x, y) = match app {
            App::Files if self.files.error.is_none() => {
                let mut g = apps::files_layout(&self.files, r.w, r.h, self.files.scroll);
                match self.files.sel.and_then(|i| g.slots.iter().position(|s| s.item == i)) {
                    Some(k) => {
                        let to = g.reveal(k);
                        if to != self.files.scroll { self.files.scroll = to; self.mark_content(app); g = apps::files_layout(&self.files, r.w, r.h, to); }
                        let s = &g.slots[k];
                        (On::Items, s.x + 30.0, s.y + s.h * 0.6)
                    }
                    None => (On::Folder, RAIL_W + 30.0, TITLE_H + 24.0),
                }
            }
            App::Terminal => (On::Terminal, 30.0, TITLE_H + 24.0),
            App::Notes => (On::Notes, 30.0, TITLE_H + 24.0),
            App::Client(_) => {
                if let Some(id) = self.focused_client() { self.surface_events.push((id, SURF_EV_SPECIAL, SURF_KEY_MENU, 0)); }
                return Redraw::None;
            }
            _ => (On::Window, 30.0, TITLE_H),
        };
        let at = self.place_in(app, r, Rect::new(x, y, 0.0, 0.0));
        self.menu_on(on, (r.x + at.x, r.y + at.y), true)
    }

    fn drop_menu(&mut self) { if let Some(m) = self.menu.take() { self.present_anywhere(m.extent()); } }

    pub(super) fn close_menu(&mut self) {
        if self.menu.is_none() { return; }
        self.drop_menu();
        self.trace.push(String::from("menu: closed"));
    }

    /// A menu goes when another window comes to the front, or something else asks for the keys.
    pub(super) fn settle_menu(&mut self) {
        let Some(m) = &self.menu else { return };
        if m.front != self.focused() || self.switcher.is_some() || self.find_open || self.centre.open || self.wifi.is_some() || self.sound.open || self.sheet.is_some() || self.asking.is_some() || self.prompt.is_some() || self.elevate.is_some() { self.close_menu(); }
    }

    fn menu_sel(&mut self, sel: Option<usize>) -> Redraw {
        let Some(m) = self.menu.as_mut().filter(|m| m.sel != sel) else { return Redraw::None };
        m.sel = sel;
        let r = m.extent();
        self.present_anywhere(r);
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
                match self.menu_under(self.over_x(x), y) {
                    Some(t) if t != title && title != HERE => { self.open_menu(t, false, p); return Some(Redraw::Full); }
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
                match self.menu_under(self.over_x(x), y) { Some(t) if t != title => self.open_menu(t, false, p), _ => self.close_menu() }
                Redraw::Full
            }
            // Another menu, or none.
            Event::Menu => { self.close_menu(); return None; }
            Event::Wheel(_) | Event::Held(_) | Event::With { .. } => Redraw::None,
            Event::Key(k) => match k {
                Key::Escape | Key::FocusMenus | Key::ContextMenu => { self.close_menu(); Redraw::Full }
                Key::Left | Key::Right if title == HERE => Redraw::None,
                Key::Tab | Key::BackTab if title == HERE => { let s = m.step(k == Key::BackTab); self.menu_sel(s) }
                Key::Left | Key::Right | Key::Tab | Key::BackTab => {
                    let n = self.bar_menus.len();
                    let i = self.bar_menus.iter().position(|m| m.0 == title).unwrap_or(0);
                    let to = if matches!(self.over_key(k), Key::Left | Key::BackTab) { (i + n - 1) % n } else { (i + 1) % n };
                    self.open_menu(self.bar_menus[to].0, true, p);
                    Redraw::Full
                }
                Key::Up | Key::Down => { let s = m.step(k == Key::Up); self.menu_sel(s) }
                Key::Home => { let s = m.items.iter().position(|i| i.on); self.menu_sel(s) }
                Key::End => { let s = m.items.iter().rposition(|i| i.on); self.menu_sel(s) }
                Key::Enter | Key::Char(' ') => { let s = m.sel; s.map_or(Redraw::None, |i| self.menu_pick(i, p)) }
                Key::Char(c) => { let s = m.typed(c).or(m.sel); self.menu_sel(s) }
                Key::Lock | Key::ToggleFind | Key::TaskManager | Key::FocusShelf | Key::CycleWindow(_) | Key::CloseWindow | Key::MaximizeWindow | Key::Place(_) | Key::Display(_) | Key::Desk(_) | Key::MoveWindow | Key::SizeWindow | Key::Ctrl(_) | Key::Copy | Key::Rename => { self.close_menu(); return None; }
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
            Cmd::Own(menu, item) => if let Some((id, n)) = self.own_menus().map(|c| (c.id, c.menus_n)) {
                self.surface_events.push((id, SURF_EV_MENU, (menu | item << 16) as i32, n as i32));
            },
            Cmd::NewText => { self.start_app(EDITOR, "", p); }
            Cmd::Open => if let Some(i) = self.files.sel { self.open_item(i, p); },
            Cmd::EditNotes => { self.edit_notes(p); }
            Cmd::EditFile => if let Some(path) = self.files_text() { self.start_app(EDITOR, &path, p); },
            Cmd::Wallpaper => if let Some(path) = self.files_picture() { self.own_wall(&path, p); },
            Cmd::Print => { self.open_sheet(p); }
            Cmd::Glance => { self.glance_turn(p); }
            Cmd::File(ask) => { self.file_ask(ask, p); }
            Cmd::Trash => { self.file_delete(false, p); }
            Cmd::PutBack => { self.files_put_back(p); }
            Cmd::Undo => { self.files_turn(apps::Turn::Undo, p); }
            Cmd::Redo => { self.files_turn(apps::Turn::Redo, p); }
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
            Cmd::Dark => self.choose_mode(!self.dark, p),
            Cmd::Zoom(d) => { self.zoom_key(d, p); }
            Cmd::Files(view) => self.files_view(view, p),
            Cmd::Smooth => self.run_quiet(if self.access.smooth { "a11y smooth off" } else { "a11y smooth on" }, p),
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
            Cmd::Window(a) => if self.idx(a).is_some() {
                if self.shelf_focus.is_some() { self.set_shelf_focus(None); }
                self.ensure_open(a, p);
            },
            Cmd::Shelf(it, what) => self.shelf_do(it, what, p),
            Cmd::Find => self.set_find(true, p),
            Cmd::Notifications => self.centre_keys(),
            Cmd::Wifi => self.set_wifi(true, p),
            Cmd::Volume => self.set_sound(true),
            Cmd::Lock => self.lock("menu", p),
            Cmd::SignOut => self.sign_out_asked(p),
            Cmd::Shot(what) => { self.shoot(what); }
            Cmd::Desk(to) => { self.desk_key(to, p); }
            Cmd::Keys => self.open_keys(p),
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

    /// The open menu, or the list of keys, for the screen reader.
    pub(super) fn menu_node(&self) -> Option<crate::a11y::Node> {
        use crate::a11y::{Node, Role, CHECKED, DISABLED, FOCUSED};
        if self.key_list.is_some() { return self.keys_node(); }
        let m = self.menu.as_ref()?;
        let n = m.items.len();
        let mut menu = Node::new(Role::Menu, m.name.clone(), m.panel).states(if m.sel.is_none() { FOCUSED } else { 0 });
        for (i, it) in m.items.iter().enumerate() {
            let states = if it.tick { CHECKED } else { 0 } | if it.on { 0 } else { DISABLED } | if m.sel == Some(i) { FOCUSED } else { 0 };
            menu = menu.child(Node::new(Role::MenuItem, it.text.clone(), m.row(i)).value(it.keys.as_ref()).pos(i, n).states(states));
        }
        Some(menu)
    }
}
