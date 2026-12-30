//! Models: things in STL and OBJ files, to be looked at from all sides. They are drawn with shaders of the app's own (`scene`), by the
//! graphics card where the system can use one. Reading files, turning and how finely is drawn are in `logic`.
#![no_std]
#![no_main]
extern crate alloc;
mod scene;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_sdk::appkit::dialog::Mode;
use aurora_sdk::appkit::event::{Event, Key, Phase, Way};
use aurora_sdk::appkit::lifecycle::State;
use aurora_sdk::appkit::ui::{Action, Rect, Ui};
use aurora_sdk::appkit::words::Words;
use aurora_sdk::gpu::{self, Buffer, Gpu, Reading, Said, What};
use aurora_sdk::{fs, log::Line, time, App, Cx};
use models_logic::grid::Grid;
use models_logic::pace::{grown, room, Detail, Pace};
use models_logic::read::{known, size_text, Model, Reader, Why, TRIANGLE};
use models_logic::view::{Side, View};
use scene::{Colors, Scene};
aurora_sdk::app_heap!();
aurora_sdk::entry!(main);

const MENUS: u16 = 1;
const PICTURE: u16 = 2;
const OPEN: u16 = 3;
const HAND: u16 = 4;
const SMALLER: u16 = 5;
const LARGER: u16 = 6;
const WHOLE: u16 = 7;
const NOTE: u16 = 8;
/// What the file dialog is opened for.
const CHOSEN: u32 = 1;

/// One press of a key or a button, and one notch of the wheel.
const PRESS: f32 = 1.4;
const NOTCH: f32 = 1.15;
/// An arrow key turns the model as far as this many points of the hand, or moves it by them.
const STEP: f32 = 16.0;
/// After the graphics card was taken away: how long until another is asked for, and how often in a row.
const AGAIN_MS: u64 = 500;
const TRIES: u32 = 3;
/// Bytes of the file that are read in one go, and of the model that are handed over in one.
const PIECE: usize = 256 << 10;
const PART: usize = 1 << 20;
/// More would take too long to look at.
const MOST: usize = 1_000_000;

static TEXTS: Words = Words { languages: &["de", "fr", "ar", "he"], rows: &[
    &["Models", "Modelle", "Modèles", "مجسمات", "מודלים"],
    &["Open a model (STL or OBJ), or drop one here", "Ein Modell (STL oder OBJ) öffnen oder hierher ziehen", "Ouvrez un modèle (STL ou OBJ) ou déposez-en un ici", "افتح مجسمًا (STL أو OBJ) أو أفلته هنا", "פתחו מודל (STL או OBJ) או גררו אחד לכאן"],
    &["Turn", "Drehen", "Tourner", "تدوير", "סיבוב"],
    &["Move", "Schieben", "Déplacer", "تحريك", "הזזה"],
    &["What dragging does", "Was das Ziehen tut", "Effet du glissement", "ما يفعله السحب", "מה עושה הגרירה"],
    &["All of it", "Alles", "Tout", "الكل", "הכול"],
    &["Front", "Vorn", "Face", "الأمام", "מלפנים"],
    &["Right side", "Rechts", "Côté droit", "الجانب الأيمن", "מימין"],
    &["Top", "Oben", "Dessus", "الأعلى", "מלמעלה"],
    &["Lay it down or stand it up", "Hinlegen oder aufstellen", "Coucher ou redresser", "وضعه أفقيًا أو رأسيًا", "להשכיב או להעמיד"],
    &["Show or hide the grid", "Raster ein- oder ausblenden", "Afficher ou masquer la grille", "إظهار الشبكة أو إخفاؤها", "להציג או להסתיר את הרשת"],
    &["{}, {} triangles", "{}, {} Dreiecke", "{}, {} triangles", "{}، {} مثلثًا", "{}, {} משולשים"],
    &["{}, grid {}, {} triangles", "{}, Raster {}, {} Dreiecke", "{}, grille {}, {} triangles", "{}، شبكة {}، {} مثلثًا", "{}, רשת {}, {} משולשים"],
    &["Model {}", "Modell {}", "Modèle {}", "المجسم {}", "המודל {}"],
    &["Opening… {} %", "Wird geöffnet … {} %", "Ouverture… {} %", "جارٍ الفتح… {} ٪", "פתיחה… {} %"],
    &["{} cannot be opened: {}", "{} lässt sich nicht öffnen: {}", "Impossible d’ouvrir {} : {}", "تعذر فتح {}: {}", "לא ניתן לפתוח את {}: {}"],
    &["it is no STL or OBJ model, or it is damaged", "kein STL- oder OBJ-Modell, oder beschädigt", "ce n’est pas un modèle STL ou OBJ, ou il est endommagé", "ليس مجسم STL أو OBJ، أو أنه تالف", "זה לא מודל STL או OBJ, או שהוא פגום"],
    &["there is nothing in it to be seen", "es enthält nichts, was zu sehen wäre", "il ne contient rien à voir", "لا يوجد فيه ما يمكن رؤيته", "אין בו מה לראות"],
    &["a part of it is missing", "ein Teil davon fehlt", "il en manque une partie", "جزء منه مفقود", "חלק ממנו חסר"],
    &["Nothing can be drawn just now", "Gerade lässt sich nichts zeichnen", "Aucun dessin possible pour l’instant", "لا يمكن الرسم الآن", "אי אפשר לצייר כרגע"],
] };

/// A worker, and what is made with it.
struct Card {
    gpu: Gpu, scene: Scene,
    /// Once it has said what it is: whether it is the graphics card.
    on_card: Option<bool>,
    /// The bytes that buffers may have.
    bytes: usize,
    /// How much of the model it has.
    sent: Option<(Buffer, usize)>,
    /// The picture that is being drawn.
    shot: Option<Shot>,
}
struct Shot { comes: Reading, detail: Detail, size: (u32, u32), of: (View, Colors), fits: (u32, u32), since: u64 }
struct Loading { path: String, file: fs::File, reader: Reader, at: u64, since: u64, told: u64 }

struct Models {
    /// What to open first.
    first: String,
    card: Option<Card>, again: u64, lost: u32,
    loading: Option<Loading>, model: Option<Model>, path: String,
    view: View, pace: Pace, colors: Colors,
    /// Pixels of the picture on the screen, and how many of them a point is wide.
    size: (u32, u32), scale: f32,
    moves: bool, held: Option<(i32, i32)>, now: u64, top: i32, piece: Vec<u8>, said: bool, moving: bool,
}

fn say(what: &str) { Line::new().s("models: ").s(what).say(); }
fn base(path: &str) -> &str { path.rsplit('/').next().unwrap_or(path) }
fn folder_of(path: &str) -> &str { match path.rfind('/') { Some(0) | None => "/", Some(i) => &path[..i] } }

fn picture_at(w: i32, h: i32, top: i32) -> Rect { Rect::new(0, top, w, h - top - 40) }
fn places(w: i32, h: i32, top: i32) -> [(u16, Rect); 7] {
    let y = h - 34;
    [(PICTURE, picture_at(w, h, top)), (OPEN, Rect::new(8, y, 92, 28)), (HAND, Rect::new(108, y, 112, 28)), (SMALLER, Rect::new(228, y, 34, 28)), (LARGER, Rect::new(266, y, 34, 28)),
     (WHOLE, Rect::new(308, y, 80, 28)), (NOTE, Rect::new(398, y + 4, (w - 406).max(0), 20))]
}

impl Models {
    fn open(&mut self, cx: &mut Cx, path: &str) {
        if !known(path) { return self.refuse(cx.ui, path, "it is no STL or OBJ model, or it is damaged"); }
        let file = match fs::File::open(path) { Ok(f) => f, Err(e) => return self.refuse(cx.ui, path, e.text()) };
        // Half of what this app may have: the other is for reading, and for pictures.
        let most = MOST.min(aurora_sdk::memory_limit() / 2 / TRIANGLE);
        let reader = Reader::new(base(path), file.size(), most);
        self.now = time::uptime_ms();
        self.loading = Some(Loading { path: path.into(), file, reader, at: 0, since: self.now, told: 0 });
    }

    /// Reads the next piece of the file.
    fn load(&mut self, cx: &mut Cx) {
        let Some(l) = &mut self.loading else { return };
        self.piece.resize(PIECE, 0);
        let r = match l.file.read_at(l.at, &mut self.piece) {
            Ok(0) => None,
            Ok(n) => { l.at += n as u64; Some(l.reader.add(&self.piece[..n]).map_err(|w| (w, None))) }
            Err(e) => Some(Err((Why::Cut, Some(e)))),
        };
        if let Some(Ok(())) = r {
            // Short files are there before anybody could read this.
            if self.now >= l.since + 300 && self.now >= l.told + 200 {
                l.told = self.now;
                let t = cx.ui.tf("Opening… {} %", &[&cx.ui.language().int((l.at * 100 / l.file.size().max(1)) as i64)]);
                cx.ui.set_text(NOTE, &t);
            }
            return;
        }
        let Some(l) = self.loading.take() else { return };
        self.piece = Vec::new();
        match r.map_or_else(|| l.reader.done().map_err(|w| (w, None)), |e| e.and(Err((Why::Cut, None)))) {
            Ok(m) => {
                say(&format!("a model of {} triangles read in {} ms", m.triangles(), self.now - l.since));
                let _ = cx.set_title(base(&l.path));
                let _ = cx.set_document(&l.path);
                self.view = View { grid: self.view.grid, ..View::whole(m.z_up) };
                self.path = l.path;
                self.show(cx.ui, m);
            }
            Err((w, e)) => {
                let why = match (e, w) {
                    (Some(e), _) => e.text(), (_, Why::NotAModel) => "it is no STL or OBJ model, or it is damaged", (_, Why::Empty) => "there is nothing in it to be seen",
                    (_, Why::Cut) => "a part of it is missing", (_, Why::TooLarge) => "too large",
                };
                self.refuse(cx.ui, &l.path, why);
            }
        }
    }
    /// Says why a file is not shown: in the middle of the window, unless another model is there.
    fn refuse(&self, ui: &mut Ui, path: &str, why: &str) {
        say("cannot open it");
        let t = ui.tf("{} cannot be opened: {}", &[&base(path), &ui.tr(why)]);
        if self.model.is_some() { return ui.set_text(NOTE, &t); }
        ui.set_text(NOTE, "");
        ui.set_text(PICTURE, &t);
    }
    /// The model was read, but the graphics card has no room for it.
    fn too_large(&mut self, ui: &mut Ui) {
        self.model = None;
        ui.set_image(PICTURE, 0, 0, Vec::new());
        let path = core::mem::take(&mut self.path);
        self.refuse(ui, &path, "too large");
    }
    fn show(&mut self, ui: &mut Ui, m: Model) {
        let about = ui.tf("Model {}", &[&base(&self.path)]);
        ui.set_about(PICTURE, &about);
        self.model = Some(m);
        self.note(ui);
        self.said = false;
        if let Some(c) = &mut self.card { c.sent = None; }
        self.pace.change(self.now, false);
        self.enable(ui);
    }
    /// How large the model is, how wide the squares of the grid are, and of how many triangles it is.
    fn note(&self, ui: &mut Ui) {
        let Some(m) = &self.model else { return };
        let l = ui.language();
        let (size, count) = (size_text(m.size, |v, places| l.fixed(v, places)), l.int(m.triangles() as i64));
        let t = match Grid::below(m, self.view.z_up).side.filter(|_| self.view.grid) {
            Some((v, places)) => ui.tf("{}, grid {}, {} triangles", &[&size, &l.fixed(v, places), &count]),
            None => ui.tf("{}, {} triangles", &[&size, &count]),
        };
        ui.set_text(NOTE, &t);
    }
    fn enable(&self, ui: &mut Ui) { for id in [HAND, SMALLER, LARGER, WHOLE] { ui.set_enabled(id, self.model.is_some()); } }

    /// Starts a worker.
    fn start(&mut self) {
        let Ok(mut gpu) = gpu::start() else { self.again = self.now + AGAIN_MS; return };
        let scene = Scene::new(&mut gpu);
        self.card = Some(Card { gpu, scene, on_card: None, bytes: 0, sent: None, shot: None });
    }
    /// Images for the space the picture has.
    fn fit(&mut self) {
        let Some(c) = self.card.as_mut().filter(|c| c.on_card.is_some()) else { return };
        let (n, smooth) = room(self.size, c.gpu.images());
        c.scene.fit(&mut c.gpu, models_logic::pace::coarse(self.size, n));
        c.scene.point = c.scene.finest.0 as f32 / self.size.0.max(1) as f32 * self.scale;
        self.pace.smooth = smooth;
        self.pace.change(self.now, false);
    }

    /// Asks for whatever comes next.
    fn go(&mut self, ui: &mut Ui) {
        let (Some(c), Some(m)) = (&mut self.card, &self.model) else { return };
        if c.on_card.is_none() || c.shot.is_some() { return; }
        let (to, sent) = match &mut c.sent {
            Some(s) => s,
            None => {
                if m.corners.len() > c.bytes {
                    self.too_large(ui);
                    return self.enable(ui);
                }
                let b = c.scene.model(&mut c.gpu, m.corners.len());
                c.sent.insert((b, 0))
            }
        };
        while *sent < m.corners.len() {
            // One part after the other, so that there is not all of it a second time.
            if c.gpu.busy() { return; }
            let n = (m.corners.len() - *sent).min(PART);
            c.gpu.write(*to, *sent as u32, m.corners[*sent..*sent + n].into());
            *sent += n;
        }
        let Some(detail) = self.pace.next(self.now) else { return };
        let grid = self.view.grid.then(|| Grid::below(m, self.view.z_up));
        if let Some((comes, size)) = c.scene.draw(&mut c.gpu, &self.view, detail, &self.colors, grid.as_ref()) {
            c.shot = Some(Shot { comes, detail, size, of: (self.view, self.colors), fits: self.size, since: self.now });
        }
    }

    fn heard(&mut self, ui: &mut Ui, s: Said) {
        match s {
            Said::Ready { on_gpu, bytes } => {
                if let Some(c) = &mut self.card { (c.on_card, c.bytes) = (Some(on_gpu), bytes as usize); }
                say(if on_gpu { "on the graphics card" } else { "on the processor" });
                self.pace = Pace::new(if on_gpu { 1 } else { 4 }, false);
                self.fit();
            }
            Said::Data(r, b) => {
                let Some(s) = self.card.as_mut().and_then(|c| c.shot.take_if(|s| s.comes == r)) else { return };
                self.lost = 0;
                let ms = self.now - s.since;
                if s.fits == self.size && self.model.is_some() {
                    let px: Vec<u32> = b.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0])).collect();
                    let px = if s.size == self.size { px } else { grown(&px, s.size, self.size) };
                    ui.fine_image(PICTURE, self.size.0 as usize, self.size.1 as usize, px);
                }
                self.pace.drawn(s.detail, ms, s.of == (self.view, self.colors) && s.fits == self.size);
                match s.detail {
                    // Once for each time that it moves.
                    Detail::Coarse(n) => if !core::mem::replace(&mut self.moving, true) { say(&format!("a picture, one for {} pixels each way, in {} ms", n, ms)); },
                    // The first of each model.
                    _ if !self.said => { self.moving = false; say(&format!("a picture of {}x{} in {} ms{}", s.size.0, s.size.1, ms, if s.detail == Detail::Smooth { ", smooth" } else { "" })); self.said = !self.pace.waits(); }
                    _ => self.moving = false,
                }
            }
            Said::Refused(What::Buffer(_) | What::Write(_), _) if self.model.is_some() => {
                self.too_large(ui);
                self.enable(ui);
            }
            Said::Refused(what, e) => { say(&format!("refused: {:?}, {:?}", what, e)); self.stop(ui); }
            Said::Lost => {
                say("the graphics card is gone");
                (self.card, self.again, self.lost) = (None, self.now + AGAIN_MS, self.lost + 1);
                if self.lost >= TRIES { self.stop(ui); }
            }
            Said::Done(_) => {}
        }
    }
    fn stop(&mut self, ui: &mut Ui) {
        (self.card, self.again) = (None, u64::MAX);
        ui.set_text(NOTE, ui.tr("Nothing can be drawn just now"));
    }

    fn look(&mut self, ui: &mut Ui, v: View) {
        if v == self.view || self.model.is_none() { return; }
        self.view = v;
        self.pace.change(self.now, true);
        self.go(ui);
    }
    fn from(&mut self, ui: &mut Ui, s: Side) { let v = self.view.from(s); self.look(ui, v); }
    fn zoom(&mut self, ui: &mut Ui, by: f32, at: (f32, f32)) { let v = self.view.zoomed(by, at, self.size); self.look(ui, v); }
    fn middle(&self) -> (f32, f32) { (self.size.0 as f32 / 2.0, self.size.1 as f32 / 2.0) }
    /// The hand went so many points across and down.
    fn drag(&mut self, ui: &mut Ui, dx: f32, dy: f32, moves: bool) {
        let s = ui.scale() as f32 / 100.0;
        let v = if moves { self.view.moved(dx * s, dy * s, self.size) } else { self.view.turned(dx, dy) };
        self.look(ui, v);
    }
    fn menu(&mut self, cx: &mut Cx, menu: usize, item: usize) {
        match (menu, item) {
            (0, 0) => { let beside = if self.path.is_empty() { aurora_sdk::home() } else { String::from(folder_of(&self.path)) }; cx.open_dialog(CHOSEN, Mode::Open, &beside); }
            (0, 2) => cx.quit(),
            (1, 0) => self.from(cx.ui, Side::Front),
            (1, 1) => self.from(cx.ui, Side::Right),
            (1, 2) => self.from(cx.ui, Side::Top),
            (1, 3) => self.from(cx.ui, Side::Corner),
            (1, 5) => self.zoom(cx.ui, PRESS, self.middle()),
            (1, 6) => self.zoom(cx.ui, 1.0 / PRESS, self.middle()),
            (1, 8) => { let v = View { z_up: !self.view.z_up, ..self.view }; self.look(cx.ui, v); self.note(cx.ui); }
            (1, 9) => { let v = View { grid: !self.view.grid, ..self.view }; self.look(cx.ui, v); self.note(cx.ui); }
            _ => {}
        }
    }
}

impl App for Models {
    fn title(&self) -> &str { "Models" }
    fn words(&self) -> Words { TEXTS }
    fn size(&self) -> (u32, u32) { (700, 500) }
    fn size_limits(&self) -> Option<((u32, u32), (u32, u32))> { Some(((520, 300), (1024, 900))) }

    fn build(&mut self, ui: &mut Ui) {
        self.top = ui.app_menus(MENUS, Vec::from([
            ui.menu("File", &["Open...\tCtrl+O", "-", "Close\tCtrl+W"]),
            ui.menu("View", &["Front\t1", "Right side\t2", "Top\t3", "All of it\t0", "-", "Larger\t+", "Smaller\t-", "-", "Lay it down or stand it up\tU", "Show or hide the grid\tG"])]));
        let (w, h) = ui.size();
        for (id, r) in places(w as i32, h as i32, self.top) {
            match id {
                PICTURE => ui.image(id, r, 0, 0, Vec::new(), ui.tr("Open a model (STL or OBJ), or drop one here")),
                OPEN => ui.button(id, r, ui.tr("Open...")),
                HAND => ui.choice(id, r, Vec::from([String::from(ui.tr("Turn")), String::from(ui.tr("Move"))]), Some(0), ui.tr("What dragging does")),
                SMALLER => ui.button(id, r, "\u{2212}"),
                LARGER => ui.button(id, r, "+"),
                WHOLE => ui.button(id, r, ui.tr("All of it")),
                _ => ui.label(id, r, ""),
            };
        }
        ui.set_about(SMALLER, ui.tr("Smaller"));
        ui.set_about(LARGER, ui.tr("Larger"));
        self.now = time::uptime_ms();
        self.enable(ui);
        ui.focus(Some(OPEN));
        self.measure(ui);
        self.start();
        say("ready");
    }
    fn resized(&mut self, ui: &mut Ui, w: u32, h: u32) {
        for (id, r) in places(w as i32, h as i32, self.top) { ui.set_rect(id, r); }
        if self.measure(ui) { self.fit(); }
    }

    fn lifecycle(&mut self, cx: &mut Cx, s: State) {
        if s == State::Running && !self.first.is_empty() { let p = core::mem::take(&mut self.first); self.open(cx, &p); }
    }

    fn event(&mut self, cx: &mut Cx, e: &Event) {
        self.now = time::uptime_ms();
        if let Event::Drop { token, .. } = *e { if let Ok(p) = cx.take_drop(token) { self.open(cx, &p); } return; }
        let (w, h) = cx.ui.size();
        let r = picture_at(w as i32, h as i32, self.top);
        let ui = &mut *cx.ui;
        // A menu has the keys while it is open, and the choice has the arrows.
        let arrows = ui.focused() != Some(HAND);
        match *e {
            Event::Key(_) if ui.focused() == Some(MENUS) => {}
            Event::Key(k) => match k {
                Key::Char('+' | '=') => self.zoom(ui, PRESS, self.middle()),
                Key::Char('-') => self.zoom(ui, 1.0 / PRESS, self.middle()),
                Key::Char('0') => self.menu(cx, 1, 3),
                Key::Char('1') => self.menu(cx, 1, 0),
                Key::Char('2') => self.menu(cx, 1, 1),
                Key::Char('3') => self.menu(cx, 1, 2),
                Key::Char('u' | 'U') => self.menu(cx, 1, 8),
                Key::Char('g' | 'G') => self.menu(cx, 1, 9),
                Key::Ctrl('o') => self.menu(cx, 0, 0),
                Key::Left if arrows => self.drag(ui, -STEP, 0.0, self.moves),
                Key::Right if arrows => self.drag(ui, STEP, 0.0, self.moves),
                Key::Up => self.drag(ui, 0.0, -STEP, self.moves),
                Key::Down => self.drag(ui, 0.0, STEP, self.moves),
                // With Shift the arrows do what the hand does not.
                Key::Select(Way::Left) => self.drag(ui, -STEP, 0.0, !self.moves),
                Key::Select(Way::Right) => self.drag(ui, STEP, 0.0, !self.moves),
                Key::Select(Way::Up) => self.drag(ui, 0.0, -STEP, !self.moves),
                Key::Select(Way::Down) => self.drag(ui, 0.0, STEP, !self.moves),
                _ => {}
            },
            Event::Scroll { x, y, by } if r.contains(x, y) => {
                let s = ui.scale() as f32 / 100.0;
                self.zoom(ui, if by < 0 { NOTCH } else { 1.0 / NOTCH }, (x as f32 * s, (y - self.top) as f32 * s));
            }
            Event::Pointer(p) => match p.phase {
                Phase::Down if r.contains(p.x, p.y) => self.held = Some((p.x, p.y)),
                Phase::Move => {
                    let Some(from) = self.held.filter(|_| p.buttons & 1 != 0) else { self.held = None; return };
                    self.held = Some((p.x, p.y));
                    self.drag(ui, (p.x - from.0) as f32, (p.y - from.1) as f32, self.moves);
                }
                _ => self.held = None,
            },
            _ => {}
        }
    }

    fn file_chosen(&mut self, cx: &mut Cx, _tag: u32, path: Option<String>) { if let Some(p) = path { self.open(cx, &p); } }

    fn action(&mut self, cx: &mut Cx, a: Action) {
        match a {
            Action::Pressed(OPEN) => self.menu(cx, 0, 0),
            Action::Pressed(SMALLER) => self.menu(cx, 1, 6),
            Action::Pressed(LARGER) => self.menu(cx, 1, 5),
            Action::Pressed(WHOLE) => self.menu(cx, 1, 3),
            Action::Selected(HAND, n) => self.moves = n == 1,
            Action::Menu(MENUS, m, i) => self.menu(cx, m, i),
            _ => {}
        }
    }

    fn work(&mut self, cx: &mut Cx) -> bool {
        self.now = time::uptime_ms();
        let colors = if cx.theme().dark { scene::DARK } else { scene::LIGHT };
        if colors != self.colors { self.colors = colors; self.pace.change(self.now, false); }
        self.load(cx);
        while let Some(s) = self.card.as_mut().and_then(|c| c.gpu.step()) { self.heard(cx.ui, s); }
        self.go(cx.ui);
        self.loading.is_some()
    }
    fn waits(&self) -> Option<u32> { self.card.as_ref().and_then(|c| gpu::waits(&c.gpu)) }

    fn tick(&mut self, cx: &mut Cx, now_ms: u64) {
        self.now = now_ms;
        if self.card.is_none() && now_ms >= self.again { self.start(); }
        self.go(cx.ui);
    }
}
impl Models {
    /// How many pixels the picture has; true if that is another number than before.
    fn measure(&mut self, ui: &Ui) -> bool {
        let (w, h) = ui.size();
        let r = picture_at(w as i32, h as i32, self.top);
        let size = (ui.pixels(r.w.max(1) as u32).max(1), ui.pixels(r.h.max(1) as u32).max(1));
        self.scale = ui.scale() as f32 / 100.0;
        size != core::mem::replace(&mut self.size, size)
    }
}

fn main() -> i32 {
    // Models come from strangers: whatever one does to this program, it can only read, and only a person's own folders and other
    // disks.
    if aurora_sdk::keep_to("models", &["/public", "/media"], false, false).is_err() { say("no limits set"); return 1; }
    let first = aurora_sdk::args().into_iter().next().map_or(String::new(), |p| if p.starts_with('/') { p } else { format!("{}/{}", aurora_sdk::started_in().trim_end_matches('/'), p) });
    aurora_sdk::run(&mut Models {
        first, card: None, again: 0, lost: 0, loading: None, model: None, path: String::new(), view: View::whole(true), pace: Pace::new(1, false), colors: scene::LIGHT,
        size: (1, 1), scale: 1.0, moves: false, held: None, now: 0, top: 0, piece: Vec::new(), said: false, moving: false,
    })
}
