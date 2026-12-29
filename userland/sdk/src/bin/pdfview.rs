//! PDF Viewer: shows PDF documents (docs/PDF.md). A system app, installed under `/System/Applications`; it asks for permission
//! like any other app the first time it reads a file.
//!
//! The document is read and drawn in `pdfd`, a process of its own that can do nothing else (`aurora_sdk::pdf`); this app has the
//! pictures of the pages, their words and links. The steps are logged as `pdfview: ...` for the QEMU suites: numbers, never a
//! file's name or what a document says.
#![no_std]
#![no_main]
extern crate alloc;
use ::pdfview::words::{self, Letter};
use ::pdfview::{Area, Part, Screen, View, Zoom, GAP};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_sdk::appkit::dialog::Mode;
use aurora_sdk::appkit::event::{Event, Key, Phase};
use aurora_sdk::appkit::lifecycle::State;
use aurora_sdk::appkit::ui::{Action, Rect, Ui};
use aurora_sdk::appkit::words::Words;
use aurora_sdk::fs::What;
use aurora_sdk::pdf::{Document, Entry, Link, Question, Said, Target};
use aurora_sdk::{fs, App, Cx};
use aurora_userland::sysabi::Errno;
use aurora_userland::*;
aurora_sdk::app_heap!();
entry!(main);

const MENUS: u16 = 1;
const PAGE: u16 = 2;
const STATUS: u16 = 3;
const NUMBER: u16 = 4;
const BEFORE: u16 = 5;
const AFTER: u16 = 6;
const SMALLER: u16 = 7;
const LARGER: u16 = 8;
const FIT: u16 = 9;
const CONTENTS: u16 = 10;
const FIND: u16 = 11;
const FIND_BEFORE: u16 = 12;
const FIND_NEXT: u16 = 13;
const FIND_DONE: u16 = 14;
const COUNT: u16 = 15;
const ASK: u16 = 16;
const PASSWORD: u16 = 17;
const UNLOCK: u16 = 18;
const WORDS: u16 = 19;

const FILE: usize = 0;
const EDIT: usize = 1;
const VIEW: usize = 2;
const GO: usize = 3;
/// Items of the menus.
const OPEN: usize = 0;
const PRINT: usize = 2;
const QUIT: usize = 4;
const COPY: usize = 0;
const ALL: usize = 1;
const SEARCH: usize = 3;
const SEARCH_ON: usize = 4;
const SEARCH_BACK: usize = 5;
const ZOOM_IN: usize = 0;
const ZOOM_OUT: usize = 1;
const WIDTH: usize = 2;
const FULL: usize = 3;
const WHOLE: usize = 4;
const LIST: usize = 6;
const AS_TEXT: usize = 7;
const NEXT: usize = 0;
const PREVIOUS: usize = 1;
const FIRST: usize = 3;
const LAST: usize = 4;
const TO_PAGE: usize = 6;
const BACK: usize = 7;

const OPENED: u32 = 1;
/// What an arrow key and a step of the wheel move, in pixels.
const STEP: i32 = 60;
/// What of the page before stays to be seen when a whole window is moved.
const KEEP: i32 = 48;
/// How long a picture may take that the window waits for, instead of showing the empty page first.
const WAIT_MS: u64 = 30;
/// How long after the file changed it is read again: such changes seldom come alone.
const LOOK_MS: u64 = 700;
/// Pages whose words and links are kept.
const KEPT: usize = 8;
const AGAIN_MS: u64 = 500;
/// The bar at the right side of the pages, and the list at the left.
const BAR: i32 = 12;
const LIST_W: i32 = 220;
const FOUND: u32 = 0xFFE58A;
const FOUND_NOW: u32 = 0xFFB347;
const CHOSEN: u32 = 0xAED0FF;

#[derive(Clone, Copy, PartialEq)]
enum Held { Nothing, Bar(i32), Text, Drag }

/// What is looked for: the hits on the pages that were searched, in their order, and the one that is shown.
#[derive(Default)]
struct Search { text: String, hits: Vec<(usize, usize, usize)>, at: Option<usize>, done: Vec<bool>, left: usize, first: usize, go: bool }

struct Viewer {
    first: String,
    path: String,
    doc: Option<Document>,
    view: Option<View>,
    screen: Screen,
    /// What is said instead of a document, and whether a password is asked for.
    why: String,
    locked: bool,
    /// Where to go once it is open: it was read again.
    place: Option<(usize, f32, Zoom)>,
    watch: Option<fs::Watch>, look_at: Option<u64>,
    contents: Vec<Entry>, list: bool,
    text: bool,
    words: BTreeMap<usize, Vec<Letter>>,
    links: BTreeMap<usize, Vec<Link>>,
    chosen: Option<(usize, usize, usize)>,
    /// The other end of what is being selected, and the last press (when, where) and place of the pointer.
    anchor: usize, press: (u64, i32, i32), pointer: (i32, i32), held: Held,
    /// A web address that was clicked; Ctrl+C copies it.
    web: Option<String>,
    find: bool, search: Search,
    back: Vec<(usize, f32)>,
    top: i32,
    said: (usize, u32),
}

static TEXTS: Words = Words { languages: &["de", "fr", "ar", "he"], rows: &[
    &["PDF Viewer", "PDF-Betrachter", "Lecteur PDF", "عارض PDF", "מציג PDF"],
    &["Select Page", "Seite auswählen", "Sélectionner la page", "تحديد الصفحة", "בחירת העמוד"],
    &["Find Next", "Nächste Fundstelle", "Occurrence suivante", "البحث عن التالي", "חיפוש הבא"],
    &["Find Previous", "Vorige Fundstelle", "Occurrence précédente", "البحث عن السابق", "חיפוש הקודם"],
    &["Fit Width", "Seitenbreite", "Largeur de page", "ملاءمة العرض", "התאמה לרוחב"],
    &["Full Size", "Volle Größe", "Taille réelle", "الحجم الكامل", "גודל מלא"],
    &["Whole Page", "Ganze Seite", "Page entière", "الصفحة كاملة", "עמוד שלם"],
    &["Contents", "Inhalt", "Sommaire", "المحتويات", "תוכן העניינים"],
    &["As Text", "Als Text", "En texte", "كنص", "כטקסט"],
    &["Next Page", "Nächste Seite", "Page suivante", "الصفحة التالية", "העמוד הבא"],
    &["Previous Page", "Vorige Seite", "Page précédente", "الصفحة السابقة", "העמוד הקודם"],
    &["First Page", "Erste Seite", "Première page", "الصفحة الأولى", "העמוד הראשון"],
    &["Last Page", "Letzte Seite", "Dernière page", "الصفحة الأخيرة", "העמוד האחרון"],
    &["To Page...", "Zur Seite...", "Aller à la page...", "إلى الصفحة...", "לעמוד..."],
    &["Back", "Zurück", "Retour", "رجوع", "חזרה"],
    &["Find in this document", "In diesem Dokument suchen", "Rechercher dans ce document", "البحث في هذا المستند", "חיפוש במסמך"],
    &["Previous place", "Vorige Fundstelle", "Occurrence précédente", "الموضع السابق", "המופע הקודם"],
    &["Next place", "Nächste Fundstelle", "Occurrence suivante", "الموضع التالي", "המופע הבא"],
    &["Password", "Passwort", "Mot de passe", "كلمة المرور", "סיסמה"],
    &["Page", "Seite", "Page", "الصفحة", "עמוד"],
    &["Page {}", "Seite {}", "Page {}", "الصفحة {}", "עמוד {}"],
    &["Page {} of {}", "Seite {} von {}", "Page {} sur {}", "الصفحة {} من {}", "עמוד {} מתוך {}"],
    &["of {} \u{b7} {}%", "von {} \u{b7} {} %", "sur {} \u{b7} {} %", "من {} \u{b7} {}%", "מתוך {} \u{b7} {}%"],
    &["{} of {}", "{} von {}", "{} sur {}", "{} من {}", "{} מתוך {}"],
    &["Searching\u{2026}", "Wird gesucht\u{2026}", "Recherche\u{2026}", "جارٍ البحث\u{2026}", "מחפש\u{2026}"],
    &["That is not the password. Its password:", "Das ist nicht das Passwort. Passwort:", "Ce n’est pas le bon mot de passe. Mot de passe :", "ليست هذه كلمة المرور. كلمة المرور:", "זו אינה הסיסמה. הסיסמה:"],
    &["This document is locked. Its password:", "Das Dokument ist gesperrt. Passwort:", "Ce document est verrouillé. Mot de passe :", "هذا المستند مقفل. كلمة المرور:", "המסמך נעול. הסיסמה:"],
    &["Open a PDF document with Ctrl+O, or drop one here", "Mit Strg+O ein PDF-Dokument öffnen oder eines hierher ziehen", "Ouvrez un document PDF avec Ctrl+O ou déposez-en un ici", "افتح مستند PDF بالضغط على Ctrl+O أو أفلت واحدًا هنا", "אפשר לפתוח מסמך PDF עם Ctrl+O או לגרור אחד לכאן"],
    &["No document", "Kein Dokument", "Aucun document", "لا يوجد مستند", "אין מסמך"],
    &["Locked", "Gesperrt", "Verrouillé", "مقفل", "נעול"],
    &["{} (Ctrl+C copies it)", "{} (Strg+C kopiert es)", "{} (Ctrl+C pour copier)", "{} (Ctrl+C للنسخ)", "{} (Ctrl+C להעתקה)"],
    &["There is no text on this page.", "Auf dieser Seite ist kein Text.", "Il n’y a pas de texte sur cette page.", "لا يوجد نص في هذه الصفحة.", "אין טקסט בעמוד הזה."],
    &["Cannot copy: {}", "Kopieren nicht möglich: {}", "Copie impossible : {}", "تعذر النسخ: {}", "לא ניתן להעתיק: {}"],
    // `aurora_sdk::pdf::Why`.
    &["it is not a PDF document, or it is damaged", "sie ist kein PDF-Dokument oder beschädigt", "ce n’est pas un document PDF, ou il est endommagé", "ليس مستند PDF أو أنه تالف", "זה אינו מסמך PDF, או שהוא פגום"],
    &["it is locked in a way that is not known here", "sie ist auf eine hier unbekannte Art gesperrt", "il est verrouillé d’une manière inconnue ici", "إنه مقفل بطريقة غير معروفة هنا", "הוא נעול בדרך שאינה מוכרת כאן"],
    &["it is longer than 64 MiB", "sie ist länger als 64 MiB", "il dépasse 64 Mio", "حجمه أكبر من 64 MiB", "הוא גדול מ־64 MiB"],
    &["its disk was taken out", "ihr Datenträger wurde entfernt", "son disque a été retiré", "أُزيل القرص الذي هو عليه", "הדיסק שלו הוצא"],
    &["too many documents are open", "es sind zu viele Dokumente offen", "trop de documents sont ouverts", "المستندات المفتوحة كثيرة جدًا", "יותר מדי מסמכים פתוחים"],
    &["it broke the program that reads documents", "das Programm, das Dokumente liest, ist daran gescheitert", "il a fait échouer le programme de lecture", "تعطل برنامج قراءة المستندات بسببه", "הוא הפיל את התוכנית שקוראת מסמכים"],
    &["reading it takes too long", "das Lesen dauert zu lange", "la lecture est trop longue", "تستغرق قراءته وقتًا طويلًا", "הקריאה נמשכת זמן רב מדי"],
] };

fn log(s: &str) { Line::new().s("pdfview: ").s(s).say(); }
fn split(path: &str) -> (&str, &str) { path.rsplit_once('/').map_or(("", path), |(d, n)| (if d.is_empty() { "/" } else { d }, n)) }
fn rect(a: Area) -> [f32; 4] { [a.x0 as f32, a.y0 as f32, a.x1 as f32, a.y1 as f32] }

impl Viewer {
    /// Where the pages are, in the window.
    fn area(&self, ui: &Ui) -> Rect {
        let (w, h) = ui.size();
        let top = self.top + if self.find { 38 } else { 0 };
        let left = if self.list { LIST_W + 8 } else { 0 };
        Rect::new(left, top, (w as i32 - left).max(40), (h as i32 - top - 40).max(40))
    }
    fn lay(&mut self, ui: &mut Ui) {
        let (w, h) = (ui.size().0 as i32, ui.size().1 as i32);
        let a = self.area(ui);
        let by = h - 34;
        let right = |from: i32, wide: i32| Rect::new(w - 8 - from, by, wide, 28);
        let bar = |x: i32, wide: i32| Rect::new(x, self.top + 5, wide, 28);
        let mid = (a.x + a.w / 2, a.y + a.h / 2);
        for (id, r) in [
            (PAGE, a), (WORDS, Rect::new(a.x + 8, a.y + 6, a.w - 16, a.h - 8)), (CONTENTS, Rect::new(8, a.y + 6, LIST_W - 8, a.h - 8)),
            (NUMBER, Rect::new(8, by, 56, 28)), (STATUS, Rect::new(72, by + 4, w - 80 - 316, 20)),
            (BEFORE, right(308, 80)), (AFTER, right(224, 80)), (SMALLER, right(140, 40)), (LARGER, right(96, 40)), (FIT, right(52, 52)),
            (FIND, bar(8, (w - 8 - 336).clamp(80, 320))), (COUNT, Rect::new((w - 8 - 336).clamp(80, 320) + 16, self.top + 9, 110, 20)),
            (FIND_BEFORE, bar(w - 212, 40)), (FIND_NEXT, bar(w - 168, 40)), (FIND_DONE, bar(w - 116, 108)),
            (ASK, Rect::new(mid.0 - 170, mid.1 - 60, 340, 24)), (PASSWORD, Rect::new(mid.0 - 170, mid.1 - 28, 240, 30)), (UNLOCK, Rect::new(mid.0 + 78, mid.1 - 28, 92, 30)),
        ] { ui.set_rect(id, r); }
        for (ids, on) in [(&[FIND, COUNT, FIND_BEFORE, FIND_NEXT, FIND_DONE][..], self.find), (&[ASK, PASSWORD, UNLOCK], self.locked), (&[CONTENTS], self.list), (&[WORDS], self.text), (&[PAGE], !self.text && !self.locked)] {
            for id in ids { ui.set_visible(*id, on); }
        }
        if let Some(v) = &mut self.view { if v.on(room(ui, a), ui.scale()) { let parts = v.parts(); self.screen.renew(v.room(), &parts, None); } }
    }

    fn open(&mut self, cx: &mut Cx, path: &str) {
        if self.path != path { self.place = None; }
        self.path = String::from(path);
        let (dir, name) = split(path);
        let _ = cx.set_title(name);
        let _ = cx.set_document(path);
        self.watch = fs::Watch::new(dir).ok();
        (self.doc, self.view, self.look_at, self.locked, self.chosen, self.web, self.said) = (None, None, None, false, None, None, (usize::MAX, 0));
        self.words.clear(); self.links.clear(); self.back.clear(); self.contents.clear();
        (self.search, self.held) = (Search { text: core::mem::take(&mut self.search.text), ..Search::default() }, Held::Nothing);
        self.why = String::from(cx.ui.tr("Opening\u{2026}"));
        match Document::open(path) { Ok(d) => self.doc = Some(d), Err(e) => return self.fail(cx.ui, e.text()) }
        self.lay(cx.ui);
        self.show(cx.ui);
    }
    fn fail(&mut self, ui: &mut Ui, why: &str) {
        log(&format!("no document: {}", why));
        (self.doc, self.view, self.locked, self.list, self.text) = (None, None, false, false, false);
        self.why = ui.tf("Cannot show this file: {}", &[&ui.tr(why)]);
        self.lay(ui);
        self.show(ui);
    }

    /// Something came from the document's reader.
    fn heard(&mut self, cx: &mut Cx, s: Said) {
        match s {
            Said::Locked { wrong } => {
                log(if wrong { "locked, another password" } else { "locked" });
                self.locked = true;
                cx.ui.set_text(ASK, cx.ui.tr(if wrong { "That is not the password. Its password:" } else { "This document is locked. Its password:" }));
                cx.ui.set_text(PASSWORD, "");
                self.lay(cx.ui);
                cx.ui.focus(Some(PASSWORD));
                self.show(cx.ui);
            }
            Said::Failed(why) => self.fail(cx.ui, why.text()),
            Said::Open { pages, .. } => {
                log(&format!("opened, {} page(s)", pages.len()));
                self.locked = false;
                cx.ui.set_text(PASSWORD, "");
                self.lay(cx.ui);
                let a = self.area(cx.ui);
                let mut v = View::new(pages, room(cx.ui, a));
                v.on(room(cx.ui, a), cx.ui.scale());
                if let Some((page, down, zoom)) = self.place.take() { v.set_zoom(zoom, 0); v.show(page.min(v.pages() - 1), down); }
                self.screen.renew(v.room(), &v.parts(), None);
                self.search.done = alloc::vec![false; v.pages()];
                self.view = Some(v);
                if let Some(d) = &mut self.doc { d.ask(Question::Contents); }
                cx.ui.focus(None);
                self.refresh(cx);
                if self.find && !self.search.text.is_empty() { let t = core::mem::take(&mut self.search.text); self.look_for(cx, &t); }
            }
            Said::Picture { page, k, x, y, w, h, px } => {
                let Some(v) = self.view.as_ref().filter(|v| v.k() == k) else { return };
                self.screen.put(&Part { page, of: Area::new(x, y, x + w, y + h), at: (0, 0) }, &px, &v.parts());
            }
            Said::Text(p, l) => {
                let l: Vec<Letter> = l.into_iter().map(|l| Letter { c: l.c, at: l.at }).collect();
                self.words.insert(p, l);
                self.few();
                if self.search.go { self.show_hit(cx); }
                if self.text { self.write_out(cx.ui); }
                self.show(cx.ui);
            }
            Said::Links(p, l) => { self.links.insert(p, l); }
            Said::Contents(c) => {
                if !c.is_empty() { log(&format!("{} line(s) of contents", c.len())); }
                let lines = c.iter().map(|e| format!("{:width$}{}", "", e.title, width = e.level.min(8) as usize * 3)).collect();
                cx.ui.set_items(CONTENTS, lines);
                self.contents = c;
                self.able(cx.ui);
            }
            Said::Found(page, text, hits) => {
                if text != self.search.text { return; }
                let s = &mut self.search;
                if core::mem::replace(&mut s.done[page], true) { return; }
                s.left -= 1;
                // In the order of the pages, whichever was searched first.
                let at = s.hits.partition_point(|h| h.0 < page);
                if let Some(a) = &mut s.at { if *a >= at { *a += hits.len(); } }
                s.hits.splice(at..at, hits.iter().map(|h| (page, h.0, h.1)));
                if s.at.is_none() && !hits.is_empty() { s.at = Some(at); s.go = true; self.show_hit(cx); }
                self.look_on(page);
                self.counted(cx.ui);
                self.show(cx.ui);
            }
        }
    }
    /// Words and links of pages that are far away are forgotten.
    fn few(&mut self) {
        let now = self.view.as_ref().map_or(0, |v| v.page());
        while self.words.len() > KEPT { let Some(p) = self.words.keys().copied().max_by_key(|p| p.abs_diff(now)) else { break }; self.words.remove(&p); self.links.remove(&p); }
    }

    /// Asks for what is to be seen and not there yet, waits a moment for it, and shows it.
    fn refresh(&mut self, cx: &mut Cx) {
        let Some((v, d)) = self.view.as_ref().zip(self.doc.as_mut()) else { return self.show(cx.ui) };
        let parts = v.parts();
        let k = v.k();
        let want: Vec<Question> = self.screen.missing(&parts).iter().map(|m| Question::Draw { page: m.page, k, x: m.of.x0, y: m.of.y0, w: m.of.w(), h: m.of.h() }).collect();
        d.forget(|q| matches!(q, Question::Draw { page, k: was, .. } if *was != k || !parts.iter().any(|p| p.page == *page)) && !want.contains(q));
        for q in want.into_iter().rev() { d.ask_first(q); }
        for p in &parts {
            if !self.words.contains_key(&p.page) { d.ask(Question::Text(p.page)); }
            if !self.links.contains_key(&p.page) { d.ask(Question::Links(p.page)); }
        }
        let until = uptime_ms() + WAIT_MS;
        while self.view.as_ref().is_some_and(|v| !self.screen.missing(&v.parts()).is_empty()) {
            let now = uptime_ms();
            let Some(d) = self.doc.as_mut().filter(|_| now < until) else { break };
            match d.step() { Some(s) => self.heard(cx, s), None => if !d.eager() { if d.waits().is_none() { break; } d.pause(until - now); } }
        }
        self.show(cx.ui);
    }

    /// The pages as they are now, with what is marked on them, and what is said about them.
    fn show(&mut self, ui: &mut Ui) {
        self.able(ui);
        let Some(v) = &self.view else {
            ui.set_image(PAGE, 0, 0, Vec::new());
            ui.set_text(PAGE, if self.path.is_empty() { ui.tr("Open a PDF document with Ctrl+O, or drop one here") } else { &self.why });
            let s = if self.path.is_empty() { ui.tr("No document") } else if self.locked { ui.tr("Locked") } else { &self.why };
            if ui.text(STATUS) != s { ui.set_text(STATUS, s); }
            return;
        };
        let p = ui.theme.palette();
        let (room, page) = (v.room(), v.page());
        let mut px = self.screen.px.clone();
        for part in v.parts() {
            let Some(l) = self.words.get(&part.page) else { continue };
            let mut mark = |a: usize, b: usize, c: u32| for r in words::places(l, a, b) { if let Some(a) = v.on_screen(part.page, r) { self.screen.mark(&mut px, a, c); } };
            if self.find { for (i, h) in self.search.hits.iter().enumerate().filter(|(_, h)| h.0 == part.page) { mark(h.1, h.2, if self.search.at == Some(i) { FOUND_NOW } else { FOUND }); } }
            if let Some((_, a, b)) = self.chosen.filter(|c| c.0 == part.page) { mark(a, b, CHOSEN); }
        }
        // The bar at the side: as long, and as far down, as what is seen.
        let bar = v.fine(BAR);
        let (w, h) = (room.0 + bar, room.1);
        let mut all = Vec::with_capacity((w * h) as usize);
        let handle = self.handle();
        for y in 0..h {
            all.extend_from_slice(&px[(y * room.0) as usize..((y + 1) * room.0) as usize]);
            let on = handle.is_some_and(|(a, b)| y >= a && y < b);
            for x in 0..bar { all.push(if on && (bar / 4..bar - bar / 6).contains(&x) { p.dim } else { p.bg } & 0xFF_FFFF); }
        }
        ui.fine_image(PAGE, w as usize, h as usize, all);
        let status = ui.tf("of {} \u{b7} {}%", &[&v.pages(), &v.percent()]);
        let status = self.web.as_ref().map_or(status, |w| ui.tf("{} (Ctrl+C copies it)", &[w]));
        if ui.text(STATUS) != status { ui.set_text(STATUS, &status); }
        let about = ui.tf("Page {} of {}", &[&(page + 1), &v.pages()]);
        if ui.text(PAGE) != about { ui.set_text(PAGE, &about); }
        if self.said != (page, v.percent()) {
            if ui.focused() != Some(NUMBER) { ui.set_text(NUMBER, &format!("{}", page + 1)); }
            log(&format!("page {} of {}, {}%", page + 1, v.pages(), v.percent()));
            let new = self.said.0 != page;
            self.said = (page, v.percent());
            if new {
                // The line of the contents this page belongs to, unless one that leads there is chosen.
                let here = ui.selected(CONTENTS).and_then(|i| self.contents.get(i)).is_some_and(|e| e.to.is_some_and(|t| t.0 == page));
                if let Some(i) = self.contents.iter().rposition(|e| e.to.is_some_and(|t| t.0 <= page)).filter(|_| self.list && !here) { ui.select(CONTENTS, Some(i)); }
                if self.text { self.write_out(ui); }
            }
        }
    }
    /// The page as text, for reading it line by line (the screen reader does).
    fn write_out(&mut self, ui: &mut Ui) {
        let Some(v) = &self.view else { return };
        let page = v.page();
        let t = match self.words.get(&page) { Some(l) if l.iter().all(|l| l.c.is_whitespace()) => String::from(ui.tr("There is no text on this page.")), Some(l) => words::text(l, 0, l.len()), None => return };
        if ui.text(WORDS) != t { ui.set_text(WORDS, &t); }
        ui.set_caption(WORDS, &ui.tf("Page {}", &[&(page + 1)]));
    }
    fn able(&self, ui: &mut Ui) {
        let some = self.view.is_some();
        let (page, pages) = self.view.as_ref().map_or((0, 0), |v| (v.page(), v.pages()));
        for (id, on) in [(BEFORE, page > 0), (AFTER, page + 1 < pages), (SMALLER, some), (LARGER, some), (FIT, some), (NUMBER, some)] { ui.set_enabled(id, on); }
        ui.set_item_enabled(MENUS, FILE, PRINT, some);
        for (i, on) in [(COPY, self.chosen.is_some() || self.web.is_some()), (ALL, some), (SEARCH, some), (SEARCH_ON, !self.search.hits.is_empty()), (SEARCH_BACK, !self.search.hits.is_empty())] { ui.set_item_enabled(MENUS, EDIT, i, on); }
        for (i, on) in [(ZOOM_IN, some), (ZOOM_OUT, some), (WIDTH, some), (FULL, some), (WHOLE, some), (LIST, !self.contents.is_empty()), (AS_TEXT, some)] { ui.set_item_enabled(MENUS, VIEW, i, on); }
        for (i, on) in [(NEXT, page + 1 < pages), (PREVIOUS, page > 0), (FIRST, some), (LAST, some), (TO_PAGE, some), (BACK, !self.back.is_empty())] { ui.set_item_enabled(MENUS, GO, i, on); }
    }

    /// Where the handle of the bar at the side is: from, to. None: everything is seen.
    fn handle(&self) -> Option<(i32, i32)> {
        let v = self.view.as_ref()?;
        let ((at, all), h) = (v.down(), v.room().1);
        if all <= h as i64 { return None; }
        let long = ((h as i64 * h as i64 / all) as i32).max(v.fine(24)).min(h);
        let from = ((h - long) as i64 * at / (all - h as i64)) as i32;
        Some((from, from + long))
    }

    /// Changes what is seen, and draws what is new of it.
    fn change(&mut self, cx: &mut Cx, f: impl FnOnce(&mut View)) {
        let Some(v) = &mut self.view else { return };
        let (was, k, mid) = (v.origin(), v.k(), (v.room().0 / 2, v.room().1 / 2));
        let old = v.hit(mid.0, mid.1, true);
        f(v);
        let parts = v.parts();
        if v.k() != k {
            // What was there is shown larger or smaller until the pages are drawn.
            let grown = old.and_then(|(p, x, y)| v.on_screen(p, [x, y, x, y])).map(|a| (mid, v.k() / k, (a.x0, a.y0)));
            self.screen.renew(v.room(), &parts, grown);
        } else if v.origin() != was {
            let now = v.origin();
            self.screen.moved(now.0 - was.0, now.1 - was.1, &parts);
        } else { return; }
        self.refresh(cx);
    }
    fn zoom(&mut self, cx: &mut Cx, z: Zoom) { let y = self.view.as_ref().map_or(0, |v| v.room().1 / 2); self.change(cx, |v| v.set_zoom(z, y)); }
    fn step(&mut self, cx: &mut Cx, larger: bool) { let y = self.view.as_ref().map_or(0, |v| v.room().1 / 2); self.change(cx, |v| v.step(larger, y)); }
    fn scroll(&mut self, cx: &mut Cx, x: i32, y: i64) { self.change(cx, |v| { v.scroll(x, y); }); }
    /// To another page; where it was is remembered for `Back` if `far`.
    fn go(&mut self, cx: &mut Cx, page: usize, down: f32, far: bool) {
        let Some(v) = &self.view else { return };
        if far { if let Some((p, _, y)) = v.hit(0, 0, true) { if self.back.len() > 50 { self.back.remove(0); } self.back.push((p, y)); } }
        self.change(cx, |v| v.show(page.min(v.pages().max(1) - 1), down));
        self.able(cx.ui);
    }
    fn turn(&mut self, cx: &mut Cx, on: bool) {
        let Some(v) = &self.view else { return };
        let page = v.page();
        if let Some(p) = if on { Some(page + 1).filter(|p| *p < v.pages()) } else { page.checked_sub(1) } { self.go(cx, p, 0.0, false); }
    }

    /// Begins to look for a text, at the page that is seen.
    fn look_for(&mut self, cx: &mut Cx, text: &str) {
        let Some((v, d)) = self.view.as_ref().zip(self.doc.as_mut()) else { return };
        if text == self.search.text && !self.search.done.is_empty() && (self.search.left < self.search.done.len()) { return self.next_hit(cx, true); }
        d.forget(|q| matches!(q, Question::Find(..)));
        let n = v.pages();
        self.search = Search { text: String::from(text), hits: Vec::new(), at: None, done: alloc::vec![false; n], left: n, first: v.page(), go: false };
        if text.trim().is_empty() { self.search.left = 0; } else { d.ask(Question::Find(v.page(), String::from(text))); }
        self.counted(cx.ui);
        self.show(cx.ui);
    }
    /// The page after `page` is searched next, round the end to the one where it began.
    fn look_on(&mut self, page: usize) {
        let n = self.search.done.len();
        let next = (page + 1) % n;
        if self.search.left == 0 || self.search.done[next] { log(&format!("found {} time(s) on {} page(s)", self.search.hits.len(), n)); return; }
        if let Some(d) = &mut self.doc { d.ask(Question::Find(next, self.search.text.clone())); }
    }
    fn counted(&mut self, ui: &mut Ui) {
        let s = &self.search;
        let more = if s.left > 0 { "\u{2026}" } else { "" };
        let t = match (s.at, s.hits.len()) { (Some(i), n) => [ui.tf("{} of {}", &[&(i + 1), &n]).as_str(), more].concat(), _ if s.text.trim().is_empty() => String::new(), _ if s.left > 0 => String::from(ui.tr("Searching\u{2026}")), _ => String::from(ui.tr("Not found")) };
        if ui.text(COUNT) != t { ui.set_text(COUNT, &t); }
        for id in [FIND_BEFORE, FIND_NEXT] { ui.set_enabled(id, !s.hits.is_empty()); }
    }
    fn next_hit(&mut self, cx: &mut Cx, on: bool) {
        let n = self.search.hits.len();
        if n == 0 { return; }
        self.search.at = Some(match self.search.at { Some(i) if on => (i + 1) % n, Some(i) => (i + n - 1) % n, None => 0 });
        self.search.go = true;
        self.counted(cx.ui);
        self.show_hit(cx);
        self.show(cx.ui);
    }
    /// Brings the hit that counts into view. The words of its page say where it is.
    fn show_hit(&mut self, cx: &mut Cx) {
        let Some((page, a, b)) = self.search.at.and_then(|i| self.search.hits.get(i)).copied() else { return };
        match self.words.get(&page) {
            Some(l) => {
                self.search.go = false;
                let Some(r) = words::places(l, a, b).first().copied() else { return };
                self.change(cx, |v| v.reveal(page, r));
            }
            None => if let Some(d) = &mut self.doc { d.ask_first(Question::Text(page)); },
        }
    }
    fn show_find(&mut self, cx: &mut Cx, on: bool) {
        if self.view.is_none() { return; }
        self.find = on;
        if !on { if let Some(d) = &mut self.doc { d.forget(|q| matches!(q, Question::Find(..))); } self.search = Search::default(); cx.ui.set_text(FIND, ""); }
        self.lay(cx.ui);
        self.counted(cx.ui);
        self.refresh(cx);
        cx.ui.focus(if on { Some(FIND) } else { None });
    }

    /// The letters under a place of the window: page, and between which two of them.
    fn letter(&self, x: i32, y: i32) -> Option<(usize, usize)> {
        let (page, px, py) = self.view.as_ref()?.hit(x, y, true)?;
        Some((page, words::between(self.words.get(&page)?, px, py)?))
    }
    fn link(&self, x: i32, y: i32) -> Option<&Link> {
        let (page, px, py) = self.view.as_ref()?.hit(x, y, false)?;
        self.links.get(&page)?.iter().rev().find(|l| px >= l.at[0] && px < l.at[2] && py >= l.at[1] && py < l.at[3])
    }
    fn choose(&mut self, ui: &mut Ui, c: Option<(usize, usize, usize)>) { let c = c.filter(|c| c.1 < c.2); if c != self.chosen || self.web.is_some() { (self.chosen, self.web) = (c, None); self.show(ui); } }
    /// The end of what is selected follows the pointer, on the page where it began.
    fn extend(&mut self, ui: &mut Ui) {
        let Some((page, _, _)) = self.chosen.or(Some((self.press_page(), 0, 0))) else { return };
        if let Some((p, i)) = self.letter(self.pointer.0, self.pointer.1) {
            let i = if p < page { 0 } else if p > page { self.words.get(&page).map_or(0, |l| l.len()) } else { i };
            self.choose(ui, Some((page, self.anchor.min(i), self.anchor.max(i))));
        }
    }
    fn press_page(&self) -> usize { self.view.as_ref().and_then(|v| v.hit(self.press.1, self.press.2, true)).map_or(0, |h| h.0) }

    fn pointer(&mut self, cx: &mut Cx, x: i32, y: i32, phase: Phase, buttons: u8) {
        let a = cx.ui.place(PAGE).unwrap_or(self.area(cx.ui));
        // The pages count in the screen's pixels.
        let near = |v: i32| self.view.as_ref().map_or(v, |w| w.fine(v));
        let (px, py, bar) = (near(x - a.x), near(y - a.y), near(a.w - BAR));
        let (keep, few, more) = (i64::from(near(KEEP)), near(3), near(5));
        self.pointer = (px, py);
        match phase {
            Phase::Down if a.contains(x, y) && !self.text => {
                cx.ui.focus(None);
                if px >= bar {
                    let Some((from, to)) = self.handle() else { return };
                    if py < from || py >= to { let by = self.view.as_ref().map_or(0, |v| v.room().1 as i64 - keep); return self.scroll(cx, 0, if py < from { -by } else { by }); }
                    self.held = Held::Bar(py - from);
                    return;
                }
                let now = uptime_ms();
                // The system counts presses; before ABI 1.44 it did not.
                let twice = match cx.ui.press_count() { 0 => now.saturating_sub(self.press.0) < AGAIN_MS && (px - self.press.1).abs() < more && (py - self.press.2).abs() < more, n => n == 2 };
                self.press = (now, px, py);
                let Some((page, i)) = self.letter(px, py) else { self.held = Held::Nothing; return self.choose(cx.ui, None) };
                self.anchor = i;
                self.held = Held::Text;
                let c = twice.then(|| { let (a, b) = words::word(&self.words[&page], i); (page, a, b) });
                if c.is_some() { self.held = Held::Nothing; }
                self.choose(cx.ui, c);
            }
            Phase::Move if buttons & 1 != 0 => match self.held {
                Held::Bar(at) => {
                    let Some((from, to)) = self.handle() else { return };
                    let way = (self.view.as_ref().map_or(1, |v| v.room().1) - (to - from)).max(1);
                    self.change(cx, |v| v.down_to((py - at) as f32 / way as f32));
                }
                Held::Text if (px - self.press.1).abs() > few || (py - self.press.2).abs() > few => { self.held = Held::Drag; self.extend(cx.ui); }
                Held::Drag => self.extend(cx.ui),
                _ => {}
            },
            _ => {
                let was = core::mem::replace(&mut self.held, Held::Nothing);
                if was == Held::Drag { if let Some(c) = self.chosen { log(&format!("selected {} letter(s)", c.2 - c.1)); } return; }
                // A click that selected nothing may be on a link.
                if phase != Phase::Up || self.text || !a.contains(x, y) || !matches!(was, Held::Text | Held::Nothing) || self.chosen.is_some() { return; }
                match self.link(px, py).map(|l| l.to.clone()) {
                    Some(Target::Page(p, down)) => { log(&format!("link to page {}", p + 1)); self.go(cx, p, down, true); }
                    Some(Target::Web(w)) => { log("web link"); self.web = Some(w); self.show(cx.ui); }
                    None => {}
                }
            }
        }
    }

    fn copy(&mut self, cx: &mut Cx) {
        let t = match (&self.web, self.chosen) {
            (Some(w), _) => w.clone(),
            (None, Some((p, a, b))) => match self.words.get(&p) { Some(l) => words::text(l, a, b), None => return },
            _ => return,
        };
        match cx.copy(&t) { Ok(()) => log(&format!("copied {} letter(s)", t.chars().count())), Err(e) => cx.ui.set_text(STATUS, &cx.ui.tf("Cannot copy: {}", &[&cx.ui.tr(e.text())])) }
    }
    fn choose_page(&mut self, ui: &mut Ui) { if let Some(p) = self.view.as_ref().map(|v| v.page()) { if let Some(n) = self.words.get(&p).map(|l| l.len()) { self.choose(ui, Some((p, 0, n))); log(&format!("selected {} letter(s)", n)); } } }
    fn set_text(&mut self, cx: &mut Cx, on: bool) {
        self.text = on && self.view.is_some();
        self.lay(cx.ui);
        self.write_out(cx.ui);
        cx.ui.focus(if self.text { Some(WORDS) } else { None });
        log(if self.text { "as text" } else { "as pages" });
        self.refresh(cx);
    }
    fn set_list(&mut self, cx: &mut Cx, on: bool) {
        self.list = on && !self.contents.is_empty();
        self.said.0 = usize::MAX;
        self.lay(cx.ui);
        self.refresh(cx);
        cx.ui.focus(if self.list { Some(CONTENTS) } else { None });
    }
    fn unlock(&mut self, cx: &mut Cx) {
        if !self.locked || cx.ui.secret(PASSWORD).is_empty() { return; }
        if let Some(d) = &mut self.doc { d.unlock(cx.ui.secret(PASSWORD)); }
        cx.ui.set_text(PASSWORD, "");
    }

    fn key(&mut self, cx: &mut Cx, k: Key) {
        let Some(v) = &self.view else { return };
        let (page, room, step) = (v.room().1 as i64 - v.fine(KEEP) as i64, v.room(), v.fine(STEP) as i64);
        let wide = v.parts().first().is_some_and(|p| p.of.w() < v.size(p.page).0);
        match k {
            Key::Char('+' | '=') => self.step(cx, true),
            Key::Char('-') => self.step(cx, false),
            Key::Char('0') => self.zoom(cx, Zoom::Width),
            Key::Char('1') => self.zoom(cx, Zoom::At(100)),
            Key::Char('2') => self.zoom(cx, Zoom::Page),
            Key::Char('c' | 'C') => { let on = !self.list; self.set_list(cx, on); }
            Key::Char('t' | 'T') => { let on = !self.text; self.set_text(cx, on); }
            Key::Char('/') => self.show_find(cx, true),
            Key::Escape if self.text => self.set_text(cx, false),
            Key::Escape if self.find => self.show_find(cx, false),
            Key::Escape => self.choose(cx.ui, None),
            Key::Backspace => if let Some((p, y)) = self.back.pop() { self.go(cx, p, y + self.view.as_ref().map_or(GAP, |v| v.fine(GAP)) as f32 / self.view.as_ref().map_or(1.0, |v| v.k()), false); },
            Key::Down => self.scroll(cx, 0, step),
            Key::Up => self.scroll(cx, 0, -step),
            Key::PageDown | Key::Char(' ') => self.scroll(cx, 0, page),
            Key::PageUp => self.scroll(cx, 0, -page),
            Key::Right if wide => self.scroll(cx, room.0 / 8, 0),
            Key::Left if wide => self.scroll(cx, -room.0 / 8, 0),
            Key::Right => self.turn(cx, true),
            Key::Left => self.turn(cx, false),
            Key::Home => self.go(cx, 0, 0.0, false),
            Key::End => self.scroll(cx, 0, i64::MAX / 2),
            _ => {}
        }
    }
}

impl App for Viewer {
    fn title(&self) -> &str { if self.first.is_empty() { "PDF Viewer" } else { split(&self.first).1 } }
    fn words(&self) -> Words { TEXTS }
    fn size(&self) -> (u32, u32) { (760, 640) }
    // No larger: the window, the pages in it and what comes of them have to fit into the memory an app has.
    fn size_limits(&self) -> Option<((u32, u32), (u32, u32))> { Some(((520, 320), (1024, 960))) }

    fn build(&mut self, ui: &mut Ui) {
        self.top = ui.app_menus(MENUS, alloc::vec![
            ui.menu("File", &["Open...\tCtrl+O", "-", "Print...\tCtrl+P", "-", "Close\tCtrl+W"]),
            ui.menu("Edit", &["Copy\tCtrl+C", "Select Page\tCtrl+A", "-", "Find...\tCtrl+F", "Find Next\tCtrl+G", "Find Previous\tCtrl+D"]),
            ui.menu("View", &["Larger\t+", "Smaller\t-", "Fit Width\t0", "Full Size\t1", "Whole Page\t2", "-", "Contents\tC", "As Text\tT"]),
            ui.menu("Go", &["Next Page\tRight", "Previous Page\tLeft", "-", "First Page\tHome", "Last Page\tEnd", "-", "To Page...\tCtrl+L", "Back\tBackspace"])]);
        let none = Rect::new(0, 0, 0, 0);
        ui.list(CONTENTS, none, Vec::new());
        ui.set_caption(CONTENTS, ui.tr("Contents"));
        ui.text_field(FIND, none, ui.tr("Find in this document"));
        let (back, on) = if ui.mirrored() { (">", "<") } else { ("<", ">") };
        ui.button(FIND_BEFORE, none, back);
        ui.set_about(FIND_BEFORE, ui.tr("Previous place"));
        ui.button(FIND_NEXT, none, on);
        ui.set_about(FIND_NEXT, ui.tr("Next place"));
        ui.button(FIND_DONE, none, ui.tr("Done"));
        ui.label(COUNT, none, "");
        ui.image(PAGE, none, 0, 0, Vec::new(), "");
        ui.text_view(WORDS, none, "");
        ui.label(ASK, none, "");
        ui.secret_field(PASSWORD, none, ui.tr("Password"));
        ui.button(UNLOCK, none, ui.tr("Open"));
        ui.text_field(NUMBER, none, ui.tr("Page"));
        ui.label(STATUS, none, "");
        ui.button(BEFORE, none, ui.tr("Previous"));
        ui.button(AFTER, none, ui.tr("Next"));
        ui.button(SMALLER, none, "\u{2212}");
        ui.set_about(SMALLER, ui.tr("Smaller"));
        ui.button(LARGER, none, "+");
        ui.set_about(LARGER, ui.tr("Larger"));
        ui.button(FIT, none, ui.tr("Fit"));
        self.screen.colours(desk(ui));
        self.lay(ui);
        self.show(ui);
        log("ready");
    }

    fn resized(&mut self, ui: &mut Ui, w: u32, h: u32) {
        self.lay(ui);
        self.show(ui);
        log(&format!("window {}x{}", w, h));
    }

    fn lifecycle(&mut self, cx: &mut Cx, s: State) {
        if s == State::Running && !self.first.is_empty() { let p = core::mem::take(&mut self.first); self.open(cx, &p); }
    }

    fn event(&mut self, cx: &mut Cx, e: &Event) {
        match *e {
            // What has the keyboard has the keys; but not all of them mean something in the text of a page.
            Event::Key(k) => match cx.ui.focused() {
                Some(MENUS | NUMBER | PASSWORD | CONTENTS) if k != Key::Escape => {}
                Some(FIND) if k != Key::Escape => {}
                Some(WORDS) if !matches!(k, Key::Escape | Key::Left | Key::Right | Key::Char(_)) => {}
                Some(BEFORE..=FIT | FIND_BEFORE..=FIND_DONE | UNLOCK) if matches!(k, Key::Enter | Key::Char(' ') | Key::Tab | Key::BackTab) => {}
                Some(MENUS | NUMBER | CONTENTS) => { cx.ui.focus(None); }
                _ => self.key(cx, k),
            },
            Event::Scroll { x, y, by } if self.area(cx.ui).contains(x, y) && !self.text => { let step = self.view.as_ref().map_or(STEP, |v| v.fine(STEP)); self.scroll(cx, 0, by as i64 * step as i64) }
            Event::Pointer(p) => self.pointer(cx, p.x, p.y, p.phase, p.buttons),
            Event::Drop { token, .. } => if let Ok(p) = cx.take_drop(token) { log("file dropped"); self.open(cx, &p); },
            _ => {}
        }
    }

    fn action(&mut self, cx: &mut Cx, a: Action) {
        match a {
            Action::Pressed(BEFORE) | Action::Menu(MENUS, GO, PREVIOUS) => self.turn(cx, false),
            Action::Pressed(AFTER) | Action::Menu(MENUS, GO, NEXT) => self.turn(cx, true),
            Action::Pressed(SMALLER) | Action::Menu(MENUS, VIEW, ZOOM_OUT) => self.step(cx, false),
            Action::Pressed(LARGER) | Action::Menu(MENUS, VIEW, ZOOM_IN) => self.step(cx, true),
            Action::Pressed(FIT) | Action::Menu(MENUS, VIEW, WIDTH) => self.zoom(cx, Zoom::Width),
            Action::Menu(MENUS, VIEW, FULL) => self.zoom(cx, Zoom::At(100)),
            Action::Menu(MENUS, VIEW, WHOLE) => self.zoom(cx, Zoom::Page),
            Action::Menu(MENUS, VIEW, LIST) => { let on = !self.list; self.set_list(cx, on); }
            Action::Menu(MENUS, VIEW, AS_TEXT) => { let on = !self.text; self.set_text(cx, on); }
            Action::Menu(MENUS, GO, FIRST) => self.go(cx, 0, 0.0, false),
            Action::Menu(MENUS, GO, LAST) => { let n = self.view.as_ref().map_or(1, |v| v.pages()); self.go(cx, n - 1, 0.0, false); }
            Action::Menu(MENUS, GO, BACK) => self.key(cx, Key::Backspace),
            Action::Menu(MENUS, GO, TO_PAGE) => { cx.ui.set_text(NUMBER, ""); cx.ui.focus(Some(NUMBER)); }
            Action::Submitted(NUMBER) => {
                let n = cx.ui.text(NUMBER).trim().parse::<usize>().ok();
                cx.ui.focus(None);
                if let Some(n) = n.filter(|n| *n > 0) { self.go(cx, n - 1, 0.0, true); }
                self.said.0 = usize::MAX;
                self.show(cx.ui);
            }
            Action::Selected(CONTENTS, i) | Action::Activated(CONTENTS, i) => if let Some((p, down)) = self.contents.get(i).and_then(|e| e.to) { self.go(cx, p, down, matches!(a, Action::Activated(..))); },
            Action::Menu(MENUS, EDIT, SEARCH) => self.show_find(cx, true),
            Action::Pressed(FIND_DONE) => self.show_find(cx, false),
            Action::Submitted(FIND) => { let t = String::from(cx.ui.text(FIND)); self.look_for(cx, &t); }
            Action::Pressed(FIND_NEXT) | Action::Menu(MENUS, EDIT, SEARCH_ON) => self.next_hit(cx, true),
            Action::Pressed(FIND_BEFORE) | Action::Menu(MENUS, EDIT, SEARCH_BACK) => self.next_hit(cx, false),
            Action::Menu(MENUS, EDIT, COPY) => self.copy(cx),
            Action::Menu(MENUS, EDIT, ALL) => self.choose_page(cx.ui),
            Action::Submitted(PASSWORD) | Action::Pressed(UNLOCK) => self.unlock(cx),
            Action::Menu(MENUS, FILE, OPEN) => {
                let dir = if self.path.is_empty() { format!("{}/Documents", aurora_sdk::home().trim_end_matches('/')) } else { String::from(split(&self.path).0) };
                cx.open_dialog(OPENED, Mode::Open, &if fs::exists(&dir) { dir } else { aurora_sdk::home() });
            }
            Action::Menu(MENUS, FILE, PRINT) => {
                if self.view.is_none() { return; }
                match cx.print(&self.path) {
                    Ok(()) => log("print sheet"),
                    Err(e) => { log(&format!("print: {}", e.text())); cx.ui.set_text(STATUS, &cx.ui.tf("Cannot print: {}", &[&cx.ui.tr(if e == Errno::NoSys { "this system has no print sheet" } else { e.text() })])); }
                }
            }
            Action::Menu(MENUS, FILE, QUIT) => { log("close"); cx.quit(); }
            _ => {}
        }
    }

    fn file_chosen(&mut self, cx: &mut Cx, _tag: u32, path: Option<String>) { if let Some(p) = path { self.open(cx, &p); } }

    fn work(&mut self, cx: &mut Cx) -> bool {
        let mut new = false;
        // A few answers at a time; keys and clicks count in between.
        for _ in 0..4 {
            let Some(s) = self.doc.as_mut().and_then(|d| d.step()) else { break };
            new |= matches!(s, Said::Picture { .. });
            self.heard(cx, s);
        }
        if new { self.refresh(cx); }
        self.doc.as_ref().is_some_and(|d| d.eager())
    }
    fn waits(&self) -> Option<u32> { self.doc.as_ref().and_then(|d| d.waits()) }

    fn tick(&mut self, cx: &mut Cx, now_ms: u64) {
        // What is seen after the window got another size, or the system another look.
        let c = desk(cx.ui);
        self.screen.colours(c);
        if self.view.as_ref().is_some_and(|v| !self.screen.missing(&v.parts()).is_empty()) && self.doc.as_ref().is_some_and(|d| !d.busy()) { self.refresh(cx); }
        // The pointer is held above or below the pages: they move along.
        if self.held == Held::Drag {
            let (y, h, most) = (self.pointer.1, self.view.as_ref().map_or(0, |v| v.room().1), self.view.as_ref().map_or(80, |v| v.fine(80)));
            let by = if y < 0 { y } else if y > h { y - h } else { 0 };
            if by != 0 { self.scroll(cx, 0, by.clamp(-most, most) as i64); self.extend(cx.ui); }
        }
        while let Some(c) = self.watch.as_mut().and_then(|w| w.next()) {
            if c.path == self.path && matches!(c.what, What::Changed | What::Made | What::Moved { .. }) { self.look_at = Some(now_ms + LOOK_MS); }
        }
        if self.look_at.is_some_and(|t| now_ms >= t) && !self.path.is_empty() {
            log("the file changed");
            if let Some(v) = &self.view { if let Some((p, _, y)) = v.hit(0, 0, true) { self.place = Some((p, y, v.zoom)); } }
            let p = self.path.clone();
            self.open(cx, &p);
        }
    }
}
/// How many of the screen's pixels the pages have, beside the bar.
fn room(ui: &Ui, a: Rect) -> (i32, i32) { (ui.pixels((a.w - BAR).max(1) as u32) as i32, ui.pixels(a.h.max(1) as u32) as i32) }
/// What is beside the pages.
fn desk(ui: &Ui) -> u32 { ui.theme.palette().bg & 0xFF_FFFF }

fn main() -> i32 {
    let first = aurora_sdk::args().into_iter().next().unwrap_or_default();
    // A path that does not start at the root is in the folder it was started from.
    let first = if first.is_empty() || first.starts_with('/') { first } else { format!("{}/{}", aurora_sdk::started_in().trim_end_matches('/'), first) };
    aurora_sdk::run(&mut Viewer { first, path: String::new(), doc: None, view: None, screen: Screen::new(0xFF_FFFF, 0), why: String::new(), locked: false, place: None, watch: None, look_at: None,
        contents: Vec::new(), list: false, text: false, words: BTreeMap::new(), links: BTreeMap::new(), chosen: None, anchor: 0, press: (0, 0, 0), pointer: (0, 0), held: Held::Nothing, web: None,
        find: false, search: Search::default(), back: Vec::new(), top: 0, said: (usize::MAX, 0) })
}
