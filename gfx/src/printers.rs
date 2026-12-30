//! Settings > Printers: the printers the machine knows with what each can do, those on USB and on the network, and an address for one
//! that is not found. Who is signed in sees them; an administrator adds and removes them, chooses the one that is used
//! when none is named, and says that the certificate of an encrypted one is the right one.
use crate::canvas::{mix, Canvas, Color};
use crate::desktop::Rect;
use crate::provider::{PrinterRow, PrinterSearch};
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use printproto::{options::Can, uri::PrinterUri};

/// The page's number among those of Settings.
pub const PAGE: usize = 8;
const ADDRESS_MAX: usize = 120;
/// Those that were found: what the list is called.
pub const NEAR: &str = "Nearby";

#[derive(Default)]
pub struct PrintersState {
    /// The default first.
    pub rows: Vec<PrinterRow>,
    pub sel: usize,
    pub search: PrinterSearch,
    /// The one of those found the keyboard is at.
    pub near: usize,
    /// The address that is typed.
    pub address: String,
    /// Those asked what they are since the page was opened.
    pub asked: Vec<String>,
    /// When the system is looked at next, and until when something is awaited of it.
    pub look: u64,
    pub until: u64,
    pub msg: String,
    pub ok: bool,
}

impl PrintersState {
    pub fn chosen(&self) -> Option<&PrinterRow> { self.rows.get(self.sel) }

    /// The address that was typed, in full: `10.0.0.9` is `ipp://10.0.0.9/ipp/print`, where printers are by the standard.
    pub fn typed(&self) -> Option<String> {
        let t = self.address.trim();
        if t.is_empty() { return None; }
        let t = if t.contains("://") { String::from(t) } else { format!("ipp://{}", t) };
        let whole = if t.splitn(4, '/').count() < 4 && !t.starts_with("usb:") { format!("{}/ipp/print", t) } else { t };
        PrinterUri::parse(&whole).map(|u| u.text())
    }

    /// Whether the printer at an address is one the machine knows.
    pub fn known(&self, uri: &str) -> bool { self.rows.iter().any(|r| r.uri == uri) }

    /// One more letter of the address; false for one that no address has.
    pub fn letter(&mut self, c: char) -> bool {
        let fits = self.address.len() < ADDRESS_MAX && c.is_ascii_graphic();
        if fits { self.address.push(c); }
        fits
    }
}

/// A name for a printer that is added, from what it calls itself or from its address: letters and digits with dashes
/// between them, one that no other has.
pub fn name_for(what: &str, have: &[PrinterRow]) -> String {
    let mut n = String::new();
    let mut gap = false;
    for (i, c) in what.char_indices() {
        let inside = c == '.' && what[i + 1..].starts_with(|d: char| d.is_ascii_alphanumeric());
        if c.is_ascii_alphanumeric() || c == '_' || (inside && !gap && !n.is_empty()) { if gap && !n.is_empty() { n.push('-'); } gap = false; n.push(c); } else { gap = true; }
        if n.len() >= 28 { break; }
    }
    if n.is_empty() || n.starts_with(|c: char| c.is_ascii_digit()) { n = if n.is_empty() { String::from("printer") } else { format!("printer-{}", &n[..n.len().min(20)]) }; }
    let free = |n: &str| !have.iter().any(|r| r.name == n);
    if free(&n) { return n; }
    (2..).map(|k| format!("{}-{}", n, k)).find(|n| free(n)).unwrap_or(n)
}

/// Whether an address is that of a printer on USB.
fn on_usb(uri: &str) -> bool { PrinterUri::parse(uri).is_some_and(|u| u.way.usb()) }

/// The same from an address: the machine's name in it.
pub fn name_of_address(uri: &str, have: &[PrinterRow]) -> String {
    let host = PrinterUri::parse(uri).filter(|u| !u.way.usb()).map(|u| u.host).unwrap_or_default();
    name_for(host.strip_suffix(".local").unwrap_or(&host), have)
}

/// How a printer is, in a line: what it said of itself without the formats, or what is in the way of using it.
pub fn state(r: &PrinterRow) -> String {
    if r.encrypted && !r.trusted { return String::from(tr("Not trusted yet: nothing is printed on it")); }
    if !r.shown.is_empty() { return String::from(tr("It shows another certificate than the trusted one")); }
    if r.heard.is_empty() { return String::from(tr("Not asked yet")); }
    capital(&parts(r.heard.split(", takes ").next().unwrap_or("")))
}

/// "Office Laser, idle, accepting jobs": each part that is known in the chosen language, names as they are.
fn parts(t: &str) -> String {
    let mut out = String::new();
    for p in t.split(", ") { if !out.is_empty() { out.push_str(", "); } out.push_str(&told(p)); }
    out
}

fn capital(t: &str) -> String {
    let mut t = String::from(t);
    if let Some(first) = t.get_mut(..1) { first.make_ascii_uppercase(); }
    t
}

/// What a printer can do, in a line.
pub fn about(r: &PrinterRow) -> String {
    match Can::parse(&r.can).filter(|_| !r.can.is_empty()) {
        None => String::from(tr("It has not said what it can do.")),
        Some(c) => {
            let t = capital(&parts(&c.about()));
            if t.is_empty() { String::from(tr("It prints documents as they are.")) } else { t }
        }
    }
}

/// About its certificate: a sentence, and the certificate to compare in groups of four.
pub fn trust(r: &PrinterRow) -> (&'static str, String) {
    let lines = |hex: &str| { let mut t = String::new(); for (i, c) in hex.chars().enumerate() { if i > 0 && i % 4 == 0 { t.push(' '); } t.push(c); } t };
    match (r.encrypted, r.trusted, r.shown.is_empty()) {
        (false, ..) if on_usb(&r.uri) => (tr("It is on USB."), String::new()),
        (false, ..) => (tr("Documents go to it unencrypted."), String::new()),
        (true, true, true) => (tr("Documents go to it encrypted; its certificate is trusted."), String::new()),
        (true, false, true) => (tr("It is encrypted, and has not shown its certificate yet."), String::new()),
        (true, false, false) => (tr("Compare its certificate with the printer's own:"), lines(&r.shown)),
        (true, true, false) => (tr("It was replaced, or something else answers for it:"), lines(&r.shown)),
    }
}

const TOP: f32 = TITLE_H + 48.0;
const ROW_H: f32 = 46.0;
const CARD_H: f32 = 176.0;
fn half(w: f32) -> f32 { (w - 44.0) * 0.5 }
fn right(w: f32) -> f32 { 28.0 + half(w) }

pub fn row_rect(w: f32, slot: usize) -> Rect { Rect::new(16.0, TOP + 28.0 + slot as f32 * ROW_H, half(w), ROW_H - 4.0) }
pub fn capacity(h: f32) -> usize { ((card_rect(400.0, h).y - TOP - 32.0) / ROW_H).max(1.0) as usize }
/// The first printer shown.
pub fn first(s: &PrintersState, h: f32) -> usize { s.sel.saturating_sub(capacity(h).saturating_sub(1)) }
/// More about the chosen printer, and what can be done with it.
pub fn card_rect(w: f32, h: f32) -> Rect { Rect::new(16.0, h - CARD_H - 32.0, half(w), CARD_H) }
/// Make default, Trust (or Ask again), Remove.
pub fn buttons(w: f32, h: f32) -> [Rect; 3] {
    let c = card_rect(w, h);
    let bw = (c.w - 24.0 - 16.0) / 3.0;
    [0, 1, 2].map(|k| Rect::new(c.x + 12.0 + k as f32 * (bw + 8.0), c.y + c.h - 40.0, bw, 30.0))
}
pub fn find_rect(w: f32) -> Rect { Rect::new(right(w) + half(w) - 104.0, TOP - 6.0, 104.0, 28.0) }
pub fn near_rect(w: f32, slot: usize) -> Rect { let r = row_rect(w, slot); Rect::new(right(w), r.y, r.w, r.h) }
pub fn near_capacity(h: f32) -> usize { ((address_rect(400.0, h).y - 30.0 - TOP - 32.0) / ROW_H).max(1.0) as usize }
pub fn near_first(s: &PrintersState, h: f32) -> usize { s.near.saturating_sub(near_capacity(h).saturating_sub(1)) }
pub fn address_rect(w: f32, h: f32) -> Rect { Rect::new(right(w), h - 70.0, half(w) - 80.0, 38.0) }
pub fn add_rect(w: f32, h: f32) -> Rect { Rect::new(right(w) + half(w) - 72.0, h - 70.0, 72.0, 38.0) }

/// The chosen printer shows a certificate that waits for somebody to trust it.
pub fn trusting(s: &PrintersState) -> bool { s.chosen().is_some_and(|r| r.encrypted && !r.shown.is_empty()) }

/// The buttons of the chosen printer: what each is called, and whether it does something now.
pub fn actions(s: &PrintersState, admin: bool) -> [(&'static str, bool); 3] {
    let r = s.chosen();
    [(tr("Make default"), admin && s.sel > 0 && r.is_some()), if trusting(s) { (tr("Trust it"), admin) } else { (tr("Ask again"), r.is_some()) }, (tr("Remove"), admin && r.is_some())]
}

pub fn draw(cv: &mut Canvas, f: &mut Fonts, s: &PrintersState, admin: bool, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let button = |cv: &mut Canvas, f: &mut Fonts, r: Rect, name: &str, on: bool| {
        let quiet = Pal { card: pal.hover, ..*pal };
        let ink = cv.choice(r.x, r.y, r.w, r.h, 10.0, on, acc, 0.30, pal.ink3, if cv.strong { pal } else { &quiet });
        f.draw_in(cv, Face::Semibold, T_BODY, (r.x, r.w), r.y + r.h * 0.5 + 4.5, name, ink, 1.0);
    };
    f.draw(cv, Face::Semibold, T_SECTION, 24.0, TOP + 12.0, page_name(PAGE), pal.ink, 1.0, 0.0);
    if s.rows.is_empty() {
        let mut y = TOP + 48.0;
        for t in f.wrap(Face::Regular, T_BODY, if admin { tr("None yet. Add one that was found, or type its address.") } else { tr("None yet. An administrator adds them here.") }, half(w) - 16.0) { f.draw(cv, Face::Regular, T_BODY, 24.0, y, &t, pal.ink3, 1.0, 0.0); y += 20.0; }
    }
    let top = first(s, h);
    for (slot, (i, r)) in s.rows.iter().enumerate().skip(top).take(capacity(h)).enumerate() {
        let b = row_rect(w, slot);
        cv.row(b.x, b.y, b.w, b.h, 10.0, i == s.sel, acc, pal);
        let label = if i == 0 { tr("default") } else { "" };
        let used = f.measure(Face::Regular, T_SMALL, label, 0.0);
        let name = f.fit(Face::Semibold, T_BODY, &r.name, b.w - 40.0 - used, "\u{2026}");
        f.draw(cv, Face::Semibold, T_BODY, b.x + 14.0, b.y + 18.0, &name, pal.ink, 1.0, 0.0);
        f.draw_right(cv, Face::Regular, T_SMALL, b.x + b.w - 14.0, b.y + 18.0, label, pal.ink2, 1.0);
        let t = f.fit(Face::Regular, T_SMALL, &state(r), b.w - 28.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, b.x + 14.0, b.y + 35.0, &t, pal.ink2, 1.0, 0.0);
    }
    if let Some(r) = s.chosen() {
        let c = card_rect(w, h);
        cv.card(c.x, c.y, c.w, c.h, 14.0, pal);
        let t = f.fit(Face::Semibold, T_BODY, &r.uri, c.w - 28.0, "\u{2026}");
        f.draw(cv, Face::Semibold, T_BODY, c.x + 14.0, c.y + 24.0, &t, pal.ink, 1.0, 0.0);
        let t = f.fit(Face::Regular, T_BODY, &about(r), c.w - 28.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_BODY, c.x + 14.0, c.y + 45.0, &t, pal.ink2, 1.0, 0.0);
        let (what, hex) = trust(r);
        let t = f.fit(Face::Regular, T_SMALL, what, c.w - 28.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, c.x + 14.0, c.y + 68.0, &t, if r.encrypted && r.trusted && !hex.is_empty() { pal.bad } else { pal.ink2 }, 1.0, 0.0);
        // Eight groups in a line.
        for (k, line) in hex.as_bytes().chunks(40).enumerate() {
            f.draw(cv, Face::Mono, T_SMALL, c.x + 14.0, c.y + 88.0 + k as f32 * 17.0, core::str::from_utf8(line).unwrap_or("").trim_end(), pal.ink, 1.0, 0.0);
        }
        for (b, (name, on)) in buttons(w, h).into_iter().zip(actions(s, admin)) { button(cv, f, b, name, on); }
    }

    let x = right(w);
    let t = f.fit(Face::Semibold, T_SECTION, tr(NEAR), find_rect(w).x - x - 16.0, "\u{2026}");
    f.draw(cv, Face::Semibold, T_SECTION, x + 8.0, TOP + 12.0, &t, pal.ink, 1.0, 0.0);
    button(cv, f, find_rect(w), if s.search.looking { tr("Looking\u{2026}") } else { tr("Find") }, !s.search.looking);
    if s.search.found.is_empty() {
        let t = if s.search.looking { tr("Looking for printers\u{2026}") } else if s.search.made { tr("No printers were found.") } else { tr("Find looks for those on the network.") };
        f.draw(cv, Face::Regular, T_BODY, x + 8.0, TOP + 48.0, t, pal.ink3, 1.0, 0.0);
    }
    let top = near_first(s, h);
    for (slot, (name, model, uri)) in s.search.found.iter().skip(top).take(near_capacity(h)).enumerate() {
        let b = near_rect(w, slot);
        cv.card(b.x, b.y, b.w, b.h, 10.0, pal);
        let word = if s.known(uri) { tr("added") } else if admin { tr("Add") } else { "" };
        let used = f.measure(Face::Semibold, T_BODY, word, 0.0);
        let t = f.fit(Face::Semibold, T_BODY, name, b.w - 48.0 - used, "\u{2026}");
        f.draw(cv, Face::Semibold, T_BODY, b.x + 14.0, b.y + 18.0, &t, pal.ink, 1.0, 0.0);
        let t = f.fit(Face::Regular, T_SMALL, &found_note(model, uri), b.w - 48.0 - used, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, b.x + 14.0, b.y + 35.0, &t, pal.ink2, 1.0, 0.0);
        let (face, ink) = if s.known(uri) { (Face::Regular, pal.ink3) } else { (Face::Semibold, if pal.dark { mix(acc, WHITE, 0.35) } else { mix(acc, BLACK, 0.45) }) };
        f.draw_right(cv, face, T_BODY, b.x + b.w - 16.0, b.y + 26.0, word, ink, 1.0);
    }
    let r = address_rect(w, h);
    if admin { f.draw(cv, Face::Regular, T_SMALL, x + 8.0, r.y - 9.0, tr("Or by its address:"), pal.ink3, 1.0, 0.0); }
    else {
        // (Where others have no field there is room for it.)
        for (k, l) in f.wrap(Face::Regular, T_SMALL, tr("An administrator adds and removes printers."), w - x - 24.0).iter().take(3).enumerate() {
            f.draw(cv, Face::Regular, T_SMALL, x + 8.0, r.y - 9.0 + k as f32 * 16.0, l, pal.ink3, 1.0, 0.0);
        }
    }
    if admin {
        crate::region::field(cv, f, r, &s.address, "ipp://printer.local/ipp/print", !s.address.is_empty(), acc, pal);
        button(cv, f, add_rect(w, h), tr("Add"), s.typed().is_some());
    }
    if !s.msg.is_empty() {
        let t = f.fit(Face::Regular, T_SMALL, &told(&s.msg), w - 48.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, 24.0, h - 13.0, &t, if s.ok { pal.ink2 } else { pal.bad }, 1.0, 0.0);
    }
}

/// The model of a printer that was found, and that it is spoken to encrypted, or that it is on USB.
pub fn found_note(model: &str, uri: &str) -> String {
    if on_usb(uri) { return String::from(tr("on USB")); }
    let what = if model.is_empty() { PrinterUri::parse(uri).map(|u| u.host).unwrap_or_default() } else { String::from(model) };
    if uri.starts_with("ipps://") { tf("{}, encrypted", &[&what]) } else { what }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_for_printers_that_are_added() {
        let row = |n: &str| PrinterRow { name: n.into(), ..Default::default() };
        assert_eq!(name_for("Attic (2. floor)", &[]), "Attic-2-floor");
        assert_eq!(name_for("HP LaserJet 4.5 \u{fc}ber", &[]), "HP-LaserJet-4.5-ber");
        assert_eq!(name_for("Office", &[row("Office"), row("Office-2")]), "Office-3");
        assert_eq!((name_for("\u{6253}\u{5370}", &[]), name_for("", &[row("printer")])), ("printer".into(), "printer-2".into()));
        assert_eq!(name_of_address("ipp://10.0.2.2:631/ipp/print", &[]), "printer-10.0.2.2");
        assert_eq!(name_of_address("ipps://lab.local/x", &[]), "lab");
        assert_eq!(name_of_address("usb://04f9-0042", &[]), "printer");
        assert_eq!((found_note("", "usb://04f9-0042-0001"), found_note("LX", "ipps://h/x")), ("on USB".into(), "LX, encrypted".into()));
        assert!(name_for(&"long name ".repeat(9), &[]).len() <= 32 && name_for(&"9".repeat(60), &[]).len() <= 32);
    }

    #[test]
    fn addresses_as_people_type_them() {
        let typed = |t: &str| PrintersState { address: t.into(), ..Default::default() }.typed();
        assert_eq!(typed("10.0.0.9").as_deref(), Some("ipp://10.0.0.9/ipp/print"));
        assert_eq!(typed(" lab.local:8631 ").as_deref(), Some("ipp://lab.local:8631/ipp/print"));
        assert_eq!(typed("ipps://lab.local/").as_deref(), Some("ipps://lab.local/"));
        assert_eq!(typed("10.0.0.9/ipp/port1").as_deref(), Some("ipp://10.0.0.9/ipp/port1"));
        assert_eq!((typed("usb://04f9-0042").as_deref(), typed("ippusb://03f0-1234").as_deref()), (Some("usb://04f9-0042"), Some("ippusb://03f0-1234/ipp/print")));
        for bad in ["", "  ", "http://x/", "ipp://", "a b"] { assert_eq!(typed(bad), None, "{bad}"); }
    }

    #[test]
    fn everything_is_apart_and_inside_the_window() {
        for (w, h) in [(664.0, 580.0), (560.0, 420.0), (544.0, 432.0), (1280.0, 760.0)] {
            let mut all: Vec<Rect> = (0..capacity(h)).map(|k| row_rect(w, k)).chain((0..near_capacity(h)).map(|k| near_rect(w, k))).chain([card_rect(w, h), find_rect(w), address_rect(w, h), add_rect(w, h)]).collect();
            for (k, a) in all.iter().enumerate() {
                assert!(a.x >= 0.0 && a.y >= TITLE_H + 32.0 && a.x + a.w <= w && a.y + a.h <= h - 14.0, "{w}x{h}: {a:?}");
                for b in &all[k + 1..] { assert!(a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y, "{w}x{h}: {a:?} {b:?}"); }
            }
            all = buttons(w, h).to_vec();
            assert!(all.windows(2).all(|p| p[0].x + p[0].w < p[1].x));
        }
    }
}
