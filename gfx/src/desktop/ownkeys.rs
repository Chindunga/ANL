//! Keys of one's own: what a key press for the desktop does, and the list (Help > Keyboard Shortcuts) where others are chosen.
//! What is chosen is the person's, kept in `~/.aura-prefs`; the log says what for, not which keys.
use super::*;
use crate::keys::{written, Does, Own, Stroke, What, ACTIONS, PLAIN};
use crate::menubar::{self, KEY_ROWS_LEAST};
use crate::theme::tr;

/// A line of the list: something that has keys, or keys that are as they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row { Has(What), Plain(usize) }

/// The list, while it is shown.
#[derive(Clone, Debug, Default)]
pub struct KeyList {
    pub rows: Vec<Row>,
    pub sel: usize,
    /// The first line that shows.
    pub top: usize,
    /// The next press is the new key for the chosen line.
    pub waiting: bool,
    /// Why the last one could not be.
    pub said: String,
}

/// What an app's bundle is called in the list.
fn bundle_name(path: &str) -> String {
    let n = path.rsplit('/').next().unwrap_or(path);
    String::from(n.strip_suffix(".app").unwrap_or(n))
}

impl Desktop {
    /// What something with a key is called.
    fn key_about(&self, w: &What) -> String {
        let open = |n: &str| tr("Open {}").replace("{}", n);
        match w {
            What::Action(i) => match ACTIONS[*i].does { Does::App(a) => open(tr(a.name())), _ => String::from(tr(ACTIONS[*i].about)) },
            What::Open(p) => open(&bundle_name(p)),
        }
    }
    /// The keys something has, for a menu: the first.
    pub(super) fn key_for(&self, id: &str) -> String {
        crate::keys::action(id).and_then(|i| self.own_keys.keys(&What::Action(i)).first().map(Stroke::text)).unwrap_or_default()
    }
    /// A line of the list: what it does, and its keys.
    pub fn key_row(&self, l: &KeyList, i: usize) -> (String, String) {
        match l.rows.get(i) {
            Some(Row::Has(_)) if l.waiting && i == l.sel => (self.key_row(&KeyList { waiting: false, rows: l.rows.clone(), ..KeyList::default() }, i).0, String::from(tr("Press the new keys"))),
            Some(Row::Has(w)) => (self.key_about(w), written(&self.own_keys.keys(w))),
            Some(Row::Plain(i)) => (String::from(tr(PLAIN[*i].1)), String::from(PLAIN[*i].0)),
            None => Default::default(),
        }
    }
    pub(super) fn is_own(&self, l: &KeyList, i: usize) -> bool { matches!(l.rows.get(i), Some(Row::Has(w)) if self.own_keys.has(w)) }

    fn list_rows(&self, p: &mut dyn Provider) -> Vec<Row> {
        let mut open: Vec<String> = self.own_keys.opened().map(String::from).collect();
        for dir in [apppkg::SYSTEM_APPS, apppkg::APPS, &format!("{}/Applications", self.home.trim_end_matches('/'))] {
            for it in p.list(dir).unwrap_or_default() {
                let path = Self::join(dir, &it.name);
                if it.name.strip_suffix(".app").is_some_and(|n| App::from_name(n).is_none() && !n.eq_ignore_ascii_case("find")) && !open.contains(&path) && What::parse(&path).is_some() { open.push(path); }
            }
        }
        open.sort_by_key(|p| bundle_name(p).to_lowercase());
        let acts = (0..ACTIONS.len()).filter(|&i| ACTIONS[i].free).map(|i| Row::Has(What::Action(i)));
        acts.chain(open.into_iter().map(|p| Row::Has(What::Open(p)))).chain((0..PLAIN.len()).map(Row::Plain)).collect()
    }
    pub(super) fn open_keys(&mut self, p: &mut dyn Provider) {
        self.key_list = Some(KeyList { rows: self.list_rows(p), ..KeyList::default() });
        self.keys_changed();
    }
    fn keys_changed(&mut self) { self.present_rect(menubar::keys_extent(self.w as f32, self.h as f32)); }

    /// What the person chose, as it is kept (`~/.aura-prefs`, the shell's `keys`). Something else counts as nothing.
    pub fn set_own_keys(&mut self, text: &str) {
        let own = Own::parse(text).unwrap_or_default();
        if own == self.own_keys { return; }
        self.own_keys = own;
        if self.key_list.is_some() { self.keys_changed(); }
    }
    /// Keeps them; what cannot be kept is said, and holds until the person signs out.
    fn keep_keys(&mut self, p: &mut dyn Provider) {
        if let Err(e) = p.keep("keys", &self.own_keys.text()) { self.notify(tr("Not kept"), &e, true); }
        self.keys_changed();
    }

    /// A press for the desktop becomes the key it stands for, or is done here. `again`: it is held, and repeats.
    pub(super) fn stroke(&mut self, s: Stroke, again: bool, p: &mut dyn Provider) -> Result<Event, Redraw> {
        let free = self.locked.is_none() && !self.asked() && !self.shots.picking();
        if free && self.key_list.as_ref().is_some_and(|l| l.waiting) { return Err(if again { Redraw::None } else { self.give_key(s, p) }); }
        // On the sign-in screen the standard keys hold, for whoever comes.
        let does = match if self.locked.is_some() { Own::default().find(s) } else { self.own_keys.find(s) } {
            Some(What::Action(i)) => ACTIONS[i].does,
            Some(What::Open(path)) => { if free && !again { self.trace.push(String::from("keys: opens what a person chose")); self.make_way(p); self.open_path(&path, p); return Err(Redraw::Full); } return Err(Redraw::None); }
            None => return Err(Redraw::None),
        };
        match does {
            Does::Key(k) => Ok(if again { Event::Held(k) } else { Event::Key(k) }),
            _ if !free || again => Err(Redraw::None),
            Does::Dark => { self.choose_mode(!self.dark, p); Err(Redraw::Full) }
            Does::App(a) => { self.make_way(p); self.apply(Effect::OpenApp(String::from(a.name())), p); Err(Redraw::Full) }
        }
    }
    /// Panels and menus go, as something opens.
    fn make_way(&mut self, p: &mut dyn Provider) {
        if self.key_list.take().is_some() { self.keys_changed(); }
        if self.menu.is_some() { self.close_menu(); }
        if self.find_open { self.set_find(false, p); }
        if self.centre.open { self.set_centre(false); }
        if self.wifi.is_some() { self.set_wifi(false, p); }
        self.set_sound(false);
        if self.shelf_focus.is_some() { self.set_shelf_focus(None); }
    }
    /// An app, a folder or a file, by its path.
    fn open_path(&mut self, path: &str, p: &mut dyn Provider) {
        if path.ends_with(".app") { return self.launch_bundle(path, p); }
        match p.is_dir(path) {
            Some(true) => { self.navigate(path, p); self.ensure_open(App::Files, p); }
            Some(false) => self.open_file(path, p),
            None => self.notify(tr("It is not there any more"), path.rsplit('/').next().unwrap_or(path), true),
        }
    }

    /// The press the list waits for.
    fn give_key(&mut self, s: Stroke, p: &mut dyn Provider) -> Redraw {
        let Some(mut l) = self.key_list.take() else { return Redraw::None };
        if let Some(Row::Has(w)) = l.rows.get(l.sel).cloned() {
            if self.own_keys.is_full() && !self.own_keys.has(&w) { l.said = String::from(tr("There are too many keys of your own.")); l.waiting = false; }
            else {
                match self.own_keys.set(w.clone(), s) {
                    Ok(()) => {
                        (l.waiting, l.said) = (false, String::new());
                        self.trace.push(format!("keys: others for {}", if let What::Action(_) = w { w.text() } else { "something to open" }));
                    }
                    Err(other) => { l.said = format!("{}: {}", s.text(), self.key_about(&other)); self.trace.push(format!("keys: taken by {}", if let What::Action(i) = other { ACTIONS[i].id } else { "something to open" })); }
                }
            }
        }
        let done = !l.waiting;
        self.key_list = Some(l);
        if done { self.keep_keys(p); } else { self.keys_changed(); }
        Redraw::Full
    }

    /// Every event while the list is shown. Escape or a click beside it takes it away.
    pub(super) fn keys_event(&mut self, ev: Event, p: &mut dyn Provider) -> Option<Redraw> {
        let mut l = self.key_list.take()?;
        let (w, h) = (self.w as f32, self.h as f32);
        let (last, page) = (l.rows.len().saturating_sub(1), menubar::keys_shown(h, l.rows.len()));
        let (mut keep, mut stay) = (false, true);
        let mut r = Redraw::Full;
        match ev {
            Event::Pointer { x, y } => { self.cursor = self.onto_outputs(x, y); self.key_list = Some(l); return Some(Redraw::Cursor); }
            Event::Button(down) => {
                if down == self.button || !down { self.button = down; self.key_list = Some(l); return Some(Redraw::None); }
                self.button = down;
                let (x, y) = (self.cursor.0 as f32, self.cursor.1 as f32);
                stay = menubar::keys_rect(w, h).contains(x, y);
                if let Some(i) = (0..page).find(|&i| menubar::keys_row(w, h, i).contains(x, y)) {
                    l.sel = (l.top + i).min(last);
                    l.said.clear();
                    l.waiting = matches!(l.rows.get(l.sel), Some(Row::Has(_)));
                }
            }
            Event::Wheel(n) => l.top = l.top.saturating_add_signed(n.clamp(-100, 100) as isize * 3).min(l.rows.len().saturating_sub(page)),
            Event::Held(_) | Event::With { .. } | Event::Menu => r = Redraw::None,
            Event::Key(k) => {
                let was = l.sel;
                match k {
                    Key::Escape if l.waiting => { l.waiting = false; l.said.clear(); }
                    Key::Lock if !l.waiting => { self.keys_changed(); self.lock("keys", p); return Some(Redraw::Full); }
                    _ if l.waiting => l.said = String::from(tr("Hold Super or Alt with it, or press F1 to F12.")),
                    Key::Escape => stay = false,
                    Key::Up | Key::BackTab => l.sel = l.sel.saturating_sub(1),
                    Key::Down | Key::Tab => l.sel = (l.sel + 1).min(last),
                    Key::PageUp => l.sel = l.sel.saturating_sub(page),
                    Key::PageDown => l.sel = (l.sel + page).min(last),
                    Key::Home => l.sel = 0,
                    Key::End => l.sel = last,
                    Key::Enter | Key::Char(' ') if matches!(l.rows.get(l.sel), Some(Row::Has(_))) => { l.waiting = true; l.said.clear(); }
                    Key::Delete | Key::Backspace => if let Some(Row::Has(w)) = l.rows.get(l.sel) {
                        l.said.clear();
                        if self.own_keys.has(w) { self.own_keys.reset(w); self.trace.push(String::from("keys: the standard ones again")); keep = true; }
                    },
                    _ => r = Redraw::None,
                }
                if l.sel != was { l.said.clear(); l.top = l.top.clamp((l.sel + 1).saturating_sub(page), l.sel); }
            }
        }
        if stay { self.key_list = Some(l); }
        if r != Redraw::None { if keep { self.keep_keys(p); } else { self.keys_changed(); } }
        Some(r)
    }

    /// The list, for the screen reader.
    pub(super) fn keys_node(&self) -> Option<crate::a11y::Node> {
        use crate::a11y::{Node, Role, FOCUSED, SELECTED};
        let l = self.key_list.as_ref()?;
        let (w, h) = (self.w as f32, self.h as f32);
        let n = l.rows.len();
        let mut list = Node::new(Role::List, "", menubar::keys_rect(w, h));
        for i in l.top..(l.top + menubar::keys_shown(h, n)).min(n) {
            let (what, keys) = self.key_row(l, i);
            let keys = if i == l.sel && !l.said.is_empty() { format!("{}, {}", keys, l.said) } else { keys };
            list = list.child(Node::new(Role::ListItem, what, menubar::keys_row(w, h, i - l.top)).value(keys).pos(i, n).states(if i == l.sel { FOCUSED | SELECTED } else { 0 }));
        }
        Some(Node::new(Role::Dialog, tr("Keyboard Shortcuts"), menubar::keys_rect(w, h)).child(list))
    }

    pub(super) fn draw_keys(&mut self) {
        let Some(l) = &self.key_list else { return };
        let (w, h) = (self.w as f32, self.h as f32);
        let shown = menubar::keys_shown(h, l.rows.len());
        let rows: Vec<menubar::KeyRow> = (l.top..(l.top + shown).min(l.rows.len())).map(|i| {
            let (what, keys) = self.key_row(l, i);
            menubar::KeyRow { what, keys, sel: i == l.sel, own: self.is_own(l, i), fixed: matches!(l.rows[i], Row::Plain(_)), waiting: l.waiting && i == l.sel }
        }).collect();
        let foot = if !l.said.is_empty() { l.said.as_str() } else if l.waiting { tr("Escape leaves them as they are") } else { tr("Enter: other keys. Delete: the standard ones. Escape: close") };
        menubar::keys_panel(&mut self.comp.back, &mut self.fonts, &rows, (l.top, l.rows.len()), foot, !l.said.is_empty(), self.accent, w, h);
    }
}
const _: () = assert!(KEY_ROWS_LEAST > 2);
