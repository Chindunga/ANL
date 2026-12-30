//! The controls of the system's own windows, as the keyboard and the screen reader know them: which there are, what they
//! are called and where they are. Tab goes from one to the next, Enter or Space presses the one the keyboard is on, and a
//! press lands where a click in its middle would, so what is said, what is outlined and what happens cannot differ.
//!
//! Lists and text keep the keys they have in their window; every other control is a button or a row of choices.
use super::*;
use crate::a11y::{Live, Node, Role, CHECKED, DISABLED, FOCUSED, OWN_NAME, OWN_VALUE, SELECTED, UNCHECKED};

/// The tabs across the top of a window, and what a window is about: where the keyboard is until it is moved.
const TABS: u8 = 0;
pub(super) const MAIN: u8 = 1;
/// Other controls of a window, in no order. Settings > Permissions counts its switches from the last one.
pub(super) const SEARCH: u8 = 2;
const SORT: u8 = 3;
const PLACES: u8 = 4;
const UP: u8 = 5;
const PATH: u8 = 6;
const PRINT: u8 = 7;
const EDIT: u8 = 8;
pub(super) const FIRST: u8 = 9;
pub(super) const SECOND: u8 = 10;
const THIRD: u8 = 11;
const NEXT: u8 = 12;
const PREVIOUS: u8 = 13;
const ABOUT: u8 = 14;
const SCOPE: u8 = 15;
const BACK: u8 = 16;
pub(super) const NAME: u8 = 17;
const SHARE: u8 = 18;
const CLOCK: u8 = 19;
const STOP: u8 = 20;
pub(super) const FIND: u8 = 21;
pub(super) const NEARBY: u8 = 22;
pub(super) const ADD: u8 = 23;
pub(super) const WHEN: u8 = 24;
const SET: u8 = 25;
const VIEW: u8 = 26;
const HEADS: u8 = 27;
pub(super) const AGAIN: u8 = 28;
pub(super) const EVERY: u8 = 29;
const SWITCHES: u8 = 32;

/// Where the keyboard is in a window: a control, the item of it, and whether to outline it.
#[derive(Clone, Copy, Default)]
pub(super) struct At { pub id: Option<u8>, pub item: usize, pub ring: bool }

/// Which of two fields on a page of Settings the keyboard is in.
pub(super) fn typing(at: At) -> Option<bool> { match at.id { Some(NAME) => Some(false), Some(AGAIN) => Some(true), _ => None } }

/// What the keys do on a control.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Enter or Space presses it.
    Button,
    /// The arrow keys go through its items; Enter or Space presses the one they are at.
    Items(usize),
    /// The arrow keys press the item they come to: tabs.
    Pick(usize),
    /// The window's own keys.
    Own,
    /// It is said and never stopped at.
    Said,
}

/// A control: one node, or a list's items without a list around them (tabs). Its places are in its window.
struct Control { id: u8, kind: Kind, nodes: Vec<Node> }

impl Control {
    fn new(id: u8, kind: Kind, node: Node) -> Control { Control { id, kind, nodes: alloc::vec![node] } }
    fn button(id: u8, name: impl Into<String>, r: Rect, on: bool) -> Control { Control::new(id, Kind::Button, Node::new(Role::Button, name, r).states(if on { 0 } else { DISABLED })) }
    /// What a window says about what was done, when it changes.
    fn message(text: &str, r: Rect) -> Control { Control::new(0, Kind::Said, Node::new(Role::Status, text, r).live(Live::Said)) }
    fn items(&mut self) -> &mut [Node] { if self.nodes.len() == 1 && !self.nodes[0].children.is_empty() { &mut self.nodes[0].children } else { &mut self.nodes } }
    fn stops(&self) -> bool { self.kind != Kind::Said && self.nodes.iter().any(|n| n.states & DISABLED == 0) }
    /// The keyboard is on it: where in it.
    fn focus(&mut self) {
        match self.kind {
            Kind::Button => self.nodes[0].states |= FOCUSED,
            Kind::Items(i) | Kind::Pick(i) => {
                let items = self.items();
                let last = items.len().saturating_sub(1);
                if let Some(n) = items.get_mut(i.min(last)) { n.states |= FOCUSED; }
            }
            // Its item says so, or else it is all of it.
            Kind::Own => if self.nodes.iter().all(|n| n.count_focused() == 0) { if let Some(n) = self.nodes.first_mut() { n.states |= FOCUSED; } },
            Kind::Said => {}
        }
    }
    fn blur(&mut self) {
        fn off(n: &mut Node) { n.states &= !FOCUSED; n.children.iter_mut().for_each(off); }
        self.nodes.iter_mut().for_each(off);
    }
}

/// `n` of `m` in a list, on where the keyboard is.
fn row(name: impl Into<String>, r: Rect, i: usize, n: usize, on: bool) -> Node {
    Node::new(Role::ListItem, name, r).pos(i, n).states(if on { SELECTED | FOCUSED } else { 0 })
}

fn tabs<'a>(names: impl Iterator<Item = &'a str>, n: usize, at: usize, place: impl Fn(usize) -> Rect) -> Control {
    Control { id: TABS, kind: Kind::Pick(at), nodes: names.enumerate().map(|(i, name)| Node::new(Role::Tab, name, place(i)).pos(i, n).states(if i == at { SELECTED } else { 0 })).collect() }
}

impl Desktop {
    /// The controls of window `i`, in the order Tab goes through them. A program describes its own, and the Terminal has
    /// one.
    fn controls(&self, i: usize) -> Vec<Control> {
        let (w, h) = (self.wins[i].r.w, self.wins[i].r.h);
        let at = self.wins[i].at.item;
        let below = Rect::new(8.0, TITLE_H, w - 16.0, h - TITLE_H - 8.0);
        let mut v = Vec::new();
        match self.wins[i].app {
            App::Files => {
                let s = &self.files;
                let area = Rect::new(RAIL_W + 4.0, TITLE_H, w - RAIL_W - 12.0, h - TITLE_H - 8.0);
                v.push(Control::button(UP, tr("Enclosing Folder"), apps::up_button(), s.path != "/"));
                // The folders on the way to this one.
                let way = s.trail.len().saturating_sub(1);
                if way > 0 {
                    let path = s.trail.iter().take(way).enumerate().fold(Node::new(Role::List, tr("Path"), area), |l, (k, c)| l.child(Node::new(Role::ListItem, c.name.clone(), c.rect()).pos(k, way)));
                    v.push(Control::new(PATH, Kind::Items(at), path));
                }
                if s.printable().is_some() { v.push(Control::button(PRINT, tr("Print"), printsheet::title_button(w - filelist::view_room(w)), true)); }
                if let Some(b) = filelist::view_buttons(w) {
                    let views = filelist::How::ALL.into_iter().zip(b).enumerate().fold(Node::new(Role::List, tr("View"), area), |l, (k, (how, r))|
                        l.child(Node::new(Role::ListItem, tr(how.choice()), r).pos(k, b.len()).states(if how == s.view.how { SELECTED } else { 0 })));
                    v.push(Control::new(VIEW, Kind::Items(at), views));
                }
                let (x, y, sw, sh) = apps::RAIL_SEARCH;
                v.push(Control::button(SEARCH, tr("Search"), Rect::new(x, y, sw, sh), true));
                let rows = apps::rail_rows(&s.devices, h);
                let n = rows.len();
                let places = rows.iter().enumerate().fold(Node::new(Role::List, tr("Places"), Rect::new(8.0, apps::RAIL_TOP, RAIL_W - 16.0, h - apps::RAIL_TOP)), |l, (k, r)| {
                    let here = apps::expand(&r.path, &self.home) == s.path;
                    l.child(Node::new(Role::ListItem, r.name.clone(), r.rect()).pos(k, n).states(if here { SELECTED } else { 0 }))
                });
                v.push(Control::new(PLACES, Kind::Items(at), places));
                if !s.heads.is_empty() {
                    let n = s.heads.len();
                    let heads = s.heads.iter().enumerate().fold(Node::new(Role::List, tr("Sort"), area), |l, (k, (by, r))| {
                        let on = *by == s.view.by;
                        l.child(Node::new(Role::ListItem, tr(by.choice()), *r).pos(k, n).states(if on { SELECTED } else { 0 }).value(if !on { "" } else if s.view.down { tr("descending") } else { tr("ascending") }))
                    });
                    v.push(Control::new(HEADS, Kind::Items(at), heads));
                }
                let geo = apps::files_layout(s, w, h, s.scroll);
                let mut list = Node::new(Role::List, s.path.clone(), area);
                for (k, it) in s.items.iter().enumerate().take(200) {
                    let r = geo.slots.iter().find(|s| s.item == k).map_or(area, |s| Rect::new(s.x, s.y, s.w, s.h));
                    let on = if s.is_chosen(k) { SELECTED } else { 0 } | if s.sel == Some(k) { FOCUSED } else { 0 };
                    list = list.child(row(it.name.clone(), r, k, s.items.len(), false).states(on).value(if it.folder { "folder" } else { "" }));
                }
                v.push(Control::new(MAIN, Kind::Own, list));
                if let Some(n) = s.several() { v.push(Control::message(&n, Rect::new(RAIL_W, h - 34.0, w - RAIL_W, 34.0))); }
                if let Some(k) = &s.work {
                    v.push(Control::message(&k.text, Rect::new(RAIL_W, h - 34.0, w - RAIL_W, 34.0)));
                    // How far it is comes with the button: said when the keyboard gets there, not all the time.
                    let mut stop = Control::button(STOP, tr("Stop"), apps::files_stop(w, h), !k.stopping);
                    stop.nodes = stop.nodes.into_iter().map(|n| n.value(k.how.clone()).live(Live::Quiet)).collect();
                    v.push(stop);
                }
            }
            App::Notes => {
                let s = &self.notes;
                if !s.path.is_empty() {
                    v.push(Control::button(EDIT, tr("Edit"), s.edit_button(w), true));
                    if !s.unread { v.push(Control::button(PRINT, tr("Print"), printsheet::title_button(w), true)); }
                }
                // The line at the top is read; it is the person's.
                let at = if self.access.reader { s.line } else { s.scroll };
                let (n, line) = (s.text.lines().count().max(1), s.text.lines().nth(at).unwrap_or(""));
                let name = s.path.rsplit('/').next().unwrap_or("");
                v.push(Control::new(MAIN, Kind::Own, Node::new(Role::TextField, name, below).value(line).states(OWN_VALUE).pos(at.min(n - 1), n)));
            }
            App::Player => self.player_controls(w, h, &mut v),
            App::Settings => self.settings_controls(w, h, at, &mut v),
            App::Software => self.software_controls(w, h, at, &mut v),
            App::TaskManager => self.task_controls(w, h, at, &mut v),
            App::Terminal | App::Client(_) => {}
        }
        v
    }

    fn player_controls(&self, w: f32, h: f32, v: &mut Vec<Control>) {
        let s = &self.player;
        let (x, y) = apps::player_button(w, h);
        let title = if s.title.is_empty() { tr("Nothing is open") } else { &s.title };
        v.push(Control::new(MAIN, Kind::Button, Node::new(Role::Button, if s.playing { tr("Pause") } else { tr("Play") }, Rect::new(x - 24.0, y - 24.0, 48.0, 48.0)).value(title)));
        for (id, on, name) in [(PREVIOUS, false, tr("10 seconds back")), (NEXT, true, tr("10 seconds on"))] {
            let (x, y) = apps::player_skip(w, h, on);
            let step = Node::new(Role::Button, name, Rect::new(x - 18.0, y - 18.0, 36.0, 36.0));
            v.push(if s.seekable() { Control::new(id, Kind::Button, step) } else { Control::new(0, Kind::Said, step.states(DISABLED)) });
        }
        let (tx, ty, tw) = apps::player_track(w, h);
        let time = Node::new(Role::Slider, tr("Position"), apps::player_bar(w, h)).value(tf("{} of {}", &[&apps::fmt_time(s.at()), &apps::fmt_time(s.dur_ms)]));
        v.push(if s.seekable() { Control::new(FIRST, Kind::Own, time) } else { Control::new(0, Kind::Said, time.states(DISABLED)) });
        if let Some(e) = &s.error { v.push(Control::message(&told(e), Rect::new(tx, ty - 8.0, tw, 24.0))); }
    }

    fn settings_controls(&self, w: f32, h: f32, at: usize, v: &mut Vec<Control>) {
        let n = sysui::SETTINGS_PAGES.len();
        v.push(tabs((0..n).map(|k| crate::theme::page_name(sysui::settings_nth(k))), n, sysui::settings_place(self.settings.page), |k| sysui::settings_tab(w, sysui::settings_nth(k))));
        // What is on the page counts from the page's corner.
        fn shift(n: &mut Node, by: Rect) { (n.bounds.x, n.bounds.y) = (n.bounds.x + by.x, n.bounds.y + by.y); for c in &mut n.children { shift(c, by); } }
        let (first, page) = (v.len(), sysui::settings_page(Rect::new(0.0, 0.0, w, h)));
        self.page_controls(page.w, page.h, at, v);
        for n in v[first..].iter_mut().flat_map(|c| &mut c.nodes) { shift(n, page); }
    }
    fn page_controls(&self, w: f32, h: f32, at: usize, v: &mut Vec<Control>) {
        let s = &self.settings;
        let below = Rect::new(12.0, TITLE_H + 38.0, w - 24.0, h - TITLE_H - 46.0);
        let foot = Rect::new(16.0, h - 32.0, w - 32.0, 24.0);
        let list = |name: &str| Node::new(Role::List, name, below);
        match s.page {
            0 => {
                let n = s.rows.len();
                let rows = s.rows.iter().enumerate().fold(list(tr("About this system")), |l, (k, (name, value))| l.child(Node::new(Role::ListItem, told(name), apps::about_row_rect(w, k)).value(told(value)).live(Live::Quiet).pos(k, n)));
                if n > 0 { v.push(Control::new(ABOUT, Kind::Items(at), rows)); }
            }
            1 => {
                let p = &s.perms;
                let (n, cap) = (p.rows.len(), sysui::perm_capacity(h));
                let rows = p.rows.iter().enumerate().fold(list(tr("Apps")), |l, (k, r)| {
                    let place = if (p.top..p.top + cap).contains(&k) { sysui::perm_row_rect(w, h, k - p.top) } else { below };
                    l.child(row(r.title.clone(), place, k, n, k == p.sel).value(sysui::perm_kind(r)))
                });
                v.push(Control::new(MAIN, Kind::Own, rows));
                let Some(r) = p.rows.get(p.sel).filter(|r| !r.locked && r.group == PermGroup::Installed) else { return };
                for (k, q) in sysui::declared(r.declared).iter().enumerate().take(sysui::perm_shown(h)) {
                    let (blocked, forced) = (r.deny & q.0 != 0, r.allow & q.0 != 0);
                    let on = !blocked && (forced || r.user & q.0 != 0);
                    if self.admin {
                        let everyone = Node::new(Role::Choice, tf("{} for everyone", &[&tr(q.title())]), sysui::perm_chip_rect(w, h, k)).value(if blocked { tr("Blocked") } else if forced { tr("Allowed") } else { tr("Ask") });
                        v.push(Control::new(SWITCHES + 2 * k as u8, Kind::Button, everyone));
                    }
                    let mine = Node::new(Role::CheckBox, tr(q.title()), sysui::perm_toggle_rect(w, h, k)).value(if blocked { tr("blocked by the administrator") } else if forced { tr("allowed by the administrator") } else { "" });
                    v.push(Control::new(SWITCHES + 2 * k as u8 + 1, Kind::Button, mine.states(if on { CHECKED } else { UNCHECKED } | if blocked || forced { DISABLED } else { 0 })));
                }
                if !p.msg.is_empty() { v.push(Control::message(&told(&p.msg), foot)); }
            }
            2 => {
                let lk = &s.look;
                let vals = [String::from(if self.dark { tr("Dark") } else { tr("Light") }), sysui::scale_name(lk, self.scale), String::from(*WALLPAPERS.get(lk.wall).unwrap_or(&tr("Your picture"))), String::from(lk.accent.map_or(tr("Auto"), |a| PRISM[a].0))];
                // Each is where its current choice is.
                let place = [sysui::mode_rect(self.dark as usize), sysui::scale_rect(w), sysui::wall_rect(w, lk.wall), sysui::swatch_rect(lk.accent.map_or(0, |a| a + 1))];
                let mut nodes: Vec<Node> = [tr("Mode"), tr(sysui::SIZE), tr("Wallpaper"), tr("Accent")].iter().zip(vals).enumerate()
                    .map(|(k, (name, val))| Node::new(Role::Slider, *name, place[k]).value(val).pos(k, 5).states(if lk.sel == k { FOCUSED } else { 0 })).collect();
                nodes.push(Node::new(Role::CheckBox, tr(sysui::AGAIN), sysui::again_rect(w)).pos(4, 5).states(if lk.again { CHECKED } else { UNCHECKED } | if lk.sel == 4 { FOCUSED } else { 0 }));
                v.push(Control { id: MAIN, kind: Kind::Own, nodes });
            }
            3 => {
                v.push(Control::new(0, Kind::Said, Node::new(Role::Status, sysui::status_summary(&s.health), below)));
                let n = s.health.len();
                let rows = s.health.iter().enumerate().fold(list("Status"), |l, (k, r)| {
                    let value = if r.fix.is_empty() { told(&r.state) } else { format!("{}. {}", told(&r.state), told(&r.fix)) };
                    l.child(Node::new(Role::ListItem, told(&r.area), sysui::status_row_rect(w, k)).value(value).pos(k, n))
                });
                if n > 0 { v.push(Control::new(ABOUT, Kind::Items(at), rows)); }
            }
            4 => {
                let n = s.access.len();
                let nodes = s.access.iter().enumerate().map(|(k, (label, value, sw))| {
                    let (role, st) = match sw { Some(true) => (Role::CheckBox, CHECKED), Some(false) => (Role::CheckBox, UNCHECKED), None => (Role::Slider, 0) };
                    Node::new(role, label.clone(), sysui::access_row_rect(w, k)).value(value.clone()).pos(k, n).states(st | if k == s.access_sel { FOCUSED } else { 0 })
                }).collect();
                v.push(Control { id: MAIN, kind: Kind::Own, nodes });
            }
            crate::backups::PAGE => {
                use crate::backups::{self, Act};
                let b = &s.backups;
                let (state, more, _) = b.told(self.admin);
                v.push(Control::new(0, Kind::Said, Node::new(Role::Status, format!("{}. {}", state, more), backups::card_rect(w)).live(Live::Quiet)));
                if b.now.on {
                    v.push(Control::new(EVERY, Kind::Own, Node::new(Role::Slider, tr("How often"), backups::every_rect(w)).value(backups::every(b.now.every)).states(if self.admin { 0 } else { DISABLED })));
                    for ((act, name, on), r) in b.actions(self.admin).into_iter().zip(backups::buttons(w)) {
                        v.push(Control::button(match act { Act::Now => FIRST, Act::Restore => SECOND, Act::Off => THIRD }, name, r, on));
                    }
                    let (n, cap) = (b.snaps.len(), backups::capacity(h));
                    let top = backups::first(b.sel, cap);
                    let rows = b.snaps.iter().enumerate().fold(list(tr("Snapshots")), |l, (k, sn)| {
                        let place = if (top..top + cap).contains(&k) { backups::row_rect(w, k - top) } else { below };
                        l.child(row(tf("Snapshot {}, {}", &[&sn.n, &sn.when]), place, k, n, k == b.sel).value(tf("{} files", &[&sn.files])))
                    });
                    if n > 0 { v.push(Control::new(MAIN, Kind::Own, rows)); }
                } else if b.asks(self.admin) {
                    let (n, cap, twice) = (b.now.disks.len(), backups::disk_capacity(h), b.twice());
                    let top = backups::first(b.disk, cap);
                    let rows = b.now.disks.iter().enumerate().fold(list(&told("Disk")), |l, (k, d)| {
                        let place = if (top..top + cap).contains(&k) { backups::disk_rect(w, k - top) } else { below };
                        l.child(row(d.name.clone(), place, k, n, k == b.disk).value(backups::about_disk(d)))
                    });
                    v.push(Control::new(MAIN, Kind::Own, rows));
                    let [one, two, go] = b.form(w, h);
                    let secret = |name, r, t: &str| Node::new(Role::TextField, name, r).value(crate::a11y::secret_value(t.chars().count()));
                    v.push(Control::new(NAME, Kind::Own, secret(tr("Passphrase"), one, &b.pass)));
                    if twice { v.push(Control::new(AGAIN, Kind::Own, secret(tr("The same again"), two, &b.again))); }
                    v.push(Control::button(SET, tr("Turn on"), go, b.ready()));
                    if b.msg.is_empty() { v.push(Control::message(b.about_pass(), backups::msg_rect(b, true, w, h))); }
                }
                if !b.msg.is_empty() { v.push(Control::message(&backups::said(&b.msg), backups::msg_rect(b, self.admin, w, h))); }
            }
            crate::region::PAGE => {
                use crate::region;
                let (k, l) = (&s.region, &self.locale);
                let m = |x: intl::Msg| intl::msg(l, x);
                v.push(Control::new(FIRST, Kind::Own, Node::new(Role::Slider, m(intl::Msg::LanguageFormats), region::language_rect(w)).value(l.name)));
                v.push(Control::new(SECOND, Kind::Own, Node::new(Role::Button, m(intl::Msg::KeyboardLayout), region::keyboard_rect(w)).value(k.keys.list().iter().map(|l| l.label()).collect::<Vec<_>>().join(", "))));
                v.push(Control::new(NAME, Kind::Own, Node::new(Role::TextField, m(intl::Msg::ComputerName), region::name_rect(w)).value(k.name.clone().unwrap_or_else(|| k.hostname.clone()))));
                v.push(Control::button(THIRD, tr("Rename"), region::rename_rect(w), self.admin && k.new_name().is_some()));
                for (id, name, r, about, on) in [(SHARE, intl::Msg::OnTheNetwork, region::share_rect(w), k.about_name(), k.shared), (CLOCK, intl::Msg::NetworkClock, region::clock_rect(w), k.about_clock(), k.net_clock)] {
                    v.push(Control::new(id, Kind::Button, Node::new(Role::CheckBox, m(name), r).value(about).states(if on { CHECKED } else { UNCHECKED } | if self.admin { 0 } else { DISABLED })));
                }
                if k.now > 0 {
                    let can = k.can_set(self.admin);
                    v.push(Control::new(WHEN, Kind::Own, Node::new(Role::TextField, m(intl::Msg::DateAndTime), region::when_rect(w)).value(k.shown_time().text()).states(if can { 0 } else { DISABLED })));
                    v.push(Control::button(SET, tr("Set"), region::set_rect(w), can && k.when.is_some()));
                }
                let (head, about) = if k.boards { (intl::Msg::KeyboardLayout, k.about_keyboards()) } else { (intl::Msg::TimeZone, format!("{}, {}", k.zone, k.about_zone())) };
                v.push(Control::new(0, Kind::Said, Node::new(Role::Status, m(head), region::zone_rect(w)).value(about)));
                v.push(Control::new(SEARCH, Kind::Own, Node::new(Role::TextField, tr("Search"), region::search_rect(w)).value(k.query.clone())));
                let (n, cap) = (k.shown.len(), region::capacity(h));
                let rows = k.shown.iter().enumerate().fold(list(m(head)), |t, (j, (name, _))| {
                    let place = if (k.top..k.top + cap).contains(&j) { region::row_rect(w, j - k.top) } else { below };
                    let (used, end) = k.line(j);
                    let used = if used { SELECTED } else { 0 };
                    t.child(row(name.replace('_', " "), place, j, n, false).value(end).states(used | if j == k.at { FOCUSED } else { 0 }))
                });
                v.push(Control::new(MAIN, Kind::Own, if n == 0 { rows.value(k.nothing()) } else { rows }));
                if !k.msg.is_empty() { v.push(Control::message(&told(&k.msg), foot)); }
            }
            crate::printers::PAGE => {
                use crate::printers;
                let k = &s.printers;
                let (n, cap, top) = (k.rows.len(), printers::capacity(h), printers::first(k, h));
                let rows = k.rows.iter().enumerate().fold(list(crate::theme::page_name(printers::PAGE)), |l, (j, r)| {
                    let place = if (top..top + cap).contains(&j) { printers::row_rect(w, j - top) } else { below };
                    l.child(row(r.name.clone(), place, j, n, j == k.sel).value(format!("{}{}", if j == 0 { "default, " } else { "" }, printers::state(r))).live(Live::Quiet))
                });
                v.push(Control::new(MAIN, Kind::Own, if n == 0 { rows.value("none yet") } else { rows }));
                if let Some(r) = k.chosen() {
                    let (what, hex) = printers::trust(r);
                    v.push(Control::new(0, Kind::Said, Node::new(Role::Status, r.uri.clone(), printers::card_rect(w, h)).value([&printers::about(r), what, &hex].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" "))));
                    for (j, (name, on)) in printers::actions(k, self.admin).into_iter().enumerate() { v.push(Control::button([FIRST, SECOND, THIRD][j], name, printers::buttons(w, h)[j], on)); }
                }
                v.push(Control::button(FIND, tr("Find"), printers::find_rect(w), !k.search.looking));
                let (n, cap, top) = (k.search.found.len(), printers::near_capacity(h), printers::near_first(k, h));
                let near = k.search.found.iter().enumerate().fold(list(crate::theme::tr(printers::NEAR)), |l, (j, (name, model, uri))| {
                    let place = if (top..top + cap).contains(&j) { printers::near_rect(w, j - top) } else { below };
                    l.child(row(name.clone(), place, j, n, false).value(format!("{}{}", printers::found_note(model, uri), if k.known(uri) { ", added" } else { "" })).states(if j == k.near { FOCUSED } else { 0 }))
                });
                if n > 0 { v.push(Control::new(NEARBY, Kind::Own, near)); }
                if self.admin {
                    v.push(Control::new(NAME, Kind::Own, Node::new(Role::TextField, tr("Address of a printer"), printers::address_rect(w, h)).value(k.address.clone())));
                    v.push(Control::button(ADD, tr("Add"), printers::add_rect(w, h), k.typed().is_some()));
                }
                if !k.msg.is_empty() { v.push(Control::message(&told(&k.msg), foot)); }
            }
            _ => {
                let k = &s.wifi;
                let (disc, forget) = sysui::wifi_buttons(w);
                v.push(Control::new(0, Kind::Said, Node::new(Role::Status, k.status.clone(), below)));
                v.push(Control::button(FIRST, tr("Disconnect"), disc, k.status.starts_with("Connected")));
                v.push(Control::button(SECOND, tr("Forget selected network"), forget, !k.known.is_empty()));
                let (n, cap) = (k.known.len(), sysui::wifi_capacity(h));
                let top = k.sel.saturating_sub(cap.saturating_sub(1));
                let rows = k.known.iter().enumerate().fold(list(tr("Remembered networks")), |l, (j, (name, kind))| {
                    let place = if (top..top + cap).contains(&j) { sysui::wifi_row_rect(w, j - top) } else { below };
                    l.child(row(name.clone(), place, j, n, j == k.sel).value(kind.clone()))
                });
                if n > 0 { v.push(Control::new(MAIN, Kind::Own, rows)); }
                if !k.msg.is_empty() { v.push(Control::message(&told(&k.msg), foot)); }
            }
        }
    }

    fn software_controls(&self, w: f32, h: f32, at: usize, v: &mut Vec<Control>) {
        let s = &self.soft;
        let foot = Rect::new(16.0, h - 28.0, w - 32.0, 20.0);
        let below = Rect::new(12.0, TITLE_H + 40.0, w - 24.0, h - TITLE_H - 60.0);
        if let Some(d) = s.detail() {
            v.push(Control::button(BACK, tr("Back"), sysui::soft_back(w), true));
            let n = s.about.len();
            let lines = s.about.iter().enumerate().fold(Node::new(Role::List, tf("About {}", &[&crate::theme::said(&d.title)]), below), |l, (k, (text, r))| l.child(Node::new(Role::ListItem, text.clone(), *r).pos(k, n)));
            if n > 0 { v.push(Control::new(ABOUT, Kind::Items(at), lines)); }
            let new = (d.installed.is_none() || d.update) && !d.base;
            if new && !d.tool && self.admin {
                let who = [tr("Only for me"), tr("For everyone")].iter().enumerate().fold(Node::new(Role::List, tr("Install"), below), |l, (k, name)| l.child(Node::new(Role::ListItem, *name, sysui::soft_scope(k, h)).pos(k, 2).states(if (k == 1) == s.system { SELECTED } else { 0 })));
                v.push(Control::new(SCOPE, Kind::Pick(s.system as usize), who));
            }
            if sysui::opens(d) { v.push(Control::button(FIRST, tr("Open"), sysui::soft_open(h), true)); }
            if d.installed.is_some() && !d.previous.is_empty() { v.push(Control::button(SECOND, sysui::back_to(d), sysui::soft_rollback(h), true)); }
            v.push(Control::button(THIRD, tr("Cancel"), sysui::soft_cancel(w, h), true));
            let go = sysui::sheet_action(d);
            if !go.is_empty() { v.push(Control::new(MAIN, Kind::Button, Node::new(Role::Button, go, sysui::soft_go(w, h)).value(format!("{} {}", crate::theme::said(&d.title), d.version)))); }
        } else {
            v.push(tabs(sysui::SOFT_TABS.into_iter().map(tr), sysui::SOFT_TABS.len(), s.tab, sysui::soft_tab));
            if s.tab == sysui::SOFT_HISTORY {
                let (n, cap) = (s.history.len(), sysui::soft_history_capacity(h));
                let list = s.history.iter().enumerate().fold(Node::new(Role::List, tr("History"), below), |l, (k, e)| {
                    let place = if (s.top..s.top + cap).contains(&k) { sysui::soft_history_rect(w, k - s.top) } else { below };
                    let (what, ok) = sysui::history_line(e);
                    l.child(row(what, place, k, n, false).value(format!("{}, {}{}", e[0], e[1], if ok { String::new() } else { format!(", {}", e[4]) })).states(if k == s.at { FOCUSED } else { 0 }))
                });
                v.push(Control::new(MAIN, Kind::Own, if n == 0 { list.value(tr("No installs, updates or removals yet.")) } else { list }));
            } else {
                v.push(Control::new(SEARCH, Kind::Own, Node::new(Role::TextField, tr("Search"), sysui::soft_search(w)).value(s.query.clone())));
                v.push(Control::new(SORT, Kind::Button, Node::new(Role::Button, tr("Sort"), sysui::soft_sort(w)).value(tr(sysui::SORT_LABELS[(s.sort as usize).min(1)]))));
                let shown = s.visible();
                let (n, cap) = (shown.len(), s.capacity(h));
                let list = shown.iter().enumerate().fold(Node::new(Role::List, tr(sysui::SOFT_TABS[s.tab]), below), |l, (k, r)| {
                    let place = if (s.top..s.top + cap).contains(&k) { sysui::soft_row_rect(w, k - s.top) } else { below };
                    l.child(row(crate::theme::said(&r.title), place, k, n, false).value(sysui::row_note(r)).states(if k == s.at { FOCUSED } else { 0 }))
                });
                v.push(Control::new(MAIN, Kind::Own, if n == 0 { list.value(sysui::none_shown(s)) } else { list }));
                if s.tab == 1 && s.updates() > 0 { v.push(Control::button(FIRST, tf("Update all ({})", &[&s.updates()]), sysui::soft_update_all(w, h), true)); }
                if s.tab == 1 { if let Some(n) = &s.server { v.push(Control::new(SECOND, Kind::Button, Node::new(Role::Button, tr("Check now"), sysui::soft_check(h)).value(format!("{}, {}", n.server, n.state)))); } }
                if let (1, true, Some(k), Some(r)) = (s.tab, self.admin, s.auto(), sysui::soft_auto(w, h)) { v.push(Control::button(THIRD, tr(sysui::AUTO[k].1), r, true)); }
            }
        }
        if !s.msg.is_empty() { v.push(Control::message(&told(&s.msg), foot)); }
    }

    fn task_controls(&self, w: f32, h: f32, at: usize, v: &mut Vec<Control>) {
        let s = &self.tasks;
        let l = TaskLayout::new(w, h, s.view.rows());
        let below = Rect::new(8.0, l.start, w - 16.0, h - l.start - 44.0);
        let foot = Rect::new(8.0, h - 40.0, w - 16.0, 32.0);
        v.push(tabs(TaskView::ALL.iter().map(|t| t.label()), TaskView::ALL.len(), s.view as usize, |k| l.tabs(TaskView::ALL[k])));
        if s.view == TaskView::Performance {
            let all = s.readings();
            let n = all.len();
            let list = all.into_iter().enumerate().fold(Node::new(Role::List, tr("Resources"), below), |t, (k, (name, value))| t.child(Node::new(Role::ListItem, name, l.tile(k)).value(value).live(Live::Quiet).pos(k, n)));
            v.push(Control::new(ABOUT, Kind::Items(at), list));
            return;
        }
        let apps = self.task_windows();
        let count = s.count(apps.len());
        let page = l.page(s.page, count);
        let start = page * l.capacity;
        let place = |k: usize| if (start..start + l.capacity).contains(&k) { if s.view.rows() { l.row(k - start) } else { l.card(k - start) } } else { below };
        let main = match s.view {
            TaskView::Services if s.detail.is_some() => {
                let lines = s.detail.as_deref().unwrap_or_default();
                let top = if self.access.reader { s.detail_line } else { s.detail_top.min(lines.len().saturating_sub(l.detail_lines())) };
                Node::new(Role::TextField, tf("Details of {}", &[&(s.service.as_ref().map_or("", |c| c.0.as_str()))]), below).value(lines.get(top).map_or("", |t| t.as_str())).live(Live::Quiet).pos(top, lines.len())
            }
            TaskView::Services => {
                let chosen = s.position();
                s.services.iter().enumerate().fold(Node::new(Role::List, tr("Services"), below), |t, (k, u)|
                    t.child(row(u.name.clone(), place(k), k, count, chosen == Some(k)).value([if u.own { "yours" } else { "" }, &u.state, &u.note].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ")).live(Live::Quiet)))
            }
            TaskView::Processes => {
                let chosen = s.position();
                s.snapshot.processes.iter().enumerate().fold(Node::new(Role::List, tr("Processes"), below), |t, (k, p)|
                    t.child(row(p.name.clone(), place(k), k, count, chosen == Some(k)).value(tf("PID {}, {}, {}, {} ms of CPU", &[&p.pid, &p.owner, &p.state, &p.cpu_ms])).live(Live::Quiet)))
            }
            _ => {
                let chosen = s.window.max(start).min(start + l.capacity - 1);
                apps.iter().enumerate().fold(Node::new(Role::List, tr("Open windows"), below), |t, (k, &a)|
                    t.child(row(&self.window_title(a), place(k), k, count, false).value(match self.idx(a) { Some(i) if self.wins[i].min => self.elsewhere(&self.wins[i]).unwrap_or("minimized"), _ => "" }).states(if k == chosen { FOCUSED } else { 0 } | if matches!(a, App::Client(_)) { OWN_NAME } else { 0 })))
            }
        };
        v.push(Control::new(MAIN, Kind::Own, main));
        if s.detail.is_none() && count > l.capacity {
            v.push(Control::button(PREVIOUS, tr("Previous page"), l.page_button(false), page > 0));
            v.push(Control::button(NEXT, tr("Next page"), l.page_button(true), start + l.capacity < count));
        }
        if s.view == TaskView::Processes {
            let (name, _, on) = s.ending();
            v.push(Control::button(FIRST, name, l.end(), on));
        } else if s.view == TaskView::Services {
            // From the left, as they are drawn.
            for (k, (name, _, on)) in s.actions(false).into_iter().enumerate().rev() { v.push(Control::button([FIRST, SECOND, THIRD][k], name, l.action(k), on)); }
        }
        if !s.message.is_empty() { v.push(Control::message(&s.message, foot)); }
    }

    /// The one the keyboard is on.
    fn control_at(&self, i: usize, all: &[Control]) -> usize {
        let on = |id: u8| all.iter().position(|c| c.id == id && c.stops());
        self.wins[i].at.id.and_then(on).or_else(|| on(MAIN)).or_else(|| all.iter().position(Control::stops)).unwrap_or(0)
    }

    /// What is in window `i` for the accessibility tree, where the window is; one is marked when the keyboard is there.
    pub(super) fn control_nodes(&self, i: usize, focused: bool) -> Vec<Node> {
        fn place(n: &mut Node, at: &dyn Fn(Rect) -> Rect) {
            n.bounds = at(n.bounds);
            for c in &mut n.children { place(c, at); }
        }
        let mut all = self.controls(i);
        let at = self.control_at(i, &all);
        for (k, c) in all.iter_mut().enumerate() { if focused && k == at { c.focus(); } else { c.blur(); } }
        let (app, r) = (self.wins[i].app, self.wins[i].r);
        let at = |b: Rect| { let b = self.place_in(app, r, b); Rect::new(b.x + r.x, b.y + r.y, b.w, b.h) };
        all.into_iter().flat_map(|c| c.nodes).map(|mut n| { place(&mut n, &at); n }).collect()
    }

    /// A key in one of the system's windows, for the controls. None: it is for what the window itself does with keys.
    pub(super) fn control_key(&mut self, k: Key, p: &mut dyn Provider) -> Option<Redraw> {
        let i = self.wins.len().checked_sub(1)?;
        let app = self.wins[i].app;
        if matches!(app, App::Terminal | App::Client(_)) { return None; }
        let mut all = self.controls(i);
        let at = self.control_at(i, &all);
        if let Key::SwitchTab(back) = k {
            // The keyboard stays on what the window is about, or on the tabs.
            let c = all.iter_mut().find(|c| c.id == TABS && matches!(c.kind, Kind::Pick(_)))?;
            let (Kind::Pick(on), n) = (c.kind, c.nodes.len()) else { return None };
            let r = c.nodes[if back { (on + n - 1) % n } else { (on + 1) % n }].bounds;
            if self.wins[i].at.id != Some(TABS) { self.wins[i].at = At::default(); }
            return Some(self.press_control(app, r, p));
        }
        if matches!(k, Key::Tab | Key::BackTab) {
            let n = all.len();
            let next = (1..=n).map(|d| if k == Key::Tab { (at + d) % n } else { (at + n - d) % n }).find(|&c| all[c].stops())?;
            // A list of places or folders begins at the one that is open.
            let item = all[next].items().iter().position(|n| n.states & SELECTED != 0).unwrap_or(0);
            self.wins[i].at = At { id: Some(all[next].id), item, ring: true };
            self.mark_content(app);
            return Some(Redraw::Full);
        }
        let c = all.get_mut(at)?;
        let id = c.id;
        let press = matches!(k, Key::Enter | Key::Char(' '));
        match c.kind {
            Kind::Button if press => { let r = c.nodes[0].bounds; Some(self.press_control(app, r, p)) }
            Kind::Items(on) | Kind::Pick(on) => {
                let pick = matches!(c.kind, Kind::Pick(_));
                let items = c.items();
                let (last, on) = (items.len().saturating_sub(1), on.min(items.len().saturating_sub(1)));
                let to = match k {
                    Key::Left | Key::Up => on.saturating_sub(1),
                    Key::Right | Key::Down => (on + 1).min(last),
                    Key::Home | Key::PageUp => 0,
                    Key::End | Key::PageDown => last,
                    _ if press && !pick => { let r = items.get(on)?.bounds; return Some(self.press_control(app, r, p)); }
                    _ if press => return Some(Redraw::None),
                    _ => return None,
                };
                let r = items.get(to)?.bounds;
                self.wins[i].at = At { id: Some(id), item: to, ring: true };
                if pick && to != on { return Some(self.press_control(app, r, p)); }
                self.mark_content(app);
                Some(Redraw::Full)
            }
            // The arrows belong to lists: on a button they do nothing. (The Player has no list, and goes on or back with them.)
            Kind::Button if app != App::Player && matches!(k, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown) => Some(Redraw::None),
            _ => None,
        }
    }

    /// Presses what is at `r` in the window in front.
    fn press_control(&mut self, app: App, r: Rect, p: &mut dyn Provider) -> Redraw {
        let Some(i) = self.idx(app) else { return Redraw::None };
        let win = self.wins[i].r;
        let (x, y) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
        let done = if y < TITLE_H { self.title_press(i, x, y, p) } else { None };
        if done.is_none() { self.body_press(app, x, y, win, p); }
        self.mark_content(app);
        done.unwrap_or(Redraw::Full)
    }

    /// The pointer was pressed in a window: its keys go to what the window is about again.
    pub(super) fn control_reset(&mut self, app: App) { if let Some(i) = self.idx(app) { self.wins[i].at = At::default(); } }

    /// The keyboard goes to the search field, or to the list, of Software.
    pub(super) fn soft_focus(&mut self, search: bool) {
        if let Some(i) = self.idx(App::Software) { self.wins[i].at = At { id: Some(if search { SEARCH } else { MAIN }), item: 0, ring: true }; }
    }

    /// Before the windows are drawn: the outline goes where the keyboard is, and from where it was.
    pub(super) fn settle_ring(&mut self) {
        let top = self.wins.len().wrapping_sub(1);
        let now = self.wins.last().filter(|w| w.at.ring && !w.min && self.keyboard_app() == Some(w.app)).map(|w| (w.app, w.r)).and_then(|(app, r)| {
            let nodes = self.control_nodes(top, true);
            let b = nodes.iter().find_map(|n| n.focused())?.bounds;
            // Inside the window, whatever scrolled away.
            let (x0, y0) = ((b.x - r.x - 3.0).max(3.0), (b.y - r.y - 3.0).max(3.0));
            let (x1, y1) = ((b.x - r.x + b.w + 3.0).min(r.w - 3.0), (b.y - r.y + b.h + 3.0).min(r.h - 3.0));
            (x1 > x0 && y1 > y0).then_some((app, Rect::new(x0, y0, x1 - x0, y1 - y0)))
        });
        if now == self.ring { return; }
        for app in [self.ring, now].into_iter().flatten().map(|r| r.0) { if self.idx(app).is_some() { self.mark_content(app); } }
        self.ring = now;
    }
}
