//! Window bodies for the built-in apps. Each renders into its own cached
//! surface at the origin; the window manager composites the surfaces.
use crate::canvas::{mix, rgb, Canvas, Color};
use crate::chrome::controls;
use crate::icons;
use crate::provider::{style, Item};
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
}

/// Sidebar rows: (label, path, icon kind). Paths starting with `~` are home-relative.
pub const RAIL_ITEMS: [(&str, &[(&str, &str, u8)]); 3] = [
    ("PLACES", &[("Home", "~", 0), ("Documents", "~/Documents", 1), ("Downloads", "~/Downloads", 1), ("Projects", "~/Projects", 1)]),
    ("SHARED", &[("Public", "/public", 2), ("Team", "/public/Team", 2), ("Temporary", "/tmp", 2)]),
    ("DEVICES", &[("Aurora Disk", "/", 3)]),
];

/// (path, y, h) for every rail row in window-local coordinates.
pub fn rail_rows() -> Vec<(&'static str, f32)> {
    let mut out = Vec::new();
    let mut ry = 66.0;
    for (_, items) in RAIL_ITEMS.iter() {
        ry += 20.0;
        for (_, p, _) in items.iter() { out.push((*p, ry)); ry += 32.0; }
        ry += 10.0;
    }
    out
}

pub const TILE_W: f32 = 106.0;
pub const TILE_H: f32 = 112.0;

pub fn tile_origin(i: usize, w: f32) -> (f32, f32) {
    let cols = (((w - RAIL_W - 40.0) / TILE_W) as usize).max(1);
    let (c, r) = (i % cols, i / cols);
    (RAIL_W + 22.0 + c as f32 * TILE_W, TITLE_H + 18.0 + r as f32 * TILE_H)
}

pub fn expand(p: &str, home: &str) -> String {
    if p == "~" { return home.to_string(); }
    match p.strip_prefix("~/") { Some(r) => format!("{}/{}", home, r), None => p.to_string() }
}

pub fn files_title(path: &str, home: &str) -> String {
    if path == home { return String::from("Home"); }
    if path == "/" { return String::from("Aurora Disk"); }
    let last = path.rsplit('/').next().unwrap_or(path);
    let mut c = last.chars();
    match c.next() { Some(f) => f.to_uppercase().chain(c).collect(), None => String::new() }
}

pub fn files(cv: &mut Canvas, f: &mut Fonts, s: &FilesState, user: &str, admin: bool, home: &str, acc: Color) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, RAIL, 1.0);
    let cx0 = RAIL_W;
    cv.fill_rrect(cx0, 0.0, w - RAIL_W, h, WIN_R, SURFACE, 1.0);
    cv.fill_rect(cx0 as i32, 0, 20, h as i32, SURFACE, 1.0);
    cv.fill_rect(cx0 as i32, 0, 1, h as i32, HAIRLINE, 1.0);
    cv.stroke_rrect(0.0, 0.0, w, h, WIN_R, 1.0, BLACK, 0.10);

    // Signed-in user chip.
    cv.fill_circle(30.0, 24.0, 13.0, if admin { AMBER } else { acc }, 1.0);
    let ini: String = user.chars().next().map(|c| c.to_ascii_uppercase()).into_iter().collect();
    f.draw_centered(cv, Face::Semibold, 12.0, 30.0, 28.5, &ini, INK, 1.0);
    f.draw(cv, Face::Semibold, T_BODY, 52.0, 21.0, user, INK, 1.0, 0.0);
    f.draw(cv, Face::Regular, T_SMALL, 52.0, 36.0, if admin { "Administrator" } else { "Standard user" }, INK_3, 1.0, 0.0);

    let mut ry = 66.0;
    for (title, items) in RAIL_ITEMS.iter() {
        f.draw(cv, Face::Semibold, T_LABEL, 20.0, ry + 10.0, title, INK_3, 1.0, 0.8);
        ry += 20.0;
        for (name, p, icon) in items.iter() {
            let sel = expand(p, home) == s.path;
            if sel { cv.fill_rrect(10.0, ry, RAIL_W - 20.0, 30.0, 15.0, acc, 0.22); }
            let ic = if sel { mix(acc, INK, 0.45) } else { INK_2 };
            let (ix, iy) = (30.0, ry + 15.0);
            match icon {
                0 => icons::home(cv, ix, iy, 14.0, ic, 1.0),
                1 => icons::glyph_dot(cv, ix, iy, 14.0, ic, 0.85),
                2 => icons::people(cv, ix, iy, 15.0, ic),
                _ => icons::disk(cv, ix, iy, 15.0, ic, 1.0),
            }
            f.draw(cv, if sel { Face::Semibold } else { Face::Regular }, T_BODY, 46.0, ry + 19.5,
                   name, if sel { INK } else { INK_2 }, 1.0, 0.0);
            ry += 32.0;
        }
        ry += 10.0;
    }

    // Header bar.
    let hy = TITLE_H * 0.5;
    let can_up = s.path != "/";
    cv.fill_rrect(cx0 + 16.0, hy - 14.0, 60.0, 28.0, 14.0, INK, 0.05);
    let bc = if can_up { INK_2 } else { INK_3 };
    cv.line(cx0 + 35.0, hy - 4.0, cx0 + 31.0, hy, 1.6, bc, 1.0);
    cv.line(cx0 + 31.0, hy, cx0 + 35.0, hy + 4.0, 1.6, bc, 1.0);
    cv.line(cx0 + 57.0, hy - 4.0, cx0 + 61.0, hy, 1.6, INK_3, 1.0);
    cv.line(cx0 + 61.0, hy, cx0 + 57.0, hy + 4.0, 1.6, INK_3, 1.0);
    let title = files_title(&s.path, home);
    f.draw(cv, Face::Semibold, T_TITLE, cx0 + 92.0, hy + 5.5, &title, INK, 1.0, 0.0);

    let right = w - 8.0;
    controls(cv, right, hy, false);
    let sx = right - 96.0 - 190.0;
    if sx > cx0 + 240.0 {
        cv.fill_rrect(sx, hy - 14.0, 180.0, 28.0, 14.0, INK, 0.05);
        icons::magnifier(cv, sx + 18.0, hy, 13.0, INK_3, 1.0);
        let ph = format!("Search {}", title);
        f.draw(cv, Face::Regular, T_BODY, sx + 32.0, hy + 4.5, &ph, INK_3, 1.0, 0.0);
    }

    // Grid.
    if let Some(e) = &s.error {
        icons::lock(cv, cx0 + (w - cx0) * 0.5 - 10.0, 150.0, 20.0, INK_3, 1.0);
        f.draw_centered(cv, Face::Semibold, T_TITLE, cx0 + (w - cx0) * 0.5, 200.0, "You can't open this folder", INK, 1.0);
        f.draw_centered(cv, Face::Regular, T_BODY, cx0 + (w - cx0) * 0.5, 222.0, e, INK_3, 1.0);
    } else if s.items.is_empty() {
        f.draw_centered(cv, Face::Regular, T_BODY, cx0 + (w - cx0) * 0.5, 200.0, "This folder is empty", INK_3, 1.0);
    }
    let max_y = h - 40.0;
    for (i, t) in s.items.iter().enumerate() {
        let (tx, ty) = tile_origin(i, w);
        if ty + TILE_H > max_y + 8.0 { break; }
        let sel = s.sel == Some(i);
        if sel { cv.fill_rrect(tx + 4.0, ty, TILE_W - 8.0, TILE_H - 8.0, 16.0, acc, 0.16); }
        if t.folder {
            icons::folder(cv, tx + 25.0, ty + 10.0, 56.0, mix(acc, WHITE, 0.25), mix(acc, rgb(0x0E, 0x74, 0x90), 0.55));
        } else {
            icons::document(cv, tx + 25.0, ty + 10.0, 56.0, acc);
        }
        if t.public && !s.path.starts_with("/public") && s.path != "/tmp" {
            cv.fill_circle(tx + 80.0, ty + 14.0, 7.0, AMBER, 1.0);
        }
        let label = if t.name.chars().count() > 13 { let mut l: String = t.name.chars().take(12).collect(); l.push('…'); l } else { t.name.clone() };
        f.draw_centered(cv, if sel { Face::Semibold } else { Face::Regular }, 12.5, tx + TILE_W * 0.5, ty + 90.0,
                        &label, if sel { INK } else { INK_2 }, 1.0);
    }

    let fy = h - 34.0;
    cv.fill_rect(cx0 as i32, fy as i32, (w - RAIL_W) as i32, 1, HAIRLINE, 1.0);
    let status = format!("{} items  ·  {}", s.items.len(), s.free);
    f.draw(cv, Face::Regular, T_SMALL, cx0 + 22.0, fy + 21.5, &status, INK_3, 1.0, 0.0);
    let nw = f.draw_right(cv, Face::Regular, T_SMALL, w - 20.0, fy + 21.5, &s.note, INK_3, 1.0);
    icons::lock(cv, w - 38.0 - nw, fy + 11.0, 12.0, INK_3, 1.0);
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

pub fn notes(cv: &mut Canvas, f: &mut Fonts, s: &NotesState, user: &str, acc: Color) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, SURFACE, 1.0);
    cv.fill_rect(0, TITLE_H as i32, w as i32, 1, HAIRLINE, 1.0);
    cv.stroke_rrect(0.0, 0.0, w, h, WIN_R, 1.0, BLACK, 0.10);
    let hy = TITLE_H * 0.5;
    icons::app(cv, f, icons::AppIcon::Notes, 30.0, hy, 26.0);
    let name = if s.path.is_empty() { String::from("Notes") } else { s.path.rsplit('/').next().unwrap_or("").to_string() };
    f.draw(cv, Face::Semibold, T_TITLE, 52.0, hy + 5.5, &name, INK, 1.0, 0.0);
    controls(cv, w - 8.0, hy, false);

    let mut y = TITLE_H + 26.0;
    if !s.path.is_empty() {
        let sub = crate::chrome::tilde(&s.path, user);
        f.draw(cv, Face::Regular, T_SMALL, 24.0, y, &sub, INK_3, 1.0, 0.0);
        let bc = if s.note.starts_with("Public") { AMBER } else if s.note.starts_with("Private") { acc } else { INK_3 };
        let bw = f.measure(Face::Semibold, 11.0, &s.note, 0.0) + 18.0;
        cv.fill_rrect(w - 24.0 - bw, y - 15.0, bw, 22.0, 11.0, bc, 0.16);
        f.draw(cv, Face::Semibold, 11.0, w - 24.0 - bw + 9.0, y, &s.note, mix(bc, INK, 0.45), 1.0, 0.0);
        y += 18.0;
        cv.fill_rect(24, y as i32, (w - 48.0) as i32, 1, HAIRLINE, 1.0);
        y += 28.0;
    }
    let lines = wrap_words(f, Face::Regular, 14.0, &s.text, w - 56.0);
    for l in lines.iter().skip(s.scroll) {
        if y > h - 20.0 { break; }
        if let Some(hd) = l.strip_prefix("# ") {
            y += 6.0;
            f.draw(cv, Face::Semibold, 19.0, 24.0, y + 4.0, hd, INK, 1.0, 0.0);
            y += 30.0;
        } else if let Some(item) = l.strip_prefix("- ") {
            cv.fill_circle(30.0, y - 4.5, 2.6, acc, 1.0);
            f.draw(cv, Face::Regular, 14.0, 42.0, y, item, INK_2, 1.0, 0.0);
            y += 22.0;
        } else {
            f.draw(cv, Face::Regular, 14.0, 24.0, y, l, INK_2, 1.0, 0.0);
            y += 22.0;
        }
    }
}

// ---------------------------------------------------------------- Settings

pub struct SettingsState { pub rows: Vec<(String, String)> }

pub fn settings(cv: &mut Canvas, f: &mut Fonts, s: &SettingsState, acc: Color) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, SURFACE_2, 1.0);
    cv.stroke_rrect(0.0, 0.0, w, h, WIN_R, 1.0, BLACK, 0.10);
    let hy = TITLE_H * 0.5;
    f.draw(cv, Face::Semibold, T_TITLE, 24.0, hy + 5.5, "About this computer", INK, 1.0, 0.0);
    controls(cv, w - 8.0, hy, false);

    // Hero card.
    cv.fill_rrect(16.0, TITLE_H + 4.0, w - 32.0, 96.0, 18.0, NIGHT, 1.0);
    cv.fill_rrect_vgrad(16.0, TITLE_H + 4.0, w - 32.0, 96.0, 18.0, mix(NIGHT, acc, 0.10), mix(NIGHT, VIOLET, 0.18), 1.0);
    icons::aurora_mark(cv, 62.0, TITLE_H + 52.0, 22.0);
    f.draw(cv, Face::Semibold, 22.0, 100.0, TITLE_H + 48.0, "AuroraOS", WHITE, 1.0, 0.0);
    f.draw(cv, Face::Regular, T_BODY, 100.0, TITLE_H + 70.0, "0.3.0 \"Corona\"  ·  Rust microkernel", ON_GLASS_DIM, 1.0, 0.0);

    let mut y = TITLE_H + 118.0;
    cv.fill_rrect(16.0, y, w - 32.0, s.rows.len() as f32 * 34.0 + 8.0, 16.0, WHITE, 1.0);
    y += 4.0;
    for (i, (k, v)) in s.rows.iter().enumerate() {
        if y + 30.0 > h - 8.0 { break; }
        if i > 0 { cv.fill_rect(32, y as i32, (w - 64.0) as i32, 1, HAIRLINE, 1.0); }
        f.draw(cv, Face::Regular, T_BODY, 32.0, y + 21.5, k, INK_3, 1.0, 0.0);
        let mut val = v.clone();
        while f.measure(Face::Semibold, T_BODY, &val, 0.0) > w - 190.0 && val.len() > 4 { val.pop(); }
        f.draw_right(cv, Face::Semibold, T_BODY, w - 32.0, y + 21.5, &val, INK, 1.0);
        y += 34.0;
    }
}
