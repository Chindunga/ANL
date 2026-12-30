//! Permission and software surfaces: Settings > Permissions, the Software app
//! (package manager and installer) and the graphical permission prompt.
//! Layout functions are public so tests can click exactly where the pixels are.
use crate::scale::Scale;
use crate::canvas::{mix, Canvas, Color};
use crate::chrome::controls;
use crate::desktop::Rect;
use crate::icons::{self, AppIcon, Sign};
use crate::provider::{ElevateReq, PermGroup, PermRow, PkgRow, PromptReq, UpdateNote};
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use apppkg::Perms;

pub const PERMS: [Perms; 8] = [Perms::FILES_READ, Perms::FILES_WRITE, Perms::FILES_SHARE, Perms::SEARCH, Perms::SYSTEM_INFO, Perms::PROCESSES, Perms::NETWORK, Perms::DESKTOP];

pub(crate) fn declared(mask: u16) -> Vec<Perms> { PERMS.iter().copied().filter(|p| mask & p.0 != 0).collect() }

fn button(cv: &mut Canvas, f: &mut Fonts, r: Rect, label: &str, primary: bool, focus: bool, acc: Color, pal: &Pal) {
    if primary {
        let ink = cv.accented(r.x, r.y, r.w, r.h, 9.0, acc, 0.38);
        f.draw_in(cv, Face::Semibold, T_BODY, (r.x, r.w), r.y + r.h * 0.5 + 4.5, label, ink, 1.0);
    } else {
        cv.card(r.x, r.y, r.w, r.h, 9.0, pal);
        cv.stroke_rrect(r.x, r.y, r.w, r.h, 9.0, 1.0, pal.ink3, 0.55);
        f.draw_in(cv, Face::Semibold, T_BODY, (r.x, r.w), r.y + r.h * 0.5 + 4.5, label, pal.ink, 1.0);
    }
    if focus { cv.stroke_rrect(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0, 11.0, 2.0, acc, 1.0); }
}

pub(crate) fn toggle(cv: &mut Canvas, r: Rect, on: bool, dim: bool, acc: Color, pal: &Pal) {
    let a = if dim { 0.45 } else { 1.0 };
    if cv.strong {
        let (x, knob) = if on { (r.x + r.w - r.h * 0.5, BLACK) } else { (r.x + r.h * 0.5, WHITE) };
        if on { cv.fill_rrect(r.x, r.y, r.w, r.h, r.h * 0.5, acc, if dim { 0.7 } else { 1.0 }); } else { cv.stroke_rrect(r.x, r.y, r.w, r.h, r.h * 0.5, 1.5, WHITE, 1.0); }
        cv.fill_circle(x, r.y + r.h * 0.5, r.h * 0.5 - 4.0, knob, if dim { 0.7 } else { 1.0 });
        return;
    }
    cv.fill_rrect(r.x, r.y, r.w, r.h, r.h * 0.5, if on { mix(acc, BLACK, 0.25) } else { pal.ink3 }, if on { a } else { 0.45 * a });
    let kx = if on { r.x + r.w - r.h * 0.5 } else { r.x + r.h * 0.5 };
    cv.fill_circle(kx, r.y + r.h * 0.5, r.h * 0.5 - 3.0, WHITE, a);
}

fn pill(cv: &mut Canvas, f: &mut Fonts, x: f32, y: f32, text: &str, c: Color, pal: &Pal) -> f32 {
    let w = f.measure(Face::Semibold, 11.0, text, 0.0) + 18.0;
    let ink = cv.tinted(x, y, w, 20.0, 10.0, c, 0.16, pal);
    f.draw(cv, Face::Semibold, 11.0, x + 9.0, y + 14.0, text, ink, 1.0, 0.0);
    w
}

// ---------------------------------------------------------------- Settings: the list of pages, and the page beside it

pub const SETTINGS_PAGES: [&str; 9] = ["About", "Permissions", "Appearance", "Status", "Accessibility", "Backups", "Wi-Fi", "Region", "Printers"];
/// The order in which they are listed, with a little room between those that have less to do with each other.
pub const SETTINGS_ORDER: [&[usize]; 4] = [&[0, 3], &[2, 4, 7], &[6, 8], &[1, 5]];
/// The `n`-th page of the list, and which one of the list a page is.
pub fn settings_nth(n: usize) -> usize { SETTINGS_ORDER.iter().copied().flatten().nth(n).copied().unwrap_or(0) }
pub fn settings_place(page: usize) -> usize { SETTINGS_ORDER.iter().copied().flatten().position(|&p| p == page).unwrap_or(0) }
/// The least size of the window: all of the list is in it.
pub const SETTINGS_LEAST: (f32, f32) = (600.0, 400.0);
/// How wide the list is in a window `w` wide. In a narrow one it has only the signs.
pub fn settings_rail(w: f32) -> f32 { if w < 760.0 { 56.0 } else { RAIL_W } }
/// A page is laid out as a window of its own that begins this much higher.
const PAGE_UP: f32 = 32.0;
/// Where that window is if Settings is at `r`: all places on the pages count from there.
pub fn settings_page(r: Rect) -> Rect { let x = settings_rail(r.w); Rect::new(r.x + x, r.y - PAGE_UP, r.w - x, r.h + PAGE_UP) }
/// Something at `b` on a page: where it is in the window, which is `w` wide.
pub fn settings_part(w: f32, b: Rect) -> Rect { let p = settings_page(Rect::new(0.0, 0.0, w, 0.0)); Rect::new(b.x + p.x, b.y + p.y, b.w, b.h) }
/// The line of page `i` in the list.
pub fn settings_tab(w: f32, i: usize) -> Rect {
    let (n, group) = (settings_place(i), SETTINGS_ORDER.iter().position(|g| g.contains(&i)).unwrap_or(0));
    Rect::new(10.0, TITLE_H + 8.0 + n as f32 * 34.0 + group as f32 * 10.0, settings_rail(w) - 20.0, 31.0)
}

/// The window with the list of pages, and the name of the one that is open; `draw` draws that.
pub fn settings(cv: &mut Canvas, f: &mut Fonts, page: usize, acc: Color, pal: &Pal, draw: impl FnOnce(&mut Canvas, &mut Fonts)) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let side = settings_rail(w);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, pal.rail, 1.0);
    cv.fill_rrect(side, 0.0, w - side, h, WIN_R, pal.surface2, 1.0);
    cv.fill_rect(side as i32, 0, 20, h as i32, pal.surface2, 1.0);
    cv.beside(side as usize, PAGE_UP as usize, pal.surface2, |cv| draw(cv, f));
    cv.fill_rect(side as i32, 0, 1, h as i32, pal.hairline, 1.0);
    cv.window_edge(pal.dark);

    let (hy, wide) = (TITLE_H * 0.5, side >= RAIL_W);
    icons::app(cv, AppIcon::Settings, 28.0, hy, 25.0);
    cv.title_sign(28.0, hy, 25.0, pal.rail);
    if wide { f.draw(cv, Face::Semibold, T_TITLE, 49.0, hy + 5.5, tr("Settings"), cv.title_ink(pal.ink, pal.ink3), 1.0, 0.0); }
    let name = f.fit(Face::Semibold, T_TITLE, page_name(page), w - side - 130.0, "...");
    f.draw(cv, Face::Semibold, T_TITLE, side + 20.0, hy + 5.5, &name, cv.title_ink(pal.ink, pal.ink3), 1.0, 0.0);
    controls(cv, w - 8.0, hy, pal.dark);

    let chosen = cv.chosen(acc, pal);
    // Where one name would be too long for its place, all are written smaller.
    let size = f.alike(Face::Semibold, T_BODY, (0..SETTINGS_PAGES.len()).map(|i| (page_name(i), side - 58.0)));
    for i in 0..SETTINGS_PAGES.len() {
        let (r, on) = (settings_tab(w, i), i == page);
        if on { cv.fill_rrect(r.x, r.y, r.w, r.h, 10.0, chosen, if pal.dark { 0.20 } else { 0.18 }); }
        let mid = r.y + r.h * 0.5;
        icons::page(cv, i, 28.0, mid, 21.0);
        if wide { f.draw(cv, if on { Face::Semibold } else { Face::Regular }, size, 48.0, mid + 4.5, page_name(i), if on { pal.ink } else { pal.ink2 }, 1.0, 0.0); }
    }
}

// ---------------------------------------------------------------- Settings > Status

pub const STATUS_ROW_H: f32 = 74.0;
pub fn status_row_rect(w: f32, i: usize) -> Rect { Rect::new(16.0, TITLE_H + 78.0 + i as f32 * STATUS_ROW_H, w - 32.0, STATUS_ROW_H - 8.0) }

/// All of it in a sentence.
pub fn status_summary(rows: &[crate::provider::Health]) -> &'static str {
    match rows.iter().map(|r| r.level).max() { None => tr("No status from the system yet."), Some(0) => tr("Everything is working."), Some(1) => tr("Something needs a look."), _ => tr("Something needs attention.") }
}

/// Settings > Status: network, storage, updates and backups, each with a coloured state and, when something
/// needs doing, what to do.
pub fn status(cv: &mut Canvas, f: &mut Fonts, rows: &[crate::provider::Health], acc: Color, pal: &Pal) {
    let w = cv.w as f32;
    let top = TITLE_H + 44.0;
    if rows.is_empty() {
        f.draw(cv, Face::Regular, T_BODY, 24.0, top + 24.0, status_summary(rows), pal.ink3, 1.0, 0.0);
        return;
    }
    f.draw(cv, Face::Semibold, T_SECTION, 24.0, top + 18.0, status_summary(rows), pal.ink, 1.0, 0.0);
    for (i, r) in rows.iter().enumerate() {
        let card = status_row_rect(w, i);
        let y = card.y;
        if y + STATUS_ROW_H > cv.h as f32 { break; }
        cv.card(card.x, y, card.w, card.h, 14.0, pal);
        let c = match r.level { 0 => GREEN, 1 => AMBER, _ => ROSE };
        cv.fill_circle(36.0, y + 22.0, 6.0, c, 1.0);
        f.draw(cv, Face::Semibold, T_BODY, 52.0, y + 27.0, &told(&r.area), pal.ink, 1.0, 0.0);
        let mut state = told(&r.state);
        while f.measure(Face::Regular, T_BODY, &state, 0.0) > w - 190.0 && state.chars().count() > 4 { state.pop(); }
        f.draw(cv, Face::Regular, T_BODY, 150.0, y + 27.0, &state, pal.ink2, 1.0, 0.0);
        if !r.fix.is_empty() {
            let mut fix = told(&r.fix);
            while f.measure(Face::Regular, T_SMALL, &fix, 0.0) > w - 190.0 && fix.chars().count() > 4 { fix.pop(); }
            f.draw(cv, Face::Regular, T_SMALL, 150.0, y + 50.0, &fix, if r.level == 1 { pal.warn } else { pal.bad }, 1.0, 0.0);
        } else {
            f.draw(cv, Face::Regular, T_SMALL, 150.0, y + 50.0, tr("Nothing to do"), pal.ink3, 1.0, 0.0);
        }
    }
    let _ = acc;
}

// ---------------------------------------------------------------- Settings > Backups

/// One snapshot row of `backup list`: its number (1 is the oldest), time, files the person may see, size.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snap { pub n: u32, pub when: String, pub files: String, pub size: String }

#[derive(Default)]
pub struct BackupsState {
    /// `backup` without arguments, styles removed: where the backups go, the schedule, the last run.
    pub status: Vec<String>,
    pub snaps: Vec<Snap>,
    pub sel: usize,
    /// Why there is no list (the key is closed, the disk is away), or the result of the last action.
    pub msg: String,
    pub msg_ok: bool,
    /// Asked for here and going on, and when to look at it again.
    pub work: Option<BackupWork>,
    pub look: u64,
}

#[derive(Clone, PartialEq)]
pub enum BackupWork { Backup, Restore { from: u32, to: String } }

impl BackupsState {
    /// Reads `backup list` output; the header and notes are skipped, newest snapshot first.
    pub fn parse_list(lines: &[String]) -> Vec<Snap> {
        let mut v: Vec<Snap> = lines.iter().filter_map(|l| {
            let t: Vec<&str> = l.split_whitespace().collect();
            let n = t.first()?.parse::<u32>().ok()?;
            if t.len() < 5 || t[3] == "damaged" { return Some(Snap { n, when: t[1..t.len().min(3)].join(" "), files: String::from(tr("damaged")), size: String::new() }); }
            Some(Snap { n, when: alloc::format!("{} {}", t[1], t[2]), files: String::from(t[3]), size: t[4..].join(" ") })
        }).collect();
        v.reverse();
        v
    }
}

pub const SNAP_ROW_H: f32 = 34.0;
/// The two buttons under the status card: Back up now (admin), Restore home folder (from the selected snapshot).
pub fn backup_buttons(w: f32) -> (Rect, Rect) {
    let y = TITLE_H + 44.0 + 128.0;
    let half = (w - 32.0 - 12.0) * 0.5;
    (Rect::new(16.0, y, half, 34.0), Rect::new(16.0 + half + 12.0, y, half, 34.0))
}
pub fn snap_top() -> f32 { TITLE_H + 44.0 + 128.0 + 48.0 }
pub fn snap_row_rect(w: f32, i: usize) -> Rect { Rect::new(16.0, snap_top() + 26.0 + i as f32 * SNAP_ROW_H, w - 32.0, SNAP_ROW_H - 2.0) }
pub fn snap_capacity(h: f32) -> usize { ((h - snap_top() - 26.0 - 40.0) / SNAP_ROW_H).max(1.0) as usize }

// ---------------------------------------------------------------- Settings > Wi-Fi

#[derive(Default)]
pub struct WifiPage {
    /// The network in use and how, or "Not connected".
    pub status: String,
    /// Remembered networks: (name, "WPA2-Personal" | "WPA3-Personal" | "open").
    pub known: Vec<(String, String)>,
    pub sel: usize,
    pub msg: String,
    pub msg_ok: bool,
}

pub const WIFI_ROW_H: f32 = 34.0;
/// Disconnect and Forget.
pub fn wifi_buttons(w: f32) -> (Rect, Rect) {
    let y = TITLE_H + 44.0 + 72.0;
    let half = (w - 32.0 - 12.0) * 0.5;
    (Rect::new(16.0, y, half, 34.0), Rect::new(16.0 + half + 12.0, y, half, 34.0))
}
pub fn wifi_known_top() -> f32 { TITLE_H + 44.0 + 72.0 + 48.0 }
pub fn wifi_row_rect(w: f32, i: usize) -> Rect { Rect::new(16.0, wifi_known_top() + 26.0 + i as f32 * WIFI_ROW_H, w - 32.0, WIFI_ROW_H - 2.0) }
pub fn wifi_capacity(h: f32) -> usize { ((h - wifi_known_top() - 26.0 - 40.0) / WIFI_ROW_H).max(1.0) as usize }

/// Settings > Wi-Fi: the network in use, Disconnect, and the remembered networks (Forget removes the chosen one).
/// Joining is done from the bar's Wi-Fi menu.
pub fn wifi(cv: &mut Canvas, f: &mut Fonts, s: &WifiPage, connected: bool, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let top = TITLE_H + 44.0;
    cv.card(16.0, top, w - 32.0, 60.0, 14.0, pal);
    crate::icons::wifi_expressive(cv, 29.0, top + 20.0, 19.0, if connected { 3.0 } else { 0.0 }, pal.ink, 1.0);
    let t = f.fit(Face::Semibold, T_BODY, &crate::theme::told(&s.status), w - 100.0, "\u{2026}");
    f.draw(cv, Face::Semibold, T_BODY, 60.0, top + 26.0, &t, pal.ink, 1.0, 0.0);
    f.draw(cv, Face::Regular, T_SMALL, 60.0, top + 45.0, tr("Join a network from the signal icon on the bar."), pal.ink3, 1.0, 0.0);
    let (disc, forget) = wifi_buttons(w);
    let can_forget = !s.known.is_empty();
    for (r, label, on) in [(disc, tr("Disconnect"), connected), (forget, tr("Forget selected network"), can_forget)] {
        let ink = cv.choice(r.x, r.y, r.w, r.h, 12.0, on, acc, 0.30, pal.ink3, pal);
        f.draw_in(cv, Face::Semibold, T_BODY, (r.x, r.w), r.y + 22.0, label, ink, 1.0);
    }
    let y = wifi_known_top();
    f.draw(cv, Face::Semibold, T_SECTION, 24.0, y + 16.0, tr("Remembered networks"), pal.ink, 1.0, 0.0);
    if s.known.is_empty() {
        f.draw(cv, Face::Regular, T_BODY, 24.0, y + 48.0, tr("None yet: a network joined once is remembered."), pal.ink3, 1.0, 0.0);
    }
    let cap = wifi_capacity(h);
    let first = s.sel.saturating_sub(cap.saturating_sub(1));
    for (slot, (i, (name, kind))) in s.known.iter().enumerate().skip(first).take(cap).enumerate() {
        let r = wifi_row_rect(w, slot);
        let sel = i == s.sel;
        cv.row(r.x, r.y, r.w, r.h, 10.0, sel, acc, pal);
        f.draw(cv, Face::Semibold, T_BODY, r.x + 14.0, r.y + 21.0, name, pal.ink, 1.0, 0.0);
        f.draw_right(cv, Face::Regular, T_BODY, r.x + r.w - 14.0, r.y + 21.0, said(kind), pal.ink2, 1.0);
    }
    if !s.msg.is_empty() {
        let mut t = told(&s.msg);
        while f.measure(Face::Regular, T_SMALL, &t, 0.0) > w - 48.0 && t.chars().count() > 4 { t.pop(); }
        f.draw(cv, Face::Regular, T_SMALL, 24.0, h - 16.0, &t, if s.msg_ok { pal.good } else { pal.bad }, 1.0, 0.0);
    }
}

/// Settings > Backups: the state of the backups, two actions, and the snapshots to restore from.
pub fn backups(cv: &mut Canvas, f: &mut Fonts, s: &BackupsState, admin: bool, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let top = TITLE_H + 44.0;
    cv.card(16.0, top, w - 32.0, 116.0, 14.0, pal);
    if s.status.is_empty() {
        f.draw(cv, Face::Regular, T_BODY, 32.0, top + 28.0, tr("No answer from the backup service."), pal.ink3, 1.0, 0.0);
    }
    for (i, l) in s.status.iter().take(5).enumerate() {
        let mut t = told(l.trim());
        while f.measure(Face::Regular, T_BODY, &t, 0.0) > w - 64.0 && t.chars().count() > 4 { t.pop(); }
        let face = if i == 0 { Face::Semibold } else { Face::Regular };
        f.draw(cv, face, T_BODY, 32.0, top + 24.0 + i as f32 * 20.0, &t, if i == 0 { pal.ink } else { pal.ink2 }, 1.0, 0.0);
    }
    let (now, restore) = backup_buttons(w);
    let can_restore = !s.snaps.is_empty();
    for (r, label, on) in [(now, tr("Back up now"), admin), (restore, tr("Restore home folder"), can_restore)] {
        let ink = cv.choice(r.x, r.y, r.w, r.h, 12.0, on, acc, 0.30, pal.ink3, pal);
        f.draw_in(cv, Face::Semibold, T_BODY, (r.x, r.w), r.y + 22.0, label, ink, 1.0);
    }
    let y = snap_top();
    f.draw(cv, Face::Semibold, T_SECTION, 24.0, y + 16.0, tr("Snapshots"), pal.ink, 1.0, 0.0);
    if s.snaps.is_empty() {
        f.draw(cv, Face::Regular, T_BODY, 24.0, y + 48.0, if s.msg.is_empty() { tr("No snapshots to show.") } else { "" }, pal.ink3, 1.0, 0.0);
    }
    let cap = snap_capacity(h);
    let first = s.sel.saturating_sub(cap.saturating_sub(1));
    for (slot, (i, sn)) in s.snaps.iter().enumerate().skip(first).take(cap).enumerate() {
        let r = snap_row_rect(w, slot);
        let sel = i == s.sel;
        cv.row(r.x, r.y, r.w, r.h, 10.0, sel, acc, pal);
        f.draw(cv, Face::Semibold, T_BODY, r.x + 14.0, r.y + 21.0, &alloc::format!("#{}", sn.n), if sel { pal.ink2 } else { pal.ink3 }, 1.0, 0.0);
        f.draw(cv, Face::Regular, T_BODY, r.x + 64.0, r.y + 21.0, &sn.when, pal.ink, 1.0, 0.0);
        let right = if sn.size.is_empty() { sn.files.clone() } else { alloc::format!("{}  ·  {}", tf("{} files", &[&sn.files]), sn.size) };
        f.draw_right(cv, Face::Regular, T_BODY, r.x + r.w - 14.0, r.y + 21.0, &right, pal.ink2, 1.0);
    }
    if !s.msg.is_empty() {
        let mut t = told(&s.msg);
        while f.measure(Face::Regular, T_SMALL, &t, 0.0) > w - 48.0 && t.chars().count() > 4 { t.pop(); }
        f.draw(cv, Face::Regular, T_SMALL, 24.0, h - 16.0, &t, if s.msg_ok { pal.good } else { pal.bad }, 1.0, 0.0);
    }
}

// ---------------------------------------------------------------- Settings > Permissions

#[derive(Default)]
pub struct PermsState { pub rows: Vec<PermRow>, pub sel: usize, pub top: usize, pub msg: String }

pub const PERM_ROW_H: f32 = 40.0;

/// (list area, detail area) in window coordinates.
pub fn perm_areas(w: f32, h: f32) -> (Rect, Rect) {
    let y = TITLE_H + 42.0;
    // The list gives way first where there is little room.
    let list = libm::floorf(w * 0.36).clamp(180.0, 236.0);
    (Rect::new(16.0, y, list, h - y - 14.0), Rect::new(28.0 + list, y, w - list - 44.0, h - y - 14.0))
}
pub fn perm_capacity(h: f32) -> usize { (((h - TITLE_H - 42.0 - 14.0) - 8.0) / PERM_ROW_H).max(1.0) as usize }
pub fn perm_row_rect(w: f32, h: f32, slot: usize) -> Rect {
    let (l, _) = perm_areas(w, h);
    Rect::new(l.x + 4.0, l.y + 4.0 + slot as f32 * PERM_ROW_H, l.w - 8.0, PERM_ROW_H - 2.0)
}
/// Toggle for "you" in the detail pane, for the k-th declared permission.
pub fn perm_toggle_rect(w: f32, h: f32, k: usize) -> Rect {
    let (_, d) = perm_areas(w, h);
    Rect::new(d.x + d.w - 16.0 - 42.0, d.y + 150.0 + k as f32 * 44.0 + 8.0, 42.0, 24.0)
}
/// The "everyone" chip (admin), left of the toggle.
pub fn perm_chip_rect(w: f32, h: f32, k: usize) -> Rect {
    let t = perm_toggle_rect(w, h, k);
    Rect::new(t.x - 12.0 - 84.0, t.y, 84.0, 24.0)
}

/// How many permissions of an app the detail pane has room for.
pub fn perm_shown(h: f32) -> usize { let (_, d) = perm_areas(600.0, h); ((d.h - 24.0 - 150.0 - 40.0) / 44.0 + 1.0).max(0.0) as usize }

/// What stands under an app's or a process' name in the list.
pub fn perm_kind(r: &PermRow) -> String {
    match r.group {
        PermGroup::Installed => perm_summary(r),
        PermGroup::BuiltIn => String::from(tr("built in")),
        PermGroup::Process => if r.running > 1 { tf("process x{}", &[&r.running]) } else { String::from(tr("process")) },
    }
}

pub fn perm_summary(r: &PermRow) -> String {
    match r.group {
        PermGroup::Installed => {
            let d = declared(r.declared);
            let on = d.iter().filter(|p| (r.user | r.allow) & p.0 != 0 && r.deny & p.0 == 0).count();
            if d.is_empty() { String::from(tr("no access asked")) } else { tf("{} of {} allowed", &[&on, &d.len()]) }
        }
        _ => String::from(tr("fixed")),
    }
}

pub fn permissions(cv: &mut Canvas, f: &mut Fonts, s: &PermsState, admin: bool, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let (list, det) = perm_areas(w, h);
    cv.card(list.x, list.y, list.w, list.h, 16.0, pal);
    let cap = perm_capacity(h);
    for slot in 0..cap {
        let i = s.top + slot;
        let Some(r) = s.rows.get(i) else { break };
        let rr = perm_row_rect(w, h, slot);
        if i == s.sel { cv.fill_rrect(rr.x, rr.y, rr.w, rr.h, 10.0, acc, 0.20); }
        let (cx, cy) = (rr.x + 20.0, rr.y + rr.h * 0.5);
        match r.group {
            PermGroup::BuiltIn | PermGroup::Installed => perm_sign(r).draw(cv, f, cx, cy, 24.0),
            PermGroup::Process => { cv.fill_circle(cx, cy, 11.0, pal.ink3, 0.28); cv.fill_circle(cx, cy, 3.5, pal.ink2, 0.9); }
        }
        let t = f.fit(Face::Semibold, T_BODY, said(&r.title), rr.w - 62.0, "\u{2026}");
        f.draw(cv, Face::Semibold, T_BODY, rr.x + 40.0, cy - 2.0, &t, pal.ink, 1.0, 0.0);
        let sub = perm_kind(r);
        f.draw(cv, Face::Regular, T_LABEL, rr.x + 40.0, cy + 12.0, &sub, if i == s.sel { pal.ink2 } else { pal.ink3 }, 1.0, 0.0);
        if r.running > 0 && r.group != PermGroup::Process { cv.fill_circle(rr.x + rr.w - 12.0, cy, 4.0, GREEN, 1.0); }
    }
    if s.top > 0 { f.draw_right(cv, Face::Regular, T_LABEL, list.x + list.w - 12.0, list.y + 3.0, tr("more above"), pal.ink3, 1.0); }
    if s.top + cap < s.rows.len() { f.draw_right(cv, Face::Regular, T_LABEL, list.x + list.w - 12.0, list.y + list.h - 4.0, tr("more below"), pal.ink3, 1.0); }

    cv.card(det.x, det.y, det.w, det.h, 16.0, pal);
    let Some(r) = s.rows.get(s.sel) else {
        f.draw(cv, Face::Regular, T_BODY, det.x + 20.0, det.y + 36.0, tr("Nothing to show."), pal.ink3, 1.0, 0.0);
        return;
    };
    let x = det.x + 20.0;
    perm_sign(r).draw(cv, f, x + 20.0, det.y + 38.0, 40.0);
    f.draw(cv, Face::Semibold, T_SECTION, x + 52.0, det.y + 34.0, said(&r.title), pal.ink, 1.0, 0.0);
    let mut line = String::from(said(&r.note));
    if !r.version.is_empty() { line = tf("{}  ·  version {}", &[&line, &r.version]); }
    f.draw(cv, Face::Regular, T_SMALL, x + 52.0, det.y + 52.0, &line, pal.ink3, 1.0, 0.0);
    let run = if r.running > 0 { tf("Running now: {}", &[&r.running]) } else { String::from(tr("Not running")) };
    f.draw(cv, Face::Regular, T_SMALL, x, det.y + 84.0, &run, pal.ink2, 1.0, 0.0);
    cv.fill_rect(det.x as i32 + 16, det.y as i32 + 98, det.w as i32 - 32, 1, pal.hairline, 1.0);
    if r.locked {
        let text = match r.group {
            PermGroup::BuiltIn => tr("Built-in apps ship sealed in /System/Applications. System Integrity keeps even the administrator from changing them, and they use fixed rights set by the system, so there is nothing to switch here."),
            _ => tr("System services and running programs use fixed rights set by the system and the signed program. To stop one, use the Task Manager."),
        };
        let mut y = det.y + 128.0;
        for l in f.wrap(Face::Regular, T_BODY, text, det.w - 40.0) { f.draw(cv, Face::Regular, T_BODY, x, y, &l, pal.ink2, 1.0, 0.0); y += 20.0; }
    } else {
        let d = declared(r.declared);
        if d.is_empty() {
            f.draw(cv, Face::Regular, T_BODY, x, det.y + 128.0, tr("This app asks for no access beyond its own folders."), pal.ink2, 1.0, 0.0);
        } else {
            let c = perm_chip_rect(w, h, 0);
            let t = f.fit(Face::Semibold, T_SMALL, tr("Allow this app to"), c.x + if admin { 0.0 } else { c.w } - 8.0 - x, "\u{2026}");
            f.draw(cv, Face::Semibold, T_SMALL, x, det.y + 122.0, &t, pal.ink2, 1.0, 0.0);
            if admin { f.draw_in(cv, Face::Semibold, T_LABEL, (c.x, c.w), det.y + 122.0, tr("Everyone"), pal.ink3, 1.0); }
            let t = perm_toggle_rect(w, h, 0);
            f.draw_in(cv, Face::Semibold, T_LABEL, (t.x, t.w), det.y + 122.0, tr("You"), pal.ink3, 1.0);
        }
        for (k, p) in d.iter().enumerate() {
            let ty = det.y + 150.0 + k as f32 * 44.0;
            if k >= perm_shown(h) { break; }
            let (blocked, forced) = (r.deny & p.0 != 0, r.allow & p.0 != 0);
            let cr = perm_chip_rect(w, h, k);
            // What an administrator chose for all stands beside the name; one who may change that has a button there.
            let set = if admin || !(blocked || forced) { "" } else if blocked { tr("Blocked by admin") } else { tr("Allowed by admin") };
            let used = f.measure(Face::Semibold, T_SMALL, set, 0.0);
            let title = f.fit(Face::Semibold, T_BODY, tr(p.title()), cr.x + if admin { 0.0 } else { cr.w - used } - 8.0 - x, "\u{2026}");
            f.draw(cv, Face::Semibold, T_BODY, x, ty + 16.0, &title, pal.ink, 1.0, 0.0);
            let about = f.fit(Face::Regular, T_SMALL, tr(p.describe()), cr.x + if admin { 0.0 } else { cr.w } - 8.0 - x, "\u{2026}");
            f.draw(cv, Face::Regular, T_SMALL, x, ty + 33.0, &about, pal.ink3, 1.0, 0.0);
            let on = !blocked && (forced || r.user & p.0 != 0);
            toggle(cv, perm_toggle_rect(w, h, k), on, blocked || forced, acc, pal);
            let (label, c) = if blocked { (tr("Blocked"), ROSE) } else if forced { (tr("Allowed"), GREEN) } else { (tr("Ask"), pal.ink3) };
            if admin {
                let ink = cv.tinted(cr.x, cr.y, cr.w, cr.h, 12.0, c, 0.16, pal);
                cv.stroke_rrect(cr.x, cr.y, cr.w, cr.h, 12.0, 1.0, c, 0.5);
                f.draw_in(cv, Face::Semibold, T_SMALL, (cr.x, cr.w), cr.y + 16.0, label, ink, 1.0);
            } else if !set.is_empty() {
                f.draw_right(cv, Face::Semibold, T_SMALL, cr.x + cr.w, ty + 16.0, set, if blocked { pal.bad } else { pal.good }, 1.0);
            }
        }
    }
    if !s.msg.is_empty() { f.draw(cv, Face::Regular, T_SMALL, x, det.y + det.h - 12.0, &told(&s.msg), pal.ink2, 1.0, 0.0); }
}

// ---------------------------------------------------------------- Software

#[derive(Default)]
pub struct SoftState {
    pub rows: Vec<PkgRow>, pub tab: usize, pub top: usize,
    /// Package open in the detail sheet (by name), or a file being installed.
    pub sel: Option<String>, pub file: Option<(String, PkgRow)>,
    pub system: bool, pub msg: String, pub ok: bool,
    /// The package history (newest first): (when, who, action, what, result), for the History tab.
    pub history: Vec<[String; 5]>,
    /// Typed into the search field: Browse and Installed show the packages whose name, title or summary
    /// contain it (any case).
    pub query: String,
    /// Order of the lists: `SORT_NAME` (A to Z by title) or `SORT_UPDATES` (updates first, then A to Z).
    pub sort: u8,
    /// The row the keyboard is at.
    pub at: usize,
    /// What the sheet says, for the reader: each part and where it is.
    pub about: Vec<(String, Rect)>,
    /// The update server, if one is set, and when to look at it again.
    pub server: Option<UpdateNote>, pub look: u64,
}

pub const SORT_NAME: u8 = 0;
pub const SORT_UPDATES: u8 = 1;
pub const SORT_LABELS: [&str; 2] = ["A to Z", "Updates first"];
/// Longest search text kept.
pub const SOFT_QUERY_MAX: usize = 40;

pub const SOFT_TABS: [&str; 3] = ["Browse", "Installed", "History"];
pub const SOFT_HISTORY: usize = 2;

/// Splits `pkg history` lines ("2026-12-22T05:30:00  alice  install  viewer 1.0.0  ok") for the History tab.
/// The boot selector's update history (`\\aurora\\slots\\history`: "YYYY-MM-DD HH:MM <what happened>", oldest
/// first) as package-history lines ("when  who  action  what  result"), so Software shows system updates with
/// the packages. A trial that did not prove its health, or that the firmware refused, is a failure with its reason.
pub fn system_history_lines(text: &str) -> Vec<String> {
    text.lines().filter_map(|l| {
        let l: String = l.chars().filter(|c| !c.is_control()).collect();
        let (when, what) = (l.get(..16)?, l.get(17..)?.trim());
        if what.is_empty() || when.as_bytes().get(4) != Some(&b'-') { return None; }
        let gen = |s: &str| s.split_whitespace().skip_while(|w| *w != "generation").nth(1).map(String::from);
        let (action, item, result) = if let Some(r) = what.strip_prefix("confirmed ") {
            ("update", format!("system {}", gen(r).map_or(String::from("image"), |g| format!("generation {}", g))), String::from("ok"))
        } else if what.starts_with("trial of ") && what.contains(" returned ") {
            ("trial", format!("system generation {}", gen(what).unwrap_or_default()), format!("failed: {}", what.split(" returned ").nth(1).unwrap_or("")))
        } else if what.starts_with("trial of ") {
            ("trial", format!("system generation {}", gen(what).unwrap_or_default()), String::from("ok"))
        } else if let Some(i) = what.find(" did not prove its health") {
            ("trial", format!("system generation {}", gen(&what[..i]).unwrap_or_default()), format!("failed: did not prove its health{}", &what[i + 25..]))
        } else if let Some(i) = what.find(" refused: ") {
            ("trial", format!("system generation {}", gen(&what[..i]).unwrap_or_default()), format!("failed: not tried, {}", &what[i + 10..]))
        } else if let Some(i) = what.find(" rejected by firmware") {
            ("trial", format!("system generation {}", gen(&what[..i]).unwrap_or_default()), format!("failed: rejected by the firmware {}", what[i + 21..].trim()))
        } else if what.starts_with("recovered ") {
            ("recover", format!("system generation {}", gen(what).unwrap_or_default()), String::from("ok"))
        } else {
            ("system", String::from(what), String::from("ok"))
        };
        Some(format!("{}  boot selector  {}  {}  {}", when, action, item, result))
    }).collect()
}

/// Package and system history together, oldest first (by the time at the start of each line; stable).
pub fn merge_history(mut a: Vec<String>, b: Vec<String>) -> Vec<String> {
    a.extend(b);
    a.sort_by(|x, y| x.get(..16).unwrap_or(x).cmp(y.get(..16).unwrap_or(y)));
    a
}

pub fn parse_history(lines: &[String]) -> Vec<[String; 5]> {
    let mut out: Vec<[String; 5]> = lines.iter().filter_map(|l| {
        let f: Vec<&str> = l.trim().splitn(5, "  ").collect();
        (f.len() == 5 && f[0].len() >= 10 && f[0].as_bytes()[4] == b'-').then(|| [f[0].into(), f[1].into(), f[2].into(), f[3].into(), f[4].into()])
    }).collect();
    out.reverse();
    out
}
pub const SOFT_ROW_H: f32 = 60.0;
pub fn soft_tab(i: usize) -> Rect { Rect::new(16.0 + i as f32 * 106.0, TITLE_H + 4.0, 98.0, 28.0) }
const SOFT_HISTORY_H: f32 = 44.0;
pub fn soft_history_capacity(h: f32) -> usize { ((h - TITLE_H - 44.0 - 24.0) / SOFT_HISTORY_H).max(1.0) as usize }
pub fn soft_history_rect(w: f32, slot: usize) -> Rect { Rect::new(16.0, TITLE_H + 44.0 + slot as f32 * SOFT_HISTORY_H, w - 32.0, SOFT_HISTORY_H - 6.0) }
pub fn soft_row_rect(w: f32, slot: usize) -> Rect { Rect::new(16.0, TITLE_H + 44.0 + slot as f32 * SOFT_ROW_H, w - 32.0, SOFT_ROW_H - 6.0) }
pub fn soft_row_button(w: f32, slot: usize) -> Rect { let r = soft_row_rect(w, slot); Rect::new(r.x + r.w - 104.0, r.y + (r.h - 28.0) * 0.5, 92.0, 28.0) }
pub fn soft_back(_w: f32) -> Rect { Rect::new(16.0, TITLE_H + 6.0, 74.0, 28.0) }
pub fn soft_cancel(w: f32, h: f32) -> Rect { Rect::new(w - 16.0 - 100.0 - 10.0 - 120.0, h - 52.0, 100.0, 36.0) }
pub fn soft_go(w: f32, h: f32) -> Rect { Rect::new(w - 16.0 - 120.0, h - 52.0, 120.0, 36.0) }
pub fn soft_scope_y(h: f32) -> f32 { h - 104.0 }
pub fn soft_scope(i: usize, h: f32) -> Rect { Rect::new(24.0 + i as f32 * 140.0, soft_scope_y(h), 132.0, 28.0) }
pub fn soft_open(h: f32) -> Rect { Rect::new(16.0, h - 52.0, 100.0, 36.0) }
/// "Roll back to <version>" on the sheet of an installed package that keeps an earlier version.
pub fn soft_rollback(h: f32) -> Rect { Rect::new(126.0, h - 52.0, 160.0, 36.0) }
/// The search field and the sort switch, right of the tabs.
pub fn soft_search(w: f32) -> Rect { Rect::new(w - 16.0 - 104.0 - 8.0 - 170.0, TITLE_H + 4.0, 170.0, 28.0) }
pub fn soft_sort(w: f32) -> Rect { Rect::new(w - 16.0 - 104.0, TITLE_H + 4.0, 104.0, 28.0) }
/// "Check now", under the list on the Installed tab when an update server is set.
pub fn soft_check(h: f32) -> Rect { Rect::new(16.0, h - 46.0, 108.0, 32.0) }
/// What is installed without anybody asking, beside it, for administrators; a narrow window has no room for it.
pub fn soft_auto(w: f32, h: f32) -> Option<Rect> { (w >= 560.0).then(|| Rect::new(132.0, h - 46.0, 150.0, 32.0)) }
/// The setting's values and what the button says of them, in the order a press goes through them.
pub const AUTO: [(&str, &str); 3] = [("off", "Automatic: Off"), ("programs", "Automatic: Programs"), ("all", "Automatic: All")];
/// "Update all", under the list on the Installed tab while updates are waiting.
pub fn soft_update_all(w: f32, h: f32) -> Rect { Rect::new(w - 16.0 - 140.0, h - 46.0, 140.0, 32.0) }

impl SoftState {
    pub fn visible(&self) -> Vec<&PkgRow> {
        if self.tab == SOFT_HISTORY { return Vec::new(); }
        let q = self.query.to_lowercase();
        let mut v: Vec<&PkgRow> = self.rows.iter()
            .filter(|r| self.tab == 0 || r.installed.is_some())
            .filter(|r| q.is_empty() || [&r.name, &r.title, &r.summary, crate::theme::said(&r.title)].iter().any(|t| t.to_lowercase().contains(&q)))
            .collect();
        let pending = |r: &PkgRow| !(r.installed.is_some() && r.update);
        v.sort_by(|a, b| {
            let by_name = a.title.to_lowercase().cmp(&b.title.to_lowercase()).then_with(|| a.name.cmp(&b.name));
            if self.sort == SORT_UPDATES { pending(a).cmp(&pending(b)).then(by_name) } else { by_name }
        });
        v
    }
    /// Rows that fit; on the Installed tab what stands under the list needs its place.
    pub fn capacity(&self, h: f32) -> usize {
        let under = if self.tab == 1 && (self.updates() > 0 || self.server.is_some()) { 52.0 } else { 16.0 };
        ((h - TITLE_H - 44.0 - under) / SOFT_ROW_H).max(1.0) as usize
    }
    /// What the line under the list of installed programs says: updates that wait, then the server.
    pub fn under(&self) -> String {
        let n = self.updates();
        let waiting = if n > 0 { tf(if n == 1 { "{} update waiting" } else { "{} updates waiting" }, &[&n]) } else { String::new() };
        match &self.server {
            None => waiting,
            Some(s) if waiting.is_empty() => format!("{}  \u{b7}  {}", s.server, told(&s.state)),
            Some(s) => format!("{}  \u{b7}  {}", waiting, s.state),
        }
    }
    /// Where the server's note has what is installed by itself, in `AUTO`.
    pub fn auto(&self) -> Option<usize> { let n = self.server.as_ref()?; AUTO.iter().position(|a| a.0 == n.auto) }
    /// Installed packages with a newer version in a catalog.
    pub fn updates(&self) -> usize { self.rows.iter().filter(|r| r.installed.is_some() && r.update).count() }
    pub fn detail(&self) -> Option<&PkgRow> {
        if let Some((_, r)) = &self.file { return Some(r); }
        let n = self.sel.as_ref()?;
        self.rows.iter().find(|r| &r.name == n)
    }
}

/// An amount as people read it, for the lists.
fn bytes(n: u64) -> String { if n < 1 << 20 { format!("{} KiB", n.div_ceil(1024)) } else { format!("{}.{} MiB", n >> 20, ((n & 0xF_FFFF) * 10) >> 20) } }

/// What a list says of a package besides its name.
pub fn row_note(r: &PkgRow) -> String {
    let state = match &r.installed {
        None if r.coming => String::from(tr("on its way from the server")),
        None if r.away > 0 => String::from(tr("not installed, on the server")),
        None => String::from(tr("not installed")),
        Some(_) if r.waits => tf("{} starts at the next restart", &[&r.version]),
        Some((v, _)) if r.base && !r.update => tf("version {}", &[&v]),
        Some((v, _)) if r.update => tf("update from {} to {}", &[&v, &r.version]),
        Some((_, everyone)) => String::from(if *everyone { tr("installed for everyone") } else { tr("installed for you") }),
    };
    format!("{}, {}", state, r.summary)
}

/// Why a list is empty.
pub fn none_shown(s: &SoftState) -> String {
    if !s.query.is_empty() { tf("Nothing matches \u{201c}{}\u{201d}.", &[&s.query]) }
    else if s.tab == 0 { String::from(tr("No packages in the catalogs.")) } else { String::from(tr("Nothing installed yet. Open Browse to install an app.")) }
}

/// A line of the history: what was done to what, and whether it was.
pub fn history_line(e: &[String; 5]) -> (String, bool) {
    let ok = e[4] == "ok";
    let done = match e[2].as_str() { "install" => tf("Installed {}", &[&e[3]]), "update" => tf("Updated {}", &[&e[3]]), "rollback" => tf("Rolled back {}", &[&e[3]]), "remove" => tf("Removed {}", &[&e[3]]), "trial" => tf("Tried {}", &[&e[3]]), "recover" => tf("Recovered {}", &[&e[3]]), v => format!("{} {}", v, e[3]) };
        (if ok { done } else { tf("{}: failed", &[&done]) }, ok)
}

pub fn row_action(r: &PkgRow) -> &'static str {
    match &r.installed { None if r.coming => tr("Details"), None => tr("Install"), Some(_) if r.waits => tr("Restart"), Some(_) if r.update => tr("Update"), Some(_) => tr("Details") }
}

pub fn software(cv: &mut Canvas, f: &mut Fonts, s: &SoftState, admin: bool, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, pal.surface2, 1.0);
    cv.window_edge(pal.dark);
    let hy = TITLE_H * 0.5;
    icons::app(cv, AppIcon::Software, 30.0, hy, 25.0);
    cv.title_sign(30.0, hy, 25.0, pal.surface2);
    f.draw(cv, Face::Semibold, T_TITLE, 51.0, hy + 5.5, crate::theme::tr("Software"), cv.title_ink(pal.ink, pal.ink3), 1.0, 0.0);
    let acc = cv.chosen(acc, pal);
    controls(cv, w - 8.0, hy, pal.dark);
    if let Some(d) = s.detail() { sheet(cv, f, s, d, admin, acc, pal); return; }
    let updates = s.updates();
    for (i, name) in SOFT_TABS.iter().enumerate() {
        let (name, r) = (tr(name), soft_tab(i));
        let ink = cv.choice(r.x, r.y, r.w, r.h, 14.0, i == s.tab, acc, 0.38, pal.ink2, pal);
        // Updates waiting: a count on the Installed tab, beside its name.
        let room = if i == 1 && updates > 0 { r.w - 12.0 } else { r.w };
        f.draw_in(cv, if i == s.tab { Face::Semibold } else { Face::Regular }, T_BODY, (r.x, room), r.y + 18.5, name, ink, 1.0);
        if i == 1 && updates > 0 {
            let n = if updates > 9 { String::from("9+") } else { format!("{}", updates) };
            let bw = (f.measure(Face::Semibold, T_SMALL, &n, 0.0) + 10.0).max(18.0);
            let (bx, by) = (r.x + r.w - bw * 0.5 - 2.0, r.y + 2.0);
            let ink = cv.accented(bx - bw * 0.5, by - 7.0, bw, 18.0, 9.0, ROSE, 0.1);
            f.draw_centered(cv, Face::Semibold, T_SMALL, bx, by + 6.0, &n, ink, 1.0);
        }
    }
    if s.tab != SOFT_HISTORY {
        let q = soft_search(w);
        cv.card(q.x, q.y, q.w, q.h, 14.0, pal);
        cv.stroke_rrect(q.x, q.y, q.w, q.h, 14.0, 1.0, if s.query.is_empty() { pal.ink3 } else { acc }, if s.query.is_empty() { 0.25 } else { 0.8 });
        icons::magnifier(cv, q.x + 16.0, q.y + q.h * 0.5, 12.0, pal.ink3, 1.0);
        if s.query.is_empty() { f.draw(cv, Face::Regular, T_SMALL, q.x + 30.0, q.y + 18.5, tr("Search"), pal.ink3, 1.0, 0.0); }
        else {
            let mut t = s.query.clone();
            while f.measure(Face::Regular, T_SMALL, &t, 0.0) > q.w - 44.0 && !t.is_empty() { t.remove(0); }
            f.draw(cv, Face::Regular, T_SMALL, q.x + 30.0, q.y + 18.5, &t, pal.ink, 1.0, 0.0);
            let cx = f.caret_after(cv, Face::Regular, T_SMALL, q.x + 30.0, &t);
            cv.fill_rect(cx as i32, (q.y + 7.0) as i32, 1, 15, acc, 1.0);
        }
        let o = soft_sort(w);
        cv.card(o.x, o.y, o.w, o.h, 14.0, pal);
        f.draw_in(cv, Face::Regular, T_SMALL, (o.x, o.w), o.y + 18.5, tr(SORT_LABELS[(s.sort as usize).min(1)]), pal.ink2, 1.0);
    }
    if s.tab == SOFT_HISTORY {
        // Every install, update, rollback and removal, newest first, with why one failed.
        let cap = soft_history_capacity(h);
        if s.history.is_empty() { f.draw(cv, Face::Regular, T_BODY, 24.0, TITLE_H + 80.0, tr("No installs, updates or removals yet."), pal.ink3, 1.0, 0.0); }
        for (slot, e) in s.history.iter().skip(s.top).take(cap).enumerate() {
            let card = soft_history_rect(w, slot);
            let y = card.y;
            cv.card(card.x, y, card.w, card.h, 10.0, pal);
            let (head, ok) = history_line(e);
            cv.fill_circle(30.0, y + 19.0, 4.0, if ok { GREEN } else { ROSE }, 1.0);
            f.draw(cv, Face::Semibold, T_BODY, 44.0, y + 17.0, &head, pal.ink, 1.0, 0.0);
            f.draw_right(cv, Face::Regular, T_SMALL, w - 28.0, y + 17.0, &format!("{}  ·  {}", e[0], e[1]), pal.ink3, 1.0);
            if !ok {
                let mut why = String::from(e[4].trim_start_matches("failed: "));
                while f.measure(Face::Regular, T_SMALL, &why, 0.0) > w - 80.0 && why.len() > 4 { why.pop(); }
                f.draw(cv, Face::Regular, T_SMALL, 44.0, y + 33.0, &why, pal.bad, 1.0, 0.0);
            }
        }
        if !s.msg.is_empty() { f.draw(cv, Face::Regular, T_SMALL, 24.0, h - 14.0, &told(&s.msg), if s.ok { pal.ink2 } else { pal.bad }, 1.0, 0.0); }
        return;
    }
    let vis = s.visible();
    let cap = s.capacity(h);
    if vis.is_empty() {
        f.draw(cv, Face::Regular, T_BODY, 24.0, TITLE_H + 80.0, &none_shown(s), pal.ink3, 1.0, 0.0);
    }
    for slot in 0..cap {
        let Some(r) = vis.get(s.top + slot) else { break };
        let rr = soft_row_rect(w, slot);
        cv.card(rr.x, rr.y, rr.w, rr.h, 14.0, pal);
        sign_of(r).draw(cv, f, rr.x + 30.0, rr.y + rr.h * 0.5, 36.0);
        f.draw(cv, Face::Semibold, T_TITLE, rr.x + 60.0, rr.y + 24.0, crate::theme::said(&r.title), pal.ink, 1.0, 0.0);
        let mut sm = r.summary.clone();
        while f.measure(Face::Regular, T_SMALL, &sm, 0.0) > rr.w - 60.0 - 130.0 && sm.len() > 4 { sm.pop(); }
        f.draw(cv, Face::Regular, T_SMALL, rr.x + 60.0, rr.y + 42.0, &sm, pal.ink3, 1.0, 0.0);
        let b = soft_row_button(w, slot);
        match (&r.installed, r.update) {
            (None, _) if r.coming => { f.draw_right(cv, Face::Semibold, T_SMALL, b.x + b.w, b.y + 18.0, tr("On its way"), pal.ink2, 1.0); }
            (None, _) => {
                button(cv, f, b, tr("Install"), true, false, acc, pal);
                if r.away > 0 { f.draw_right(cv, Face::Regular, T_SMALL, b.x - 10.0, b.y + 18.0, &bytes(r.away), pal.ink3, 1.0); }
            }
            (Some((v, _)), true) => {
                button(cv, f, b, tr("Update"), true, false, acc, pal);
                // From which version to which.
                f.draw_right(cv, Face::Regular, T_SMALL, b.x - 10.0, b.y + 18.0, &format!("{} \u{2192} {}", v, r.version), pal.ink3, 1.0);
            }
            (Some((v, _)), false) if r.waits => {
                button(cv, f, b, tr("Restart"), true, false, acc, pal);
                f.draw_right(cv, Face::Regular, T_SMALL, b.x - 10.0, b.y + 18.0, &format!("{} \u{2192} {}", v, r.version), pal.ink3, 1.0);
            }
            (Some((v, _)), false) if r.base => { f.draw_right(cv, Face::Semibold, T_SMALL, b.x + b.w, b.y + 18.0, &tf("Version {}", &[&v]), pal.ink2, 1.0); }
            (Some((_, sys)), false) => {
                f.draw_right(cv, Face::Regular, T_SMALL, b.x + b.w, b.y + 10.0, if *sys { tr("Everyone") } else { tr("Only you") }, pal.ink3, 1.0);
                f.draw_right(cv, Face::Semibold, T_SMALL, b.x + b.w, b.y + 26.0, tr("Installed"), pal.good, 1.0);
            }
        }
    }
    if s.tab == 1 && (updates > 0 || s.server.is_some()) {
        let (all, check) = (soft_update_all(w, h), soft_check(h));
        let auto = s.auto().filter(|_| admin).and_then(|k| Some((soft_auto(w, h)?, tr(AUTO[k].1))));
        let left = auto.map_or(check, |a| a.0);
        let (x, end) = (if s.server.is_some() { left.x + left.w + 12.0 } else { 24.0 }, if updates > 0 { all.x - 10.0 } else { w - 20.0 });
        if updates > 0 { button(cv, f, all, &tf("Update all ({})", &[&updates]), true, false, acc, pal); }
        if s.server.is_some() { button(cv, f, check, tr("Check now"), false, false, acc, pal); }
        if let Some((r, says)) = auto { button(cv, f, r, says, false, false, acc, pal); }
        // What an action did is said here too, in place of the server.
        let (mut t, c) = if s.msg.is_empty() { (s.under(), if s.server.as_ref().is_some_and(|n| n.trouble) { pal.bad } else { pal.ink3 }) } else { (told(&s.msg), if s.ok { pal.ink2 } else { pal.bad }) };
        if f.measure(Face::Regular, T_SMALL, &t, 0.0) > end - x {
            while f.measure(Face::Regular, T_SMALL, &t, 0.0) > end - x - 10.0 && t.pop().is_some() {}
            t.push('\u{2026}');
        }
        f.draw(cv, Face::Regular, T_SMALL, x, all.y + 20.0, &t, c, 1.0, 0.0);
    } else if !s.msg.is_empty() { f.draw(cv, Face::Regular, T_SMALL, 24.0, h - 14.0, &told(&s.msg), if s.ok { pal.ink2 } else { pal.bad }, 1.0, 0.0); }
}

const SHEET_TOP: f32 = TITLE_H + 52.0;

/// A line of a package's sheet: its text, where it begins and stands, and how it is drawn (`tone` 0 to 2, fainter; `dot`
/// before a permission).
struct SheetLine { text: String, x: f32, y: f32, face: Face, size: f32, tone: usize, dot: bool }

/// What a package's sheet says, `w` wide: line by line as it is drawn, and as the reader goes through it, each where it is.
fn sheet_text(f: &mut Fonts, d: &PkgRow, w: f32) -> (Vec<SheetLine>, Vec<(String, Rect)>) {
    let (mut lines, mut said) = (Vec::new(), Vec::new());
    let mut line = |text: String, x: f32, y: f32, face: Face, size: f32, tone: usize, dot: bool| lines.push(SheetLine { text, x, y, face, size, tone, dot });
    let place = |y: f32, h: f32| Rect::new(20.0, y, w - 40.0, h);
    let y0 = SHEET_TOP;
    line(String::from(crate::theme::said(&d.title)), 94.0, y0 + 24.0, Face::Semibold, 20.0, 0, false);
    let kind = if d.base { tr("System") } else if d.tool { tr("Command-line tool") } else { tr("App") };
    line(tf("{}  ·  version {}", &[&kind, &d.version]), 94.0, y0 + 44.0, Face::Regular, T_BODY, 2, false);
    said.push((format!("{}, {}, {}", crate::theme::said(&d.title), kind, tf("version {}", &[&d.version])), Rect::new(90.0, y0 + 4.0, w - 110.0, 48.0)));
    let mut y = y0 + 80.0;
    let from = y - 16.0;
    for l in f.wrap(Face::Regular, T_BODY, &d.summary, w - 48.0) { line(l, 24.0, y, Face::Regular, T_BODY, 1, false); y += 20.0; }
    if !d.summary.is_empty() { said.push((d.summary.clone(), place(from, y - from - 2.0))); }
    y += 10.0;
    if d.base {
        let more = [
            (d.update || d.waits).then(|| String::from(tr("A new version of the system starts when the computer does, on trial first. If it does not run well, the computer goes back to the version it has now, by itself. Your files and programs stay as they are."))),
            (d.update || d.waits).then(|| tf("Signed with the AuroraOS system key. From {}", &[&d.source])),
        ];
        for (k, t) in more.into_iter().flatten().enumerate() {
            let from = y - 16.0;
            for l in f.wrap(Face::Regular, T_BODY, &t, w - 48.0) { line(l, 24.0, y, Face::Regular, T_BODY, 1 + k, false); y += 20.0; }
            said.push((t, place(from, y - from - 2.0)));
            y += 10.0;
        }
        return (lines, said);
    }
    let asks = tr("This software asks for access to");
    line(String::from(asks), 24.0, y, Face::Semibold, T_BODY, 0, false);
    y += 8.0;
    let ps = declared(d.perms);
    if ps.is_empty() {
        y += 20.0;
        let nothing = String::from(tr("Nothing beyond its own folders."));
        said.push((tf("{}: nothing beyond its own folders", &[&asks]), place(y - 42.0, 48.0)));
        line(nothing, 24.0, y, Face::Regular, T_BODY, 1, false);
    }
    for (k, p) in ps.iter().enumerate() {
        y += 20.0;
        let text = format!("{}: {}", tr(p.title()), tr(p.describe()));
        said.push((if k == 0 { format!("{} {}", asks, text) } else { text.clone() }, place(y - 15.0, 20.0)));
        line(text, 42.0, y, Face::Regular, T_BODY, 1, true);
    }
    y += 12.0;
    // (Each in as many lines as it needs; it says how much further down the next one begins.)
    let mut small = |text: String, y: f32, size: f32, tone: usize| -> f32 {
        let v = f.wrap(Face::Regular, size, &text, w - 48.0);
        let more = v.len().saturating_sub(1) as f32 * 18.0;
        said.push((text, place(y - 14.0, 20.0 + more)));
        for (i, t) in v.into_iter().enumerate() { line(t, 24.0, y + i as f32 * 18.0, Face::Regular, size, tone, false); }
        more
    };
    y += 28.0 + small(String::from(tr("You are asked again when it first needs each one, and you can change this in Settings, Permissions.")), y + 8.0, T_SMALL, 2);
    if !d.requires.is_empty() { y += 24.0 + small(tf("Also installs what it needs: {}", &[&(d.requires.join(", "))]), y + 8.0, T_BODY, 1); }
    if d.away > 0 { y += 24.0 + small(tf("{} are fetched from the server first; it is installed when it is here.", &[&bytes(d.away)]), y + 8.0, T_BODY, 1); }
    small(if d.away > 0 { tf("AuroraOS lists it; its own signature is checked when it is here. From {}", &[&d.source]) } else if d.signer.is_empty() || d.signer == "AuroraOS" { tf("Signed with the AuroraOS build key. From {}", &[&d.source]) } else { tf("Signed by {}, certified by AuroraOS. From {}", &[&d.signer, &d.source]) }, y + 8.0, T_SMALL, 2);
    (lines, said)
}

/// What the reader says of the sheet (`SoftState::about`).
pub fn sheet_about(f: &mut Fonts, d: &PkgRow, w: f32) -> Vec<(String, Rect)> { sheet_text(f, d, w).1 }

/// What the sheet's main button does; empty: it has none.
pub fn sheet_action(d: &PkgRow) -> &'static str { match (&d.installed, d.update) { _ if d.waits => tr("Restart"), (_, false) if d.base => "", (None, _) if d.coming => tr("On its way"), (None, _) => tr("Install"), (Some(_), true) => tr("Update"), (Some(_), false) => tr("Remove") } }

/// The icon an app brings, or that of its kind.
fn sign_of(r: &PkgRow) -> Sign { if r.base || r.tool { Sign::of(&r.icon, if r.base { AppIcon::System } else { AppIcon::Terminal }) } else { Sign::of_app(&r.icon, &r.name, &r.title) } }
fn perm_sign(r: &PermRow) -> Sign {
    match r.group {
        PermGroup::BuiltIn => Sign::of(&r.icon, AppIcon::builtin(&r.name).unwrap_or(AppIcon::Program)),
        PermGroup::Installed => Sign::of_app(&r.icon, &r.name, &r.title),
        PermGroup::Process => Sign::of(&r.icon, AppIcon::Program),
    }
}

/// Whether the sheet has "Open", and what the button that goes back to `previous` says.
pub fn opens(d: &PkgRow) -> bool { d.installed.is_some() && !d.tool && !d.base }
pub fn back_to(d: &PkgRow) -> String { tf(if d.base { "Keep {}" } else { "Roll back to {}" }, &[&d.previous]) }

fn sheet(cv: &mut Canvas, f: &mut Fonts, s: &SoftState, d: &PkgRow, admin: bool, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let b = soft_back(w);
    button(cv, f, b, tr("Back"), false, false, acc, pal);
    let y0 = SHEET_TOP;
    sign_of(d).draw(cv, f, 52.0, y0 + 28.0, 56.0);
    for l in sheet_text(f, d, w).0 {
        if l.dot { cv.fill_circle(l.x - 12.0, l.y - 4.5, 2.6, acc, 1.0); }
        f.draw(cv, l.face, l.size, l.x, l.y, &l.text, [pal.ink, pal.ink2, pal.ink3][l.tone], 1.0, 0.0);
    }
    let y = soft_scope_y(h);
    if d.base {
        f.draw(cv, Face::Regular, T_BODY, 24.0, y + 14.0, &d.installed.as_ref().map_or(String::new(), |(v, _)| tf("This computer runs version {}", &[&v])), pal.ink2, 1.0, 0.0);
    } else if d.installed.is_none() || d.update {
        if d.tool { f.draw(cv, Face::Regular, T_BODY, 24.0, y + 14.0, tr("Tools install for everyone (administrator only)."), pal.ink2, 1.0, 0.0); }
        else if admin {
            for (i, label) in [tr("Only for me"), tr("For everyone")].iter().enumerate() {
                let r = soft_scope(i, h);
                let on = (i == 1) == s.system;
                let ink = cv.choice(r.x, r.y, r.w, r.h, 14.0, on, acc, 0.38, pal.ink2, pal);
                f.draw_in(cv, Face::Semibold, T_BODY, (r.x, r.w), r.y + 18.5, label, ink, 1.0);
            }
        } else { f.draw(cv, Face::Regular, T_BODY, 24.0, y + 14.0, tr("Installs for you only, in ~/Applications."), pal.ink2, 1.0, 0.0); }
    } else if let Some((v, sys)) = &d.installed {
        f.draw(cv, Face::Regular, T_BODY, 24.0, y + 14.0, &tf(if *sys { "Installed: version {} for everyone" } else { "Installed: version {} for you" }, &[&v]), pal.ink2, 1.0, 0.0);
    }
    if opens(d) { button(cv, f, soft_open(h), tr("Open"), false, false, acc, pal); }
    if d.installed.is_some() && !d.previous.is_empty() { button(cv, f, soft_rollback(h), &back_to(d), false, false, acc, pal); }
    button(cv, f, soft_cancel(w, h), tr("Cancel"), false, false, acc, pal);
    let go = sheet_action(d);
    if !go.is_empty() { button(cv, f, soft_go(w, h), go, d.update || d.waits || d.installed.is_none(), false, acc, pal); }
    if !s.msg.is_empty() { f.draw(cv, Face::Regular, T_SMALL, 24.0, h - 60.0, &told(&s.msg), if s.ok { pal.ink2 } else { pal.bad }, 1.0, 0.0); }
}

// ---------------------------------------------------------------- Permission prompt

pub struct PromptLayout { pub card: Rect, pub deny: Rect, pub once: Rect, pub always: Rect }

/// How much larger a question of `cw` x `ch` is for letters `s` times as large, on a screen of `w` x `h`.
fn grown(s: f32, (cw, ch): (f32, f32), w: f32, h: f32) -> f32 { (1.0 + (s - 1.0) * 0.6).min((w - 16.0) / cw).min((h - 60.0) / ch).max(1.0) }

/// `s`: how large letters are (`Fonts::scale`); the question and its buttons grow with them.
pub fn prompt_layout(w: f32, h: f32, s: f32) -> PromptLayout {
    let k = grown(s, (500.0, 262.0), w, h);
    let (cw, ch) = ((500.0 * k) as i32 as f32, (262.0 * k) as i32 as f32);
    let card = Rect::new(((w - cw) * 0.5) as i32 as f32, ((h - ch) * 0.42) as i32 as f32, cw, ch);
    let y = card.y + ch - 58.0;
    PromptLayout { card, deny: Rect::new(card.x + 20.0, y, 144.0 * k - 12.0, 38.0), once: Rect::new(card.x + 20.0 + 144.0 * k, y, 162.0 * k - 12.0, 38.0),
        always: Rect::new(card.x + 20.0 + 306.0 * k, y, cw - 40.0 - 306.0 * k, 38.0) }
}

pub const PROMPT_BUTTONS: [&str; 3] = ["Don't allow", "Allow this time", "Always allow"];

pub fn permission_prompt(cv: &mut Canvas, f: &mut Fonts, sign: &Sign, req: &PromptReq, focus: usize, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rect(0, 0, w as i32, h as i32, BLACK, 0.42);
    let l = prompt_layout(w, h, f.scale);
    let c = l.card;
    cv.shadow(c.x, c.y, c.w, c.h, 18.0, 40.0, BLACK, 0.5);
    cv.fill_rrect(c.x, c.y, c.w, c.h, 18.0, pal.surface, 1.0);
    cv.stroke_rrect(c.x, c.y, c.w, c.h, 18.0, 1.0, pal.ink3, 0.45);
    sign.draw(cv, f, c.x + 52.0, c.y + 56.0, 56.0);
    let head = tf("Allow {} to {}?", &[&crate::theme::said(&req.app), &said(&req.what)]);
    // The request names what exactly is asked (a file, a call, the program asking), and all of that is on show, whatever
    // letters a program chose for it: they get smaller before a line would be left out. The explanation below gives way
    // to it, so nothing runs into the buttons.
    let (bottom, k) = (l.deny.y - 10.0, c.h / 262.0);
    let title = |f: &mut Fonts| f.wrap(Face::Semibold, 18.0, &head, c.w - 128.0);
    let step = |f: &Fonts| 24.0 * k * f.scale.min(1.0);
    let mut y = f.largest(|f| c.y + 44.0 + (title(f).len() - 1) as f32 * step(f) <= bottom, |f| {
        let mut y = c.y + 44.0;
        for ln in title(f) { f.draw(cv, Face::Semibold, 18.0, c.x + 96.0, y, &ln, pal.ink, 1.0, 0.0); y += step(f); }
        y
    }).max(c.y + 92.0 * k);
    let name = tr(Perms(req.perm).title());
    let body = tf("{} is an installed app asking for this permission ({}). Always allow remembers your choice for your account; you can change it later in Settings, Permissions.", &[&crate::theme::said(&req.app), &name]);
    for ln in f.wrap(Face::Regular, T_BODY, &body, c.w - 128.0) { if y > bottom { break; } f.draw(cv, Face::Regular, T_BODY, c.x + 96.0, y, &ln, pal.ink2, 1.0, 0.0); y += 19.0 * k; }
    button(cv, f, l.deny, tr(PROMPT_BUTTONS[0]), false, focus == 0, acc, pal);
    button(cv, f, l.once, tr(PROMPT_BUTTONS[1]), false, focus == 1, acc, pal);
    button(cv, f, l.always, tr(PROMPT_BUTTONS[2]), true, focus == 2, acc, pal);
    let _ = pill;
}

// ---------------------------------------------------------------- Admin rights prompt

/// A program's request for admin rights on screen: the request, the secret typed so far and the last error.
/// The PIN is wiped from memory when it is answered or the dialog goes (as on the lock screen).
pub struct ElevState { pub req: ElevateReq, pub pin: zeroize::Zeroizing<String>, pub msg: String }

pub struct ElevLayout { pub card: Rect, pub field: Rect, pub cancel: Rect, pub allow: Rect }

/// `s`: as for [`prompt_layout`].
pub fn elevation_layout(w: f32, h: f32, s: f32) -> ElevLayout {
    let k = grown(s, (520.0, 318.0), w, h);
    let (cw, ch) = ((520.0 * k) as i32 as f32, (318.0 * k) as i32 as f32);
    let card = Rect::new(((w - cw) * 0.5) as i32 as f32, ((h - ch) * 0.42) as i32 as f32, cw, ch);
    let y = card.y + ch - 58.0;
    ElevLayout { card, field: Rect::new(card.x + 96.0, y - 72.0, cw - 116.0, 38.0),
        cancel: Rect::new(card.x + cw - 20.0 - 280.0 * k, y, 144.0 * k - 12.0, 38.0), allow: Rect::new(card.x + cw - 20.0 - 136.0 * k, y, 136.0 * k, 38.0) }
}

pub fn elevation_prompt(cv: &mut Canvas, f: &mut Fonts, sign: &Sign, e: &ElevState, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rect(0, 0, w as i32, h as i32, BLACK, 0.5);
    let l = elevation_layout(w, h, f.scale);
    let (c, k) = (l.card, l.card.h / 318.0);
    cv.shadow(c.x, c.y, c.w, c.h, 18.0, 40.0, BLACK, 0.5);
    cv.fill_rrect(c.x, c.y, c.w, c.h, 18.0, pal.surface, 1.0);
    cv.stroke_rrect(c.x, c.y, c.w, c.h, 18.0, 1.0, ROSE, 0.7);
    sign.draw(cv, f, c.x + 52.0, c.y + 56.0, 56.0);
    let head = tf("Allow {} to use admin rights?", &[&e.req.program]);
    let title = |f: &mut Fonts| f.wrap(Face::Semibold, 18.0, &head, c.w - 128.0);
    // The program's own words come last, within quotation marks they cannot close: they neither push the system's
    // off the card nor pass for them.
    let why = if e.req.reason.is_empty() { String::from(tr("It gave no reason.")) } else { tf("It says: \"{}\"", &[&(e.req.reason.replace(['"', '\u{201c}', '\u{201d}'], "'"))]) };
    let ours = tf("Process {} run by {}. It keeps the rights until it gives them up or ends. Enter the admin's PIN or password to allow it.", &[&e.req.pid, &e.req.user]);
    let body = |f: &mut Fonts, t: &str| f.wrap(Face::Regular, T_BODY, t, c.w - 128.0);
    let begins = |lines: usize| (c.y + 44.0 + lines as f32 * 24.0 * k).max(c.y + 84.0 * k);
    // (With room for one line of theirs at least.)
    f.largest(|f| begins(title(f).len()) + body(f, &ours).len() as f32 * 19.0 * k <= l.field.y - 8.0, |f| {
        let head = title(f);
        for (i, ln) in head.iter().enumerate() { f.draw(cv, Face::Semibold, 18.0, c.x + 96.0, c.y + 44.0 + i as f32 * 24.0 * k, ln, pal.ink, 1.0, 0.0); }
        let mut y = begins(head.len());
        for ln in body(f, &format!("{}\n{}", ours, why)) { if y > l.field.y - 8.0 { break; } f.draw(cv, Face::Regular, T_BODY, c.x + 96.0, y, &ln, pal.ink2, 1.0, 0.0); y += 19.0 * k; }
    });
    let r = l.field;
    cv.card(r.x, r.y, r.w, r.h, 10.0, pal);
    cv.stroke_rrect(r.x, r.y, r.w, r.h, 10.0, 1.5, acc, 0.9);
    let dots: String = e.pin.chars().take(32).map(|_| '\u{2022}').collect();
    let shown = if dots.is_empty() { String::from(tr("Admin PIN or password")) } else { dots };
    f.draw(cv, Face::Regular, T_BODY, r.x + 14.0, r.y + 25.0, &shown, if e.pin.is_empty() { pal.ink3 } else { pal.ink }, 1.0, 0.0);
    if !e.msg.is_empty() { f.draw(cv, Face::Regular, T_SMALL, r.x, r.y + r.h + 18.0, &told(&e.msg), pal.bad, 1.0, 0.0); }
    button(cv, f, l.cancel, tr("Don't allow"), false, false, acc, pal);
    button(cv, f, l.allow, tr("Allow"), true, true, acc, pal);
}

// ---------------------------------------------------------------- Settings > Appearance

/// The desktop's look: wallpaper, accent (None follows the wallpaper) and cached thumbnails.
#[derive(Default)]
pub struct LookState { pub wall: usize, pub accent: Option<usize>, pub thumbs: Vec<Canvas>, /// The row the keyboard is on (0 mode, 1 size, 2 wallpaper, 3 accent, 4 the windows of last time).
    pub sel: usize,
    /// The person's windows open again at their next sign-in (`desktop::again`).
    pub again: bool,
    /// How large everything is, if the person chose that (what suits the screen otherwise).
    pub scale: Option<Scale>,
    /// The picture the person chose last, and how it looks once it was read.
    pub own: String, pub own_thumb: Option<Canvas> }

pub const THUMB_W: f32 = 170.0;
pub const THUMB_H: f32 = 95.0;
fn look_top() -> f32 { TITLE_H + 44.0 }
pub fn mode_rect(i: usize) -> Rect { Rect::new(16.0 + i as f32 * 136.0, look_top() + 22.0, 128.0, 34.0) }
/// How large everything is: a smaller one on the left, a larger one on the right.
pub fn scale_rect(w: f32) -> Rect { let x = 16.0 + 2.0 * 136.0 + 24.0; Rect::new(x, look_top() + 22.0, (w - x - 16.0).clamp(0.0, 250.0), 34.0) }
/// Smaller in a window that has no room for all of them (`w`: how wide it is).
pub fn wall_rect(w: f32, i: usize) -> Rect {
    let k = (((w - 32.0 + 14.0) / (WALLPAPERS.len() + 1) as f32 - 14.0) / THUMB_W).clamp(0.2, 1.0);
    Rect::new(16.0 + i as f32 * (THUMB_W * k + 14.0), look_top() + 96.0, THUMB_W * k, THUMB_H * k)
}
/// Index 0 is Auto (from the wallpaper); 1..=8 are the Prism swatches.
pub fn swatch_rect(i: usize) -> Rect { Rect::new(16.0 + i as f32 * 44.0, look_top() + 264.0, 34.0, 34.0) }

/// Whether windows open again.
pub fn again_rect(w: f32) -> Rect { Rect::new(16.0, look_top() + 404.0, w - 32.0, 46.0) }

fn section(cv: &mut Canvas, f: &mut Fonts, y: f32, label: &str, pal: &Pal) {
    f.draw(cv, Face::Semibold, T_LABEL, 18.0, y, label, pal.ink3, 1.0, 1.2);
}

pub fn appearance(cv: &mut Canvas, f: &mut Fonts, look: &LookState, dark: bool, acc: Color, pal: &Pal) {
    let t = look_top();
    section(cv, f, t + 12.0, tr("MODE"), pal);
    for (i, name) in [tr("Light"), tr("Dark")].iter().enumerate() {
        let r = mode_rect(i);
        let on = dark == (i == 1);
        let ink = cv.choice(r.x, r.y, r.w, r.h, 17.0, on, acc, 0.38, pal.ink2, pal);
        f.draw_in(cv, if on { Face::Semibold } else { Face::Regular }, T_BODY, (r.x, r.w), r.y + 22.0, name, ink, 1.0);
    }
    let r = scale_rect(cv.w as f32);
    if r.w > 120.0 {
        f.draw(cv, Face::Semibold, T_LABEL, r.x + 2.0, t + 12.0, tr("SIZE"), pal.ink3, 1.0, 1.2);
        cv.card(r.x, r.y, r.w, r.h, 17.0, pal);
        for (x, more) in [(r.x + 17.0, false), (r.x + r.w - 17.0, true)] {
            if cv.strong { cv.stroke_circle(x, r.y + 17.0, 11.5, 1.0, WHITE, 1.0); } else { cv.fill_circle(x, r.y + 17.0, 12.0, pal.hairline, 1.0); }
            cv.fill_rrect(x - 5.0, r.y + 16.0, 10.0, 2.0, 1.0, pal.ink2, 1.0);
            if more { cv.fill_rrect(x - 1.0, r.y + 12.0, 2.0, 10.0, 1.0, pal.ink2, 1.0); }
        }
        f.draw_in(cv, Face::Semibold, T_BODY, (r.x, r.w), r.y + 22.0, &scale_name(look, cv.scale()), pal.ink, 1.0);
    }
    section(cv, f, t + 84.0, tr("WALLPAPER"), pal);
    for (i, name) in WALLPAPERS.iter().copied().chain([tr("Your picture")]).enumerate() {
        let r = wall_rect(cv.w as f32, i);
        let own = i == crate::theme::OWN_WALL;
        if own && look.own_thumb.is_none() {
            cv.card(r.x, r.y, r.w, r.h, 14.0, pal);
            f.draw_in(cv, Face::Regular, T_BODY, (r.x, r.w), r.y + r.h * 0.5 + 5.0, if look.own.is_empty() { tr("Choose\u{2026}") } else { tr("Show again") }, pal.ink2, 1.0);
        }
        if let Some(th) = if own { look.own_thumb.as_ref() } else { look.thumbs.get(i) } {
            cv.shadow(r.x, r.y + 2.0, r.w, r.h, 14.0, 8.0, 0x101426, 0.18);
            cv.upright(r.x, r.w, |cv, left| cv.shape((left, r.y, left + r.w, r.y + r.h), |px, py| crate::canvas::sd_rrect(px, py, left, r.y, r.w, r.h, 14.0),
                |px, py| { let (x, y) = (((px - left) * th.pw as f32 / r.w) as usize, ((py - r.y) * th.ph as f32 / r.h) as usize); th.px[y.min(th.ph - 1) * th.pw + x.min(th.pw - 1)] }, 1.0));
        }
        if look.wall == i { cv.stroke_rrect(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0, 17.0, 3.0, acc, 1.0); }
        f.draw(cv, if look.wall == i { Face::Semibold } else { Face::Regular }, T_BODY, r.x + 4.0, r.y + r.h + 22.0, name, if look.wall == i { pal.ink } else { pal.ink2 }, 1.0, 0.0);
    }
    section(cv, f, t + 252.0, tr("ACCENT"), pal);
    for i in 0..=PRISM.len() {
        let r = swatch_rect(i);
        let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
        if i == 0 {
            // Auto: the whole Prism in one disc.
            cv.shape((cx - 15.0, cy - 15.0, cx + 15.0, cy + 15.0),
                |px, py| libm::sqrtf((px - cx) * (px - cx) + (py - cy) * (py - cy)) - 15.0,
                |px, py| sector_color(px - cx, py - cy), 1.0);
            cv.fill_circle(cx, cy, 6.5, pal.card, 1.0);
        } else {
            cv.fill_circle_grad(cx, cy, 15.0, mix(PRISM[i - 1].1, WHITE, 0.30), PRISM[i - 1].1, 1.0);
        }
        let sel = if look.accent.map(|a| a + 1) == Some(i) || (look.accent.is_none() && i == 0) { true } else { false };
        if sel { cv.stroke_circle(cx, cy, 19.0, 2.5, pal.ink, 1.0); }
    }
    // The keyboard's row: a ring round its current choice.
    let ring = match look.sel { 0 => mode_rect(if dark { 1 } else { 0 }), 1 => scale_rect(cv.w as f32), 2 => wall_rect(cv.w as f32, look.wall), 3 => swatch_rect(look.accent.map_or(0, |a| a + 1)), _ => again_rect(cv.w as f32) };
    let gap = if look.sel < 4 { 6.0 } else { 2.0 };
    cv.stroke_rrect(ring.x - gap, ring.y - gap, ring.w + 2.0 * gap, ring.h + 2.0 * gap, 14.0 + gap, 2.0, pal.ink, 0.9);
    let name = match look.accent { Some(a) => PRISM[a].0, None => tr("Auto (from wallpaper)") };
    let x = 16.0 + 9.0 * 44.0 + 6.0;
    let name = f.fit(Face::Regular, T_BODY, name, cv.w as f32 - x - 12.0, "\u{2026}");
    f.draw(cv, Face::Regular, T_BODY, x, swatch_rect(0).y + 22.0, &name, pal.ink2, 1.0, 0.0);

    // Live preview in the chosen accent.
    let y = t + 322.0;
    cv.card(16.0, y, cv.w as f32 - 32.0, 70.0, 16.0, pal);
    let ink = cv.accented(32.0, y + 18.0, 108.0, 34.0, 11.0, acc, 0.38);
    f.draw_centered(cv, Face::Semibold, T_BODY, 86.0, y + 40.0, tr("Preview"), ink, 1.0);
    toggle(cv, Rect::new(158.0, y + 23.0, 46.0, 24.0), true, false, acc, pal);
    pill(cv, f, 224.0, y + 25.0, tr("Selected"), acc, pal);
    if cv.strong { cv.stroke_rrect(316.0, y + 31.0, cv.w as f32 - 316.0 - 40.0, 8.0, 4.0, 1.0, WHITE, 1.0); } else { cv.fill_rrect(316.0, y + 31.0, cv.w as f32 - 316.0 - 40.0, 8.0, 4.0, pal.hairline, 1.0); }
    cv.fill_rrect(316.0, y + 31.0, (cv.w as f32 - 316.0 - 40.0) * 0.62, 8.0, 4.0, acc, 1.0);

    let r = again_rect(cv.w as f32);
    cv.card(r.x, r.y, r.w, r.h, 14.0, pal);
    f.draw(cv, Face::Regular, T_BODY, r.x + 16.0, r.y + 28.0, tr(AGAIN), pal.ink, 1.0, 0.0);
    toggle(cv, Rect::new(r.x + r.w - 62.0, r.y + 11.0, 46.0, 24.0), look.again, false, acc, pal);
}
pub const SIZE: &str = "Size of text and windows";
/// The size that is chosen, and what comes of it on this screen.
pub fn scale_name(look: &LookState, now: Scale) -> String { if look.scale.is_some() { format!("{}%", now.percent()) } else { format!("{} ({}%)", tr("Auto"), now.percent()) } }
pub const AGAIN: &str = "Open my windows again when I sign in";

fn sector_color(dx: f32, dy: f32) -> Color {
    let ang = { let v = libm::atan2f(dy, dx) / (2.0 * core::f32::consts::PI) + 0.5; v - libm::floorf(v) };
    PRISM[((ang * 8.0) as usize) % 8].1
}

// ---------------------------------------------------------------- Accessibility

/// One row of Settings > Accessibility: label, value, and whether it is an on/off switch (Some(on)).
pub type AccessRow = (String, String, Option<bool>);
pub const ACCESS_ROW_H: f32 = 46.0;
pub fn access_row_rect(w: f32, i: usize) -> Rect { Rect::new(16.0, TITLE_H + 44.0 + i as f32 * (ACCESS_ROW_H + 6.0), w - 32.0, ACCESS_ROW_H) }

pub fn accessibility(cv: &mut Canvas, f: &mut Fonts, rows: &[AccessRow], sel: usize, acc: Color, pal: &Pal) {
    let w = cv.w as f32;
    for (i, (label, value, sw)) in rows.iter().enumerate() {
        let r = access_row_rect(w, i);
        if r.y + r.h > cv.h as f32 - 40.0 { break; }
        cv.card(r.x, r.y, r.w, r.h, 14.0, pal);
        if i == sel { cv.stroke_rrect(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0, 16.0, 2.5, acc, 1.0); }
        f.draw(cv, if i == sel { Face::Semibold } else { Face::Regular }, T_BODY, r.x + 16.0, r.y + 28.0, label, pal.ink, 1.0, 0.0);
        match sw {
            Some(on) => toggle(cv, Rect::new(r.x + r.w - 62.0, r.y + 11.0, 46.0, 24.0), *on, false, acc, pal),
            None => { f.draw_right(cv, Face::Semibold, T_BODY, r.x + r.w - 40.0, r.y + 28.0, value, pal.ink2, 1.0);
                      f.draw_right(cv, Face::Regular, T_BODY, r.x + r.w - 16.0, r.y + 28.0, "\u{2192}", pal.ink3, 1.0); }
        }
    }
    if crate::theme::locale().tag.starts_with("en") {
        let how = f.fit(Face::Regular, T_SMALL, tr("Up and Down choose a row; Left, Right, Space or Enter change it; Tab moves between pages."), cv.w as f32 - 32.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, 16.0, cv.h as f32 - 18.0, &how, pal.ink3, 1.0, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_lists_search_sort_and_count_updates() {
        let row = |name: &str, title: &str, summary: &str, installed: bool, update: bool| PkgRow {
            name: name.into(), title: title.into(), summary: summary.into(), version: "1.1".into(), tool: false, perms: 0, requires: alloc::vec![],
            installed: installed.then(|| (String::from("1.0"), false)), update, ..PkgRow::default() };
        let mut s = SoftState::default();
        s.rows = alloc::vec![row("viewer", "Viewer", "Shows pictures", true, false), row("appdemo", "App Demo", "A sample app", false, false),
            row("notes2", "Notebook", "Writes notes", true, true), row("zip", "Zipper", "Packs files into a picture archive", true, true)];
        let names = |s: &SoftState| s.visible().iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(",");
        // A to Z by title; Installed leaves out what is not installed.
        assert_eq!(names(&s), "appdemo,notes2,viewer,zip");
        s.tab = 1;
        assert_eq!(names(&s), "notes2,viewer,zip");
        assert_eq!(s.updates(), 2);
        // What stands under the list, and the place it takes.
        let bare = SoftState { tab: 1, ..SoftState::default() };
        assert_eq!((s.under().as_str(), bare.under().as_str()), ("2 updates waiting", ""));
        assert!(s.capacity(500.0) < bare.capacity(500.0));
        s.server = Some(UpdateNote { server: "here".into(), state: "asked 5 min ago".into(), auto: "programs".into(), ..Default::default() });
        assert_eq!((s.auto(), bare.auto()), (Some(1), None));
        assert!(soft_auto(640.0, 520.0).is_some_and(|r| r.x > soft_check(520.0).x + soft_check(520.0).w && r.x + r.w < soft_update_all(640.0, 520.0).x) && soft_auto(500.0, 520.0).is_none());
        assert_eq!(s.under(), "2 updates waiting  \u{b7}  asked 5 min ago");
        assert_eq!(SoftState { tab: 1, server: s.server.clone(), ..SoftState::default() }.under(), "here  \u{b7}  asked 5 min ago");
        let far = PkgRow { away: 3 << 20, ..PkgRow::default() };
        assert_eq!((row_note(&far).as_str(), sheet_action(&far)), ("not installed, on the server, ", "Install"));
        let coming = PkgRow { coming: true, ..far };
        assert_eq!((row_note(&coming).as_str(), sheet_action(&coming)), ("on its way from the server, ", "On its way"));
        // Updates first, each group A to Z.
        s.sort = SORT_UPDATES;
        assert_eq!(names(&s), "notes2,zip,viewer");
        // Search: name, title or summary, any case.
        s.tab = 0;
        s.query = "PICTURE".into();
        assert_eq!(names(&s), "zip,viewer");
        s.query = "demo".into();
        assert_eq!(names(&s), "appdemo");
        s.query = "nothing like it".into();
        assert!(s.visible().is_empty());
        s.tab = SOFT_HISTORY;
        assert!(s.visible().is_empty());
    }

    #[test]
    fn system_update_history_reads_as_entries() {
        let text = "2026-12-20 09:14 trial of generation 3 in slot A (confirmed: generation 2 in slot B)\n\
                    2026-12-20 09:15 confirmed generation 3 in slot A (it proved its health)\n\
                    2026-12-21 10:02 generation 4 in slot B did not prove its health; kept generation 3 in slot A\n\
                    2026-12-21 10:05 trial of generation 5 returned UNSUPPORTED; booting generation 3\n\
                    2026-12-22 08:00 generation 6 in slot B refused: it serves an older ABI than the installed programs may use\n\
                    ----------- --:-- recovered generation 3 in slot A (boot state missing or stale)\n\
                    garbage\n";
        let l = system_history_lines(text);
        // The recovery has no clock (the firmware gave none) but is kept.
        assert_eq!(l.len(), 6);
        let mut e = parse_history(&l);
        assert_eq!((e[0][2].as_str(), e[0][3].as_str()), ("recover", "system generation 3"));
        e.remove(0);
        assert_eq!((e[0][3].as_str(), e[0][4].as_str()), ("system generation 6", "failed: not tried, it serves an older ABI than the installed programs may use"));
        e.remove(0);
        // Newest first.
        assert_eq!(e[0][2], "trial");
        assert_eq!(e[0][4], "failed: UNSUPPORTED; booting generation 3");
        assert_eq!(e[1][3], "system generation 4");
        assert_eq!(e[1][4], "failed: did not prove its health; kept generation 3 in slot A");
        assert_eq!((e[2][2].as_str(), e[2][3].as_str(), e[2][4].as_str()), ("update", "system generation 3", "ok"));
        assert_eq!(e[2][1], "boot selector");
        let pkg = alloc::vec![String::from("2026-12-20 12:00  alice  install  hello 1.0  ok")];
        let m = merge_history(pkg, l);
        // The clockless line sorts first; then 09:14, 09:15, then the package at 12:00.
        assert_eq!(m[3], "2026-12-20 12:00  alice  install  hello 1.0  ok");
    }
}
