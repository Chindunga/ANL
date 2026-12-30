//! How Files shows a folder: in which order, whether its folders are cards or rows like the files, and where its columns are.
//! A person's choice holds for every folder and is kept with their look (`files`, in `~/.aura-prefs`).
use crate::apps::{FilesState, ACCESS};
use crate::desktop::Rect;
use crate::icons::FileIcon;
use crate::text::{Face, Fonts};
use crate::theme::{tr, T_LABEL, T_SMALL};
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;
use intl::zones;

/// What a folder can be sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By { Name, Changed, Kind, Size }

impl By {
    pub const ALL: [By; 4] = [By::Name, By::Changed, By::Kind, By::Size];
    /// In the kept choice and in the log.
    pub fn id(self) -> &'static str { match self { By::Name => "name", By::Changed => "changed", By::Kind => "kind", By::Size => "size" } }
    /// Over its column.
    pub fn title(self) -> &'static str { match self { By::Name => "NAME", By::Changed => "CHANGED", By::Kind => "KIND", By::Size => "SIZE" } }
    /// In the View menu.
    pub fn choice(self) -> &'static str {
        match self { By::Name => "Sort by Name", By::Changed => "Sort by Date Changed", By::Kind => "Sort by Kind", By::Size => "Sort by Size" }
    }
}

/// How a folder shows: its folders as cards over a list of its files, all in the list, or all as cards, pictures with a small one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum How { #[default] Folders, List, Cards }

impl How {
    pub const ALL: [How; 3] = [How::Folders, How::List, How::Cards];
    /// In the kept choice and in the log.
    fn id(self) -> &'static str { match self { How::Folders => "", How::List => "rows", How::Cards => "cards" } }
    /// In the View menu, and what its button is called.
    pub fn choice(self) -> &'static str { match self { How::Folders => "Folders as Cards", How::List => "Everything as a List", How::Cards => "Everything as Cards" } }
}

/// `down`: the last name, the newest or the largest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View { pub by: By, pub down: bool, pub how: How }

impl Default for View { fn default() -> View { View { by: By::Name, down: false, how: How::Folders } } }

impl View {
    /// Sorted by another column, or by the same one the other way round. What changed last and what is large is looked for
    /// more often than its opposite.
    pub fn sorted(self, by: By) -> View { View { by, down: if self.by == by { !self.down } else { matches!(by, By::Changed | By::Size) }, ..self } }
    pub fn text(self) -> String { alloc::format!("{}{}{}", self.by.id(), if self.down { " down" } else { "" }, match self.how { How::Folders => "", How::List => " rows", How::Cards => " cards" }) }
    pub fn parse(t: &str) -> Option<View> {
        let mut w = t.split(' ').peekable();
        let first = w.next()?;
        let by = By::ALL.into_iter().find(|b| b.id() == first)?;
        let down = w.next_if_eq(&"down").is_some();
        let how = w.next().map_or(Some(How::Folders), |t| [How::List, How::Cards].into_iter().find(|h| h.id() == t))?;
        w.next().is_none().then_some(View { by, down, how })
    }
}

/// The order of names as people read them: large and small letters are the same, and 2 comes before 10.
pub fn names(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a, b);
    loop {
        let (Some(p), Some(q)) = (x.chars().next(), y.chars().next()) else { return x.len().cmp(&y.len()).then_with(|| a.cmp(b)) };
        let order = if p.is_ascii_digit() && q.is_ascii_digit() {
            let (m, n);
            ((m, x), (n, y)) = (number(x), number(y));
            m.len().cmp(&n.len()).then_with(|| m.cmp(n))
        } else {
            (x, y) = (&x[p.len_utf8()..], &y[q.len_utf8()..]);
            if p == q { Ordering::Equal } else { plain(p).cmp(plain(q)) }
        };
        if order != Ordering::Equal { return order; }
    }
}

/// The number a text begins with, without zeros before it, and what follows.
fn number(t: &str) -> (&str, &str) {
    let (n, rest) = t.split_at(t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len()));
    (n.trim_start_matches('0'), rest)
}

/// A letter as a small one, those of European alphabets with the letter they are made of: É is where E is.
fn plain(c: char) -> impl Iterator<Item = char> {
    const MARKED: [(char, &str); 16] = [('a', "àáâãäåāăą"), ('c', "çćĉċč"), ('d', "ďđ"), ('e', "èéêëēĕėęě"), ('g', "ĝğġģ"), ('i', "ìíîïĩīĭįı"), ('l', "ĺļľŀł"),
        ('n', "ñńņň"), ('o', "òóôõöøōŏő"), ('r', "ŕŗř"), ('s', "śŝşšș"), ('t', "ţťŧț"), ('u', "ùúûüũūŭůűų"), ('w', "ŵ"), ('y', "ýÿŷ"), ('z', "źżž")];
    c.to_lowercase().map(|l| if l.is_ascii() { l } else { MARKED.iter().find(|m| m.1.contains(l)).map_or(l, |m| m.0) })
}

/// What a file is called by what it is; a folder is one.
pub fn kind(name: &str, folder: bool, programs: bool) -> &'static str { if folder { "Folder" } else { FileIcon::for_name(name, programs).1 } }

impl FilesState {
    /// Puts what was read in the order the person wants: folders before files, then by the column, and by name where that
    /// is the same. Returns where each now is of those before.
    pub fn sort(&mut self) -> Vec<usize> {
        let (view, programs) = (self.view, self.path == "/bin");
        let kinds: Vec<&'static str> = self.items.iter().map(|i| kind(&i.name, i.folder, programs)).collect();
        let mut order: Vec<usize> = (0..self.items.len()).collect();
        let (items, sub) = (&self.items, &self.sub);
        order.sort_by(|&a, &b| {
            let (x, y) = (&items[a], &items[b]);
            // Of folders it is how much is in them.
            let large = |i: usize| if items[i].folder { sub.get(i).copied().flatten().unwrap_or(0) as u64 } else { items[i].size };
            let by = match view.by {
                By::Name => names(&x.name, &y.name),
                By::Changed => x.changed.cmp(&y.changed),
                By::Kind => names(tr(kinds[a]), tr(kinds[b])),
                By::Size => large(a).cmp(&large(b)),
            };
            y.folder.cmp(&x.folder).then(if view.down { by.reverse() } else { by }).then_with(|| names(&x.name, &y.name))
        });
        let mut now = alloc::vec![0; order.len()];
        for (new, &old) in order.iter().enumerate() { now[old] = new; }
        if self.sub.len() == self.items.len() { self.sub = order.iter().map(|&i| self.sub[i]).collect(); }
        let mut items: Vec<_> = core::mem::take(&mut self.items).into_iter().map(Some).collect();
        self.items = order.iter().filter_map(|&i| items[i].take()).collect();
        self.kinds = kinds;
        self.kinds.sort_unstable();
        self.kinds.dedup();
        now
    }

    /// Another view of the same folder: what is chosen stays chosen.
    pub fn show(&mut self, view: View) {
        self.view = view;
        let now = self.sort();
        let place = |i: usize| now.get(i).copied();
        (self.sel, self.from) = (self.sel.and_then(place), self.from.and_then(place));
        self.more = self.more.iter().filter_map(|&i| place(i)).collect();
        self.band = None;
    }

    /// When something was changed: the time today, the day this year, or the date.
    pub fn when(&self, t: u64) -> String { when(t, self.now, &self.zone, crate::theme::locale()) }
}

pub fn when(t: u64, now: i64, zone: &str, l: intl::Locale) -> String {
    // (A clock that was never set begins there.)
    if t < 366 * 86_400 { return String::from("\u{2013}"); }
    let zone = zones::find(zone);
    let at = |t: i64| zones::civil(t, zone.map_or(0, |z| z.offset(t)));
    let (c, n) = (at(t.min(1 << 40) as i64), at(now));
    if (c.year, c.month, c.day) == (n.year, n.month, n.day) { l.time(c.hour, c.minute) }
    else if c.year == n.year { l.day(c.day, c.month) }
    else { l.date(c.year as i32, c.month, c.day) }
}

/// Where the columns begin, from the left end of the list; the size ends at its right end. A column that has no room is left out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Columns { pub name: f32, pub changed: Option<f32>, pub kind: Option<f32>, pub access: f32, /** Who can read it is said in full. */ pub full: bool, pub end: f32 }

/// The icon is before the name, and this is behind the size.
pub const NAME_X: f32 = 36.0;
pub const END: f32 = 12.0;
const GAP: f32 = 14.0;
/// How much room names want.
const NAMES: f32 = 150.0;

pub fn columns(f: &mut Fonts, s: &FilesState, w: f32) -> Columns {
    let mut wide = |face: Face, size: f32, all: &[&str]| all.iter().map(|t| f.measure(face, size, t, 0.0)).fold(0.0, f32::max);
    // (A heading has a mark behind it when the folder is sorted by it.)
    let mut head = |by: By| wide(Face::Semibold, T_LABEL, &[tr(by.title())]) * 1.12 + 12.0;
    let heads = [By::Changed, By::Kind, By::Size].map(&mut head);
    let l = crate::theme::locale();
    let changed = heads[0].max(wide(Face::Regular, T_SMALL, &[&l.date(2030, 10, 30), &l.time(22, 58), &l.day(30, 10)]));
    let kinds: Vec<&str> = s.kinds.iter().filter(|k| s.view.how == How::List || **k != "Folder").map(|k| tr(k)).collect();
    let kind = heads[1].max(wide(Face::Regular, T_SMALL, &kinds));
    let size = heads[2].max(wide(Face::Regular, T_SMALL, &["1023.9 MB", &crate::theme::items(99)]));
    let head = wide(Face::Semibold, T_LABEL, &[tr("ACCESS")]) * 1.12;
    let [long, short] = [ACCESS.map(|t| tr(t.0)), ACCESS.map(|t| tr(t.1))].map(|all| head.max(wide(Face::Semibold, 10.0, &all) + 14.0));
    // What each way leaves for names, the best one first.
    let left = |c: bool, k: bool, a: f32| w - NAME_X - END - size - GAP * 2.0 - a - if c { changed + GAP } else { 0.0 } - if k { kind + GAP } else { 0.0 };
    let ways = [(true, true, true), (true, true, false), (true, false, false), (false, false, false)];
    let (c, k, full) = ways.into_iter().find(|&(c, k, a)| left(c, k, if a { long } else { short }) >= NAMES).unwrap_or(ways[3]);
    let a = if full { long } else { short };
    let room = left(c, k, a).max(40.0);
    // In a wide window the columns move apart, too.
    let name = room.min((w * 0.42).max(NAMES));
    let apart = GAP + (room - name) / (2 + c as u32 + k as u32) as f32;
    let mut x = NAME_X + name + apart;
    let mut next = |shown: bool, wide: f32| shown.then(|| { let at = x; x += wide + apart; at });
    Columns { name, changed: next(c, changed), kind: next(k, kind), access: next(true, a).unwrap_or(0.0), full, end: w - END }
}

impl Columns {
    /// The headings that sort, in a line `h` high at `y`; the list begins at `x`.
    pub fn heads(&self, x: f32, y: f32, h: f32) -> Vec<(By, Rect)> {
        let ends = [self.changed.or(self.kind).unwrap_or(self.access), self.kind.unwrap_or(self.access), self.access];
        let size = 62.0;
        [(By::Name, Some(NAME_X), ends[0]), (By::Changed, self.changed, ends[1]), (By::Kind, self.kind, ends[2]), (By::Size, Some(self.end - size), self.end + 8.0)].into_iter()
            .filter_map(|(by, from, to)| from.map(|from| (by, Rect::new(x + from - 6.0, y, to - from - 2.0, h)))).collect()
    }
}

/// The buttons in the title bar, one for each [`How`]. A narrow window has them in the View menu only.
pub fn view_buttons(w: f32) -> Option<[Rect; 3]> {
    let r = |k: f32| Rect::new(w - 211.0 + 31.0 * k, crate::theme::TITLE_H * 0.5 - 13.0, 31.0, 26.0);
    (w >= 680.0).then(|| [r(0.0), r(1.0), r(2.0)])
}
/// How much further left the Print button of Files is for them.
pub fn view_room(w: f32) -> f32 { if view_buttons(w).is_some() { 103.0 } else { 0.0 } }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Item;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn names_in_the_order_people_read_them() {
        let mut v = vec!["file10", "File2", "file1", "Zebra", "äpfel", "apfel", "Éclair", "eclipse", "10", "9", "007", "a", "", "z", "file02"];
        v.sort_by(|a, b| names(a, b));
        assert_eq!(v, ["", "007", "9", "10", "a", "apfel", "äpfel", "Éclair", "eclipse", "file1", "File2", "file02", "file10", "z", "Zebra"]);
        // It is an order: whichever way round it is asked, and through others.
        for a in &v { for b in &v {
            assert_eq!(names(a, b), names(b, a).reverse(), "{a} {b}");
            for c in &v { if names(a, b).is_le() && names(b, c).is_le() { assert!(names(a, c).is_le(), "{a} {b} {c}"); } }
        } }
        // Numbers of any length.
        assert_eq!(names(&"9".repeat(400), &"1".repeat(401)), Ordering::Less);
    }

    #[test]
    fn a_view_as_text() {
        for by in By::ALL { for down in [false, true] { for how in How::ALL {
            let v = View { by, down, how };
            assert_eq!(View::parse(&v.text()), Some(v));
        } } }
        for bad in ["", "date", "name  down", "name rows down", "name down rows x", "name rows cards", "name cards down", "name ", "Name", " name"] { assert_eq!(View::parse(bad), None, "{bad:?}"); }
        let v = View::default().sorted(By::Size);
        assert_eq!((v.text().as_str(), v.sorted(By::Size).text().as_str(), v.sorted(By::Name).text().as_str()), ("size down", "size", "name"));
    }

    fn folder() -> FilesState {
        let item = |name: &str, folder: bool, size: u64, changed: u64| Item { name: name.to_string(), folder, public: false, size, encrypted: false, system: false, changed };
        let mut s = FilesState::at("/home/alice".to_string());
        s.items = vec![item("b.txt", false, 10, 30), item("Work", true, 0, 5), item("a.png", false, 900, 20), item("c.txt", false, 10, 10), item("Home", true, 0, 9)];
        s.sub = vec![None, Some(2), None, None, Some(7)];
        s
    }
    fn order(s: &FilesState) -> String { s.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(" ") }

    #[test]
    fn a_folder_in_each_order() {
        let mut s = folder();
        (s.sel, s.from, s.more) = (Some(0), Some(0), vec![1]);
        for (view, want) in [("name", "Home Work a.png b.txt c.txt"), ("name down", "Work Home c.txt b.txt a.png"), ("changed down", "Home Work b.txt a.png c.txt"),
            ("size down", "Home Work a.png b.txt c.txt"), ("size", "Work Home b.txt c.txt a.png"), ("kind rows", "Home Work a.png b.txt c.txt"), ("kind down", "Home Work b.txt c.txt a.png")] {
            s.show(View::parse(view).unwrap());
            assert_eq!(order(&s), want, "{view}");
            // What is known of a folder goes with it, and what was chosen is.
            assert_eq!(s.items.iter().zip(&s.sub).filter_map(|(i, n)| n.map(|n| (i.name.as_str(), n))).find(|p| p.0 == "Home"), Some(("Home", 7)));
            assert_eq!((s.items[s.sel.unwrap()].name.as_str(), s.items[s.more[0]].name.as_str(), s.from), ("b.txt", "Work", s.sel));
        }
        assert_eq!(s.kinds, ["Folder", "Image", "Text"]);
    }

    #[test]
    fn the_day_or_the_time() {
        // 2026-12-29 18:20 in Berlin.
        let now = 1_798_564_800;
        let when = |t, now, zone| super::when(t, now, zone, intl::find("en-GB").unwrap());
        assert_eq!(when(now as u64 - 3600, now, "Europe/Berlin"), "17:20");
        assert_eq!(when(now as u64 - 20 * 3600, now, "Europe/Berlin"), "28 Dec");
        // (That was in summer, and before midnight only in Greenwich.)
        assert_eq!(when(1_782_858_600, now, "Europe/Berlin"), "1 Jul");
        assert_eq!(when(1_782_858_600, now, "UTC"), "30 Jun");
        assert_eq!(when(1_700_000_000, now, "nowhere"), "14/11/2023");
        assert_eq!([when(0, now, ""), when(4000, now, "")], ["\u{2013}", "\u{2013}"]);
        for t in [1 << 30, u64::MAX, i64::MAX as u64] { assert!(!when(t, 0, "Asia/Tokyo").is_empty()); }
    }
}
