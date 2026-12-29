//! Archive: shows what is in a zip archive, unpacks it into a folder beside it, and makes new ones. A long one is worked on a
//! piece at a time, so the window answers meanwhile. How archives are read and written is in `logic`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use archive_logic::{base, common_top, joined, new_name, open, place, Entry, Packer, Sink, Source, Unpacker, When, Why, MOST_ENTRIES};
use aurora_sdk::appkit::dialog::Mode;
use aurora_sdk::appkit::event::Event;
use aurora_sdk::appkit::lifecycle::State;
use aurora_sdk::appkit::ui::{Action, Rect, Ui};
use aurora_sdk::appkit::words::Words;
use aurora_sdk::{fs, log::Line, App, Cx, Errno};
aurora_sdk::app_heap!();
aurora_sdk::entry!(main);

const MENUS: u16 = 1;
const LIST: u16 = 2;
const STATUS: u16 = 3;
const FIRST: u16 = 4;
const SECOND: u16 = 5;
const THIRD: u16 = 6;
const FOURTH: u16 = 7;

/// What the file dialog was opened for.
const OPENED: u32 = 1;
const ADDED: u32 = 2;
const SAVED: u32 = 3;

static TEXTS: Words = Words { languages: &["de", "fr", "ar", "he"], rows: &[
    &["Archive", "Archiv", "Archive", "أرشيف", "ארכיון"],
    &["New archive", "Neues Archiv", "Nouvelle archive", "أرشيف جديد", "ארכיון חדש"],
    &["Unpack all", "Alles auspacken", "Tout extraire", "فك الكل", "חילוץ הכול"],
    &["Unpack the chosen one", "Ausgewähltes auspacken", "Extraire l’élément choisi", "فك العنصر المختار", "חילוץ הפריט שנבחר"],
    &["Add to the new archive...", "Zum neuen Archiv hinzufügen...", "Ajouter à la nouvelle archive...", "إضافة إلى الأرشيف الجديد...", "הוספה לארכיון החדש..."],
    &["Save the new archive...", "Neues Archiv sichern...", "Enregistrer la nouvelle archive...", "حفظ الأرشيف الجديد...", "שמירת הארכיון החדש..."],
    &["What is in the archive", "Inhalt des Archivs", "Contenu de l’archive", "محتويات الأرشيف", "תוכן הארכיון"],
    &["Open\u{2026}", "Öffnen\u{2026}", "Ouvrir\u{2026}", "فتح\u{2026}", "פתיחה\u{2026}"],
    &["Add\u{2026}", "Hinzufügen\u{2026}", "Ajouter\u{2026}", "إضافة\u{2026}", "הוספה\u{2026}"],
    &["Save\u{2026}", "Sichern\u{2026}", "Enregistrer\u{2026}", "حفظ\u{2026}", "שמירה\u{2026}"],
    &["Unpack this", "Dieses auspacken", "Extraire ceci", "فك هذا", "חילוץ הפריט"],
    &["Open a zip archive, drop one here, or make a new one", "Ein Zip-Archiv öffnen, hierher ziehen oder neu anlegen", "Ouvrez une archive zip, déposez-en une ici ou créez-en une", "افتح أرشيف zip أو أفلته هنا أو أنشئ واحدًا جديدًا", "אפשר לפתוח ארכיון zip, לגרור אחד לכאן או ליצור חדש"],
    &["Add files and folders, or drop them here from Files", "Dateien und Ordner hinzufügen oder aus Dateien hierher ziehen", "Ajoutez des fichiers et des dossiers, ou déposez-les ici", "أضف ملفات ومجلدات أو أفلتها هنا من الملفات", "אפשר להוסיף קבצים ותיקיות או לגרור אותם לכאן"],
    // How many and how much.
    &["1 file", "1 Datei", "1 fichier", "ملف واحد", "קובץ אחד"],
    &["{} files", "{} Dateien", "{} fichiers", "عدد الملفات: {}", "{} קבצים"],
    &["1 item for a new archive", "1 Objekt für ein neues Archiv", "1 élément pour une nouvelle archive", "عنصر واحد لأرشيف جديد", "פריט אחד לארכיון חדש"],
    &["{} items for a new archive", "{} Objekte für ein neues Archiv", "{} éléments pour une nouvelle archive", "العناصر لأرشيف جديد: {}", "{} פריטים לארכיון חדש"],
    &["1 byte", "1 Byte", "1 octet", "بايت واحد", "בייט אחד"],
    &["{} bytes", "{} Byte", "{} octets", "{} بايت", "{} בייטים"],
    &["{} KB", "", "{} ko"],
    &["{} MB", "", "{} Mo"],
    &["{} GB", "", "{} Go"],
    &["{}, {} when they are unpacked", "{}, ausgepackt {}", "{}, {} une fois extraits", "{}، {} بعد فكها", "{}, {} לאחר החילוץ"],
    // What became of it.
    &["{}   (not unpacked: {})", "{}   (nicht ausgepackt: {})", "{}   (non extrait : {})", "{}   (لم يُفك: {})", "{}   (לא חולץ: {})"],
    &["{} cannot be opened: {}", "{} lässt sich nicht öffnen: {}", "Impossible d’ouvrir {} : {}", "تعذر فتح {}: {}", "לא ניתן לפתוח את {}: {}"],
    &["Not unpacked: no folder can be made here ({})", "Nicht ausgepackt: hier lässt sich kein Ordner anlegen ({})", "Non extrait : impossible de créer un dossier ici ({})", "لم يُفك: تعذر إنشاء مجلد هنا ({})", "לא חולץ: לא ניתן ליצור כאן תיקייה ({})"],
    &["Not saved: {}", "Nicht gesichert: {}", "Non enregistré : {}", "لم يُحفظ: {}", "לא נשמר: {}"],
    &["Stopped. Unpacked: {}", "Gestoppt. Ausgepackt: {}", "Arrêté. Extrait : {}", "توقف. ما تم فكه: {}", "נעצר. חולצו: {}"],
    &["Stopped. Nothing was saved", "Gestoppt. Nichts wurde gesichert", "Arrêté. Rien n’a été enregistré", "توقف. لم يُحفظ شيء", "נעצר. דבר לא נשמר"],
    &["{} unpacked into {}", "{} ausgepackt nach {}", "{} : extrait dans {}", "{}، فُكت إلى {}", "{} חולצו אל {}"],
    &["{}, 1 not: {}", "{}, 1 nicht: {}", "{}, 1 non : {}", "{}، وواحد لا: {}", "{}, אחד לא: {}"],
    &["{}, {} not (the list says why)", "{}, {} nicht (Gründe in der Liste)", "{}, {} non (la liste dit pourquoi)", "{}، {} لا (السبب في القائمة)", "{}, {} לא (הסיבה ברשימה)"],
    &["{} unpacked, then it ended: {}", "{} ausgepackt, dann war Schluss: {}", "{} : extrait, puis arrêt : {}", "{}، ثم توقف: {}", "{} חולצו, ואז זה נעצר: {}"],
    &["Saved: {} in {}", "Gesichert: {} in {}", "Enregistré : {} en {}", "تم الحفظ: {} في {}", "נשמר: {} ב־{}"],
    &["Unpacking: {} of {}", "Wird ausgepackt: {} von {}", "Extraction : {} sur {}", "جارٍ الفك: {} من {}", "מחלץ: {} מתוך {}"],
    &["Packing: {}, {} so far", "Wird gepackt: {}, bisher {}", "Compression : {}, {} jusqu’ici", "جارٍ الضغط: {}، {} حتى الآن", "אורז: {}, {} עד כה"],
    // Why.
    &["its name leads elsewhere", "sein Name führt woandershin", "son nom mène ailleurs", "اسمه يؤدي إلى مكان آخر", "השם שלו מוביל למקום אחר"],
    &["it cannot be read", "nicht lesbar", "illisible", "تعذرت قراءته", "לא ניתן לקרוא אותו"],
    &["the disk is full", "der Datenträger ist voll", "le disque est plein", "القرص ممتلئ", "הדיסק מלא"],
    &["that is not allowed", "das ist nicht erlaubt", "ce n’est pas autorisé", "هذا غير مسموح", "זה אסור"],
    &["it is not there any more", "nicht mehr vorhanden", "il n’est plus là", "لم يعد موجودًا", "הוא כבר אינו שם"],
    &["the disk was taken out", "der Datenträger wurde entfernt", "le disque a été retiré", "أُزيل القرص", "הדיסק הוצא"],
    &["this is not a zip archive", "das ist kein Zip-Archiv", "ce n’est pas une archive zip", "هذا ليس أرشيف zip", "זה אינו ארכיון zip"],
    &["it is damaged", "beschädigt", "endommagé", "إنه تالف", "הוא פגום"],
    &["it is one part of an archive in several files", "ein Teil eines Archivs aus mehreren Dateien", "une partie d’une archive en plusieurs fichiers", "جزء من أرشيف في عدة ملفات", "חלק מארכיון שמחולק לכמה קבצים"],
    &["it is locked with a passphrase, which this app cannot open", "mit einer Passphrase gesperrt; das kann dieses Programm nicht öffnen", "verrouillé par une phrase secrète, que cette app ne sait pas ouvrir", "مقفل بعبارة مرور، ولا يستطيع هذا التطبيق فتحه", "נעול בסיסמה, והיישום אינו יכול לפתוח אותו"],
    &["it is packed in a way that is not known here ({})", "auf eine hier unbekannte Art gepackt ({})", "compressé d’une manière inconnue ici ({})", "مضغوط بطريقة غير معروفة هنا ({})", "ארוז בדרך שאינה מוכרת כאן ({})"],
    &["it is too large", "zu groß", "trop volumineux", "كبير جدًا", "גדול מדי"],
] };

/// Why something was not unpacked, opened or saved.
#[derive(Clone, Copy)]
enum No { Elsewhere, Why(Why, Option<Errno>) }

/// Folders in each other that are packed.
const DEEPEST: usize = 32;
/// Pieces of 32 KiB before the window is asked for keys again.
const AT_ONCE: usize = 4;

fn say(what: &str) { Line::new().s("archive: ").s(what).say(); }
fn folder_of(path: &str) -> &str { match path.trim_end_matches('/').rfind('/') { Some(0) | None => "/", Some(i) => &path[..i] } }
/// `one` for 1, and `more` with the number otherwise.
fn count(ui: &Ui, n: usize, one: &str, more: &str) -> String { if n == 1 { String::from(ui.tr(one)) } else { ui.tf(more, &[&n]) } }
fn files(ui: &Ui, n: usize) -> String { count(ui, n, "1 file", "{} files") }
fn long(ui: &Ui, n: u64) -> String {
    let (form, tenths) = match n { 0..=999 => return count(ui, n as usize, "1 byte", "{} bytes"), 1000..=999_949 => ("{} KB", n / 100), 999_950..=999_949_999 => ("{} MB", n / 100_000), _ => ("{} GB", n / 100_000_000) };
    ui.tf(form, &[&ui.language().fixed(tenths as i64, 1)])
}
/// A name for the list: signs that would not show are made to.
fn shown(name: &str) -> String { name.chars().map(|c| if c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') { '?' } else { c }).collect() }
fn why(ui: &Ui, no: No) -> String {
    String::from(ui.tr(match no {
        No::Elsewhere => "its name leads elsewhere",
        No::Why(Why::Io, io) => io.map_or("it cannot be read", |e| match e { Errno::NoSpc => "the disk is full", Errno::Acces | Errno::Perm => "that is not allowed", Errno::NoEnt => "it is not there any more", Errno::Pipe => "the disk was taken out", e => e.text() }),
        No::Why(Why::NotAnArchive, _) => "this is not a zip archive",
        No::Why(Why::Damaged, _) => "it is damaged",
        No::Why(Why::Split, _) => "it is one part of an archive in several files",
        No::Why(Why::Encrypted, _) => "it is locked with a passphrase, which this app cannot open",
        No::Why(Why::Method(m), _) => return ui.tf("it is packed in a way that is not known here ({})", &[&m]),
        No::Why(Why::TooMuch, _) => "it is too large",
    }))
}

/// A file as the logic wants it, and what went wrong with it.
struct From { file: fs::File, err: Option<Errno> }
impl Source for From {
    fn size(&self) -> u64 { self.file.size() }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        match self.file.read_at(off, buf) { Ok(n) => n == buf.len(), Err(e) => { self.err = Some(e); false } }
    }
}
struct To { file: fs::Writer, err: Option<Errno> }
impl Sink for To { fn write(&mut self, d: &[u8]) -> bool { match self.file.write(d) { Ok(()) => true, Err(e) => { self.err = Some(e); false } } } }

/// The archive that is open.
struct Archive { path: String, list: Vec<Entry>, places: Vec<Option<String>>, bad: BTreeMap<usize, No> }

/// Unpacking: which entries are left, and where they go below `dir`.
struct Unpack {
    from: From,
    dir: String,
    left: VecDeque<(usize, String)>,
    now: Option<(Unpacker, To)>,
    folders: BTreeSet<String>,
    used: BTreeSet<String>,
    bytes: (u64, u64),
    files: usize,
    /// The entry being unpacked, and those that could not be, with the reason.
    at: usize,
    failed: BTreeMap<usize, No>,
}

/// Packing: what is left, as (path, name in the archive, whether it is a folder).
struct Pack {
    to: To,
    path: String,
    packer: Packer,
    left: VecDeque<(String, String, bool)>,
    now: Option<From>,
    files: usize,
    when: When,
}

enum Doing { Nothing, Unpack(Unpack), Pack(Pack) }

struct Archiver {
    /// What to open first.
    first: String,
    open: Option<Archive>,
    /// The files of a new archive: path, name, folder. None while one is shown.
    new: Option<Vec<(String, String, bool)>>,
    doing: Doing,
    top: i32,
}

fn places(w: i32, h: i32, top: i32) -> [(u16, Rect); 6] {
    let (m, by) = (12, h - 12 - 30);
    let wide = (w - 2 * m - 3 * 8) / 4;
    let b = |i: i32| Rect::new(m + i * (wide + 8), by, wide, 30);
    [(LIST, Rect::new(m, top + m, w - 2 * m, by - 32 - top - m)), (STATUS, Rect::new(m, by - 26, w - 2 * m, 20)), (FIRST, b(0)), (SECOND, b(1)), (THIRD, b(2)), (FOURTH, b(3))]
}

impl Archiver {
    fn busy(&self) -> bool { !matches!(self.doing, Doing::Nothing) }

    /// The buttons and the list for what is open.
    fn show(&mut self, ui: &mut Ui) {
        let (busy, new) = (self.busy(), self.new.is_some());
        let some = match (&self.new, &self.open) { (Some(n), _) => !n.is_empty(), (_, Some(a)) => !a.list.is_empty(), _ => false };
        let b = [("Open\u{2026}", !busy), ("New", !busy), (if new { "Add\u{2026}" } else { "Unpack all" }, !busy && (some || new)),
            (if busy { "Stop" } else if new { "Save\u{2026}" } else { "Unpack this" }, busy || some)];
        for (id, (text, on)) in [FIRST, SECOND, THIRD, FOURTH].into_iter().zip(b) { ui.set_caption(id, ui.tr(text)); ui.set_enabled(id, on); }
    }
    fn fill(&mut self, ui: &mut Ui) {
        let rows = match (&self.new, &self.open) {
            (Some(new), _) => new.iter().map(|(_, name, dir)| format!("{}{}", shown(name), if *dir { "/" } else { "" })).collect(),
            (_, Some(a)) => a.list.iter().zip(&a.places).enumerate().map(|(i, (e, p))| match (p, a.bad.get(&i)) {
                (None, _) => ui.tf("{}   (not unpacked: {})", &[&shown(&e.name), &why(ui, No::Elsewhere)]),
                (_, Some(no)) => ui.tf("{}   (not unpacked: {})", &[&shown(&e.name), &why(ui, *no)]),
                (Some(p), _) if e.dir => format!("{}/", shown(p)),
                (Some(p), _) => format!("{}   {}", shown(p), long(ui, e.size)),
            }).collect(),
            _ => Vec::new(),
        };
        ui.set_items(LIST, rows);
        self.show(ui);
    }
    fn tell(&self, ui: &mut Ui, t: &str) { ui.set_text(STATUS, ui.tr(t)); }

    fn open(&mut self, cx: &mut Cx, path: &str) {
        if self.busy() { return; }
        let mut from = match fs::File::open(path) { Ok(file) => From { file, err: None }, Err(e) => return self.cannot(cx, path, Why::Io, Some(e)) };
        match open(&mut from) {
            Ok(list) => {
                let _ = cx.set_title(base(path));
                let _ = cx.set_document(path);
                let bytes: u64 = list.iter().fold(0, |n, e| n.saturating_add(e.size));
                let all = list.iter().filter(|e| !e.dir).count();
                say(&format!("opened, {} entries", list.len()));
                let places = list.iter().map(|e| place(&e.name)).collect();
                (self.open, self.new) = (Some(Archive { path: String::from(path), list, places, bad: BTreeMap::new() }), None);
                self.fill(cx.ui);
                self.tell(cx.ui, &cx.ui.tf("{}, {} when they are unpacked", &[&files(cx.ui, all), &long(cx.ui, bytes)]));
            }
            Err(e) => self.cannot(cx, path, e, from.err),
        }
    }
    fn cannot(&mut self, cx: &mut Cx, path: &str, e: Why, io: Option<Errno>) {
        say("cannot open it");
        self.tell(cx.ui, &cx.ui.tf("{} cannot be opened: {}", &[&base(path), &why(cx.ui, No::Why(e, io))]));
    }

    /// All of it, or one entry with what is in it.
    fn unpack(&mut self, cx: &mut Cx, one: Option<usize>) {
        let Some(a) = &self.open else { return };
        if !matches!(self.doing, Doing::Nothing) { return; }
        let from = match fs::File::open(&a.path) { Ok(file) => From { file, err: None }, Err(e) => { let p = a.path.clone(); return self.cannot(cx, &p, Why::Io, Some(e)); } };
        let beside = folder_of(&a.path);
        let free = |name: &str, folder: bool| new_name(name, folder, |n| fs::exists(&joined(beside, n)));
        let known = || a.list.iter().zip(&a.places).enumerate().filter_map(|(i, (e, p))| p.as_deref().map(|p| (i, p, e.dir)));
        let bad = || a.places.iter().enumerate().filter(|p| p.1.is_none()).map(|p| (p.0, No::Elsewhere)).collect();
        let (dir, left, failed) = match one {
            // Everything goes into one new folder: the one that is in it, or one with the archive's name.
            None => {
                let top = common_top(known().map(|(_, p, d)| (p, d)));
                let name = base(&a.path);
                let stem = match name.rfind('.') { Some(i) if i > 0 => &name[..i], _ => name };
                let Some(dir) = free(top.unwrap_or(stem), true) else { return };
                let skip = top.map_or(0, |t| t.len());
                (joined(beside, &dir), known().map(|(i, p, _)| (i, String::from(p[skip..].trim_start_matches('/')))).filter(|(_, p)| !p.is_empty()).collect(), bad())
            }
            Some(n) => {
                let Some(Some(p)) = a.places.get(n) else { return };
                let Some(name) = free(base(p), a.list[n].dir) else { return };
                if a.list[n].dir {
                    let inside = format!("{}/", p);
                    (joined(beside, &name), known().filter_map(|(i, q, _)| q.strip_prefix(inside.as_str()).map(|r| (i, String::from(r)))).collect::<VecDeque<_>>(), BTreeMap::new())
                } else { (String::from(beside), VecDeque::from([(n, name)]), BTreeMap::new()) }
            }
        };
        let bytes = left.iter().fold(0u64, |n, (i, _)| n.saturating_add(a.list[*i].size));
        let mut u = Unpack { from, dir, left, now: None, folders: BTreeSet::new(), used: BTreeSet::new(), bytes: (0, bytes), files: 0, at: 0, failed };
        if one.is_none_or(|n| a.list[n].dir) {
            if let Err(e) = fs::make_folder(&u.dir) { say("no folder made"); return self.tell(cx.ui, &cx.ui.tf("Not unpacked: no folder can be made here ({})", &[&why(cx.ui, No::Why(Why::Io, Some(e)))])); }
        }
        u.folders.insert(String::new());
        self.doing = Doing::Unpack(u);
        self.show(cx.ui);
    }

    fn save(&mut self, cx: &mut Cx, path: &str) {
        let Some(new) = self.new.clone() else { return };
        // A name without an ending gets the usual one.
        let path = if base(path).contains('.') { String::from(path) } else { format!("{}.zip", path) };
        let file = match fs::Writer::create(&path) { Ok(f) => f, Err(e) => { say("cannot save it"); return self.tell(cx.ui, &cx.ui.tf("Not saved: {}", &[&why(cx.ui, No::Why(Why::Io, Some(e)))])); } };
        let when = aurora_sdk::time::now().map_or(When::NONE, |t| When { year: t.year.clamp(1980, 2107) as u16, month: t.month, day: t.day, hour: t.hour, minute: t.minute, second: t.second });
        self.doing = Doing::Pack(Pack { to: To { file, err: None }, path, packer: Packer::new(), left: new.into(), now: None, files: 0, when });
        self.show(cx.ui);
    }

    /// Adds a file or a folder to the new archive, under a name that no other has.
    fn add(&mut self, cx: &mut Cx, path: &str) {
        let Some(new) = &mut self.new else { return };
        let dir = fs::list(path).is_ok();
        let name = place(base(path)).and_then(|n| new_name(&n, dir, |n| new.iter().any(|x| x.1 == n)));
        let Some(name) = name else { return };
        new.push((String::from(path), name, dir));
        say(if dir { "folder added" } else { "file added" });
        let n = new.len();
        self.fill(cx.ui);
        self.tell(cx.ui, &count(cx.ui, n, "1 item for a new archive", "{} items for a new archive"));
    }

    fn begin_new(&mut self, cx: &mut Cx) {
        (self.new, self.open) = (Some(Vec::new()), None);
        let _ = cx.set_title(cx.ui.tr("New archive"));
        let _ = cx.set_document("");
        self.fill(cx.ui);
        self.tell(cx.ui, "Add files and folders, or drop them here from Files");
    }

    fn stop(&mut self, cx: &mut Cx) {
        let t = match core::mem::replace(&mut self.doing, Doing::Nothing) {
            Doing::Nothing => return,
            Doing::Unpack(u) => cx.ui.tf("Stopped. Unpacked: {}", &[&files(cx.ui, u.files)]),
            // What was written is not there before it is finished.
            Doing::Pack(_) => String::from("Stopped. Nothing was saved"),
        };
        say("stopped");
        self.show(cx.ui);
        self.tell(cx.ui, &t);
    }

    fn menu(&mut self, cx: &mut Cx, menu: usize, item: usize) {
        match (menu, item) {
            (0, 0) => cx.open_dialog(OPENED, Mode::Open, &self.beside()),
            (0, 1) => if !self.busy() { self.begin_new(cx) },
            (0, 3) => cx.quit(),
            (1, 0) => self.unpack(cx, None),
            (1, 1) => { let n = cx.ui.selected(LIST); if self.open.is_some() && n.is_some() { self.unpack(cx, n) } }
            (1, 3) => if self.new.is_some() && !self.busy() { cx.open_dialog(ADDED, Mode::Any, &self.beside()) },
            (1, 4) => if self.new.as_ref().is_some_and(|n| !n.is_empty()) && !self.busy() { cx.open_dialog(SAVED, Mode::Save, &self.beside()) },
            _ => {}
        }
    }
    fn beside(&self) -> String {
        let last = self.new.as_ref().and_then(|n| n.last()).map(|n| n.0.as_str()).or(self.open.as_ref().map(|a| a.path.as_str()));
        last.map_or_else(aurora_sdk::home, |p| String::from(folder_of(p)))
    }
}

impl Unpack {
    fn fail(&mut self, w: Why, io: Option<Errno>) { self.failed.insert(self.at, No::Why(w, io)); }
    /// The folders a file is in. (One may be there as a file: then this one fails.)
    fn folders(&mut self, place: &str) -> Result<(), Errno> {
        for (i, _) in place.match_indices('/').chain([(place.len(), "")]) {
            let part = &place[..i];
            if self.folders.contains(part) { continue; }
            match fs::make_folder(&joined(&self.dir, part)) { Ok(()) => {} Err(Errno::Exist) if !self.used.contains(part) => {} Err(e) => return Err(e) }
            self.folders.insert(String::from(part));
        }
        Ok(())
    }
    /// A piece of the work: false when it is over. The error is one that ends it all.
    fn step(&mut self, list: &[Entry]) -> Result<bool, Errno> {
        let Some((u, to)) = &mut self.now else {
            let Some((n, place)) = self.left.pop_front() else { return Ok(false) };
            self.at = n;
            let e = &list[n];
            let dir = if e.dir { place.as_str() } else { place.rfind('/').map_or("", |i| &place[..i]) };
            if let Err(e) = self.folders(dir) { if e == Errno::NoSpc { return Err(e); } self.fail(Why::Io, Some(e)); return Ok(true); }
            if e.dir { return Ok(true); }
            // Two of one name: the second gets a number.
            let (dir, name) = (String::from(dir), base(&place));
            let within = |n: &str| if dir.is_empty() { String::from(n) } else { format!("{}/{}", dir, n) };
            let Some(place) = new_name(name, false, |n| self.used.contains(&within(n)) || self.folders.contains(&within(n))).map(|n| within(&n)) else { self.fail(Why::TooMuch, None); return Ok(true) };
            match Unpacker::new(&mut self.from, e) {
                Err(w) => { let io = self.from.err; self.fail(w, io); }
                Ok(u) => match fs::Writer::create(&joined(&self.dir, &place)) {
                    Ok(file) => { self.now = Some((u, To { file, err: None })); self.used.insert(place); }
                    Err(e) => { if e == Errno::NoSpc { return Err(e); } self.fail(Why::Io, Some(e)); }
                },
            }
            return Ok(true);
        };
        let before = u.done();
        let r = u.step(&mut self.from, to);
        self.bytes.0 += u.done() - before;
        match r {
            Ok(false) => {}
            Ok(true) => if let Some((_, to)) = self.now.take() {
                match to.file.finish() { Ok(()) => self.files += 1, Err(Errno::NoSpc) => return Err(Errno::NoSpc), Err(e) => self.fail(Why::Io, Some(e)) }
            },
            Err(w) => {
                let io = to.err.or(self.from.err);
                self.now = None;
                if let (Why::Io, Some(e @ (Errno::NoSpc | Errno::Pipe))) = (w, io) { return Err(e); }
                self.fail(w, io);
            }
        }
        Ok(true)
    }
}

impl Pack {
    fn step(&mut self) -> Result<bool, (Why, Option<Errno>)> {
        if let Some(from) = &mut self.now {
            match self.packer.step(from, &mut self.to) {
                Ok(true) => { self.now = None; self.files += 1; }
                Ok(false) => {}
                Err(w) => return Err((w, self.to.err.or(from.err))),
            }
            return Ok(true);
        }
        let Some((path, name, dir)) = self.left.pop_front() else { return Ok(false) };
        if !dir {
            let file = fs::File::open(&path).map_err(|e| (Why::Io, Some(e)))?;
            self.packer.file(&mut self.to, &name, self.when).map_err(|w| (w, self.to.err))?;
            self.now = Some(From { file, err: None });
            return Ok(true);
        }
        self.packer.folder(&mut self.to, &name, self.when).map_err(|w| (w, self.to.err))?;
        if name.split('/').count() > DEEPEST { return Err((Why::TooMuch, None)); }
        for e in fs::list(&path).map_err(|e| (Why::Io, Some(e)))? {
            // (The archive that is being made isn't there yet; the one it replaces stays out of it.)
            let p = joined(&path, &e.name);
            if p != self.path { self.left.push_back((p, format!("{}/{}", name, e.name), e.dir)); }
        }
        if self.left.len() > MOST_ENTRIES { return Err((Why::TooMuch, None)); }
        Ok(true)
    }
}

impl App for Archiver {
    fn title(&self) -> &str { "Archive" }
    fn words(&self) -> Words { TEXTS }
    fn size(&self) -> (u32, u32) { (560, 420) }
    fn size_limits(&self) -> Option<((u32, u32), (u32, u32))> { Some(((440, 260), (1024, 900))) }

    fn build(&mut self, ui: &mut Ui) {
        self.top = ui.app_menus(MENUS, alloc::vec![
            ui.menu("File", &["Open...\tCtrl+O", "New archive\tCtrl+N", "-", "Close\tCtrl+W"]),
            ui.menu("Archive", &["Unpack all\tCtrl+E", "Unpack the chosen one", "-", "Add to the new archive...", "Save the new archive...\tCtrl+S"])]);
        let (w, h) = ui.size();
        for (id, r) in places(w as i32, h as i32, self.top) {
            match id { LIST => { ui.list(id, r, Vec::new()); ui.set_caption(id, ui.tr("What is in the archive")); } STATUS => { ui.label(id, r, ""); } _ => { ui.button(id, r, ""); } }
        }
        self.fill(ui);
        self.tell(ui, "Open a zip archive, drop one here, or make a new one");
        ui.focus(Some(FIRST));
        say("ready");
    }
    fn resized(&mut self, ui: &mut Ui, w: u32, h: u32) { for (id, r) in places(w as i32, h as i32, self.top) { ui.set_rect(id, r); } }

    fn lifecycle(&mut self, cx: &mut Cx, s: State) {
        if s == State::Running && !self.first.is_empty() { let p = core::mem::take(&mut self.first); self.open(cx, &p); }
    }

    fn event(&mut self, cx: &mut Cx, e: &Event) {
        let Event::Drop { token, .. } = *e else { return };
        let Ok(p) = cx.take_drop(token) else { return };
        if self.busy() { return; }
        if self.new.is_some() { self.add(cx, &p); } else { self.open(cx, &p); }
    }

    fn file_chosen(&mut self, cx: &mut Cx, tag: u32, path: Option<String>) {
        let Some(p) = path else { return };
        match tag { OPENED => self.open(cx, &p), ADDED => self.add(cx, &p), SAVED => self.save(cx, &p), _ => {} }
    }

    fn action(&mut self, cx: &mut Cx, a: Action) {
        let new = self.new.is_some();
        match a {
            Action::Pressed(FOURTH) if self.busy() => self.stop(cx),
            Action::Pressed(FIRST) => self.menu(cx, 0, 0),
            Action::Pressed(SECOND) => self.menu(cx, 0, 1),
            Action::Pressed(THIRD) => if new { self.menu(cx, 1, 3) } else { self.menu(cx, 1, 0) },
            Action::Pressed(FOURTH) => if new { self.menu(cx, 1, 4) } else { self.menu(cx, 1, 1) },
            Action::Activated(LIST, n) if !new => self.unpack(cx, Some(n)),
            Action::Menu(MENUS, m, i) => self.menu(cx, m, i),
            _ => {}
        }
    }

    fn work(&mut self, cx: &mut Cx) -> bool {
        for _ in 0..AT_ONCE {
            let over = match &mut self.doing {
                Doing::Nothing => return false,
                Doing::Unpack(u) => {
                    let Some(a) = &mut self.open else { self.doing = Doing::Nothing; return false };
                    let r = u.step(&a.list);
                    if let Ok(true) = r { continue; }
                    let ui = &*cx.ui;
                    let mut t = ui.tf("{} unpacked into {}", &[&files(ui, u.files), &base(&u.dir)]);
                    match u.failed.len() {
                        0 => {}
                        1 => t = ui.tf("{}, 1 not: {}", &[&t, &u.failed.values().next().map_or(String::new(), |w| why(ui, *w))]),
                        n => t = ui.tf("{}, {} not (the list says why)", &[&t, &n]),
                    }
                    if let Err(e) = r { t = ui.tf("{} unpacked, then it ended: {}", &[&files(ui, u.files), &why(ui, No::Why(Why::Io, Some(e)))]); }
                    say(&format!("unpacked {} files of {} bytes, {} failed{}", u.files, u.bytes.0, u.failed.len(), if r.is_err() { ", ended early" } else { "" }));
                    a.bad = core::mem::take(&mut u.failed);
                    self.fill(cx.ui);
                    t
                }
                Doing::Pack(p) => match p.step() {
                    Ok(true) => continue,
                    Err((w, io)) => { say("cannot save it"); cx.ui.tf("Not saved: {}", &[&why(cx.ui, No::Why(w, io))]) }
                    Ok(false) => {
                        let Doing::Pack(mut p) = core::mem::replace(&mut self.doing, Doing::Nothing) else { return false };
                        let done = p.packer.finish(&mut p.to).map_err(|w| (w, p.to.err)).and_then(|n| p.to.file.finish().map(|()| n).map_err(|e| (Why::Io, Some(e))));
                        match done {
                            Ok(n) => {
                                say(&format!("saved {} files in {} bytes", p.files, n));
                                self.open(cx, &p.path);
                                cx.ui.tf("Saved: {} in {}", &[&files(cx.ui, p.files), &long(cx.ui, n)])
                            }
                            Err((w, io)) => { say("cannot save it"); cx.ui.tf("Not saved: {}", &[&why(cx.ui, No::Why(w, io))]) }
                        }
                    }
                },
            };
            self.doing = Doing::Nothing;
            self.show(cx.ui);
            self.tell(cx.ui, &over);
            return false;
        }
        let t = match &self.doing {
            Doing::Unpack(u) => cx.ui.tf("Unpacking: {} of {}", &[&long(cx.ui, u.bytes.0), &long(cx.ui, u.bytes.1)]),
            Doing::Pack(p) => cx.ui.tf("Packing: {}, {} so far", &[&files(cx.ui, p.files), &long(cx.ui, p.packer.written())]),
            Doing::Nothing => return false,
        };
        self.tell(cx.ui, &t);
        true
    }
}

fn main() -> i32 {
    // What is in archives comes from strangers: whatever they do to this program, it reaches no more than a person's own
    // folders and other disks.
    if aurora_sdk::keep_to("archive", &["/public", "/media"], true, false).is_err() { say("no limits set"); return 1; }
    let first = aurora_sdk::args().into_iter().next().map_or(String::new(), |p| if p.starts_with('/') { p } else { joined(&aurora_sdk::started_in(), &p) });
    aurora_sdk::run(&mut Archiver { first, open: None, new: None, doing: Doing::Nothing, top: 0 })
}
