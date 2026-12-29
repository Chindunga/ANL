//! Calculator: a line to type in, what it comes to, what was worked out before, and keys for the mouse.
//! What it works out is in `logic`, which is tested without a window.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_sdk::appkit::event::{Event, Key, Phase};
use aurora_sdk::appkit::ui::{Action, Column, Rect, Ui};
use aurora_sdk::appkit::words::Words;
use aurora_sdk::{log::Line, App, Cx};
use calculator_logic::{evaluate, pretty, starts_with_operator, Decimal, Why};
aurora_sdk::app_heap!();
aurora_sdk::entry!(main);

const MENUS: u16 = 1;
const TYPED: u16 = 2;
const RESULT: u16 = 3;
const BEFORE: u16 = 4;
/// The keys' numbers go on from here.
const KEYS: u16 = 10;

const COLUMNS: usize = 5;
/// What stands on a key, and what the screen reader says of it before that where the sign alone says too little.
const PAD: [(&str, &str); 25] = [
    ("7", ""), ("8", ""), ("9", ""), ("\u{F7}", "Divide by"), ("Del", "Delete the last sign"),
    ("4", ""), ("5", ""), ("6", ""), ("\u{D7}", "Times"), ("C", "Clear"),
    ("1", ""), ("2", ""), ("3", ""), ("\u{2212}", "Minus"), ("(", "Open bracket"),
    ("0", ""), (".", "Point"), ("%", "Per cent"), ("+", "Plus"), (")", "Close bracket"),
    ("\u{221A}", "Square root"), ("^", "To the power of"), ("\u{3C0}", "Pi"), ("ans", "The last result"), ("=", "Work out"),
];

/// Digits shown of a result; it is worked out with ten more.
const SHOWN: u32 = 20;
/// Results kept in the list.
const KEPT: usize = 100;

static TEXTS: Words = Words { languages: &["de", "fr", "ar", "he"], rows: &[
    &["Calculator", "Rechner", "Calculatrice", "الآلة الحاسبة", "מחשבון"],
    &["Copy the result", "Ergebnis kopieren", "Copier le résultat", "نسخ النتيجة", "העתקת התוצאה"],
    &["Clear the list", "Liste leeren", "Effacer la liste", "مسح القائمة", "ניקוי הרשימה"],
    &["Such as 12 \u{D7} (3 + 4)", "Etwa 12 \u{D7} (3 + 4)", "Par exemple 12 \u{D7} (3 + 4)", "مثل 12 \u{D7} (3 + 4)", "למשל 12 \u{D7} (3 + 4)"],
    &["Results", "Ergebnisse", "Résultats", "النتائج", "תוצאות"],
    // What the screen reader says of a key.
    &["Divide by", "Geteilt durch", "Divisé par", "قسمة على", "חלקי"],
    &["Delete the last sign", "Letztes Zeichen löschen", "Effacer le dernier signe", "حذف آخر رمز", "מחיקת הסימן האחרון"],
    &["Times", "Mal", "Fois", "ضرب", "כפול"],
    &["Minus", "Minus", "Moins", "ناقص", "פחות"],
    &["Open bracket", "Klammer auf", "Ouvrir la parenthèse", "فتح قوس", "סוגר פותח"],
    &["Point", "Komma", "Virgule", "الفاصلة العشرية", "נקודה עשרונית"],
    &["Per cent", "Prozent", "Pour cent", "بالمئة", "אחוז"],
    &["Plus", "Plus", "Plus", "زائد", "ועוד"],
    &["Close bracket", "Klammer zu", "Fermer la parenthèse", "إغلاق القوس", "סוגר סוגר"],
    &["Square root", "Quadratwurzel", "Racine carrée", "الجذر التربيعي", "שורש ריבועי"],
    &["To the power of", "Hoch", "Puissance", "أس", "בחזקת"],
    &["Pi", "Pi", "Pi", "باي", "פאי"],
    &["The last result", "Das letzte Ergebnis", "Le dernier résultat", "آخر نتيجة", "התוצאה האחרונה"],
    &["Work out", "Ausrechnen", "Calculer", "احسب", "חישוב"],
    // `calculator_logic::Why`.
    &["Something is missing", "Da fehlt etwas", "Il manque quelque chose", "هناك شيء ناقص", "משהו חסר"],
    &["Cannot read \u{201C}{}\u{201D} here", "„{}“ passt hier nicht", "« {} » n’a pas sa place ici", "“{}” ليس في مكانه", "“{}” אינו במקומו"],
    &["Too many brackets", "Zu viele Klammern", "Trop de parenthèses", "الأقواس كثيرة جدًا", "יותר מדי סוגריים"],
    &["Division by zero", "Division durch null", "Division par zéro", "قسمة على صفر", "חלוקה באפס"],
    &["There is no root of a negative number", "Negative Zahlen haben keine Wurzel", "Un nombre négatif n’a pas de racine", "لا جذر لعدد سالب", "אין שורש למספר שלילי"],
    &["Only whole powers up to 9999", "Nur ganze Potenzen bis 9999", "Seulement des puissances entières jusqu’à 9999", "أسس صحيحة حتى 9999 فقط", "רק חזקות שלמות עד 9999"],
    &["Too large", "Zu groß", "Trop grand", "كبير جدًا", "גדול מדי"],
] };

/// A number, or a line with some, with the sign people have between the whole and the rest where that is a comma.
fn written(ui: &Ui, t: &str) -> String { if ui.language().decimal == "," { t.replace('.', ",") } else { String::from(t) } }

struct Calculator {
    /// The results, the newest first: as they are shown, and the numbers.
    before: VecDeque<(String, Decimal)>,
    /// The last thing done was done with the mouse: then the line gets the keyboard back.
    by_mouse: bool,
    top: i32,
}

fn say(what: &str) { Line::new().s("calculator: ").s(what).say(); }

/// Where everything goes in a window of `w` x `h`: the keys at the bottom, and the list takes what is left.
fn places(w: i32, h: i32, top: i32) -> Vec<(u16, Rect)> {
    const M: i32 = 12;
    let (key, gap) = (34, 6);
    let rows = (PAD.len() / COLUMNS) as i32;
    let pad = rows * (key + gap) - gap;
    let mut at = Column::new(M, top + M, w - 2 * M, 8);
    let mut v = alloc::vec![(TYPED, at.next(32)), (RESULT, at.next(24))];
    let list = h - M - pad - 12 - at.y;
    v.push((BEFORE, at.next(list.max(24))));
    let mut keys = Column::new(M, h - M - pad, w - 2 * M, gap);
    for row in 0..rows {
        for (i, r) in keys.row(key, COLUMNS as i32).into_iter().enumerate() { v.push((KEYS + (row as usize * COLUMNS + i) as u16, r)); }
    }
    v
}

impl Calculator {
    fn last(&self) -> Decimal { self.before.front().map_or(Decimal::ZERO, |b| b.1) }

    /// While it is typed: what it comes to so far, or nothing.
    fn typed(&self, ui: &mut Ui) {
        let mut t = String::from(ui.text(TYPED));
        // An operator first: it goes on with the last result.
        if !self.before.is_empty() && t.chars().count() == 1 && starts_with_operator(&t) { t.insert_str(0, "ans"); ui.set_text(TYPED, &t); }
        let shown = match evaluate(&t, self.last()) { Ok(v) => written(ui, &format!("{} = {}", pretty(&t), v.text(SHOWN))), Err(_) => String::new() };
        ui.set_text(RESULT, &shown);
    }

    fn work_out(&mut self, ui: &mut Ui) {
        let t = String::from(ui.text(TYPED));
        match evaluate(&t, self.last()) {
            Ok(v) => {
                let line = written(ui, &format!("{} = {}", pretty(&t), v.text(SHOWN)));
                ui.set_text(TYPED, "");
                ui.set_text(RESULT, &line);
                self.before.push_front((line, v));
                self.before.truncate(KEPT);
                self.list(ui);
                say("a result");
            }
            Err(Why::Empty) => {}
            Err(e) => {
                let t = match e { Why::Unknown(c) => ui.tf("Cannot read \u{201C}{}\u{201D} here", &[&c]), e => String::from(ui.tr(&e.text())) };
                ui.set_text(RESULT, &t);
                say("no result"); }
        }
    }

    fn list(&self, ui: &mut Ui) { ui.set_items(BEFORE, self.before.iter().map(|b| b.0.clone()).collect()); }

    fn key(&mut self, ui: &mut Ui, n: usize) {
        match PAD.get(n).map(|k| k.0) {
            Some("=") => self.work_out(ui),
            Some("C") => { ui.set_text(TYPED, ""); ui.set_text(RESULT, ""); }
            Some("Del") => { ui.focus(Some(TYPED)); let mut t = String::from(ui.text(TYPED)); t.pop(); ui.set_text(TYPED, &t); self.typed(ui); }
            Some(sign) => { ui.insert(TYPED, &written(ui, sign)); self.typed(ui); }
            None => {}
        }
        if self.by_mouse { ui.focus(Some(TYPED)); }
    }

    fn copy(&self, cx: &mut Cx) {
        if let Some(b) = self.before.front() { let done = cx.copy(&written(cx.ui, &b.1.text(SHOWN))).is_ok(); say(if done { "copied" } else { "not copied" }); }
    }
}

impl App for Calculator {
    fn title(&self) -> &str { "Calculator" }
    fn words(&self) -> Words { TEXTS }
    fn size(&self) -> (u32, u32) { (320, 440) }
    fn size_limits(&self) -> Option<((u32, u32), (u32, u32))> { Some(((260, 360), (640, 900))) }

    fn build(&mut self, ui: &mut Ui) {
        self.top = ui.app_menus(MENUS, alloc::vec![ui.menu("Calculator", &["Copy the result", "Clear the list", "-", "Close\tCtrl+W"])]);
        let (w, h) = ui.size();
        for (id, r) in places(w as i32, h as i32, self.top) {
            match id {
                TYPED => { ui.text_field(id, r, ui.tr("Such as 12 \u{D7} (3 + 4)")); }
                RESULT => { ui.label(id, r, ""); }
                BEFORE => { ui.list(id, r, Vec::new()); ui.set_caption(id, ui.tr("Results")); }
                _ => {
                    let (sign, name) = PAD[(id - KEYS) as usize];
                    ui.button(id, r, &written(ui, sign));
                    // Digits stand the same way round in every language.
                    ui.set_mirrored(id, false);
                    ui.set_about(id, ui.tr(name));
                }
            }
        }
        self.list(ui);
        ui.focus(Some(TYPED));
        say("ready");
    }

    fn resized(&mut self, ui: &mut Ui, w: u32, h: u32) { for (id, r) in places(w as i32, h as i32, self.top) { ui.set_rect(id, r); } }

    fn event(&mut self, cx: &mut Cx, e: &Event) {
        match e {
            Event::Pointer(p) if p.phase == Phase::Down => self.by_mouse = true,
            Event::Key(k) => {
                self.by_mouse = false;
                match k {
                    Key::Escape => { cx.ui.set_text(TYPED, ""); cx.ui.set_text(RESULT, ""); }
                    // With nothing typed, the result is what there is to copy.
                    Key::Ctrl('c') if cx.ui.text(TYPED).is_empty() => self.copy(cx),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn action(&mut self, cx: &mut Cx, a: Action) {
        match a {
            Action::Edited(TYPED) => self.typed(cx.ui),
            Action::Submitted(TYPED) => self.work_out(cx.ui),
            Action::Pressed(id) if id >= KEYS => self.key(cx.ui, (id - KEYS) as usize),
            // A result from the list goes into the line.
            Action::Activated(BEFORE, n) => if let Some(b) = self.before.get(n) {
                let v = written(cx.ui, &b.1.text(SHOWN));
                cx.ui.insert(TYPED, &if b.1.is_negative() { format!("({})", v) } else { v });
                self.typed(cx.ui);
                cx.ui.focus(Some(TYPED));
            },
            Action::Menu(MENUS, 0, 0) => self.copy(cx),
            Action::Menu(MENUS, 0, 1) => { self.before.clear(); self.list(cx.ui); cx.ui.set_text(RESULT, ""); }
            Action::Menu(MENUS, 0, 3) => cx.quit(),
            _ => {}
        }
    }
}

fn main() -> i32 { aurora_sdk::run(&mut Calculator { before: VecDeque::new(), by_mouse: false, top: 0 }) }
