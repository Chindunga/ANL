//! Clock: the time here and elsewhere, a timer that tells when it is over, and a stopwatch. What it counts is in `logic`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_sdk::appkit::theme::Theme;
use aurora_sdk::appkit::ui::{Action, Rect, Ui};
use aurora_sdk::appkit::words::Words;
use aurora_sdk::{fs, log::Line, sound, time, App, Cx, Notice};
use clocks_logic::{apart, digits, left_written, read, written, Stopwatch, Timer};
aurora_sdk::app_heap!();
aurora_sdk::entry!(main);

const MENUS: u16 = 1;
const PAGE: u16 = 2;
const FACE: u16 = 3;
const NOTE: u16 = 4;
const TYPED: u16 = 5;
const LIST: u16 = 6;
const LEFT: u16 = 7;
const RIGHT: u16 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page { World, Timer, Stopwatch }
const PAGES: [(Page, &str); 3] = [(Page::World, "World clocks"), (Page::Timer, "Timer"), (Page::Stopwatch, "Stopwatch")];

const DIGITS: usize = 54;
/// The number of the notification that the timer is over, and its buttons.
const OVER: u32 = 1;
const OVER_BUTTONS: [&str; 2] = ["Stop", "1 more minute"];
/// How long it rings if nobody stops it, and how often it begins again.
const RINGS_MS: u64 = 60_000;
const AGAIN_MS: u64 = 5_000;
/// Places kept.
const MOST: usize = 24;
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

static TEXTS: Words = Words { languages: &["de", "fr", "ar", "he"], rows: &[
    &["Clock", "Uhr", "Horloge", "الساعة", "שעון"],
    &["World clocks", "Weltuhren", "Horloges mondiales", "ساعات العالم", "שעוני עולם"],
    &["Timer", "Timer", "Minuteur", "المؤقت", "טיימר"],
    &["Stopwatch", "Stoppuhr", "Chronomètre", "ساعة الإيقاف", "שעון עצר"],
    &["Monday", "Montag", "Lundi", "الاثنين", "יום שני"],
    &["Tuesday", "Dienstag", "Mardi", "الثلاثاء", "יום שלישי"],
    &["Wednesday", "Mittwoch", "Mercredi", "الأربعاء", "יום רביעי"],
    &["Thursday", "Donnerstag", "Jeudi", "الخميس", "יום חמישי"],
    &["Friday", "Freitag", "Vendredi", "الجمعة", "יום שישי"],
    &["Saturday", "Samstag", "Samedi", "السبت", "שבת"],
    &["Sunday", "Sonntag", "Dimanche", "الأحد", "יום ראשון"],
    &["A city, such as Tokyo", "Eine Stadt, etwa Tokyo", "Une ville, comme Tokyo", "مدينة، مثل Tokyo", "עיר, למשל Tokyo"],
    &["Minutes, or 1:30, or 45 s", "Minuten, 1:30 oder 45 s", "Minutes, 1:30 ou 45 s", "دقائق، أو 1:30، أو 45 s", "דקות, 1:30 או 45 s"],
    &["Places", "Orte", "Lieux", "الأماكن", "מקומות"],
    &["Rounds", "Runden", "Tours", "الدورات", "הקפות"],
    &["Hold", "Anhalten", "Pause", "إيقاف مؤقت", "השהיה"],
    &["Go on", "Weiter", "Reprendre", "متابعة", "המשך"],
    &["Round", "Runde", "Tour", "دورة", "הקפה"],
    &["Clear", "Zurücksetzen", "Réinitialiser", "تصفير", "איפוס"],
    &["the same time", "gleiche Zeit", "même heure", "الوقت نفسه", "אותה שעה"],
    &["Type a city first", "Bitte zuerst eine Stadt eingeben", "Saisissez d’abord une ville", "اكتب مدينة أولًا", "יש להקליד עיר תחילה"],
    &["No such place; try a larger city near it", "Nicht gefunden; bitte eine größere Stadt in der Nähe", "Lieu inconnu ; essayez une plus grande ville voisine", "لا يوجد مكان كهذا؛ جرّب مدينة أكبر قربه", "אין מקום כזה; כדאי לנסות עיר גדולה בסביבה"],
    &["It is there already", "Der Ort ist schon da", "Il y est déjà", "موجود من قبل", "המקום כבר ברשימה"],
    &["There are as many places as fit", "Mehr Orte passen nicht", "Il n’y a plus de place", "لا مكان للمزيد", "אין מקום לעוד"],
    &["{} added", "{} hinzugefügt", "{} ajouté", "أُضيف {}", "{} נוסף"],
    &["{} removed", "{} entfernt", "{} retiré", "أُزيل {}", "{} הוסר"],
    &["Set to {}", "Gestellt auf {}", "Réglé sur {}", "ضُبط على {}", "כוון ל־{}"],
    &["Say how long: 5 (minutes), 1:30 or 45 s", "Wie lange? 5 (Minuten), 1:30 oder 45 s", "Quelle durée ? 5 (minutes), 1:30 ou 45 s", "حدد المدة: 5 (دقائق) أو 1:30 أو 45 s", "כמה זמן? 5 (דקות), 1:30 או 45 s"],
    &["1 more minute", "1 Minute mehr", "1 minute de plus", "دقيقة أخرى", "עוד דקה"],
    &["{} is over", "{} sind um", "{} écoulées", "انتهت {}", "{} חלפו"],
] };

struct Clocks {
    page: Page,
    /// Names of time zones.
    places: Vec<String>,
    watch: Stopwatch,
    timer: Timer,
    now: u64,
    /// What stands on the face and in the list, so that only what changed is drawn.
    face: String,
    rows: Vec<String>,
    theme: Option<Theme>,
    top: i32,
    /// The timer is over, and rings: until when, and when it begins again.
    rings: Option<(u64, u64)>,
}

fn say(what: &str) { Line::new().s("clocks: ").s(what).say(); }
fn kept() -> String { format!("{}/places", aurora_sdk::prefs_dir("clocks")) }
/// `America/New_York` is New York for people.
fn city(zone: &str) -> String { zone.rsplit('/').next().unwrap_or(zone).replace('_', " ") }

/// The places a word means: those that begin with it first.
fn found(word: &str) -> Vec<&'static str> {
    let w = word.trim().to_lowercase();
    if w.is_empty() { return Vec::new(); }
    let mut v: Vec<(bool, &str)> = time::zones::names().filter_map(|n| { let c = city(n).to_lowercase(); (c.contains(&w) || n.to_lowercase() == w).then_some((!c.starts_with(&w), n)) }).collect();
    v.sort();
    v.into_iter().map(|p| p.1).collect()
}

fn places(w: i32, h: i32, top: i32) -> [(u16, Rect); 7] {
    let m = 14;
    let wide = w - 2 * m;
    let face = top + 52;
    let line = face + DIGITS as i32 + 10;
    let half = (wide - 8) / 2;
    [(PAGE, Rect::new(m, top + 12, wide, 28)), (FACE, Rect::new(m, face, wide, DIGITS as i32)), (NOTE, Rect::new(m, line, wide, 20)), (TYPED, Rect::new(m, line + 28, wide, 30)),
     (LEFT, Rect::new(m, line + 66, half, 30)), (RIGHT, Rect::new(m + half + 8, line + 66, half, 30)), (LIST, Rect::new(m, line + 106, wide, (h - m - line - 106).max(24)))]
}

impl Clocks {
    fn turn_to(&mut self, ui: &mut Ui, page: Page) {
        self.page = page;
        (self.face, self.rows) = (String::new(), alloc::vec![String::new()]);
        ui.select(PAGE, PAGES.iter().position(|p| p.0 == page));
        ui.set_text(TYPED, "");
        ui.set_text(NOTE, "");
        ui.set_visible(TYPED, page != Page::Stopwatch);
        ui.set_caption(TYPED, ui.tr(if page == Page::World { "A city, such as Tokyo" } else { "Minutes, or 1:30, or 45 s" }));
        ui.set_visible(LIST, page != Page::Timer);
        ui.set_caption(LIST, ui.tr(if page == Page::World { "Places" } else { "Rounds" }));
        self.refresh(ui);
    }

    /// Shows what is new since the last time.
    fn refresh(&mut self, ui: &mut Ui) {
        let (left, right, on) = match self.page {
            Page::World => ("Add", "Remove", (true, ui.selected(LIST).is_some())),
            Page::Timer => (if self.timer.runs() { "Hold" } else if self.timer.held() { "Go on" } else { "Start" }, "Clear", (true, self.timer.runs() || self.timer.held())),
            Page::Stopwatch => (if self.watch.runs() { "Stop" } else { "Start" }, if self.watch.runs() { "Round" } else { "Clear" }, (true, self.watch.runs() || self.watch.shows(self.now) > 0)),
        };
        ui.set_caption(LEFT, ui.tr(left));
        ui.set_caption(RIGHT, ui.tr(right));
        ui.set_enabled(LEFT, on.0);
        ui.set_enabled(RIGHT, on.1);
        let unix = time::unix();
        let face = match self.page {
            Page::World => time::now().map_or(String::from("--"), |t| format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second)),
            Page::Timer => left_written(self.timer.left(self.now)),
            Page::Stopwatch => written(self.watch.shows(self.now), true),
        };
        if face != self.face || self.theme != Some(ui.theme) {
            let p = ui.theme.palette();
            let dim = mixed(p.bg, p.fg);
            let (px, w, h) = digits(&face, ui.pixels(DIGITS as u32) as usize, p.fg & 0xFF_FFFF, dim, p.bg & 0xFF_FFFF);
            ui.fine_image(FACE, w, h, px);
            // The reader says it when it is asked, not each time it changes.
            ui.set_caption(FACE, &face);
            (self.face, self.theme) = (face, Some(ui.theme));
        }
        let rows: Vec<String> = match (self.page, unix) {
            (Page::World, Some(unix)) => {
                let here = time::DateTime::new(unix, time::zone());
                self.places.iter().map(|z| {
                    let Some(zone) = time::zones::find(z) else { return city(z) };
                    let t = time::DateTime::new(unix, i64::from(zone.offset(unix)));
                    let day = if t.day == here.day { String::new() } else { format!(", {}", ui.tr(DAYS[usize::from(t.weekday()) % 7])) };
                    ui.tf("{}   {}{}   ({})", &[&ui.language().time(t.hour.into(), t.minute.into()), &city(z), &day, &ui.tr(&apart(i64::from(zone.offset(unix)) - time::zone()))])
                }).collect()
            }
            (Page::World, None) => self.places.iter().map(|z| city(z)).collect(),
            (Page::Stopwatch, _) => self.watch.laps().map(|(n, took, at)| format!("{}   {}   ({})", n, written(took, true), written(at, true))).collect(),
            _ => Vec::new(),
        };
        if rows != self.rows {
            let at = ui.selected(LIST).filter(|&i| i < rows.len());
            ui.set_items(LIST, rows.clone());
            ui.select(LIST, at);
            self.rows = rows;
        }
        if self.page == Page::World {
            if let Some(t) = time::now() { let d = ui.tf("{}, {}", &[&ui.tr(DAYS[usize::from(t.weekday()) % 7]), &ui.language().date(t.year as i32, t.month.into(), t.day.into())]); if ui.text(NOTE).is_empty() { ui.set_text(NOTE, &d); } }
        }
    }

    fn add(&mut self, ui: &mut Ui) {
        let word = String::from(ui.text(TYPED));
        let f = found(&word);
        match f.first() {
            None if word.trim().is_empty() => ui.set_text(NOTE, ui.tr("Type a city first")),
            None => ui.set_text(NOTE, ui.tr("No such place; try a larger city near it")),
            Some(z) if self.places.iter().any(|p| p == z) => ui.set_text(NOTE, ui.tr("It is there already")),
            Some(_) if self.places.len() >= MOST => ui.set_text(NOTE, ui.tr("There are as many places as fit")),
            Some(z) => {
                self.places.push(String::from(*z));
                ui.set_text(TYPED, "");
                ui.set_text(NOTE, &ui.tf("{} added", &[&city(z)]));
                self.keep();
            }
        }
        say(&format!("{} places", self.places.len()));
    }
    fn keep(&self) { if fs::write(&kept(), self.places.join("\n").as_bytes()).is_err() { say("places not kept"); } }

    /// It rings no more, and the notification about it goes.
    fn hush(&mut self, cx: &mut Cx) {
        let _ = (cx.sound(Vec::new()), cx.take_back(OVER));
        self.rings = None;
    }

    fn press(&mut self, ui: &mut Ui, left: bool) {
        match (self.page, left) {
            (Page::World, true) => self.add(ui),
            (Page::World, false) => if let Some(i) = ui.selected(LIST).filter(|&i| i < self.places.len()) {
                let z = self.places.remove(i);
                ui.select(LIST, None);
                ui.set_text(NOTE, &ui.tf("{} removed", &[&city(&z)]));
                self.keep();
                say(&format!("{} places", self.places.len()));
            },
            (Page::Timer, true) => if self.timer.runs() { self.timer.hold(self.now); say("timer held"); } else if self.timer.held() { self.timer.go_on(self.now); say("timer goes on"); } else {
                match read(ui.text(TYPED)) {
                    Some(ms) => { self.timer.start(self.now, ms); ui.set_text(NOTE, &ui.tf("Set to {}", &[&written(ms, false)])); say(&format!("timer set to {} s", ms / 1000)); }
                    None => ui.set_text(NOTE, ui.tr("Say how long: 5 (minutes), 1:30 or 45 s")),
                }
            },
            (Page::Timer, false) => { self.timer.clear(); ui.set_text(NOTE, ""); }
            (Page::Stopwatch, true) => { self.watch.press(self.now); say(if self.watch.runs() { "stopwatch runs" } else { "stopwatch stopped" }); }
            (Page::Stopwatch, false) => if self.watch.runs() { self.watch.lap(self.now) } else { self.watch.clear() },
        }
        self.refresh(ui);
    }
}

/// What a timer that is over sounds like: three times two notes.
fn ring() -> [sound::Note; 6] { core::array::from_fn(|i| sound::Note { at_ms: i as u32 / 2 * 1200 + i as u32 % 2 * 180, hz: [1047, 1568][i % 2] }) }

/// A tenth of the way from one colour to the other.
fn mixed(a: u32, b: u32) -> u32 { [0, 8, 16].into_iter().fold(0, |c, s| c | (((a >> s & 255) * 9 + (b >> s & 255)) / 10) << s) }

impl App for Clocks {
    fn title(&self) -> &str { "Clock" }
    fn words(&self) -> Words { TEXTS }
    fn size(&self) -> (u32, u32) { (340, 420) }
    fn size_limits(&self) -> Option<((u32, u32), (u32, u32))> { Some(((320, 300), (640, 900))) }

    fn build(&mut self, ui: &mut Ui) {
        self.top = ui.app_menus(MENUS, alloc::vec![ui.menu("Clock", &["World clocks\tCtrl+1", "Timer\tCtrl+2", "Stopwatch\tCtrl+3", "-", "Close\tCtrl+W"])]);
        let (w, h) = ui.size();
        for (id, r) in places(w as i32, h as i32, self.top) {
            match id {
                PAGE => ui.choice(id, r, PAGES.iter().map(|p| String::from(ui.tr(p.1))).collect(), Some(0), ""),
                FACE => ui.image(id, r, 0, 0, Vec::new(), ""),
                NOTE => ui.label(id, r, ""),
                TYPED => ui.text_field(id, r, ""),
                LIST => ui.list(id, r, Vec::new()),
                _ => ui.button(id, r, ""),
            };
        }
        self.turn_to(ui, self.page);
        ui.focus(Some(TYPED));
        say(&format!("ready, {} places", self.places.len()));
    }
    fn resized(&mut self, ui: &mut Ui, w: u32, h: u32) {
        for (id, r) in places(w as i32, h as i32, self.top) { ui.set_rect(id, r); }
        // The screen may have other pixels than before.
        self.face.clear();
        self.refresh(ui);
    }

    fn action(&mut self, cx: &mut Cx, a: Action) {
        match a {
            Action::Selected(PAGE, n) => if let Some(p) = PAGES.get(n) { self.turn_to(cx.ui, p.0); },
            // (Any button also ends the ringing.)
            Action::Pressed(LEFT) | Action::Submitted(TYPED) => { self.hush(cx); self.press(cx.ui, true) }
            Action::Pressed(RIGHT) => { self.hush(cx); self.press(cx.ui, false) }
            Action::Selected(LIST, _) => self.refresh(cx.ui),
            Action::Menu(MENUS, 0, n @ 0..=2) => self.turn_to(cx.ui, PAGES[n].0),
            Action::Menu(MENUS, 0, 4) => cx.quit(),
            _ => {}
        }
    }

    fn notice(&mut self, cx: &mut Cx, _number: u32, button: Option<usize>) {
        self.hush(cx);
        match button {
            Some(0) => say("stopped from the notification"),
            Some(_) => { self.timer.start(self.now, 60_000); say("1 more minute"); }
            None => say("shown from the notification"),
        }
        if button.is_none() && self.page != Page::Timer { self.turn_to(cx.ui, Page::Timer); }
        if self.page == Page::Timer { cx.ui.set_text(NOTE, if self.timer.runs() { cx.ui.tr("1 more minute") } else { "" }); }
        self.refresh(cx.ui);
    }

    fn tick(&mut self, cx: &mut Cx, now_ms: u64) {
        self.now = now_ms;
        if self.timer.over(now_ms) {
            let t = cx.ui.tf("{} is over", &[&written(self.timer.set_to(), false)]);
            let buttons = OVER_BUTTONS.map(|b| cx.ui.tr(b));
            let title = cx.ui.tr("Timer");
            let told = cx.notify_with(&Notice { number: OVER, title, body: &t, buttons: &buttons, quiet: true }).is_ok();
            say(if told { "timer over, told" } else { "timer over, not told" });
            if self.page == Page::Timer { cx.ui.set_text(NOTE, &t); }
            // (Without a sound card, or on an older system, the note has to do.)
            if cx.sound(sound::bells(&ring())).is_ok() { say("rings"); self.rings = Some((now_ms + RINGS_MS, now_ms + AGAIN_MS)); }
        }
        if let Some((until, again)) = self.rings.as_mut() {
            if now_ms >= *until { self.rings = None; }
            else if now_ms >= *again { *again = now_ms + AGAIN_MS; let _ = cx.sound(sound::bells(&ring())); }
        }
        self.refresh(cx.ui);
    }
}

fn main() -> i32 {
    let places = fs::read(&kept(), 4096).ok().and_then(|b| String::from_utf8(b).ok()).unwrap_or_else(|| String::from("Europe/London\nAmerica/New_York\nAsia/Tokyo"));
    let places = places.lines().filter(|z| time::zones::find(z).is_some()).take(MOST).map(String::from).collect();
    aurora_sdk::run(&mut Clocks { page: Page::World, places, watch: Stopwatch::default(), timer: Timer::default(), now: 0, face: String::new(), rows: Vec::new(), theme: None, top: 0, rings: None })
}
