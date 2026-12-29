//! Pictures: shows PNG, JPEG and BMP files, one after the other in their folder (docs/PICTURES.md). A system app, installed
//! under `/System/Applications`; it asks for permission like any other app the first time it reads a file.
//!
//! The file is read and unpacked here, in the app's own process, a little at a time, so that keys and clicks still count
//! meanwhile. The steps are logged as `pictures: ...` for the QEMU display suite: sizes, never a file's name.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_sdk::appkit::dialog::Mode;
use aurora_sdk::appkit::event::{Event, Key, Phase};
use aurora_sdk::appkit::lifecycle::State;
use aurora_sdk::appkit::ui::{Action, Rect, Ui};
use aurora_sdk::appkit::words::Words;
use aurora_sdk::{fs, App, Cx};
use aurora_userland::sysabi::Errno;
use aurora_userland::*;
use aurora_sdk::fs::What;
use ::pictures::view::{place, sorted, Kept, Part, View};
use ::pictures::{is_picture, Job, Source, Why};
aurora_sdk::app_heap!();
entry!(main);

const MENUS: u16 = 1;
const PICTURE: u16 = 2;
const STATUS: u16 = 3;
const BEFORE: u16 = 4;
const AFTER: u16 = 5;
const SMALLER: u16 = 6;
const LARGER: u16 = 7;
const FIT: u16 = 8;

const FILE: usize = 0;
const VIEW: usize = 1;
/// Items of the File menu.
const OPEN: usize = 0;
const PRINT: usize = 2;
const QUIT: usize = 4;
/// Items of the View menu.
const NEXT: usize = 0;
const PREVIOUS: usize = 1;
const ZOOM_IN: usize = 3;
const ZOOM_OUT: usize = 4;
const WHOLE: usize = 5;
const FULL: usize = 6;
const RIGHT: usize = 8;
const LEFT: usize = 9;

const OPENED: u32 = 1;
/// How long it reads before it looks at keys and clicks again.
const TURN_MS: u64 = 25;
/// How long after something in the folder changed it is looked at: such changes seldom come alone.
const LOOK_MS: u64 = 400;
/// What an arrow key and a step of the wheel move, in pixels of the window.
const STEP: i32 = 60;

static TEXTS: Words = Words { languages: &["de", "fr", "ar", "he"], rows: &[
    &["Pictures", "Bilder", "Images", "الصور", "תמונות"],
    &["Full size", "Volle Größe", "Taille réelle", "الحجم الكامل", "גודל מלא"],
    &["Turn right", "Nach rechts drehen", "Tourner à droite", "تدوير لليمين", "סיבוב ימינה"],
    &["Turn left", "Nach links drehen", "Tourner à gauche", "تدوير لليسار", "סיבוב שמאלה"],
    &["No picture", "Kein Bild", "Aucune image", "لا توجد صورة", "אין תמונה"],
    &["Open a picture with Ctrl+O, or drop one here", "Mit Strg+O ein Bild öffnen oder eines hierher ziehen", "Ouvrez une image avec Ctrl+O ou déposez-en une ici", "افتح صورة بالضغط على Ctrl+O أو أفلت واحدة هنا", "אפשר לפתוח תמונה עם Ctrl+O או לגרור אחת לכאן"],
    &["{} of {}", "{} von {}", "{} sur {}", "{} من {}", "{} מתוך {}"],
    &["damaged", "beschädigt", "endommagée", "تالفة", "פגומה"],
    &["{}, {} by {} pixels", "{}, {} mal {} Pixel", "{}, {} sur {} pixels", "{}، {} في {} بكسل", "{}, {} על {} פיקסלים"],
    // `pictures::Why`.
    &["not a picture that can be shown", "kein Bild, das gezeigt werden kann", "ce n’est pas une image affichable", "ليست صورة يمكن عرضها", "זו אינה תמונה שאפשר להציג"],
    &["the file is damaged", "die Datei ist beschädigt", "le fichier est endommagé", "الملف تالف", "הקובץ פגום"],
    &["the picture is too large", "das Bild ist zu groß", "l’image est trop grande", "الصورة كبيرة جدًا", "התמונה גדולה מדי"],
    &["the file can no longer be read", "die Datei ist nicht mehr lesbar", "le fichier n’est plus lisible", "لم تعد قراءة الملف ممكنة", "כבר לא ניתן לקרוא את הקובץ"],
] };

struct FromFile(fs::File);
impl Source for FromFile { fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Option<usize> { self.0.read_at(off, buf).ok() } }

#[derive(Clone, Copy)]
enum Do { Next, Before, Larger, Smaller, Fit, Full, Turn(bool), Move(i32, i32) }

struct Viewer {
    /// What to open first.
    first: String,
    path: String,
    /// The pictures in its folder, by name, and which one this is.
    folder: Vec<String>, at: usize,
    /// The folder, watched for what others do in it; when to look; whether the picture itself changed, and the name it has now.
    watch: Option<fs::Watch>, look_at: Option<u64>, changed: bool, moved: Option<String>,
    view: Option<View>,
    format: &'static str,
    /// What is read, and the reading that goes on, for which part.
    kept: Option<Kept>,
    job: Option<(Job<FromFile>, Part)>,
    /// How this picture is turned may change while it is read: then it is read again.
    started: u64,
    damaged: bool,
    /// Why there is no picture.
    why: String,
    room: (u32, u32),
    /// Where the pointer holds the picture.
    held: Option<(i32, i32)>,
    /// How high the row of menus is, if they are in the window.
    top: i32,
}

fn log(s: &str) { Line::new().s("pictures: ").s(s).say(); }
fn split(path: &str) -> (&str, &str) { path.rsplit_once('/').map_or(("", path), |(d, n)| (if d.is_empty() { "/" } else { d }, n)) }

/// The pictures in a folder, by name.
fn in_folder(dir: &str) -> Result<Vec<String>, Errno> {
    let mut all: Vec<String> = fs::list(dir)?.into_iter().filter(|e| !e.dir && is_picture(&e.name)).map(|e| e.name).collect();
    sorted(&mut all);
    Ok(all)
}

/// The place for the picture, below a row of menus that is `top` high.
fn picture_at(w: i32, h: i32, top: i32) -> Rect { Rect::new(0, top, w, h - top - 40) }
/// Where everything goes in a window of this size.
fn places(w: i32, h: i32, top: i32) -> [(u16, Rect); 7] {
    let by = h - 34;
    let right = |from: i32, wide: i32| Rect::new(w - 8 - from, by, wide, 28);
    [(PICTURE, picture_at(w, h, top)), (STATUS, Rect::new(12, by + 4, w - 24 - 316, 20)),
     (BEFORE, right(308, 80)), (AFTER, right(224, 80)), (SMALLER, right(140, 40)), (LARGER, right(96, 40)), (FIT, right(52, 52))]
}

impl Viewer {
    fn open(&mut self, cx: &mut Cx, path: &str) {
        self.path = String::from(path);
        let (dir, name) = split(path);
        (self.look_at, self.changed, self.moved) = (None, false, None);
        // (Before the folder is read, so that nothing falls between.)
        self.watch = fs::Watch::new(dir).ok();
        let mut all = in_folder(dir).unwrap_or_default();
        if !all.iter().any(|n| n == name) { all.push(String::from(name)); }
        sorted(&mut all);
        self.at = all.iter().position(|n| n == name).unwrap_or(0);
        self.folder = all;
        self.begin(cx);
    }
    /// What others did in the folder since the last time; true if it should be looked at now.
    fn hear(&mut self, now: u64) -> bool {
        let dir = split(&self.path).0;
        while let Some(c) = self.watch.as_mut().and_then(|w| w.next()) {
            let shown = self.moved.as_ref().unwrap_or(&self.path);
            let own = c.path == *shown;
            let mut counts = own || c.path == dir || is_picture(split(&c.path).1);
            match c.what {
                What::Properties => counts = false,
                What::Moved { from } => { counts |= is_picture(split(&from).1); if from == *shown { (self.moved, counts) = (Some(c.path), true); } else { self.changed |= own; } }
                What::Changed => { counts = own; self.changed |= own; }
                What::Made => self.changed |= own,
                What::Gone | What::Missed => {}
            }
            if counts { self.look_at.get_or_insert(now + LOOK_MS); }
        }
        self.look_at.is_some_and(|t| now >= t)
    }
    /// The folder has other pictures now, or this one is another. One that was deleted gives way to the next.
    fn look(&mut self, cx: &mut Cx) {
        let changed = core::mem::take(&mut self.changed);
        self.look_at = None;
        let was = self.path.clone();
        let dir = split(&was).0;
        if let Some(to) = self.moved.take().filter(|to| split(to).0 == dir && !fs::exists(&was)) { self.path = to; }
        // The folder went: what is on the screen stays.
        let Ok(mut all) = in_folder(dir) else { return };
        // It may have been opened by another kind of name.
        let own = String::from(split(&self.path).1);
        if !is_picture(&own) && fs::exists(&self.path) { all.push(own.clone()); sorted(&mut all); }
        let Some((at, same)) = place(&all, &own) else {
            (self.folder, self.at) = (all, 0);
            return self.fail(cx.ui, "the file is not there any more");
        };
        self.at = at;
        self.path = format!("{}/{}", dir.trim_end_matches('/'), all[at]);
        self.folder = all;
        log(&format!("folder changed, {} of {}{}", at + 1, self.folder.len(), if !same { ", the next one" } else if self.path != was { ", another name" } else if changed { ", another picture" } else { "" }));
        if !same || changed { return self.begin(cx); }
        if self.path != was { self.name(cx); }
        self.show(cx.ui);
    }

    /// Another one of the folder.
    fn go(&mut self, cx: &mut Cx, on: bool) {
        let n = self.folder.len();
        if n < 2 { return; }
        self.at = if on { (self.at + 1) % n } else { (self.at + n - 1) % n };
        let dir = split(&self.path).0.trim_end_matches('/');
        self.path = format!("{}/{}", dir, self.folder[self.at]);
        self.begin(cx);
    }
    fn name(&self, cx: &mut Cx) {
        let _ = cx.set_title(split(&self.path).1);
        let _ = cx.set_document(&self.path);
    }
    fn begin(&mut self, cx: &mut Cx) {
        self.name(cx);
        (self.view, self.kept, self.job, self.damaged, self.held) = (None, None, None, false, None);
        self.why = String::from(cx.ui.tr("Opening\u{2026}"));
        self.show(cx.ui);
        self.read(cx.ui);
    }

    /// Reads what the view needs, unless it is there.
    fn read(&mut self, ui: &mut Ui) {
        let dense = ui.scale();
        if let Some(v) = &mut self.view { v.dense = dense; }
        if let (Some(v), Some(k)) = (&self.view, &self.kept) { if v.does(k, self.room) { self.job = None; return; } }
        // The one before goes first: there is not room for both.
        self.job = None;
        if self.view.is_some() { self.kept = None; }
        let file = match fs::File::open(&self.path) { Ok(f) => f, Err(e) => return self.fail(ui, if e == Errno::NoEnt { "the file is not there any more" } else { e.text() }) };
        let p = ui.theme.palette();
        let (room, view) = (self.room, self.view);
        let mut now = None;
        let r = Job::new(FromFile(file), p.bg & 0xFF_FFFF, |i| {
            let v = view.unwrap_or_else(|| View::new(i).on(dense));
            let (part, want) = v.read(room);
            now = Some((v, part));
            want
        });
        match (r, now) {
            (Ok(j), Some((v, part))) => {
                if self.view.is_none() { log(&format!("{} {}x{}", j.info.format.name(), v.size().0, v.size().1)); }
                (self.view, self.format, self.started) = (Some(v), j.info.format.name(), uptime_ms());
                self.job = Some((j, part));
            }
            (Err(e), _) => self.fail(ui, e.text()),
            _ => self.fail(ui, Why::Damaged.text()),
        }
    }
    fn fail(&mut self, ui: &mut Ui, why: &str) {
        log(&format!("no picture: {}", why));
        (self.view, self.kept, self.job) = (None, None, None);
        self.why = ui.tf("Cannot show this file: {}", &[&ui.tr(why)]);
        self.show(ui);
    }

    /// Goes on reading for a moment. True if there is more.
    fn on(&mut self, ui: &mut Ui) -> bool {
        let until = uptime_ms() + TURN_MS;
        let Some((job, _)) = &mut self.job else { return false };
        loop {
            match job.step() {
                Ok(true) => break,
                Ok(false) => if uptime_ms() >= until { return true; },
                Err(e) => { self.fail(ui, e.text()); return false; }
            }
        }
        let Some(((job, part), v)) = self.job.take().zip(self.view) else { return false };
        self.damaged = job.damaged();
        let want = job.want;
        let (w, h) = v.turn.size(want.to_w, want.to_h);
        log(&format!("read {}x{} in {} ms{}", want.to_w, want.to_h, uptime_ms() - self.started, if self.damaged { ", damaged" } else { "" }));
        self.kept = Some(Kept { part, w, h, px: v.turn.apply(job.take(), want.to_w, want.to_h) });
        self.show(ui);
        // The window may have another size by now.
        self.read(ui);
        self.job.is_some()
    }

    /// The picture and what is said about it.
    fn show(&mut self, ui: &mut Ui) {
        let name = split(&self.path).1;
        let place = if self.folder.len() > 1 { format!(" \u{b7} {}", ui.tf("{} of {}", &[&(self.at + 1), &self.folder.len()])) } else { String::new() };
        let (mut text, mut about) = (if self.path.is_empty() { String::from(ui.tr("No picture")) } else { format!("{}{}", self.why, place) }, self.why.clone());
        if self.path.is_empty() { about = String::from(ui.tr("Open a picture with Ctrl+O, or drop one here")); }
        if let Some(v) = &self.view {
            let (w, h) = v.size();
            text = format!("{} x {} \u{b7} {} \u{b7} {}%{}{}{}", w, h, self.format, v.percent(self.room), place, if self.damaged { " \u{b7} " } else { "" }, if self.damaged { ui.tr("damaged") } else { "" });
            about = ui.tf("{}, {} by {} pixels", &[&name, &w, &h]);
        }
        match (&self.view, &self.kept) {
            // While it is read, what was there before stays.
            (Some(v), Some(k)) if v.does(k, self.room) => { let (w, h, px) = v.draw(k, self.room); ui.fine_image(PICTURE, w, h, px); }
            (Some(_), _) => {}
            _ => ui.set_image(PICTURE, 0, 0, Vec::new()),
        }
        ui.set_text(PICTURE, &about);
        if ui.text(STATUS) != text { ui.set_text(STATUS, &text); }
        let (some, more) = (self.view.is_some(), self.folder.len() > 1);
        for (id, on) in [(BEFORE, more), (AFTER, more), (SMALLER, some), (LARGER, some), (FIT, some)] { ui.set_enabled(id, on); }
        ui.set_item_enabled(MENUS, FILE, PRINT, some);
        for (item, on) in [(NEXT, more), (PREVIOUS, more), (ZOOM_IN, some), (ZOOM_OUT, some), (WHOLE, some), (FULL, some), (RIGHT, some), (LEFT, some)] { ui.set_item_enabled(MENUS, VIEW, item, on); }
    }

    fn act(&mut self, cx: &mut Cx, what: Do) {
        match what { Do::Next => return self.go(cx, true), Do::Before => return self.go(cx, false), _ => {} }
        let room = self.room;
        let Some(v) = &mut self.view else { return };
        let before = *v;
        match what {
            Do::Larger => v.zoom(true, room),
            Do::Smaller => v.zoom(false, room),
            Do::Fit => v.fit(),
            Do::Full => v.full(room),
            Do::Turn(right) => { v.turn(right); self.kept = None; }
            Do::Move(x, y) => { v.go(x, y, room); }
            Do::Next | Do::Before => {}
        }
        if *v == before { return; }
        if !matches!(what, Do::Move(..)) { log(&format!("{}%, turned {}", v.percent(room), v.turn.quarters)); }
        self.read(cx.ui);
        self.show(cx.ui);
    }
}

impl App for Viewer {
    fn title(&self) -> &str { if self.first.is_empty() { "Pictures" } else { split(&self.first).1 } }
    fn words(&self) -> Words { TEXTS }
    fn size(&self) -> (u32, u32) { (760, 520) }
    // No larger: the window, the picture in it and what is read have to fit into the memory an app has.
    fn size_limits(&self) -> Option<((u32, u32), (u32, u32))> { Some(((480, 260), (1024, 800))) }

    fn build(&mut self, ui: &mut Ui) {
        let (w, h) = ui.size();
        self.top = ui.app_menus(MENUS, alloc::vec![
            ui.menu("File", &["Open...\tCtrl+O", "-", "Print...\tCtrl+P", "-", "Close\tCtrl+W"]),
            ui.menu("View", &["Next\tRight", "Previous\tLeft", "-", "Larger\t+", "Smaller\t-", "Fit\t0", "Full size\t1", "-", "Turn right\tR", "Turn left\tL"])]);
        let at = places(w as i32, h as i32, self.top);
        let r = |id: u16| at.iter().find(|p| p.0 == id).map_or(Rect::new(0, 0, 0, 0), |p| p.1);
        ui.image(PICTURE, r(PICTURE), 0, 0, Vec::new(), "");
        ui.label(STATUS, r(STATUS), "");
        ui.button(BEFORE, r(BEFORE), ui.tr("Previous"));
        ui.button(AFTER, r(AFTER), ui.tr("Next"));
        ui.button(SMALLER, r(SMALLER), "\u{2212}");
        ui.set_about(SMALLER, ui.tr("Smaller"));
        ui.button(LARGER, r(LARGER), "+");
        ui.set_about(LARGER, ui.tr("Larger"));
        ui.button(FIT, r(FIT), ui.tr("Fit"));
        self.room = (r(PICTURE).w.max(1) as u32, r(PICTURE).h.max(1) as u32);
        self.show(ui);
        log("ready");
    }

    fn resized(&mut self, ui: &mut Ui, w: u32, h: u32) {
        for (id, r) in places(w as i32, h as i32, self.top) { ui.set_rect(id, r); if id == PICTURE { self.room = (r.w.max(1) as u32, r.h.max(1) as u32); } }
        if self.view.is_some() { self.read(ui); }
        self.show(ui);
        log(&format!("window {}x{}", w, h));
    }

    fn lifecycle(&mut self, cx: &mut Cx, s: State) {
        if s == State::Running && !self.first.is_empty() { let p = core::mem::take(&mut self.first); self.open(cx, &p); }
    }

    fn event(&mut self, cx: &mut Cx, e: &Event) {
        let (w, h) = cx.ui.size();
        let r = picture_at(w as i32, h as i32, self.top);
        let whole = self.view.as_ref().is_none_or(|v| { let s = v.size(); v.part(self.room) == (0, 0, s.0, s.1) });
        let what = match *e {
            Event::Key(k) => match k {
                // With all of it to be seen, the arrows go to the next one.
                Key::Right if whole => Do::Next,
                Key::Left if whole => Do::Before,
                Key::Right => Do::Move(STEP, 0),
                Key::Left => Do::Move(-STEP, 0),
                Key::Down => Do::Move(0, STEP),
                Key::Up => Do::Move(0, -STEP),
                Key::PageDown => Do::Next,
                Key::PageUp => Do::Before,
                Key::Char('+' | '=') => Do::Larger,
                Key::Char('-') => Do::Smaller,
                Key::Char('0') => Do::Fit,
                Key::Char('1') => Do::Full,
                Key::Char('r' | 'R') => Do::Turn(true),
                Key::Char('l' | 'L') => Do::Turn(false),
                _ => return,
            },
            Event::Scroll { x, y, by } if r.contains(x, y) => if by < 0 { Do::Larger } else { Do::Smaller },
            Event::Pointer(p) => match p.phase {
                Phase::Down if r.contains(p.x, p.y) && !whole => { self.held = Some((p.x, p.y)); return; }
                Phase::Move => {
                    let Some(from) = self.held.replace((p.x, p.y)).filter(|_| p.buttons & 1 != 0) else { self.held = None; return };
                    Do::Move(from.0 - p.x, from.1 - p.y)
                }
                _ => { self.held = None; return; }
            },
            Event::Drop { token, .. } => { if let Ok(p) = cx.take_drop(token) { log("file dropped"); self.open(cx, &p); } return; }
            _ => return,
        };
        // A menu has the keys while it is open.
        if cx.ui.focused() == Some(MENUS) && matches!(e, Event::Key(_)) { return; }
        self.act(cx, what);
    }

    fn action(&mut self, cx: &mut Cx, a: Action) {
        let what = match a {
            Action::Pressed(BEFORE) | Action::Menu(MENUS, VIEW, PREVIOUS) => Do::Before,
            Action::Pressed(AFTER) | Action::Menu(MENUS, VIEW, NEXT) => Do::Next,
            Action::Pressed(SMALLER) | Action::Menu(MENUS, VIEW, ZOOM_OUT) => Do::Smaller,
            Action::Pressed(LARGER) | Action::Menu(MENUS, VIEW, ZOOM_IN) => Do::Larger,
            Action::Pressed(FIT) | Action::Menu(MENUS, VIEW, WHOLE) => Do::Fit,
            Action::Menu(MENUS, VIEW, FULL) => Do::Full,
            Action::Menu(MENUS, VIEW, RIGHT) => Do::Turn(true),
            Action::Menu(MENUS, VIEW, LEFT) => Do::Turn(false),
            Action::Menu(MENUS, FILE, OPEN) => {
                let dir = if self.path.is_empty() { format!("{}/Pictures", aurora_sdk::home().trim_end_matches('/')) } else { String::from(split(&self.path).0) };
                cx.open_dialog(OPENED, Mode::Open, &if fs::exists(&dir) { dir } else { aurora_sdk::home() });
                return;
            }
            Action::Menu(MENUS, FILE, PRINT) => {
                if self.view.is_none() { return; }
                match cx.print(&self.path) {
                    Ok(()) => log("print sheet"),
                    Err(e) => { log(&format!("print: {}", e.text())); cx.ui.set_text(STATUS, &cx.ui.tf("Cannot print: {}", &[&cx.ui.tr(if e == Errno::NoSys { "this system has no print sheet" } else { e.text() })])); }
                }
                return;
            }
            Action::Menu(MENUS, FILE, QUIT) => { log("close"); return cx.quit(); }
            _ => return,
        };
        self.act(cx, what);
    }

    fn file_chosen(&mut self, cx: &mut Cx, _tag: u32, path: Option<String>) { if let Some(p) = path { self.open(cx, &p); } }

    fn work(&mut self, cx: &mut Cx) -> bool { self.on(cx.ui) }

    fn tick(&mut self, cx: &mut Cx, now_ms: u64) { if self.hear(now_ms) { self.look(cx); } }
}

fn main() -> i32 {
    let first = aurora_sdk::args().into_iter().next().unwrap_or_default();
    // A path that does not start at the root is in the folder it was started from.
    let first = if first.is_empty() || first.starts_with('/') { first } else { format!("{}/{}", aurora_sdk::started_in().trim_end_matches('/'), first) };
    aurora_sdk::run(&mut Viewer { first, path: String::new(), folder: Vec::new(), at: 0, watch: None, look_at: None, changed: false, moved: None, view: None, format: "", kept: None, job: None, started: 0, damaged: false, why: String::new(), room: (1, 1), held: None, top: 0 })
}
