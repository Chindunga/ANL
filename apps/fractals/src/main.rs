//! Fractals: the Mandelbrot set and the Julia sets, to look into. Each picture is computed with a shader of the app's own
//! (`fractals.comp`), by the graphics card where the system can use one. What is computed when is in `logic`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_sdk::appkit::event::{Event, Key, Phase};
use aurora_sdk::appkit::ui::{Action, Rect, Ui};
use aurora_sdk::appkit::words::Words;
use aurora_sdk::gpu::{self, Buffer, Gpu, Group, Kind, Reading, Said};
use aurora_sdk::{log::Line, time, App, Cx};
use fractals_logic::{constants, groups, Picture, Rows, Set, View, FINE};
aurora_sdk::app_heap!();
aurora_sdk::entry!(main);

const MENUS: u16 = 1;
const PICTURE: u16 = 2;
const SETS: u16 = 3;
const SMALLER: u16 = 4;
const LARGER: u16 = 5;
const WHOLE: u16 = 6;
const NOTE: u16 = 7;

/// `glslangValidator` and `spirv-opt` made it from `fractals.comp`, which says how.
const SHADER: &[u8] = include_bytes!("fractals.spv");
const STEP: f64 = 40.0;
/// One press of a key or a button, and one notch of the wheel.
const PRESS: f64 = 1.6;
const NOTCH: f64 = 1.25;
/// After the graphics card was taken away: how long until another is asked for.
const AGAIN_MS: u64 = 500;

static TEXTS: Words = Words { languages: &["de", "fr", "ar", "he"], rows: &[
    &["Fractals", "Fraktale", "Fractales", "كسوريات", "פרקטלים"],
    &["View", "Ansicht", "Présentation", "عرض", "תצוגה"],
    &["Julia set", "Julia-Menge", "Ensemble de Julia", "مجموعة جوليا", "קבוצת ז׳וליה"],
    &["Mandelbrot set", "Mandelbrot-Menge", "Ensemble de Mandelbrot", "مجموعة ماندلبرو", "קבוצת מנדלברוט"],
    &["Larger", "Größer", "Agrandir", "تكبير", "הגדלה"],
    &["Smaller", "Kleiner", "Réduire", "تصغير", "הקטנה"],
    &["All of it", "Alles", "Tout", "الكل", "הכול"],
    &["Close", "Schließen", "Fermer", "إغلاق", "סגירה"],
    &["Computing…", "Wird berechnet …", "Calcul en cours…", "جارٍ الحساب…", "מחשב…"],
    &["Graphics card, {} ms", "Grafikkarte, {} ms", "Carte graphique, {} ms", "بطاقة الرسوميات، {} مللي ثانية", "כרטיס מסך, {} מ״ש"],
    &["Processor, {} ms", "Prozessor, {} ms", "Processeur, {} ms", "المعالج، {} مللي ثانية", "מעבד, {} מ״ש"],
    &["Nothing can be computed just now", "Gerade lässt sich nichts berechnen", "Aucun calcul possible pour l’instant", "لا يمكن الحساب الآن", "אי אפשר לחשב כרגע"],
] };

/// A worker, and what was made with it: the buffer for one piece of the picture.
struct Card { gpu: Gpu, group: Group, buffer: Buffer, on_card: bool }
/// The piece that is being computed: of which view, since when.
struct Piece { of: View, size: (u32, u32), rows: Rows, comes: Reading, since: u64 }

struct Fractals { view: View, picture: Picture, card: Option<Card>, piece: Option<Piece>, again: u64, began: u64, now: u64, held: Option<(i32, i32)>, top: i32 }

fn say(what: &str) { Line::new().s("fractals: ").s(what).say(); }

fn picture_at(w: i32, h: i32, top: i32) -> Rect { Rect::new(0, top, w, h - top - 40) }
fn places(w: i32, h: i32, top: i32) -> [(u16, Rect); 6] {
    let y = h - 34;
    [(PICTURE, picture_at(w, h, top)), (SETS, Rect::new(8, y, 210, 28)), (SMALLER, Rect::new(226, y, 34, 28)), (LARGER, Rect::new(264, y, 34, 28)), (WHOLE, Rect::new(306, y, 86, 28)), (NOTE, Rect::new(402, y + 4, (w - 410).max(0), 20))]
}

impl Fractals {
    /// Starts a worker, with everything on it that is needed for pictures of this size.
    fn start(&mut self) {
        let Ok(mut gpu) = gpu::start() else { self.again = self.now + AGAIN_MS; return };
        let p = gpu.pipeline(SHADER, "main");
        let buffer = gpu.buffer(self.picture.most() as u32 * 4, Kind::Storage);
        let group = gpu.group(p, &[(0, 0, buffer)]);
        gpu.drop_pipeline(p);
        (self.card, self.piece) = (Some(Card { gpu, group, buffer, on_card: false }), None);
    }

    fn look(&mut self, ui: &mut Ui, v: View) {
        if v == self.view { return; }
        self.view = v;
        self.afresh(ui);
    }
    fn afresh(&mut self, ui: &mut Ui) {
        self.picture.again();
        self.began = self.now;
        let size = self.picture.size;
        ui.set_enabled(LARGER, self.view.deeper(size));
        self.begin();
    }
    /// The next piece, if none is being computed.
    fn begin(&mut self) {
        let (Some(c), None, Some(rows)) = (&mut self.card, &self.piece, self.picture.next()) else { return };
        let size = self.picture.size;
        c.gpu.run(c.group, &constants(&self.view, size, rows, if c.on_card { FINE } else { 1 }), groups(size, rows));
        let points = size.0.div_ceil(rows.square) as usize * rows.rows as usize;
        let comes = c.gpu.read(c.buffer, 0, points * 4);
        self.piece = Some(Piece { of: self.view, size, rows, comes, since: self.now });
    }

    fn heard(&mut self, ui: &mut Ui, s: Said) {
        match s {
            Said::Ready { on_gpu, .. } => {
                if let Some(c) = &mut self.card { c.on_card = on_gpu; }
                say(if on_gpu { "on the graphics card" } else { "on the processor" });
            }
            Said::Data(r, b) => {
                let Some(p) = self.piece.take_if(|p| p.comes == r) else { return };
                if p.of == self.view && p.size == self.picture.size {
                    let points: Vec<u32> = b.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                    if self.picture.put(p.rows, &points, self.now - p.since) { self.show(ui); }
                }
                self.begin();
            }
            Said::Refused(what, e) => { say(&format!("refused: {:?}, {:?}", what, e)); (self.card, self.piece, self.again) = (None, None, u64::MAX); ui.set_text(NOTE, ui.tr("Nothing can be computed just now")); }
            Said::Lost => { say("the graphics card is gone"); (self.card, self.piece, self.again) = (None, None, self.now + AGAIN_MS); }
            Said::Done(_) => {}
        }
    }

    fn show(&mut self, ui: &mut Ui) {
        let (w, h) = self.picture.size;
        ui.fine_image(PICTURE, w as usize, h as usize, self.picture.px.clone());
        let ms = self.now - self.began;
        let on_card = self.card.as_ref().is_some_and(|c| c.on_card);
        let note = if self.picture.done() { ui.tf(if on_card { "Graphics card, {} ms" } else { "Processor, {} ms" }, &[&format!("{}", ms)]) } else { String::from(ui.tr("Computing…")) };
        ui.set_text(NOTE, &note);
        if self.picture.done() { say(&format!("a picture of {}x{} in {} ms, {} steps", w, h, ms, self.view.steps())); } else { say(&format!("squares in {} ms", ms)); }
    }

    /// The pixels of the picture for the space it has.
    fn fit(&mut self, ui: &mut Ui) {
        let (w, h) = ui.size();
        let r = picture_at(w as i32, h as i32, self.top);
        let size = (ui.pixels(r.w.max(1) as u32).max(1), ui.pixels(r.h.max(1) as u32).max(1));
        if size == self.picture.size { return; }
        self.picture = Picture::new(size);
        // Its buffer is as long as the picture, so there is a new one.
        self.card = None;
        self.start();
        self.afresh(ui);
    }
    fn middle(&self) -> (f64, f64) { (self.picture.size.0 as f64 / 2.0, self.picture.size.1 as f64 / 2.0) }
    /// A place in the window, in the picture's pixels.
    fn pixel(&self, ui: &Ui, x: i32, y: i32) -> (f64, f64) { let s = ui.scale() as f64 / 100.0; (x as f64 * s, (y - self.top) as f64 * s) }
    fn zoom(&mut self, ui: &mut Ui, by: f64, at: (f64, f64)) { let v = self.view.zoomed(by, at, self.picture.size); self.look(ui, v); }
    fn shift(&mut self, ui: &mut Ui, dx: f64, dy: f64) { let v = self.view.moved(dx, dy, self.picture.size); self.look(ui, v); }
    fn change(&mut self, ui: &mut Ui, julia: bool) {
        if julia == (self.view.set != Set::Mandelbrot) { return; }
        let v = if julia { self.view.julia() } else { View::whole(Set::Mandelbrot) };
        ui.select(SETS, Some(julia as usize));
        say(if julia { "a Julia set" } else { "the Mandelbrot set" });
        self.look(ui, v);
    }
}

impl App for Fractals {
    fn title(&self) -> &str { "Fractals" }
    fn words(&self) -> Words { TEXTS }
    fn size(&self) -> (u32, u32) { (640, 460) }
    fn size_limits(&self) -> Option<((u32, u32), (u32, u32))> { Some(((480, 300), (1024, 800))) }

    fn build(&mut self, ui: &mut Ui) {
        self.top = ui.app_menus(MENUS, alloc::vec![ui.menu("View", &["Mandelbrot set\tM", "Julia set\tJ", "-", "Larger\t+", "Smaller\t-", "All of it\t0", "-", "Close\tCtrl+W"])]);
        let (w, h) = ui.size();
        for (id, r) in places(w as i32, h as i32, self.top) {
            match id {
                PICTURE => ui.image(id, r, 0, 0, Vec::new(), ui.tr("Computing…")),
                SETS => ui.choice(id, r, alloc::vec![String::from("Mandelbrot"), String::from("Julia")], Some(0), ""),
                SMALLER => ui.button(id, r, "\u{2212}"),
                LARGER => ui.button(id, r, "+"),
                WHOLE => ui.button(id, r, ui.tr("All of it")),
                _ => ui.label(id, r, ui.tr("Computing…")),
            };
        }
        ui.set_about(SMALLER, ui.tr("Smaller"));
        ui.set_about(LARGER, ui.tr("Larger"));
        self.now = time::uptime_ms();
        self.fit(ui);
        say("ready");
    }
    fn resized(&mut self, ui: &mut Ui, w: u32, h: u32) {
        for (id, r) in places(w as i32, h as i32, self.top) { ui.set_rect(id, r); }
        self.fit(ui);
    }

    fn event(&mut self, cx: &mut Cx, e: &Event) {
        let (w, h) = cx.ui.size();
        let r = picture_at(w as i32, h as i32, self.top);
        let ui = &mut *cx.ui;
        match *e {
            // A menu has the keys while it is open, and the choice has the arrows.
            Event::Key(_) if ui.focused() == Some(MENUS) => {}
            Event::Key(k) => match k {
                Key::Char('+' | '=') => self.zoom(ui, PRESS, self.middle()),
                Key::Char('-') => self.zoom(ui, 1.0 / PRESS, self.middle()),
                Key::Char('0') => self.look(ui, View::whole(self.view.set)),
                Key::Char('m' | 'M') => self.change(ui, false),
                Key::Char('j' | 'J') => self.change(ui, true),
                Key::Left if ui.focused() != Some(SETS) => self.shift(ui, -STEP, 0.0),
                Key::Right if ui.focused() != Some(SETS) => self.shift(ui, STEP, 0.0),
                Key::Up => self.shift(ui, 0.0, -STEP),
                Key::Down => self.shift(ui, 0.0, STEP),
                _ => {}
            },
            Event::Scroll { x, y, by } if r.contains(x, y) => { let at = self.pixel(ui, x, y); self.zoom(ui, if by < 0 { NOTCH } else { 1.0 / NOTCH }, at); }
            Event::Pointer(p) => match p.phase {
                Phase::Down if r.contains(p.x, p.y) => self.held = Some((p.x, p.y)),
                Phase::Move => {
                    let Some(from) = self.held.filter(|_| p.buttons & 1 != 0) else { self.held = None; return };
                    self.held = Some((p.x, p.y));
                    let (a, b) = (self.pixel(ui, from.0, from.1), self.pixel(ui, p.x, p.y));
                    self.shift(ui, a.0 - b.0, a.1 - b.1);
                }
                _ => self.held = None,
            },
            _ => {}
        }
    }

    fn action(&mut self, cx: &mut Cx, a: Action) {
        match a {
            Action::Selected(SETS, n) => self.change(cx.ui, n == 1),
            Action::Menu(MENUS, 0, n @ 0..=1) => self.change(cx.ui, n == 1),
            Action::Pressed(LARGER) | Action::Menu(MENUS, 0, 3) => self.zoom(cx.ui, PRESS, self.middle()),
            Action::Pressed(SMALLER) | Action::Menu(MENUS, 0, 4) => self.zoom(cx.ui, 1.0 / PRESS, self.middle()),
            Action::Pressed(WHOLE) | Action::Menu(MENUS, 0, 5) => self.look(cx.ui, View::whole(self.view.set)),
            Action::Menu(MENUS, 0, 7) => cx.quit(),
            _ => {}
        }
    }

    fn work(&mut self, cx: &mut Cx) -> bool {
        self.now = time::uptime_ms();
        while let Some(s) = self.card.as_mut().and_then(|c| c.gpu.step()) { self.heard(cx.ui, s); }
        false
    }
    fn waits(&self) -> Option<u32> { self.card.as_ref().and_then(|c| gpu::waits(&c.gpu)) }

    fn tick(&mut self, _cx: &mut Cx, now_ms: u64) {
        self.now = now_ms;
        if self.card.is_none() && now_ms >= self.again { self.start(); self.begin(); }
    }
}

fn main() -> i32 {
    aurora_sdk::run(&mut Fractals { view: View::whole(Set::Mandelbrot), picture: Picture::new((1, 1)), card: None, piece: None, again: 0, began: 0, now: 0, held: None, top: 0 })
}
