//! The Wi-Fi menu: opened from the signal icon on the bar. It lists the networks netd heard, strongest first, with
//! the one in use ticked, and joins one with a click. A WPA2 network that is not remembered asks for its passphrase
//! in the menu (shown as dots, zeroed once used). The menu only asks: netd decides and does the work.
use crate::canvas::{Canvas, Color};
use crate::desktop::Rect;
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::string::String;
use alloc::vec::Vec;

pub const PANEL_W: f32 = 320.0;
pub const ROW_H: f32 = 38.0;
pub const ROWS_MAX: usize = 8;
const HEAD: f32 = 52.0;

/// One network, as the provider lists it ("ssid<TAB>signal<TAB>secure<TAB>connected<TAB>remembered").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Net { pub ssid: String, pub signal: i32, pub secure: bool, pub connected: bool, pub known: bool }

impl Net {
    pub fn parse(l: &str) -> Option<Net> {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() < 5 || f[0].is_empty() { return None; }
        Some(Net { ssid: String::from(f[0]), signal: f[1].parse().ok()?, secure: f[2] == "1", connected: f[3] == "1", known: f[4] == "1" })
    }
    /// Bars out of 3 from the signal in dBm.
    pub fn bars(&self) -> u8 { match self.signal { s if s >= -55 => 3, s if s >= -70 => 2, _ => 1 } }
}

#[derive(Default)]
pub struct Menu {
    pub nets: Vec<Net>,
    /// The network whose passphrase is being typed.
    pub asking: Option<usize>,
    pub pass: String,
    pub msg: String,
    /// The row the keyboard is on (Up and Down; Enter picks it).
    pub sel: usize,
}

impl Menu {
    pub fn new(lines: &[String]) -> Menu { Menu { nets: lines.iter().filter_map(|l| Net::parse(l)).take(ROWS_MAX).collect(), asking: None, pass: String::new(), msg: String::new(), sel: 0 } }
    pub fn connected(&self) -> Option<usize> { self.nets.iter().position(|n| n.connected) }
    /// Rows the keyboard can be on: the networks and, while connected, "Disconnect" after them.
    pub fn stops(&self) -> usize { self.nets.len() + self.connected().is_some() as usize }
    /// Rows below the networks: the passphrase field while asking, a "Disconnect" row while connected.
    fn extra(&self) -> usize { self.asking.is_some() as usize + self.connected().is_some() as usize }
    pub fn clear_pass(&mut self) {
        // Overwrite the bytes before letting go of them.
        let mut v = core::mem::take(&mut self.pass).into_bytes();
        v.iter_mut().for_each(|b| *b = 0);
    }
}

impl Drop for Menu { fn drop(&mut self) { self.clear_pass(); } }

/// The signal icon on the bar; `battery`: whether that shows one beside it.
pub fn icon_rect(w: f32, battery: bool) -> Rect { let (x, y, w, h) = crate::chrome::bar_signal(w, battery); Rect::new(x, y, w, h) }

pub fn panel_rect(w: f32, m: &Menu) -> Rect {
    let rows = m.nets.len().max(1) + m.extra();
    let msg = if m.msg.is_empty() { 0.0 } else { 26.0 };
    Rect::new(w - PANEL_W - 8.0, BAR_H + 6.0, PANEL_W, HEAD + rows as f32 * ROW_H + msg + 10.0)
}
/// Its shadow: how far below it, and how soft.
const SHADOW: (f32, f32) = (12.0, 28.0);
/// What the panel can cover at its largest, shadow included (for damage).
pub fn panel_extent(w: f32) -> Rect {
    let mut m = Menu::default();
    m.nets = (0..ROWS_MAX).map(|_| Net { ssid: String::new(), signal: 0, secure: false, connected: true, known: false }).collect();
    m.asking = Some(0);
    m.msg = String::from("x");
    panel_rect(w, &m).with_shadow(SHADOW.0, SHADOW.1)
}
pub fn row_rect(w: f32, m: &Menu, i: usize) -> Rect { let p = panel_rect(w, m); Rect::new(p.x + 8.0, p.y + HEAD + i as f32 * ROW_H, p.w - 16.0, ROW_H - 4.0) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit { Net(usize), Field, Disconnect }

pub fn hit(w: f32, m: &Menu, x: f32, y: f32) -> Option<Hit> {
    let n = m.nets.len().max(1);
    let mut rows: Vec<(usize, Hit)> = (0..m.nets.len()).map(|i| (i, Hit::Net(i))).collect();
    let mut k = n;
    if m.asking.is_some() { rows.push((k, Hit::Field)); k += 1; }
    if m.connected().is_some() { rows.push((k, Hit::Disconnect)); }
    rows.into_iter().find(|(i, _)| row_rect(w, m, *i).contains(x, y)).map(|(_, h)| h)
}

fn lock(cv: &mut Canvas, x: f32, y: f32, c: Color) {
    cv.stroke_rrect(x + 1.5, y - 11.0, 6.0, 7.0, 3.0, 1.4, c, 0.8);
    cv.fill_rrect(x, y - 6.5, 9.0, 7.0, 1.5, c, 0.8);
}

pub fn panel(cv: &mut Canvas, f: &mut Fonts, m: &Menu, accent: Color, w: f32) {
    let p = panel_rect(w, m);
    cv.shadow(p.x, p.y + SHADOW.0, p.w, p.h, 16.0, SHADOW.1, BLACK, 0.45);
    cv.fill_rrect(p.x, p.y, p.w, p.h, 16.0, GLASS_TINT, 0.95);
    cv.stroke_rrect(p.x, p.y, p.w, p.h, 16.0, 1.0, WHITE, 0.14);
    f.draw(cv, Face::Semibold, T_TITLE, p.x + 16.0, p.y + 33.0, "Wi-Fi", ON_GLASS, 1.0, 0.0);
    if m.nets.is_empty() {
        let r = row_rect(w, m, 0);
        f.draw(cv, Face::Regular, T_BODY, r.x + 10.0, r.y + 23.0, tr("No networks in range"), ON_GLASS, 0.7, 0.0);
    }
    for (i, n) in m.nets.iter().enumerate() {
        let r = row_rect(w, m, i);
        if m.asking.is_none() && i == m.sel && !n.connected { cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, WHITE, 0.07); }
        if m.asking == Some(i) || n.connected { cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, if n.connected { accent } else { WHITE }, if n.connected { 0.30 } else { 0.10 }); }
        if n.connected { crate::icons::tick(cv, r.x + 16.0, r.y + r.h * 0.5, 12.0, ON_GLASS, 1.0); }
        // What stands on the right: the lock and the strength, and before them that it is a remembered one.
        let mut end = r.x + r.w - 56.0;
        if n.known && !n.connected {
            f.draw_right(cv, Face::Regular, T_SMALL, end, r.y + 22.0, tr("saved"), ON_GLASS, 0.55);
            end -= f.measure(Face::Regular, T_SMALL, tr("saved"), 0.0) + 10.0;
        }
        let face = if n.connected { Face::Semibold } else { Face::Regular };
        let name = f.fit(face, T_BODY, &n.ssid, end - r.x - 30.0, "\u{2026}");
        f.draw(cv, face, T_BODY, r.x + 30.0, r.y + 23.0, &name, ON_GLASS, 1.0, 0.0);
        if n.secure { lock(cv, r.x + r.w - 46.0, r.y + 25.0, ON_GLASS); }
        crate::icons::wifi_expressive(cv, r.x + r.w - 27.0, r.y + r.h * 0.5 - 8.0, 16.0, n.bars() as f32, ON_GLASS, 0.95);
    }
    let mut k = m.nets.len().max(1);
    if let Some(i) = m.asking {
        let r = row_rect(w, m, k);
        cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, WHITE, 0.16);
        cv.stroke_rrect(r.x, r.y, r.w, r.h, 9.0, 1.5, accent, 0.9);
        let shown = if m.pass.is_empty() { tf("Passphrase for {}", &[&(m.nets.get(i).map_or("", |n| n.ssid.as_str()))]) } else { "\u{2022}".repeat(m.pass.chars().count().min(40)) };
        f.draw(cv, Face::Regular, T_BODY, r.x + 12.0, r.y + 23.0, &shown, ON_GLASS, if m.pass.is_empty() { 0.55 } else { 1.0 }, 0.0);
        k += 1;
    }
    if m.connected().is_some() {
        let r = row_rect(w, m, k);
        if m.asking.is_none() && m.sel == m.nets.len() { cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, WHITE, 0.10); }
        f.draw(cv, Face::Regular, T_BODY, r.x + 10.0, r.y + 23.0, tr("Disconnect"), ON_GLASS, 0.9, 0.0);
    }
    if !m.msg.is_empty() {
        let y = p.y + p.h - 16.0;
        let mut t = told(&m.msg);
        while f.measure(Face::Regular, T_SMALL, &t, 0.0) > p.w - 32.0 && !t.is_empty() { t.pop(); }
        f.draw(cv, Face::Regular, T_SMALL, p.x + 16.0, y, &t, ON_GLASS, 0.75, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parses_rows_and_finds_hits() {
        let lines = vec![String::from("AuroraNet\t-42\t1\t1\t1"), String::from("AuroraCafe\t-67\t0\t0\t0"), String::from("bad")];
        let mut m = Menu::new(&lines);
        assert_eq!(m.nets.len(), 2);
        assert_eq!(m.connected(), Some(0));
        assert_eq!((m.nets[0].bars(), m.nets[1].bars()), (3, 2));
        let w = 1280.0;
        let r = row_rect(w, &m, 1);
        assert_eq!(hit(w, &m, r.x + 5.0, r.y + 5.0), Some(Hit::Net(1)));
        let d = row_rect(w, &m, 2);
        assert_eq!(hit(w, &m, d.x + 5.0, d.y + 5.0), Some(Hit::Disconnect));
        m.asking = Some(1);
        let f = row_rect(w, &m, 2);
        assert_eq!(hit(w, &m, f.x + 5.0, f.y + 5.0), Some(Hit::Field));
        assert_eq!(hit(w, &m, d.x + 5.0, d.y + 5.0 + ROW_H), Some(Hit::Disconnect));
        let e = panel_extent(w);
        let p = panel_rect(w, &m);
        assert!(e.x <= p.x && e.y <= p.y && e.x + e.w >= p.x + p.w && e.y + e.h >= p.y + p.h);
        assert!(p.x + p.w <= w);
        m.pass.push_str("secret");
        m.clear_pass();
        assert!(m.pass.is_empty());
    }
}
