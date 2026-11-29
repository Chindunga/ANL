//! Window bodies for the built-in apps. Each renders into its own cached
//! surface at the origin; the window manager composites the surfaces.
use crate::canvas::{mix, Canvas, Color};
use crate::chrome::controls;
use crate::icons;
use crate::provider::{style, Item, Vol};
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const PROMPT: char = '\u{6}';

// ---------------------------------------------------------------- Terminal

pub struct TermState {
    pub lines: Vec<String>,
    pub input: String,
    pub history: Vec<String>,
    pub hist_pos: usize,
    pub prompt: String,
    pub scroll: usize,
}

impl TermState {
    pub fn push(&mut self, s: String) {
        self.lines.push(s);
        let n = self.lines.len();
        if n > 600 { self.lines.drain(..n - 600); }
    }
}

fn wrap_mono(line: &str, cols: usize) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= cols || cols == 0 { return alloc::vec![line.to_string()]; }
    chars.chunks(cols).map(|c| c.iter().collect()).collect()
}

pub fn terminal(cv: &mut Canvas, f: &mut Fonts, t: &TermState, user: &str, accent: Color) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, TERM_BG, 1.0);
    cv.fill_rect(0, 0, w as i32, TITLE_H as i32, TERM_BAR, 1.0);
    cv.fill_rect(0, TITLE_H as i32, w as i32, 1, WHITE, 0.06);
    cv.stroke_rrect(0.0, 0.0, w, h, WIN_R, 1.0, WHITE, 0.08);
    let title = format!("{}@aurora", user);
    let tw = f.measure(Face::Semibold, T_BODY, &title, 0.0);
    cv.fill_rrect(14.0, 9.0, tw + 44.0, 28.0, 14.0, WHITE, 0.07);
    cv.fill_circle(30.0, 23.0, 4.0, accent, 1.0);
    f.draw(cv, Face::Semibold, T_BODY, 42.0, 27.5, &title, ON_GLASS, 1.0, 0.0);
    f.draw(cv, Face::Regular, T_SMALL, tw + 72.0, 27.0, "Aura Shell", ON_GLASS_DIM, 1.0, 0.0);
    controls(cv, w - 8.0, TITLE_H * 0.5, true);

    let adv = f.measure(Face::Mono, T_MONO, "M", 0.0).max(1.0);
    let cols = ((w - 36.0) / adv) as usize;
    let lh = 18.0;
    let rows = ((h - TITLE_H - 22.0) / lh) as usize;
    // Wrap everything, input line last.
    let mut vis: Vec<(char, String)> = Vec::new();
    for l in &t.lines {
        let mut chars = l.chars();
        let (st, body) = match l.chars().next() {
            Some(c) if (c as u32) < 0x20 => { chars.next(); (c, chars.as_str()) }
            _ => (' ', l.as_str()),
        };
        for (i, part) in wrap_mono(body, cols).into_iter().enumerate() {
            vis.push((if i == 0 { st } else if st == PROMPT { ' ' } else { st }, part));
        }
    }
    let input_line = format!("{}{}", t.prompt, t.input);
    let input_rows = wrap_mono(&input_line, cols);
    let total = vis.len() + input_rows.len();
    let end = total.saturating_sub(t.scroll);
    let start = end.saturating_sub(rows);
    let mut by = TITLE_H + 24.0;
    let lx = 18.0;
    let plen = t.prompt.chars().count();
    for idx in start..end {
        if idx >= vis.len() {
            let k = idx - vis.len();
            let part = &input_rows[k];
            if k == 0 {
                let pp: String = part.chars().take(plen).collect();
                let rest: String = part.chars().skip(plen).collect();
                let a = f.draw(cv, Face::Mono, T_MONO, lx, by, &pp, accent, 1.0, 0.0);
                f.draw(cv, Face::Mono, T_MONO, lx + a, by, &rest, WHITE, 1.0, 0.0);
            } else {
                f.draw(cv, Face::Mono, T_MONO, lx, by, part, WHITE, 1.0, 0.0);
            }
            if k == input_rows.len() - 1 {
                let cx = lx + f.measure(Face::Mono, T_MONO, part, 0.0) + 1.0;
                cv.fill_rect(cx as i32, (by - 12.0) as i32, 8, 15, accent, 0.85);
            }
            by += lh;
            continue;
        }
        let (st, line) = &vis[idx];
        match *st {
            PROMPT => {
                if let Some(i) = line.find(" $ ") {
                    let a = f.draw(cv, Face::Mono, T_MONO, lx, by, &line[..i + 3], accent, 1.0, 0.0);
                    f.draw(cv, Face::Mono, T_MONO, lx + a, by, &line[i + 3..], WHITE, 1.0, 0.0);
                } else {
                    f.draw(cv, Face::Mono, T_MONO, lx, by, line, WHITE, 1.0, 0.0);
                }
            }
            style::ACCENT => { f.draw(cv, Face::Mono, T_MONO, lx, by, line, mix(accent, WHITE, 0.15), 1.0, 0.0); }
            style::DIM => { f.draw(cv, Face::Mono, T_MONO, lx, by, line, ON_GLASS_DIM, 1.0, 0.0); }
            style::ERR => { f.draw(cv, Face::Mono, T_MONO, lx, by, line, ROSE, 1.0, 0.0); }
            style::OK => { f.draw(cv, Face::Mono, T_MONO, lx, by, line, GREEN, 1.0, 0.0); }
            style::HEAD => { f.draw(cv, Face::Mono, T_MONO, lx, by, line, WHITE, 1.0, 0.0); }
            _ => {
                if let Some(rest) = line.strip_prefix("[ ok ]") {
                    let a = f.draw(cv, Face::Mono, T_MONO, lx, by, "[ ok ]", GREEN, 1.0, 0.0);
                    f.draw(cv, Face::Mono, T_MONO, lx + a, by, rest, ON_GLASS, 0.92, 0.0);
                } else if let Some(rest) = line.strip_prefix("[fail]") {
                    let a = f.draw(cv, Face::Mono, T_MONO, lx, by, "[fail]", ROSE, 1.0, 0.0);
                    f.draw(cv, Face::Mono, T_MONO, lx + a, by, rest, ON_GLASS, 0.92, 0.0);
                } else {
                    f.draw(cv, Face::Mono, T_MONO, lx, by, line, ON_GLASS, 0.92, 0.0);
                }
            }
        }
        by += lh;
    }
}

// ---------------------------------------------------------------- Files

pub struct FilesState {
    pub path: String,
    pub items: Vec<Item>,
    pub sel: Option<usize>,
    pub error: Option<String>,
    pub free: String,
    pub note: String,
    /// Entries inside each folder item (None: a file, or not readable).
    pub sub: Vec<Option<usize>>,
    /// Entries in each sidebar place, in `rail_rows()` order.
    pub rail_counts: Vec<Option<usize>>,
    /// Disks the user may open (root first), from the provider.
    pub devices: Vec<Vol>,
}

/// Sidebar rows: (label, path, icon kind). Paths starting with `~` are home-relative.
/// The DEVICES section is built from [`Provider::volumes`] at run time.
pub const RAIL_ITEMS: [(&str, &[(&str, &str, u8)]); 2] = [
    ("PLACES", &[("Home", "~", 0), ("Documents", "~/Documents", 1), ("Downloads", "~/Downloads", 1), ("Projects", "~/Projects", 1)]),
    ("SHARED", &[("Public", "/public", 2), ("Team", "/public/Team", 2), ("Temporary", "/tmp", 2)]),
];

pub const RAIL_TOP: f32 = 98.0;
/// Search pill in the sidebar (opens Find).
pub const RAIL_SEARCH: (f32, f32, f32, f32) = (12.0, 54.0, RAIL_W - 24.0, 30.0);

/// One sidebar row in window-local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct RailRow { pub section: Option<&'static str>, pub name: String, pub path: String, pub icon: u8, pub y: f32, pub h: f32 }

/// Every rail row for a window `h` high. Devices share what room is left
/// below SHARED (rows shrink to 24 px, then the rest are left out).
pub fn rail_rows(devices: &[Vol], h: f32) -> Vec<RailRow> {
    let mut out = Vec::new();
    let mut ry = RAIL_TOP;
    for (title, items) in RAIL_ITEMS.iter() {
        let mut first = true;
        ry += 20.0;
        for (n, p, ic) in items.iter() {
            out.push(RailRow { section: if first { Some(*title) } else { None }, name: String::from(*n), path: String::from(*p), icon: *ic, y: ry, h: 32.0 });
            first = false;
            ry += 32.0;
        }
        ry += 10.0;
    }
    ry += 20.0;
    let room = (h - 8.0 - ry).max(0.0);
    let n = devices.len().max(1) as f32;
    let pitch = (room / n).clamp(24.0, 32.0);
    for (i, d) in devices.iter().enumerate() {
        if ry + pitch > h - 4.0 { break; }
        out.push(RailRow { section: if i == 0 { Some("DEVICES") } else { None }, name: d.name.clone(), path: d.path.clone(), icon: if d.path == "/" { 3 } else { 4 }, y: ry, h: pitch });
        ry += pitch;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot { pub item: usize, pub x: f32, pub y: f32, pub w: f32, pub h: f32, pub card: bool }

impl Slot { pub fn contains(&self, x: f32, y: f32) -> bool { x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h } }

/// Geometry of the Files body, shared by rendering, clicks and the keyboard.
pub struct FilesGeo {
    pub slots: Vec<Slot>,
    pub cards: usize,
    pub cols: usize,
    pub folders_y: Option<f32>,
    pub files_y: Option<f32>,
    pub more_folders: usize,
    pub more_files: usize,
}

pub const CARD_H: f32 = 128.0;
pub const CARD_GAP: f32 = 12.0;
pub const ROW_H: f32 = 32.0;

pub fn files_layout(items: &[Item], w: f32, h: f32) -> FilesGeo {
    let x0 = RAIL_W + 20.0;
    let cw = w - RAIL_W - 40.0;
    let foot = h - 34.0;
    let folders: Vec<usize> = (0..items.len()).filter(|&i| items[i].folder).collect();
    let files: Vec<usize> = (0..items.len()).filter(|&i| !items[i].folder).collect();
    let cols = (((cw + CARD_GAP) / (118.0 + CARD_GAP)) as usize).max(1);
    let card_w = (cw - (cols - 1) as f32 * CARD_GAP) / cols as f32;
    let mut g = FilesGeo { slots: Vec::new(), cards: 0, cols, folders_y: None, files_y: None, more_folders: 0, more_files: 0 };
    let mut y = TITLE_H + 16.0;
    if !folders.is_empty() {
        g.folders_y = Some(y);
        y += 30.0;
        let need_rows = (folders.len() + cols - 1) / cols;
        // Leave room for at least three file rows when there are files.
        let reserve = if files.is_empty() { 0.0 } else { 34.0 + 26.0 + 3.0f32.min(files.len() as f32) * ROW_H };
        let mut rows = 0;
        while rows < need_rows && y + (rows + 1) as f32 * (CARD_H + CARD_GAP) - CARD_GAP + reserve <= foot { rows += 1; }
        let rows = rows.max(1);
        let shown = (rows * cols).min(folders.len());
        for (k, &i) in folders.iter().take(shown).enumerate() {
            let (c, r) = (k % cols, k / cols);
            g.slots.push(Slot { item: i, x: x0 + c as f32 * (card_w + CARD_GAP), y: y + r as f32 * (CARD_H + CARD_GAP), w: card_w, h: CARD_H, card: true });
        }
        g.cards = shown;
        g.more_folders = folders.len() - shown;
        y += rows as f32 * (CARD_H + CARD_GAP) + 4.0;
    }
    if !files.is_empty() {
        g.files_y = Some(y);
        y += 30.0 + 22.0;
        let fit = (((foot - 6.0 - y) / ROW_H).max(0.0)) as usize;
        let shown = if files.len() > fit { fit.saturating_sub(1) } else { files.len() };
        for (k, &i) in files.iter().take(shown).enumerate() {
            g.slots.push(Slot { item: i, x: x0, y: y + k as f32 * ROW_H, w: cw, h: ROW_H, card: false });
        }
        g.more_files = files.len() - shown;
    }
    g
}

pub fn expand(p: &str, home: &str) -> String {
    if p == "~" { return home.to_string(); }
    match p.strip_prefix("~/") { Some(r) => format!("{}/{}", home, r), None => p.to_string() }
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    match c.next() { Some(f) => f.to_uppercase().chain(c).collect(), None => String::new() }
}

/// The disk under /media holding `path`: (label, mount point).
fn device_of<'a>(path: &str, devs: &'a [Vol]) -> Option<&'a Vol> {
    devs.iter().filter(|d| d.path != "/").find(|d| path == d.path || path.starts_with(&format!("{}/", d.path)))
}

pub fn files_title(path: &str, home: &str, devs: &[Vol]) -> String {
    if path == home { return String::from("Home"); }
    if path == "/" { return devs.first().map(|d| d.name.clone()).unwrap_or_else(|| String::from("Aurora Disk")); }
    if let Some(d) = device_of(path, devs) { if d.path == path { return d.name.clone(); } }
    cap(path.rsplit('/').next().unwrap_or(path))
}

/// Breadcrumb segments: (label, path). Home-relative paths start at Home.
pub fn crumbs(path: &str, home: &str, devs: &[Vol]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let (mut cur, rest) = if path == home || path.starts_with(&format!("{}/", home)) {
        out.push((String::from("Home"), home.to_string()));
        (home.to_string(), &path[home.len()..])
    } else if let Some(d) = device_of(path, devs) {
        // A disk under /media starts its own trail, named by its label.
        out.push((d.name.clone(), d.path.clone()));
        (d.path.clone(), &path[d.path.len()..])
    } else {
        out.push((devs.first().map(|d| d.name.clone()).unwrap_or_else(|| String::from("Aurora Disk")), String::from("/")));
        (String::new(), path)
    };
    for seg in rest.split('/').filter(|s| !s.is_empty()) {
        cur = format!("{}/{}", cur, seg);
        out.push((cap(seg), cur.clone()));
    }
    out
}

pub const CRUMB_X: f32 = RAIL_W + 92.0;
pub const CRUMB_GAP: f32 = 26.0;

/// x ranges of the breadcrumb segments (window-local).
pub fn crumb_spans(f: &mut Fonts, path: &str, home: &str, devs: &[Vol]) -> Vec<(f32, f32, String)> {
    let mut x = CRUMB_X;
    let cs = crumbs(path, home, devs);
    let n = cs.len();
    let mut out = Vec::new();
    for (i, (label, p)) in cs.into_iter().enumerate() {
        let face = if i + 1 == n { Face::Semibold } else { Face::Regular };
        let size = if i + 1 == n { T_TITLE } else { T_BODY + 0.5 };
        let wd = f.measure(face, size, &label, 0.0);
        out.push((x, x + wd, p));
        x += wd + CRUMB_GAP;
    }
    out
}

fn kind_of(it: &Item) -> &'static str {
    if it.folder { return "Folder"; }
    match it.name.rsplit_once('.').map(|(_, e)| e) {
        Some("md") => "Markdown", Some("txt") => "Text", Some("log") => "Log", Some("gz") => "Gzip archive",
        Some("csv") => "Spreadsheet", Some("json") => "JSON", Some("app") => "Application", Some("png" | "jpg") => "Image",
        Some("conf" | "cfg") => "Settings", _ => if it.system { "Program" } else { "Document" },
    }
}

fn size_text(n: u64) -> String {
    if n < 1024 { format!("{} B", n) } else if n < 1024 * 1024 { format!("{}.{} KB", n / 1024, (n % 1024) * 10 / 1024) }
    else { format!("{}.{} MB", n >> 20, ((n >> 10) & 1023) * 10 / 1024) }
}

fn rail_icon(cv: &mut Canvas, icon: u8, x: f32, y: f32, c: Color) {
    match icon {
        0 => icons::home(cv, x, y, 14.0, c, 1.0),
        1 => icons::folder(cv, x - 7.5, y - 8.5, 15.0, mix(c, WHITE, 0.15), c),
        2 => icons::people(cv, x, y, 15.0, c),
        3 => icons::disk(cv, x, y, 15.0, c, 1.0),
        _ => removable(cv, x, y, c),
    }
}

/// `s` shortened with an ellipsis to fit `maxw`.
fn fit(f: &mut Fonts, face: Face, size: f32, s: &str, maxw: f32) -> String {
    if f.measure(face, size, s, 0.0) <= maxw { return s.to_string(); }
    let mut t: String = s.to_string();
    while !t.is_empty() { t.pop(); let c = format!("{}...", t.trim_end()); if f.measure(face, size, &c, 0.0) <= maxw { return c; } }
    String::new()
}

/// A removable disk: a drive body with an eject mark.
fn removable(cv: &mut Canvas, x: f32, y: f32, c: Color) {
    cv.stroke_rrect(x - 7.0, y - 3.0, 14.0, 9.0, 2.5, 1.4, c, 1.0);
    cv.fill_rrect(x + 2.5, y + 0.5, 2.5, 2.0, 1.0, c, 1.0);
    cv.line(x - 4.0, y - 5.5, x, y - 9.0, 1.4, c, 1.0);
    cv.line(x, y - 9.0, x + 4.0, y - 5.5, 1.4, c, 1.0);
}

fn chevron(cv: &mut Canvas, x: f32, y: f32, c: Color, right: bool) {
    let d = if right { 1.0 } else { -1.0 };
    cv.line(x - 2.5 * d, y - 4.0, x + 1.5 * d, y, 1.5, c, 1.0);
    cv.line(x + 1.5 * d, y, x - 2.5 * d, y + 4.0, 1.5, c, 1.0);
}

pub fn files(cv: &mut Canvas, f: &mut Fonts, s: &FilesState, user: &str, admin: bool, home: &str, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, pal.rail, 1.0);
    let cx0 = RAIL_W;
    cv.fill_rrect(cx0, 0.0, w - RAIL_W, h, WIN_R, pal.surface, 1.0);
    cv.fill_rect(cx0 as i32, 0, 20, h as i32, pal.surface, 1.0);
    cv.fill_rect(cx0 as i32, 0, 1, h as i32, pal.hairline, 1.0);
    cv.stroke_rrect(0.0, 0.0, w, h, WIN_R, 1.0, if pal.dark { WHITE } else { BLACK }, if pal.dark { 0.08 } else { 0.10 });

    // Signed-in user chip.
    icons::avatar(cv, f, 30.0, 25.0, 13.0, user, admin);
    f.draw(cv, Face::Semibold, T_BODY, 52.0, 22.0, user, pal.ink, 1.0, 0.0);
    f.draw(cv, Face::Regular, T_SMALL, 52.0, 37.0, if admin { "Administrator" } else { "Standard user" }, pal.ink3, 1.0, 0.0);

    // Search pill with its shortcut keycap.
    let (sx, sy, sw, sh) = RAIL_SEARCH;
    cv.fill_rrect(sx, sy, sw, sh, 10.0, pal.card, 1.0);
    cv.stroke_rrect(sx, sy, sw, sh, 10.0, 1.0, pal.hairline, 1.0);
    icons::magnifier(cv, sx + 16.0, sy + sh * 0.5, 12.0, pal.ink3, 1.0);
    f.draw(cv, Face::Regular, T_BODY, sx + 30.0, sy + 19.5, "Search", pal.ink3, 1.0, 0.0);
    let kw = f.measure(Face::Semibold, 10.0, "Ctrl Space", 0.0) + 10.0;
    cv.fill_rrect(sx + sw - kw - 6.0, sy + 7.0, kw, 16.0, 5.0, pal.surface2, 1.0);
    cv.stroke_rrect(sx + sw - kw - 6.0, sy + 7.0, kw, 16.0, 5.0, 1.0, pal.hairline, 1.0);
    f.draw(cv, Face::Semibold, 10.0, sx + sw - kw - 1.0, sy + 18.5, "Ctrl Space", pal.ink3, 1.0, 0.0);

    for (k, row) in rail_rows(&s.devices, h).iter().enumerate() {
        let ry = row.y;
        if let Some(t) = row.section { f.draw(cv, Face::Semibold, T_LABEL, 20.0, ry - 10.0, t, pal.ink3, 1.0, 0.8); }
        let rh = row.h - 2.0;
        let mid = ry + rh * 0.5;
        let sel = expand(&row.path, home) == s.path;
        if sel { cv.fill_rrect(10.0, ry, RAIL_W - 20.0, rh, 10.0, acc, if pal.dark { 0.20 } else { 0.18 }); }
        let ic = if sel { if pal.dark { mix(acc, WHITE, 0.2) } else { mix(acc, INK, 0.45) } } else { pal.ink2 };
        rail_icon(cv, row.icon, 30.0, mid, ic);
        let maxw = RAIL_W - 46.0 - 40.0;
        let name = fit(f, Face::Regular, T_BODY, &row.name, maxw);
        f.draw(cv, if sel { Face::Semibold } else { Face::Regular }, T_BODY, 46.0, mid + 4.5, &name, if sel { pal.ink } else { pal.ink2 }, 1.0, 0.0);
        match s.rail_counts.get(k).copied().flatten() {
            Some(n) => { f.draw_right(cv, Face::Regular, T_SMALL, RAIL_W - 22.0, mid + 4.0, &format!("{}", n), pal.ink3, 1.0); }
            None => icons::lock(cv, RAIL_W - 32.0, mid - 6.0, 10.0, pal.ink3, 0.8),
        }
    }

    // Header: back/forward and the breadcrumb.
    let hy = TITLE_H * 0.5;
    let can_up = s.path != "/";
    cv.fill_rrect(cx0 + 16.0, hy - 14.0, 60.0, 28.0, 14.0, pal.ink, 0.06);
    chevron(cv, cx0 + 33.0, hy, if can_up { pal.ink2 } else { pal.ink3 }, false);
    chevron(cv, cx0 + 59.0, hy, pal.ink3, true);
    let spans = crumb_spans(f, &s.path, home, &s.devices);
    let cs = crumbs(&s.path, home, &s.devices);
    let n = cs.len();
    for (i, ((x, x1, _), (label, _))) in spans.iter().zip(cs.iter()).enumerate() {
        if *x1 > w - 120.0 { break; }
        if i + 1 == n { f.draw(cv, Face::Semibold, T_TITLE, *x, hy + 5.5, label, pal.ink, 1.0, 0.0); }
        else {
            f.draw(cv, Face::Regular, T_BODY + 0.5, *x, hy + 5.0, label, pal.ink3, 1.0, 0.0);
            chevron(cv, x1 + CRUMB_GAP * 0.5, hy + 0.5, pal.ink3, true);
        }
    }
    controls(cv, w - 8.0, hy, pal.dark);
    cv.fill_rect(cx0 as i32, TITLE_H as i32, (w - RAIL_W) as i32, 1, pal.hairline, 1.0);

    let mid = cx0 + (w - cx0) * 0.5;
    if let Some(e) = &s.error {
        icons::lock(cv, mid - 10.0, 150.0, 20.0, pal.ink3, 1.0);
        f.draw_centered(cv, Face::Semibold, T_TITLE, mid, 200.0, "You can't open this folder", pal.ink, 1.0);
        f.draw_centered(cv, Face::Regular, T_BODY, mid, 222.0, e, pal.ink3, 1.0);
    } else if s.items.is_empty() {
        f.draw_centered(cv, Face::Regular, T_BODY, mid, 200.0, "This folder is empty", pal.ink3, 1.0);
    }

    let g = files_layout(&s.items, w, h);
    let x0 = RAIL_W + 20.0;
    let cw = w - RAIL_W - 40.0;
    if let Some(y) = g.folders_y {
        f.draw(cv, Face::Semibold, T_SECTION, x0, y + 16.0, "Folders", pal.ink, 1.0, 0.0);
        let nf = s.items.iter().filter(|i| i.folder).count();
        let noun = if nf == 1 { "folder" } else { "folders" };
        let t = if g.more_folders > 0 { format!("{} {}  ·  {} not shown", nf, noun, g.more_folders) } else { format!("{} {}", nf, noun) };
        f.draw_right(cv, Face::Regular, T_SMALL, x0 + cw, y + 15.0, &t, pal.ink3, 1.0);
    }
    if let Some(y) = g.files_y {
        f.draw(cv, Face::Semibold, T_SECTION, x0, y + 16.0, "Files", pal.ink, 1.0, 0.0);
        let hy2 = y + 44.0;
        for (label, cx, right) in [("NAME", x0 + 36.0, false), ("KIND", x0 + cw * 0.46, false), ("ACCESS", x0 + cw * 0.64, false), ("SIZE", x0 + cw - 12.0, true)] {
            if right { f.draw_right(cv, Face::Semibold, T_LABEL, cx, hy2, label, pal.ink3, 1.0); }
            else { f.draw(cv, Face::Semibold, T_LABEL, cx, hy2, label, pal.ink3, 1.0, 0.8); }
        }
        cv.fill_rect(x0 as i32, (hy2 + 7.0) as i32, cw as i32, 1, pal.hairline, 1.0);
    }
    let in_public = s.path.starts_with("/public") || s.path == "/tmp"
        || device_of(&s.path, &s.devices).map(|d| d.shared).unwrap_or(false);
    for sl in &g.slots {
        let it = &s.items[sl.item];
        let sel = s.sel == Some(sl.item);
        if sl.card {
            if !pal.dark { cv.shadow(sl.x, sl.y + 2.0, sl.w, sl.h, 14.0, 6.0, BLACK, 0.06); }
            cv.fill_rrect(sl.x, sl.y, sl.w, sl.h, 14.0, pal.card, 1.0);
            if sel {
                cv.fill_rrect(sl.x, sl.y, sl.w, sl.h, 14.0, acc, 0.12);
                cv.stroke_rrect(sl.x, sl.y, sl.w, sl.h, 14.0, 1.6, acc, 0.9);
            } else {
                cv.stroke_rrect(sl.x, sl.y, sl.w, sl.h, 14.0, 1.0, pal.hairline, 1.0);
            }
            let hue = icons::folder_hue(&it.name, acc);
            let papers = s.sub.get(sl.item).copied().flatten().unwrap_or(0);
            icons::folder_rich(cv, sl.x + 14.0, sl.y + 14.0, 66.0, 52.0, hue, papers);
            // Badge: Public pill, or a lock for folders you cannot open.
            let readable = s.sub.get(sl.item).copied().flatten().is_some();
            if it.public && !in_public {
                let bw = f.measure(Face::Semibold, 10.0, "Public", 0.0) + 14.0;
                cv.fill_rrect(sl.x + sl.w - bw - 10.0, sl.y + 12.0, bw, 18.0, 9.0, AMBER, 0.18);
                f.draw(cv, Face::Semibold, 10.0, sl.x + sl.w - bw - 3.0, sl.y + 24.5, "Public", mix(AMBER, if pal.dark { WHITE } else { INK }, 0.45), 1.0, 0.0);
            } else if !readable {
                cv.fill_circle(sl.x + sl.w - 20.0, sl.y + 21.0, 10.0, pal.surface2, 1.0);
                icons::lock(cv, sl.x + sl.w - 25.0, sl.y + 15.5, 10.0, pal.ink3, 1.0);
            }
            let mut label = it.name.clone();
            while f.measure(Face::Semibold, T_BODY, &label, 0.0) > sl.w - 24.0 && label.chars().count() > 3 { label.pop(); }
            if label != it.name { label.pop(); label.push('…'); }
            f.draw(cv, Face::Semibold, T_BODY, sl.x + 14.0, sl.y + 92.0, &label, pal.ink, 1.0, 0.0);
            let sub = match s.sub.get(sl.item).copied().flatten() {
                Some(0) => String::from("Empty"), Some(1) => String::from("1 item"), Some(n) => format!("{} items", n), None => String::from("Private"),
            };
            f.draw(cv, Face::Regular, T_SMALL, sl.x + 14.0, sl.y + 110.0, &sub, pal.ink3, 1.0, 0.0);
        } else {
            let cy = sl.y + sl.h * 0.5;
            if sel { cv.fill_rrect(sl.x, sl.y + 1.0, sl.w, sl.h - 2.0, 9.0, acc, if pal.dark { 0.22 } else { 0.14 }); }
            else { cv.fill_rect(sl.x as i32 + 8, (sl.y + sl.h) as i32 - 1, sl.w as i32 - 16, 1, pal.hairline, 0.7); }
            let (dc, _) = icons::folder_hue(match kind_of(it) { "Markdown" | "Text" => "Documents", "Gzip archive" => "Downloads", "Program" | "Application" => "Projects", _ => "tmp" }, acc);
            icons::doc_small(cv, sl.x + 12.0, cy - 8.0, 16.0, mix(dc, if pal.dark { WHITE } else { INK }, 0.25), 1.0);
            let mut label = it.name.clone();
            while f.measure(Face::Regular, T_BODY, &label, 0.0) > cw * 0.44 - 40.0 && label.chars().count() > 3 { label.pop(); }
            if label != it.name { label.pop(); label.push('…'); }
            f.draw(cv, if sel { Face::Semibold } else { Face::Regular }, T_BODY, sl.x + 36.0, cy + 4.5, &label, pal.ink, 1.0, 0.0);
            f.draw(cv, Face::Regular, T_SMALL, x0 + cw * 0.46, cy + 4.0, kind_of(it), pal.ink3, 1.0, 0.0);
            let (chip, cc) = if it.system { ("System", pal.ink3) } else if it.public { ("Public", AMBER) } else { ("Private · encrypted", acc) };
            let bw = f.measure(Face::Semibold, 10.0, chip, 0.0) + 14.0;
            let bx = x0 + cw * 0.64;
            cv.fill_rrect(bx, cy - 9.0, bw, 18.0, 9.0, cc, if pal.dark { 0.22 } else { 0.15 });
            f.draw(cv, Face::Semibold, 10.0, bx + 7.0, cy + 3.5, chip, mix(cc, if pal.dark { WHITE } else { INK }, 0.45), 1.0, 0.0);
            f.draw_right(cv, Face::Regular, T_SMALL, x0 + cw - 12.0, cy + 4.0, &size_text(it.size), pal.ink2, 1.0);
        }
    }
    if g.more_files > 0 {
        let y = g.slots.last().map(|s| s.y + s.h).unwrap_or(0.0);
        f.draw(cv, Face::Regular, T_SMALL, x0 + 36.0, y + 20.0, &format!("+{} more", g.more_files), pal.ink3, 1.0, 0.0);
    }

    let fy = h - 34.0;
    cv.fill_rect(cx0 as i32, fy as i32, (w - RAIL_W) as i32, 1, pal.hairline, 1.0);
    let status = format!("{} items  ·  {}", s.items.len(), s.free);
    f.draw(cv, Face::Regular, T_SMALL, cx0 + 22.0, fy + 21.5, &status, pal.ink3, 1.0, 0.0);
    let nw = f.draw_right(cv, Face::Regular, T_SMALL, w - 20.0, fy + 21.5, &s.note, pal.ink3, 1.0);
    icons::lock(cv, w - 38.0 - nw, fy + 11.0, 12.0, pal.ink3, 1.0);
}

// ---------------------------------------------------------------- Notes

pub struct NotesState { pub path: String, pub text: String, pub note: String, pub scroll: usize }

fn wrap_words(f: &mut Fonts, face: Face, size: f32, text: &str, maxw: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut cur = String::new();
        for word in para.split(' ') {
            let cand = if cur.is_empty() { word.to_string() } else { format!("{} {}", cur, word) };
            if f.measure(face, size, &cand, 0.0) > maxw && !cur.is_empty() {
                out.push(core::mem::take(&mut cur));
                cur = word.to_string();
            } else { cur = cand; }
        }
        out.push(cur);
    }
    out
}

pub fn notes(cv: &mut Canvas, f: &mut Fonts, s: &NotesState, user: &str, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, pal.surface, 1.0);
    cv.fill_rect(0, TITLE_H as i32, w as i32, 1, pal.hairline, 1.0);
    cv.stroke_rrect(0.0, 0.0, w, h, WIN_R, 1.0, if pal.dark { WHITE } else { BLACK }, 0.10);
    let hy = TITLE_H * 0.5;
    icons::app(cv, f, icons::AppIcon::Notes, 30.0, hy, 26.0);
    let name = if s.path.is_empty() { String::from("Notes") } else { s.path.rsplit('/').next().unwrap_or("").to_string() };
    f.draw(cv, Face::Semibold, T_TITLE, 52.0, hy + 5.5, &name, pal.ink, 1.0, 0.0);
    controls(cv, w - 8.0, hy, pal.dark);

    let mut y = TITLE_H + 26.0;
    if !s.path.is_empty() {
        let sub = crate::chrome::tilde(&s.path, user);
        f.draw(cv, Face::Regular, T_SMALL, 24.0, y, &sub, pal.ink3, 1.0, 0.0);
        let bc = if s.note.starts_with("Public") { AMBER } else if s.note.starts_with("Private") { acc } else { pal.ink3 };
        let bw = f.measure(Face::Semibold, 11.0, &s.note, 0.0) + 18.0;
        cv.fill_rrect(w - 24.0 - bw, y - 15.0, bw, 22.0, 11.0, bc, 0.16);
        f.draw(cv, Face::Semibold, 11.0, w - 24.0 - bw + 9.0, y, &s.note, mix(bc, pal.ink, 0.45), 1.0, 0.0);
        y += 18.0;
        cv.fill_rect(24, y as i32, (w - 48.0) as i32, 1, pal.hairline, 1.0);
        y += 28.0;
    }
    let lines = wrap_words(f, Face::Regular, 14.0, &s.text, w - 56.0);
    for l in lines.iter().skip(s.scroll) {
        if y > h - 20.0 { break; }
        if let Some(hd) = l.strip_prefix("# ") {
            y += 6.0;
            f.draw(cv, Face::Semibold, 19.0, 24.0, y + 4.0, hd, pal.ink, 1.0, 0.0);
            y += 30.0;
        } else if let Some(item) = l.strip_prefix("- ") {
            cv.fill_circle(30.0, y - 4.5, 2.6, acc, 1.0);
            f.draw(cv, Face::Regular, 14.0, 42.0, y, item, pal.ink2, 1.0, 0.0);
            y += 22.0;
        } else {
            f.draw(cv, Face::Regular, 14.0, 24.0, y, l, pal.ink2, 1.0, 0.0);
            y += 22.0;
        }
    }
}

// ---------------------------------------------------------------- Settings

pub struct SettingsState { pub rows: Vec<(String, String)> }

pub fn settings(cv: &mut Canvas, f: &mut Fonts, s: &SettingsState, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, pal.surface2, 1.0);
    cv.stroke_rrect(0.0, 0.0, w, h, WIN_R, 1.0, if pal.dark { WHITE } else { BLACK }, 0.10);
    let hy = TITLE_H * 0.5;
    f.draw(cv, Face::Semibold, T_TITLE, 24.0, hy + 5.5, "About this computer", pal.ink, 1.0, 0.0);
    controls(cv, w - 8.0, hy, pal.dark);

    // Hero card.
    cv.fill_rrect(16.0, TITLE_H + 4.0, w - 32.0, 96.0, 18.0, NIGHT, 1.0);
    cv.fill_rrect_vgrad(16.0, TITLE_H + 4.0, w - 32.0, 96.0, 18.0, mix(NIGHT, acc, 0.10), mix(NIGHT, VIOLET, 0.18), 1.0);
    icons::aurora_mark(cv, 62.0, TITLE_H + 52.0, 22.0);
    f.draw(cv, Face::Semibold, 22.0, 100.0, TITLE_H + 48.0, "AuroraOS", WHITE, 1.0, 0.0);
    f.draw(cv, Face::Regular, T_BODY, 100.0, TITLE_H + 70.0, &format!("{}  ·  Rust microkernel", RELEASE), ON_GLASS_DIM, 1.0, 0.0);

    let mut y = TITLE_H + 118.0;
    cv.fill_rrect(16.0, y, w - 32.0, s.rows.len() as f32 * 34.0 + 8.0, 16.0, pal.card, 1.0);
    y += 4.0;
    for (i, (k, v)) in s.rows.iter().enumerate() {
        if y + 30.0 > h - 8.0 { break; }
        if i > 0 { cv.fill_rect(32, y as i32, (w - 64.0) as i32, 1, pal.hairline, 1.0); }
        f.draw(cv, Face::Regular, T_BODY, 32.0, y + 21.5, k, pal.ink3, 1.0, 0.0);
        let mut val = v.clone();
        while f.measure(Face::Semibold, T_BODY, &val, 0.0) > w - 190.0 && val.len() > 4 { val.pop(); }
        f.draw_right(cv, Face::Semibold, T_BODY, w - 32.0, y + 21.5, &val, pal.ink, 1.0);
        y += 34.0;
    }
}
