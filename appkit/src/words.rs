//! An app in the person's language (1.20). The system says which one that is ([`Ui::language`]); the app brings its texts in
//! the languages it knows ([`Words`], from `App::words`) and asks for them where it uses them ([`Ui::tr`], [`Ui::tf`],
//! [`Ui::menu`]). What it lacks is looked for among the words the SDK has, and stays as it is in the source otherwise. The
//! words of the SDK's own parts (the file dialog, the menu of a text) follow by themselves.
use crate::menu::Menu;
use crate::ui::Ui;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Display;
use gfx::intl::Locale;

/// Texts of an app in other languages.
///
/// ```
/// use appkit::words::Words;
/// static WORDS: Words = Words { languages: &["de", "fr"], rows: &[
///     &["Turn the page", "Umblättern", "Tourner la page"],
///     &["{} of {} pages", "{} von {} Seiten", "{} pages sur {}"],
/// ] };
/// ```
#[derive(Clone, Copy, Debug)]
pub struct Words {
    /// The languages after the first text of each row, as `de` (every German) or `pt-BR` (that one alone).
    pub languages: &'static [&'static str],
    /// The text as the source has it, then the same in each of the languages. One that is empty or missing stays as it is.
    pub rows: &'static [&'static [&'static str]],
}

impl Words {
    pub const NONE: Words = Words { languages: &[], rows: &[] };

    pub fn find(&self, l: &Locale, text: &str) -> Option<&'static str> {
        let short = l.tag.split('-').next().unwrap_or("");
        let k = self.languages.iter().position(|t| *t == l.tag).or_else(|| self.languages.iter().position(|t| *t == short))?;
        self.rows.iter().find(|r| r.first() == Some(&text))?.get(k + 1).copied().filter(|t| !t.is_empty())
    }
}

/// What the SDK says itself, and what most apps say: menus, buttons, why something did not work.
pub static COMMON: Words = Words { languages: &["de", "fr", "ar", "he"], rows: &[
    // Menus.
    &["File", "Datei", "Fichier", "ملف", "קובץ"],
    &["Edit", "Bearbeiten", "Édition", "تحرير", "עריכה"],
    &["View", "Ansicht", "Présentation", "عرض", "תצוגה"],
    &["Go", "Gehe zu", "Aller", "انتقال", "מעבר"],
    &["Help", "Hilfe", "Aide", "مساعدة", "עזרה"],
    &["New", "Neu", "Nouveau", "جديد", "חדש"],
    &["Open...", "Öffnen...", "Ouvrir...", "فتح...", "פתיחה..."],
    &["Save", "Sichern", "Enregistrer", "حفظ", "שמירה"],
    &["Save as...", "Sichern unter...", "Enregistrer sous...", "حفظ باسم...", "שמירה בשם..."],
    &["Print...", "Drucken...", "Imprimer...", "طباعة...", "הדפסה..."],
    &["Close", "Schließen", "Fermer", "إغلاق", "סגירה"],
    &["Quit", "Beenden", "Quitter", "إنهاء", "יציאה"],
    &["Undo", "Rückgängig", "Annuler", "تراجع", "ביטול פעולה"],
    &["Redo", "Wiederholen", "Rétablir", "إعادة", "ביצוע חוזר"],
    &["Cut", "Ausschneiden", "Couper", "قص", "גזירה"],
    &["Copy", "Kopieren", "Copier", "نسخ", "העתקה"],
    &["Paste", "Einfügen", "Coller", "لصق", "הדבקה"],
    &["Select All", "Alles auswählen", "Tout sélectionner", "تحديد الكل", "בחירת הכול"],
    &["Select all", "Alles auswählen", "Tout sélectionner", "تحديد الكل", "בחירת הכול"],
    &["Find...", "Suchen...", "Rechercher...", "بحث...", "חיפוש..."],
    // Buttons and fields.
    &["Open", "Öffnen", "Ouvrir", "فتح", "פתיחה"],
    &["Choose", "Auswählen", "Choisir", "اختيار", "בחירה"],
    &["Cancel", "Abbrechen", "Annuler", "إلغاء", "ביטול"],
    &["Up", "Höher", "Remonter", "للأعلى", "למעלה"],
    &["File name", "Dateiname", "Nom du fichier", "اسم الملف", "שם הקובץ"],
    &["Yes", "Ja", "Oui", "نعم", "כן"],
    &["No", "Nein", "Non", "لا", "לא"],
    &["Done", "Fertig", "Terminé", "تم", "סיום"],
    &["Find", "Suchen", "Rechercher", "بحث", "חיפוש"],
    &["Next", "Weiter", "Suivant", "التالي", "הבא"],
    &["Previous", "Zurück", "Précédent", "السابق", "הקודם"],
    &["Add", "Hinzufügen", "Ajouter", "إضافة", "הוספה"],
    &["Remove", "Entfernen", "Retirer", "إزالة", "הסרה"],
    &["Start", "Starten", "Démarrer", "بدء", "התחלה"],
    &["Stop", "Stopp", "Arrêter", "إيقاف", "עצירה"],
    &["Clear", "Leeren", "Effacer", "مسح", "ניקוי"],
    &["Not found", "Nicht gefunden", "Introuvable", "لم يُعثر عليه", "לא נמצא"],
    &["Untitled", "Ohne Titel", "Sans titre", "بلا عنوان", "ללא שם"],
    &["Larger", "Größer", "Agrandir", "تكبير", "הגדלה"],
    &["Smaller", "Kleiner", "Réduire", "تصغير", "הקטנה"],
    &["Fit", "Passend", "Ajuster", "ملاءمة", "התאמה"],
    &["Opening\u{2026}", "Wird geöffnet\u{2026}", "Ouverture\u{2026}", "جارٍ الفتح\u{2026}", "פותח\u{2026}"],
    &["Cannot show this file: {}", "Die Datei kann nicht gezeigt werden: {}", "Impossible d’afficher ce fichier : {}", "تعذر عرض هذا الملف: {}", "לא ניתן להציג את הקובץ: {}"],
    &["Cannot print: {}", "Drucken nicht möglich: {}", "Impression impossible : {}", "تعذرت الطباعة: {}", "לא ניתן להדפיס: {}"],
    // Why something did not work (`Errno::text`, and what apps say too).
    &["the file is not there any more", "die Datei ist nicht mehr da", "le fichier n’est plus là", "لم يعد الملف موجودًا", "הקובץ כבר אינו שם"],
    &["this system has no print sheet", "dieses System kann das nicht", "ce système ne le permet pas", "هذا النظام لا يدعم ذلك", "המערכת הזו אינה תומכת בכך"],
    &["no such object", "nicht vorhanden", "introuvable", "غير موجود", "לא קיים"],
    &["access denied", "Zugriff verweigert", "accès refusé", "تم رفض الوصول", "הגישה נדחתה"],
    &["already exists", "schon vorhanden", "existe déjà", "موجود من قبل", "כבר קיים"],
    &["too large", "zu groß", "trop volumineux", "كبير جدًا", "גדול מדי"],
    &["not permitted", "nicht erlaubt", "non autorisé", "غير مسموح", "אסור"],
    &["try again", "bitte noch einmal versuchen", "réessayez", "حاول مرة أخرى", "יש לנסות שוב"],
    &["out of memory", "nicht genug Speicher", "mémoire insuffisante", "الذاكرة لا تكفي", "אין די זיכרון"],
    &["invalid argument", "ungültige Angabe", "valeur non valide", "قيمة غير صالحة", "ערך לא תקין"],
    &["call not implemented", "auf diesem System nicht möglich", "impossible sur ce système", "غير ممكن على هذا النظام", "לא אפשרי במערכת זו"],
    &["the other end is closed", "die Gegenstelle ist geschlossen", "l’autre côté est fermé", "الطرف الآخر مغلق", "הצד השני סגור"],
    &["no space left (volume full or quota used up)", "kein Platz mehr (Volume voll oder Kontingent aufgebraucht)", "plus de place (volume plein ou quota atteint)", "لا توجد مساحة (القرص ممتلئ أو نفدت الحصة)", "לא נותר מקום (הכרך מלא או שהמכסה נוצלה)"],
] };

impl Ui {
    /// The person's language, and how they write numbers, dates and times (1.20). British English before ABI 1.43.
    pub fn language(&self) -> &Locale { &self.lang.0 }
    /// The runner says which language it is and what the app has of it, before `App::build`.
    pub fn set_language(&mut self, l: &Locale, words: Words) { self.lang = (*l, words); self.invalidate_all(); }

    /// `text` in the person's language, if the app or the SDK has it, and as it is otherwise.
    pub fn tr<'a>(&self, text: &'a str) -> &'a str { self.lang.1.find(&self.lang.0, text).or_else(|| COMMON.find(&self.lang.0, text)).unwrap_or(text) }
    /// The same for a text with places (`{}`) for names and numbers, with `values` put in. Between letters written from the
    /// right they stay in one piece.
    pub fn tf(&self, form: &str, values: &[&dyn Display]) -> String {
        let v: Vec<String> = values.iter().map(|v| v.to_string()).collect();
        gfx::intl::words::fill(&self.lang.0, self.tr(form), v.iter().map(String::as_str))
    }
    /// [`Menu::new`] with its title and items in the person's language. The keys after a tab stay.
    pub fn menu(&self, title: &str, items: &[&str]) -> Menu {
        let mut m = Menu::new(self.tr(title), items);
        for t in &mut m.items { t.text = self.item(&t.text); }
        m
    }
    pub(crate) fn item(&self, t: &str) -> String {
        match t.split_once('\t') { Some((name, keys)) => [self.tr(name), "\t", keys].concat(), None => String::from(self.tr(t)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::{FileDialog, Mode, OK};
    use crate::event::{Event, Key};
    use crate::theme::Theme;
    use crate::ui::{Action, Rect};
    use alloc::vec;
    use gfx::intl::{find, LOCALES};

    static OWN: Words = Words { languages: &["fr", "de"], rows: &[&["Turn", "Tourner"], &["{} of {}", "{} sur {}", "{} von {}"], &["Close", "", "Zu"]] };

    #[test]
    fn the_apps_words_then_the_sdks_then_the_source() {
        let mut u = Ui::new(320, 200, Theme::default());
        assert_eq!((u.language().tag, u.tr("Close"), u.tr("Turn")), ("en-GB", "Close", "Turn"));
        u.set_language(&find("de").unwrap(), OWN);
        assert_eq!((u.tr("Close"), u.tr("Turn"), u.tr("Cancel"), u.tr("Zebra")), ("Zu", "Turn", "Abbrechen", "Zebra"), "a row may end before this language");
        assert_eq!(u.tf("{} of {}", &[&3, &"x"]), "3 von x");
        u.set_language(&find("fr").unwrap(), OWN);
        assert_eq!((u.tr("Close"), u.tr("Turn")), ("Fermer", "Tourner"), "an empty one is none");
        assert_eq!(u.menu("File", &["Turn\tCtrl+T", "-", "Save as..."]), Menu::new("Fichier", &["Tourner\tCtrl+T", "-", "Enregistrer sous..."]));
        u.set_language(&find("en-US").unwrap(), OWN);
        assert_eq!(u.tf("{} of {}", &[&3, &4]), "3 of 4");
    }

    #[test]
    fn the_file_dialog_and_the_menu_of_a_text_follow() {
        let mut u = Ui::new(400, 300, Theme::default());
        u.set_language(&find("de").unwrap(), Words::NONE);
        FileDialog::new(Mode::Save, "/home/ava").build(&mut u, 400, 300);
        assert_eq!(u.widget(OK).unwrap().text, "Sichern");
        u.clear();
        assert_eq!(u.language().tag, "de-DE", "laying out afresh changes nothing");
        u.text_field(1, Rect::new(10, 10, 200, 28), "Name");
        u.focus(Some(1));
        u.insert(1, "abc");
        u.event(&Event::Key(Key::Menu));
        fn named(all: &[gfx::a11y::Node], name: &str) -> bool { all.iter().any(|n| n.name == name || named(&n.children, name)) }
        assert!(named(&u.access(), "Bearbeiten") && named(&u.access(), "Alles auswählen"), "{:?}", u.access());
        // The keys still do what they did: the shortcut is found though the words are others.
        u.event(&Event::Key(Key::Escape));
        assert_eq!(u.event(&Event::Key(Key::Ctrl('a'))), vec![] as Vec<Action>);
        assert_eq!(u.selected_text(1), "abc");
    }

    /// Every language has every one of the SDK's texts, with the same places, and what the desktop's menus have too says the same there.
    #[test]
    fn the_sdks_words_are_whole() {
        for (n, r) in COMMON.rows.iter().enumerate() {
            assert_eq!(r.len(), COMMON.languages.len() + 1, "{r:?}");
            assert!(r.iter().all(|t| !t.is_empty() && t.matches("{}").count() == r[0].matches("{}").count()), "{r:?}");
            assert!(COMMON.rows[..n].iter().all(|o| o[0] != r[0]), "twice: {}", r[0]);
        }
        for l in &LOCALES {
            assert_eq!(COMMON.find(l, "Cancel").is_none(), l.tag.starts_with("en"), "{}", l.tag);
            for r in COMMON.rows {
                if let (Some(desktop), Some(here)) = (gfx::intl::menus::menu(l, r[0]), COMMON.find(l, r[0])) { assert_eq!(desktop, here, "{} in {}", r[0], l.tag); }
            }
        }
    }
}
