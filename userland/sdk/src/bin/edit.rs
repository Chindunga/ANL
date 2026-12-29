//! Text Editor: plain text files, opened, changed and saved (docs/TEXT-EDITOR.md). A system app, installed under
//! `/System/Applications`; it asks for permission like any other app the first time it reads or writes a file.
//!
//! What was not saved is never lost. It is written to the editor's own folder a little after the last change and when
//! the window closes, and comes back with its file, as a change that can be undone. The steps are logged as
//! `edit: ...` for the QEMU display suite: counts, never the text or what is searched for.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_sdk::appkit::dialog::Mode;
use aurora_sdk::appkit::event::{Event, Key};
use aurora_sdk::appkit::lifecycle::State;
use aurora_sdk::appkit::ui::{Action, Rect, Ui};
use aurora_sdk::appkit::words::Words;
use aurora_sdk::{fs, App, Cx};
use aurora_userland::sysabi::Errno;
use aurora_userland::*;
use aurora_sdk::fs::What;
use textedit::{Doc, News, Unfit};
aurora_sdk::app_heap!();
entry!(main);

const MENUS: u16 = 1;
const TEXT: u16 = 2;
const STATUS: u16 = 3;
const FIND: u16 = 4;
const PREVIOUS: u16 = 5;
const NEXT: u16 = 6;
const DONE: u16 = 7;
const QUESTION: u16 = 8;
const YES: u16 = 9;
const NO: u16 = 10;
const WITH: u16 = 11;
const CHANGE: u16 = 12;
const CHANGE_ALL: u16 = 13;

const FILE: usize = 0;
const EDIT: usize = 1;
/// Items of the File menu.
const NEW: usize = 0;
const OPEN: usize = 1;
const SAVE: usize = 2;
const SAVE_AS: usize = 3;
const REVERT: usize = 4;
const PRINT: usize = 6;
const QUIT: usize = 8;
/// Items of the Edit menu.
const UNDO: usize = 0;
const REDO: usize = 1;
const CUT: usize = 3;
const COPY: usize = 4;
const PASTE: usize = 5;
const ALL: usize = 6;
const SEARCH: usize = 8;
const AGAIN: usize = 9;
const SWAP: usize = 10;

const OPENED: u32 = 1;
const NAMED: u32 = 2;
/// How long after the last change a draft is written.
const DRAFT_MS: u64 = 2000;
/// How long after another program changed the file it is looked at: such changes seldom come alone.
const LOOK_MS: u64 = 300;
/// A bar above the status line, for finding, for replacing (below that), and for questions.
const BAR_H: i32 = 36;

/// What a question is about; the answer Yes does it.
enum Ask { Replace(String), Overwrite, Theirs(Doc), Revert, Forget, Print }

static TEXTS: Words = Words { languages: &["de", "fr", "ar", "he"], rows: &[
    &["Go back to saved", "Zum Gesicherten zurück", "Revenir à la version enregistrée", "العودة إلى المحفوظ", "חזרה לגרסה השמורה"],
    &["Find again", "Weitersuchen", "Rechercher encore", "البحث مجددًا", "חיפוש נוסף"],
    &["Replace...", "Ersetzen...", "Remplacer...", "استبدال...", "החלפה..."],
    &["Text", "Text", "Texte", "النص", "טקסט"],
    &["Replace with", "Ersetzen durch", "Remplacer par", "استبدال بـ", "החלפה ב"],
    &["Replace", "Ersetzen", "Remplacer", "استبدال", "החלפה"],
    &["Replace all", "Alle ersetzen", "Tout remplacer", "استبدال الكل", "החלפת הכול"],
    &["{} (edited)", "{} (geändert)", "{} (modifié)", "{} (معدّل)", "{} (נערך)"],
    // Questions, and the button for yes.
    &["{} is there already. Replace it?", "{} gibt es schon. Ersetzen?", "{} existe déjà. Le remplacer ?", "{} موجود من قبل. هل تستبدله؟", "{} כבר קיים. להחליף?"],
    &["Another program changed this file. Save over it?", "Ein anderes Programm hat die Datei geändert. Überschreiben?", "Un autre programme a modifié ce fichier. L’écraser ?", "غيّر برنامج آخر هذا الملف. هل تحفظ فوقه؟", "תוכנית אחרת שינתה את הקובץ. לשמור עליו?"],
    &["Another program changed this file. Take its text? Undo brings yours", "Ein anderes Programm hat die Datei geändert. Dessen Text nehmen? Rückgängig holt Ihren", "Un autre programme a modifié ce fichier. Prendre son texte ? Annuler rend le vôtre", "غيّر برنامج آخر هذا الملف. هل تأخذ نصه؟ التراجع يعيد نصك", "תוכנית אחרת שינתה את הקובץ. לקחת את הטקסט שלה? ביטול פעולה יחזיר את שלך"],
    &["Take it", "Nehmen", "Prendre", "أخذه", "לקחת"],
    &["Go back to the saved text?", "Zum gesicherten Text zurück?", "Revenir au texte enregistré ?", "هل تعود إلى النص المحفوظ؟", "לחזור לטקסט השמור?"],
    &["Go back", "Zurück", "Revenir", "عودة", "חזרה"],
    &["This text has no file. Throw it away?", "Dieser Text hat keine Datei. Verwerfen?", "Ce texte n’a pas de fichier. Le jeter ?", "ليس لهذا النص ملف. هل تتخلص منه؟", "לטקסט הזה אין קובץ. להשליך אותו?"],
    &["Throw away", "Verwerfen", "Jeter", "تخلّص", "השלכה"],
    &["The file is printed. Save the changes first?", "Gedruckt wird die Datei. Änderungen erst sichern?", "C’est le fichier qui s’imprime. Enregistrer d’abord ?", "سيُطبع الملف. هل تحفظ التغييرات أولًا؟", "הקובץ הוא שיודפס. לשמור קודם את השינויים?"],
    // The line at the bottom.
    &["Line {} of {}, column {}", "Zeile {} von {}, Spalte {}", "Ligne {} sur {}, colonne {}", "السطر {} من {}، العمود {}", "שורה {} מתוך {}, עמודה {}"],
    &["edited", "geändert", "modifié", "معدّل", "נערך"],
    &["The saved text is back; Undo brings yours", "Der gesicherte Text ist zurück; Rückgängig holt Ihren", "Le texte enregistré est revenu ; Annuler rend le vôtre", "عاد النص المحفوظ؛ التراجع يعيد نصك", "הטקסט השמור חזר; ביטול פעולה יחזיר את שלך"],
    &["The file is called {} now", "Die Datei heißt jetzt {}", "Le fichier s’appelle maintenant {}", "اسم الملف الآن {}", "שם הקובץ עכשיו {}"],
    &["The file is there again", "Die Datei ist wieder da", "Le fichier est de retour", "عاد الملف", "הקובץ חזר"],
    &["Another program changed the file. {}", "Ein anderes Programm hat die Datei geändert. {}", "Un autre programme a modifié le fichier. {}", "غيّر برنامج آخر الملف. {}", "תוכנית אחרת שינתה את הקובץ. {}"],
    &["The file was deleted; Save makes it again", "Die Datei wurde gelöscht; Sichern legt sie neu an", "Le fichier a été supprimé ; Enregistrer le recrée", "حُذف الملف؛ الحفظ ينشئه من جديد", "הקובץ נמחק; שמירה תיצור אותו מחדש"],
    &["Another program changed the file; this is its text now", "Ein anderes Programm hat die Datei geändert; das ist jetzt ihr Text", "Un autre programme a modifié le fichier ; voici son texte", "غيّر برنامج آخر الملف؛ هذا نصه الآن", "תוכנית אחרת שינתה את הקובץ; זה הטקסט שלו עכשיו"],
    &["Unsaved changes are back; Undo takes them out", "Ungesicherte Änderungen sind zurück; Rückgängig nimmt sie heraus", "Les modifications non enregistrées sont revenues ; Annuler les retire", "عادت التغييرات غير المحفوظة؛ التراجع يزيلها", "השינויים שלא נשמרו חזרו; ביטול פעולה יסיר אותם"],
    &["Save the text first, then print it", "Erst sichern, dann drucken", "Enregistrez d’abord le texte, puis imprimez-le", "احفظ النص أولًا ثم اطبعه", "יש לשמור את הטקסט ואז להדפיס"],
    &["Saved", "Gesichert", "Enregistré", "تم الحفظ", "נשמר"],
    &["Not saved: {}", "Nicht gesichert: {}", "Non enregistré : {}", "لم يُحفظ: {}", "לא נשמר: {}"],
    &["Replaced; there are no more", "Ersetzt; mehr gibt es nicht", "Remplacé ; il n’y en a plus", "تم الاستبدال؛ لا يوجد المزيد", "הוחלף; אין עוד"],
    &["Replaced one place", "Eine Stelle ersetzt", "Un remplacement", "استُبدل موضع واحد", "הוחלף מקום אחד"],
    &["Replaced {} places", "{} Stellen ersetzt", "{} remplacements", "المواضع المستبدلة: {}", "הוחלפו {} מקומות"],
    &["Nothing is selected", "Nichts ist ausgewählt", "Rien n’est sélectionné", "لم يُحدد شيء", "לא נבחר דבר"],
    &["Too much to copy", "Zu viel zum Kopieren", "Trop long à copier", "أكثر مما يمكن نسخه", "יותר מדי להעתקה"],
    // What is no text for it (`textedit::Unfit`).
    &["This is not a text file", "Das ist keine Textdatei", "Ce n’est pas un fichier texte", "هذا ليس ملفًا نصيًا", "זה אינו קובץ טקסט"],
    &["This file is too large (1 MiB at most)", "Diese Datei ist zu groß (höchstens 1 MiB)", "Ce fichier est trop volumineux (1 Mio au plus)", "هذا الملف كبير جدًا (1 MiB على الأكثر)", "הקובץ גדול מדי (1 MiB לכל היותר)"],
] };

struct Editor {
    /// What to open first.
    first: String,
    doc: Doc,
    changed: bool,
    finding: bool,
    /// The bar for replacing is there too.
    replacing: bool,
    ask: Option<Ask>,
    /// When the text was changed last, if that is not in the draft yet.
    dirty_at: Option<u64>,
    /// The folder of the file, or the file alone, watched for what others do; when to look at the file; and the name it has now.
    watch: Option<fs::Watch>,
    look_at: Option<u64>,
    moved: Option<String>,
    /// It was deleted: saving makes it again.
    gone: bool,
    /// There is a draft of this document.
    drafted: bool,
    /// What the status line says beside the place, until the next change.
    said: String,
    /// The place it says, and what that was worked out from: the caret and the text's length.
    shown: (usize, usize, usize, bool),
    seen: (usize, usize),
    /// How high the row of menus is, if they are in the window.
    top: i32,
}

fn log(s: &str) { Line::new().s("edit: ").s(s).say(); }

fn draft_path(path: &str) -> String { format!("{}/{}", aurora_sdk::data_dir("edit"), textedit::draft_name(path)) }

/// Where everything goes in a window of this size with so many bars, below a row of menus that is `top` high.
fn places(w: i32, h: i32, top: i32, bars: i32) -> [(u16, Rect); 12] {
    let low = h - 28 - BAR_H + 4;
    let by = low - (bars - 1).max(0) * BAR_H;
    let top = top.max(6) + 2;
    let text = Rect::new(8, top, w - 16, h - top - 32 - bars * BAR_H);
    let right = |n: i32, wide: i32| Rect::new(w - 8 - n, by, wide, 28);
    [(TEXT, text), (STATUS, Rect::new(12, h - 26, w - 24, 20)),
     (FIND, Rect::new(8, by, w - 16 - 264, 28)), (PREVIOUS, right(256, 84)), (NEXT, right(166, 80)), (DONE, right(80, 80)),
     (QUESTION, Rect::new(12, by, w - 24 - 180, 28)), (YES, right(168, 80)), (NO, right(80, 80)),
     (WITH, Rect::new(8, low, w - 16 - 264, 28)), (CHANGE, Rect::new(w - 264, low, 84, 28)), (CHANGE_ALL, Rect::new(w - 174, low, 166, 28))]
}

impl Editor {
    fn say(&mut self, what: &str) { self.said = String::from(what); }
    /// What the window is called: the file, and whether the text is another than its own.
    fn title_in(&self, ui: &Ui, changed: bool) -> String {
        let name = if self.doc.path.is_empty() { ui.tr(self.doc.name()) } else { self.doc.name() };
        if changed { ui.tf("{} (edited)", &[&name]) } else { String::from(name) }
    }

    /// Shows the bar for finding or a question, or neither.
    fn bars(&self, ui: &mut Ui) {
        let find = self.finding && self.ask.is_none();
        for (ids, on) in [(&[FIND, PREVIOUS, NEXT, DONE][..], find), (&[WITH, CHANGE, CHANGE_ALL], find && self.replacing), (&[QUESTION, YES, NO], self.ask.is_some())] {
            for id in ids { ui.set_visible(*id, on); }
        }
        let (w, h) = ui.size();
        for (id, r) in places(w as i32, h as i32, self.top, if find && self.replacing { 2 } else { (find || self.ask.is_some()) as i32 }) { ui.set_rect(id, r); }
    }

    fn ask(&mut self, cx: &mut Cx, what: Ask) {
        let (q, yes) = match &what {
            Ask::Replace(p) => (cx.ui.tf("{} is there already. Replace it?", &[&textedit::name(p)]), "Replace"),
            Ask::Overwrite => (String::from("Another program changed this file. Save over it?"), "Save"),
            Ask::Theirs(_) => (String::from("Another program changed this file. Take its text? Undo brings yours"), "Take it"),
            Ask::Revert => (String::from("Go back to the saved text?"), "Go back"),
            Ask::Forget => (String::from("This text has no file. Throw it away?"), "Throw away"),
            Ask::Print => (String::from("The file is printed. Save the changes first?"), "Save"),
        };
        let (q, yes) = (cx.ui.tr(&q), cx.ui.tr(yes));
        cx.ui.set_text(QUESTION, q);
        cx.ui.set_text(YES, yes);
        cx.ui.set_about(NO, q);
        // A question that comes by itself does not take the keys: the person may be typing.
        let by_itself = matches!(what, Ask::Theirs(_));
        self.ask = Some(what);
        self.bars(cx.ui);
        if !by_itself { cx.ui.focus(Some(NO)); }
        log(if by_itself { "asked by itself" } else { "asked" });
    }

    fn answer(&mut self, cx: &mut Cx, yes: bool) {
        let Some(what) = self.ask.take() else { return };
        self.bars(cx.ui);
        cx.ui.focus(Some(TEXT));
        log(if yes { "answer yes" } else { "answer no" });
        if !yes { return; }
        match what {
            Ask::Replace(p) => self.write(cx, &p),
            Ask::Print => { self.save(cx); if !self.changed { self.print(cx); } }
            Ask::Forget => { self.changed = false; self.show(cx, Doc::new("")); }
            Ask::Overwrite => { let p = self.doc.path.clone(); self.write(cx, &p) }
            Ask::Theirs(d) => self.take(cx, d),
            Ask::Revert => {
                let saved = self.doc.saved.clone();
                cx.ui.select_text(TEXT, 0, usize::MAX);
                cx.ui.insert(TEXT, &saved);
                cx.ui.select_text(TEXT, 0, 0);
                self.edited(cx);
                self.say("The saved text is back; Undo brings yours");
            }
        }
    }

    /// The text may have changed: whether it is what was saved, the title and the menus.
    fn edited(&mut self, cx: &mut Cx) {
        self.said.clear();
        self.dirty_at = Some(uptime_ms());
        self.compare(cx);
    }
    fn compare(&mut self, cx: &mut Cx) {
        let changed = cx.ui.text(TEXT) != self.doc.saved;
        if changed == self.changed { return; }
        self.changed = changed;
        let _ = cx.set_title(&self.title_in(cx.ui, changed));
        log(if changed { "edited" } else { "as saved" });
    }

    /// Keeps what is not saved, or takes the draft away when there is nothing to keep.
    fn keep(&mut self, ui: &Ui) {
        self.dirty_at = None;
        let path = draft_path(&self.doc.path);
        if self.changed {
            match fs::write(&path, &textedit::draft(&self.doc.path, ui.text(TEXT))) {
                Ok(()) => { self.drafted = true; log(&format!("draft kept ({} bytes)", ui.text(TEXT).len())); }
                Err(e) => log(&format!("draft: {}", e.text())),
            }
        } else if self.drafted {
            self.drafted = false;
            log(if fs::remove(&path).is_ok() { "draft gone" } else { "draft stays" });
        }
    }

    /// Watches the file: with its folder, which also tells the name it gets, or alone if that is all the editor may see.
    fn follow(&mut self) {
        (self.look_at, self.moved, self.gone) = (None, None, false);
        let path = &self.doc.path;
        self.watch = if path.is_empty() { None } else { fs::Watch::new(textedit::folder(path)).or_else(|_| fs::Watch::new(path)).ok() };
    }
    /// What others did since the last time; true if the file should be looked at now.
    fn hear(&mut self, now: u64) -> bool {
        while let Some(c) = self.watch.as_mut().and_then(|w| w.next()) {
            let at = self.moved.as_ref().unwrap_or(&self.doc.path);
            match c.what {
                What::Properties => continue,
                What::Moved { from } if from == *at => self.moved = Some(c.path),
                // (Of a folder that went, its own name is told.)
                _ if c.path != *at && c.path != self.doc.path && c.path != textedit::folder(&self.doc.path) => continue,
                _ => {}
            }
            self.look_at.get_or_insert(now + LOOK_MS);
        }
        self.look_at.is_some_and(|t| now >= t) && self.ask.is_none()
    }
    /// Others may have changed the file, given it another name or deleted it.
    fn look(&mut self, cx: &mut Cx) {
        self.look_at = None;
        // Another file may have taken its place under the old name: programs save that way. Otherwise it is followed.
        if let Some(to) = self.moved.take().filter(|_| !fs::exists(&self.doc.path)) {
            if fs::exists(&to) {
                if self.drafted { let _ = fs::remove(&draft_path(&self.doc.path)); self.drafted = false; }
                self.doc.path = to;
                self.dirty_at = Some(uptime_ms());
                self.gone = false;
                let _ = cx.set_title(&self.title_in(cx.ui, self.changed));
                let _ = cx.set_document(&self.doc.path);
                self.say(&cx.ui.tf("The file is called {} now", &[&self.doc.name()]));
                log("follows the file");
            }
        }
        let now = match fs::read(&self.doc.path, 2 * textedit::MOST) {
            Ok(b) => Some(b),
            Err(Errno::NoEnt) => None,
            Err(e) => { log(&format!("look: {}", e.text())); return; }
        };
        let was_gone = core::mem::replace(&mut self.gone, now.is_none());
        match self.doc.news(now.as_deref(), cx.ui.text(TEXT)) {
            News::Same => if was_gone { self.say("The file is there again"); },
            News::Agrees(d) => { self.doc = d; self.compare(cx); self.keep(cx.ui); }
            News::Take(d) => self.take(cx, d),
            News::Asks(d) => self.ask(cx, Ask::Theirs(d)),
            News::Unfit(why) => { log("the file is no text now"); self.say(&cx.ui.tf("Another program changed the file. {}", &[&cx.ui.tr(why.text())])); }
            News::Gone => if !was_gone { log("the file is gone"); self.say("The file was deleted; Save makes it again"); },
        }
    }
    /// The text that the file has now, as a change, so that Undo shows the one before. The caret stays where it was, or at the end.
    fn take(&mut self, cx: &mut Cx, d: Doc) {
        let (at, len) = (cx.ui.caret(TEXT).unwrap_or(0), cx.ui.text(TEXT).chars().count());
        cx.ui.select_text(TEXT, 0, usize::MAX);
        cx.ui.insert(TEXT, &d.saved);
        let at = if at == len && len > 0 { usize::MAX } else { at };
        cx.ui.select_text(TEXT, at, at);
        self.doc = d;
        self.compare(cx);
        self.keep(cx.ui);
        self.say("Another program changed the file; this is its text now");
        log(&format!("taken from the file ({} bytes)", self.doc.saved.len()));
    }

    /// Another document takes the window; what is not saved of this one is kept.
    fn show(&mut self, cx: &mut Cx, doc: Doc) {
        self.keep(cx.ui);
        self.doc = doc;
        self.follow();
        self.said.clear();
        cx.ui.set_text(TEXT, &self.doc.saved);
        self.changed = false;
        let _ = cx.set_title(&self.title_in(cx.ui, false));
        let _ = cx.set_document(&self.doc.path);
        cx.ui.focus(Some(TEXT));
        let left = fs::read(&draft_path(&self.doc.path), 2 * textedit::MOST).ok().and_then(|d| textedit::drafted(&self.doc.path, &d));
        if let Some(t) = left {
            self.drafted = true;
            if t != self.doc.saved {
                // As a change, so that Undo shows what was saved.
                cx.ui.select_text(TEXT, 0, usize::MAX);
                cx.ui.insert(TEXT, &t);
                cx.ui.select_text(TEXT, 0, 0);
                self.compare(cx);
                self.say("Unsaved changes are back; Undo takes them out");
                log(&format!("draft back ({} bytes)", t.len()));
            }
        }
    }

    fn open(&mut self, cx: &mut Cx, path: &str) {
        let doc = match fs::read(path, textedit::MOST) {
            Ok(b) => Doc::read(path, &b).map_err(Unfit::text),
            Err(Errno::NoEnt) => Ok(Doc::new(path)),
            Err(Errno::TooBig) => Err(Unfit::TooLarge.text()),
            Err(e) => Err(e.text()),
        };
        match doc {
            Ok(d) => {
                log(&format!("opened ({} bytes)", d.saved.len()));
                self.show(cx, d);
            }
            Err(why) => { let _ = cx.set_title(&self.title_in(cx.ui, self.changed)); log(&format!("open: {}", why)); self.say(&cx.ui.tf("{}: {}", &[&textedit::name(path), &cx.ui.tr(why)])); }
        }
    }

    fn save(&mut self, cx: &mut Cx) {
        if self.doc.path.is_empty() { return self.save_as(cx); }
        // Someone else's change is not overwritten without asking. A file that is gone is made again.
        let path = self.doc.path.clone();
        match fs::read(&path, 2 * textedit::MOST) {
            Ok(b) if b != self.doc.bytes(&self.doc.saved) => self.ask(cx, Ask::Overwrite),
            _ => self.write(cx, &path),
        }
    }

    /// The system's print sheet for the file, which has the text as it was saved.
    fn print(&mut self, cx: &mut Cx) {
        if self.doc.path.is_empty() { return self.say("Save the text first, then print it"); }
        if self.changed { return self.ask(cx, Ask::Print); }
        match cx.print(&self.doc.path) {
            Ok(()) => log("print sheet"),
            Err(e) => { log(&format!("print: {}", e.text())); self.say(&cx.ui.tf("Cannot print: {}", &[&cx.ui.tr(if e == Errno::NoSys { "this system has no print sheet" } else { e.text() })])); }
        }
    }

    fn save_as(&mut self, cx: &mut Cx) {
        let dir = if self.doc.path.is_empty() { aurora_sdk::home() } else { String::from(textedit::folder(&self.doc.path)) };
        cx.open_dialog(NAMED, Mode::Save, &dir);
        log("save dialog");
    }

    fn write(&mut self, cx: &mut Cx, path: &str) {
        let text = String::from(cx.ui.text(TEXT));
        match fs::write(path, &self.doc.bytes(&text)) {
            Ok(()) => {
                // Under another name: the draft was of the old one.
                if self.drafted && path != self.doc.path { let _ = fs::remove(&draft_path(&self.doc.path)); self.drafted = false; }
                self.doc.path = String::from(path);
                self.doc.saved = text;
                self.follow();
                self.changed = false;
                self.keep(cx.ui);
                let _ = cx.set_title(&self.title_in(cx.ui, false));
                let _ = cx.set_document(&self.doc.path);
                self.say("Saved");
                log(&format!("saved ({} bytes)", self.doc.saved.len()));
            }
            Err(e) => { log(&format!("save: {}", e.text())); self.say(&cx.ui.tf("Not saved: {}", &[&cx.ui.tr(e.text())])); }
        }
    }

    fn find(&mut self, cx: &mut Cx, back: bool) {
        let what = String::from(cx.ui.text(FIND));
        if what.is_empty() { return self.show_find(cx, self.replacing); }
        let found = cx.ui.find(TEXT, &what, back);
        self.said.clear();
        if !found { self.say("Not found"); }
        log(if found { "found" } else { "not found" });
    }
    /// What was found gives way to the other text, and the next place is looked for; the first time it only looks.
    fn replace(&mut self, cx: &mut Cx) {
        let (what, with) = (String::from(cx.ui.text(FIND)), String::from(cx.ui.text(WITH)));
        if what.is_empty() { return self.show_find(cx, true); }
        let done = cx.ui.replace_found(TEXT, &what, &with);
        if done { self.edited(cx); }
        let more = cx.ui.find(TEXT, &what, false);
        self.said.clear();
        if !more { self.say(if done { "Replaced; there are no more" } else { "Not found" }); }
        log(match (done, more) { (true, true) => "replaced, more", (true, false) => "replaced, no more", (_, true) => "found", _ => "not found" });
    }
    fn replace_all(&mut self, cx: &mut Cx) {
        let (what, with) = (String::from(cx.ui.text(FIND)), String::from(cx.ui.text(WITH)));
        if what.is_empty() { return self.show_find(cx, true); }
        let n = cx.ui.replace_all(TEXT, &what, &with);
        if n > 0 { self.edited(cx); }
        self.say(&match n { 0 => String::from("Not found"), 1 => String::from("Replaced one place"), n => cx.ui.tf("Replaced {} places", &[&n]) });
        log(&format!("replaced all {}", n));
    }
    fn show_find(&mut self, cx: &mut Cx, replacing: bool) {
        let picked = String::from(cx.ui.selected_text(TEXT));
        self.finding = true;
        self.replacing = replacing;
        self.bars(cx.ui);
        if !picked.is_empty() && !picked.contains('\n') { cx.ui.set_text(FIND, &picked); }
        cx.ui.select_text(FIND, 0, usize::MAX);
        log(if replacing { "find and replace" } else { "find" });
    }
    fn hide_find(&mut self, cx: &mut Cx) {
        self.finding = false;
        self.bars(cx.ui);
        cx.ui.focus(Some(TEXT));
    }

    /// The status line, and what the menus offer now.
    fn status(&mut self, cx: &mut Cx) {
        let (line, column, lines) = textedit::place(cx.ui.text(TEXT), cx.ui.caret(TEXT).unwrap_or(0));
        self.shown = (line, column, lines, self.changed);
        let mut s = cx.ui.tf("Line {} of {}, column {}", &[&line, &lines, &column]);
        if self.changed { s.push_str(" \u{b7} "); s.push_str(cx.ui.tr("edited")); }
        if !self.said.is_empty() { s.push_str(" \u{b7} "); s.push_str(cx.ui.tr(&self.said)); }
        if cx.ui.text(STATUS) != s { cx.ui.set_text(STATUS, &s); }
        let (undo, redo) = cx.ui.can_undo(TEXT);
        for (menu, item, on) in [(EDIT, UNDO, undo), (EDIT, REDO, redo), (FILE, SAVE, self.changed || self.gone || self.doc.path.is_empty()), (FILE, REVERT, self.changed)] {
            cx.ui.set_item_enabled(MENUS, menu, item, on);
        }
    }
}

impl App for Editor {
    fn title(&self) -> &str { textedit::name(&self.first) }
    fn words(&self) -> Words { TEXTS }
    fn size(&self) -> (u32, u32) { (640, 440) }
    fn size_limits(&self) -> Option<((u32, u32), (u32, u32))> { Some(((520, 240), (1024, 1024))) }

    fn build(&mut self, ui: &mut Ui) {
        let (w, h) = ui.size();
        self.top = ui.app_menus(MENUS, alloc::vec![
            ui.menu("File", &["New\tCtrl+N", "Open...\tCtrl+O", "Save\tCtrl+S", "Save as...", "Go back to saved", "-", "Print...\tCtrl+P", "-", "Close\tCtrl+W"]),
            ui.menu("Edit", &["Undo\tCtrl+Z", "Redo\tCtrl+Y", "-", "Cut\tCtrl+X", "Copy\tCtrl+C", "Paste\tCtrl+V", "Select all\tCtrl+A", "-", "Find...\tCtrl+F", "Find again\tCtrl+G", "Replace...\tCtrl+H"])]);
        let at = places(w as i32, h as i32, self.top, 0);
        let r = |id: u16| at.iter().find(|p| p.0 == id).map_or(Rect::new(0, 0, 0, 0), |p| p.1);
        ui.text_area(TEXT, r(TEXT), ui.tr("Text"));
        ui.set_tabs(TEXT, true);
        ui.text_field(FIND, r(FIND), ui.tr("Find"));
        ui.text_field(WITH, r(WITH), ui.tr("Replace with"));
        ui.button(CHANGE, r(CHANGE), ui.tr("Replace"));
        ui.button(CHANGE_ALL, r(CHANGE_ALL), ui.tr("Replace all"));
        ui.button(PREVIOUS, r(PREVIOUS), ui.tr("Previous"));
        ui.button(NEXT, r(NEXT), ui.tr("Next"));
        ui.button(DONE, r(DONE), ui.tr("Done"));
        ui.label(QUESTION, r(QUESTION), "");
        ui.button(NO, r(NO), ui.tr("Cancel"));
        ui.button(YES, r(YES), ui.tr("Yes"));
        ui.label(STATUS, r(STATUS), "");
        self.bars(ui);
        ui.focus(Some(TEXT));
        log("ready");
    }

    fn resized(&mut self, ui: &mut Ui, w: u32, h: u32) {
        self.bars(ui);
        log(&format!("window {}x{}", w, h));
    }

    fn lifecycle(&mut self, cx: &mut Cx, s: State) {
        match s {
            State::Running if !self.first.is_empty() => { let p = core::mem::take(&mut self.first); self.open(cx, &p); }
            // The first time: a text without a file, with what was left of the last one.
            State::Running if self.shown.0 == 0 => self.show(cx, Doc::new("")),
            State::Closing => { self.watch = None; self.keep(cx.ui); }
            _ => {}
        }
        self.status(cx);
    }

    fn event(&mut self, cx: &mut Cx, e: &Event) {
        match e {
            Event::Key(Key::Escape) if self.ask.is_some() => self.answer(cx, false),
            Event::Key(Key::Escape) if self.finding => self.hide_find(cx),
            Event::Drop { token, .. } => if let Ok(p) = cx.take_drop(*token) { log("file dropped"); self.open(cx, &p); },
            _ => {}
        }
    }

    fn action(&mut self, cx: &mut Cx, a: Action) {
        // A question stands until it is answered.
        if self.ask.is_some() {
            match a {
                Action::Pressed(YES) => self.answer(cx, true),
                Action::Pressed(NO) | Action::Menu(..) => self.answer(cx, false),
                Action::Edited(TEXT) => self.edited(cx),
                _ => {}
            }
            return self.status(cx);
        }
        match a {
            Action::Edited(TEXT) => self.edited(cx),
            Action::Submitted(FIND) | Action::Pressed(NEXT) | Action::Menu(MENUS, EDIT, AGAIN) => self.find(cx, false),
            Action::Pressed(PREVIOUS) => self.find(cx, true),
            Action::Pressed(DONE) => self.hide_find(cx),
            Action::Submitted(WITH) | Action::Pressed(CHANGE) => self.replace(cx),
            Action::Pressed(CHANGE_ALL) => self.replace_all(cx),
            // One text without a file is kept; there is no room for another.
            Action::Menu(MENUS, FILE, NEW) if self.doc.path.is_empty() && self.changed => self.ask(cx, Ask::Forget),
            Action::Menu(MENUS, FILE, NEW) => { log("new"); self.show(cx, Doc::new("")); }
            Action::Menu(MENUS, FILE, OPEN) => {
                let dir = if self.doc.path.is_empty() { aurora_sdk::home() } else { String::from(textedit::folder(&self.doc.path)) };
                cx.open_dialog(OPENED, Mode::Open, &dir);
                log("open dialog");
            }
            Action::Menu(MENUS, FILE, SAVE) => self.save(cx),
            Action::Menu(MENUS, FILE, SAVE_AS) => self.save_as(cx),
            Action::Menu(MENUS, FILE, PRINT) => self.print(cx),
            Action::Menu(MENUS, FILE, REVERT) => self.ask(cx, Ask::Revert),
            Action::Menu(MENUS, FILE, QUIT) => { log("close"); cx.quit(); }
            Action::Menu(MENUS, EDIT, UNDO) => if cx.ui.undo(TEXT) { self.edited(cx); },
            Action::Menu(MENUS, EDIT, REDO) => if cx.ui.redo(TEXT) { self.edited(cx); },
            Action::Menu(MENUS, EDIT, n @ (CUT | COPY)) => {
                let t = String::from(cx.ui.selected_text(TEXT));
                if t.is_empty() { self.say("Nothing is selected"); }
                else if let Err(e) = cx.copy(&t) { self.say(if e == Errno::Inval { "Too much to copy" } else { e.text() }); }
                else if n == CUT { cx.ui.insert(TEXT, ""); self.edited(cx); }
            }
            Action::Menu(MENUS, EDIT, PASTE) => if let Ok(t) = cx.paste() { cx.ui.insert(TEXT, &t); self.edited(cx); },
            Action::Menu(MENUS, EDIT, ALL) => { cx.ui.select_text(TEXT, 0, usize::MAX); }
            Action::Menu(MENUS, EDIT, n @ (SEARCH | SWAP)) => self.show_find(cx, n == SWAP),
            _ => {}
        }
        self.status(cx);
    }

    fn file_chosen(&mut self, cx: &mut Cx, tag: u32, path: Option<String>) {
        if let Some(p) = path {
            if tag == OPENED { self.open(cx, &p); }
            else if p != self.doc.path && fs::exists(&p) { self.ask(cx, Ask::Replace(p)); }
            else { self.write(cx, &p); }
        }
        self.status(cx);
    }

    fn tick(&mut self, cx: &mut Cx, now_ms: u64) {
        if self.dirty_at.is_some_and(|t| now_ms >= t + DRAFT_MS) { self.keep(cx.ui); }
        if self.hear(now_ms) { self.look(cx); self.status(cx); }
        let now = (cx.ui.caret(TEXT).unwrap_or(0), cx.ui.text(TEXT).len());
        if now != self.seen { self.seen = now; self.status(cx); }
    }
}

fn main() -> i32 {
    let args: Vec<String> = aurora_sdk::args();
    // A path that does not start at the root is in the folder it was started from.
    let first = args.into_iter().next().unwrap_or_default();
    let first = if first.is_empty() || first.starts_with('/') { first } else { format!("{}/{}", aurora_sdk::started_in().trim_end_matches('/'), first) };
    aurora_sdk::run(&mut Editor { first, doc: Doc::default(), changed: false, finding: false, replacing: false, ask: None, dirty_at: None, watch: None, look_at: None, moved: None, gone: false, drafted: false, said: String::new(), shown: (0, 0, 0, false), seen: (0, 0), top: 0 })
}
