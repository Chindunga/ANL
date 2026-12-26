//! Message catalogs: the desktop's translatable strings in each locale's language. A message a catalog does
//! not have falls back to English, so a missing translation shows English text, never nothing.
use crate::{plural, Locale, Plural};
use alloc::string::String;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Msg {
    Files, Terminal, Notes, Settings, Player, TaskManager, Software, Find, PublicFolder, SignIn,
    RoleWindow, RoleButton, RoleToolbar, RoleSearch, RoleList, RoleListItem, RoleDialog, RoleTextField, RoleMenuBar, RoleStatus,
    Focused, Selected, Checked, Unchecked, ReaderOn, ReaderOff,
    RoleTab, RoleCheckBox, RoleSlider,
    About, Permissions, Appearance, Status, Accessibility,
    ScreenReader, TextSize, HighContrast, ReduceMotion, LanguageFormats, KeyboardLayout,
    Backups, WiFi,
    RoleImage, RoleMenu, RoleMenuItem, RoleChoice, Disabled,
    Magnifier, Off, KeyRepeat, Slow, Normal, Fast,
    Region, TimeZone, ComputerName, OnTheNetwork, NetworkClock,
    Printers,
    DateAndTime,
}

const MSGS: usize = 60;

fn index(m: Msg) -> usize { m as usize }

const EN: [&str; MSGS] = [
    "Files", "Terminal", "Notes", "Settings", "Player", "Task Manager", "Software", "Find", "Public folder", "Sign in",
    "window", "button", "toolbar", "search field", "list", "list item", "dialog", "text field", "menu bar", "status",
    "focused", "selected", "checked", "not checked", "Screen reader on", "Screen reader off", "tab", "check box", "slider",
    "About", "Permissions", "Appearance", "Status", "Accessibility",
    "Screen reader", "Text size", "High contrast", "Reduce motion", "Language and formats", "Keyboard layout",
    "Backups", "Wi-Fi",
    "image", "menu", "menu item", "choice", "not available", "Magnifier", "off",
    "Key repeat", "slow", "normal", "fast",
    "Region", "Time zone", "Computer name", "Show on the network", "Set the clock by the network",
    "Printers", "Date and time",
];
const DE: [&str; MSGS] = [
    "Dateien", "Terminal", "Notizen", "Einstellungen", "Player", "Task-Manager", "Software", "Suchen", "Öffentlicher Ordner", "Anmelden",
    "Fenster", "Schaltfläche", "Symbolleiste", "Suchfeld", "Liste", "Listeneintrag", "Dialog", "Textfeld", "Menüleiste", "Status",
    "fokussiert", "ausgewählt", "aktiviert", "nicht aktiviert", "Bildschirmleser an", "Bildschirmleser aus", "Registerkarte", "Kontrollkästchen", "Schieberegler",
    "Info", "Berechtigungen", "Darstellung", "Status", "Bedienungshilfen",
    "Bildschirmleser", "Textgröße", "Hoher Kontrast", "Bewegung reduzieren", "Sprache und Formate", "Tastaturbelegung",
    "Datensicherung", "WLAN",
    "Bild", "Menü", "Menüpunkt", "Auswahl", "nicht verfügbar", "Lupe", "aus",
    "Tastenwiederholung", "langsam", "normal", "schnell",
    "Region", "Zeitzone", "Computername", "Im Netzwerk zeigen", "Uhr nach dem Netzwerk stellen",
    "Drucker", "Datum und Uhrzeit",
];
const FR: [&str; MSGS] = [
    "Fichiers", "Terminal", "Notes", "Réglages", "Lecteur", "Gestionnaire des tâches", "Logiciels", "Rechercher", "Dossier public", "Se connecter",
    "fenêtre", "bouton", "barre d’outils", "champ de recherche", "liste", "élément de liste", "boîte de dialogue", "champ de texte", "barre de menus", "état",
    "actif", "sélectionné", "coché", "non coché", "Lecteur d’écran activé", "Lecteur d’écran désactivé", "onglet", "case à cocher", "curseur",
    "À propos", "Autorisations", "Apparence", "État", "Accessibilité",
    "Lecteur d’écran", "Taille du texte", "Contraste élevé", "Réduire les animations", "Langue et formats", "Disposition du clavier",
    "Sauvegardes", "Wi-Fi",
    "image", "menu", "élément de menu", "choix", "indisponible", "Loupe", "désactivée",
    "Répétition des touches", "lente", "normale", "rapide",
    "Région", "Fuseau horaire", "Nom de l’ordinateur", "Visible sur le réseau", "Régler l’heure par le réseau",
    "Imprimantes", "Date et heure",
];
const AR: [&str; MSGS] = [
    "الملفات", "الطرفية", "الملاحظات", "الإعدادات", "المشغّل", "مدير المهام", "البرامج", "بحث", "المجلد العام", "تسجيل الدخول",
    "نافذة", "زر", "شريط الأدوات", "حقل البحث", "قائمة", "عنصر قائمة", "مربع حوار", "حقل نص", "شريط القوائم", "الحالة",
    "مركّز", "محدّد", "مُفعّل", "غير مُفعّل", "قارئ الشاشة يعمل", "قارئ الشاشة متوقف", "علامة تبويب", "خانة اختيار", "شريط تمرير",
    "حول", "الأذونات", "المظهر", "الحالة", "إمكانية الوصول",
    "قارئ الشاشة", "حجم النص", "تباين عالٍ", "تقليل الحركة", "اللغة والتنسيقات", "تخطيط لوحة المفاتيح",
    "النسخ الاحتياطية", "واي فاي",
    "صورة", "قائمة أوامر", "أمر في القائمة", "اختيار", "غير متاح", "المكبّر", "متوقف",
    "تكرار المفاتيح", "بطيء", "عادي", "سريع",
    "المنطقة", "المنطقة الزمنية", "اسم الحاسوب", "إظهار على الشبكة", "ضبط الساعة من الشبكة",
    "الطابعات", "التاريخ والوقت",
];
const HE: [&str; MSGS] = [
    "קבצים", "מסוף", "פתקים", "הגדרות", "נגן", "מנהל המשימות", "תוכנות", "חיפוש", "תיקייה ציבורית", "כניסה",
    "חלון", "כפתור", "סרגל כלים", "שדה חיפוש", "רשימה", "פריט ברשימה", "תיבת דו־שיח", "שדה טקסט", "שורת תפריטים", "מצב",
    "במיקוד", "נבחר", "מסומן", "לא מסומן", "קורא המסך פועל", "קורא המסך כבוי", "כרטיסייה", "תיבת סימון", "מחוון",
    "אודות", "הרשאות", "מראה", "מצב", "נגישות",
    "קורא מסך", "גודל טקסט", "ניגודיות גבוהה", "הפחתת תנועה", "שפה ותבניות", "פריסת מקלדת",
    "גיבויים", "Wi-Fi",
    "תמונה", "תפריט", "פריט תפריט", "בחירה", "לא זמין", "זכוכית מגדלת", "כבויה",
    "חזרת מקשים", "איטית", "רגילה", "מהירה",
    "אזור", "אזור זמן", "שם המחשב", "הצגה ברשת", "כיוון השעון מהרשת",
    "מדפסות", "תאריך ושעה",
];

/// Every message in the locale's language (for a test that the fonts can draw them).
pub fn all(l: &Locale) -> &'static [&'static str] { table(l) }

fn table(l: &Locale) -> &'static [&'static str; MSGS] {
    match l.tag.split('-').next().unwrap_or("en") { "de" => &DE, "fr" => &FR, "ar" => &AR, "he" => &HE, _ => &EN }
}

/// The message in the locale's language (English if the catalog has no text for it).
pub fn msg(l: &Locale, m: Msg) -> &'static str {
    let t = table(l)[index(m)];
    if t.is_empty() { EN[index(m)] } else { t }
}

/// What is counted by [`msg_count`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counted { Items, Windows }

/// "3 items", with the plural form the language needs.
pub fn msg_count(l: &Locale, what: Counted, n: u64) -> String {
    let p = plural(l, n);
    let pick = |one: &str, other: &str| -> String { (if p == Plural::One { one } else { other }).replace("{n}", &l.int(n as i64)) };
    match (l.tag.split('-').next().unwrap_or("en"), what) {
        ("de", Counted::Items) => pick("{n} Element", "{n} Elemente"),
        ("de", Counted::Windows) => pick("{n} Fenster", "{n} Fenster"),
        ("fr", Counted::Items) => pick("{n} élément", "{n} éléments"),
        ("fr", Counted::Windows) => pick("{n} fenêtre", "{n} fenêtres"),
        ("ar", w) => {
            let (zero, one, two, few, many, other) = match w {
                Counted::Items => ("لا عناصر", "عنصر واحد", "عنصران", "{n} عناصر", "{n} عنصرًا", "{n} عنصر"),
                Counted::Windows => ("لا نوافذ", "نافذة واحدة", "نافذتان", "{n} نوافذ", "{n} نافذة", "{n} نافذة"),
            };
            String::from(match p { Plural::Zero => zero, Plural::One => one, Plural::Two => two, Plural::Few => few, Plural::Many => many, Plural::Other => other })
                .replace("{n}", &l.int(n as i64))
        }
        ("he", w) => {
            let (one, two, other) = match w {
                Counted::Items => ("פריט אחד", "שני פריטים", "{n} פריטים"),
                Counted::Windows => ("חלון אחד", "שני חלונות", "{n} חלונות"),
            };
            String::from(match p { Plural::One => one, Plural::Two => two, _ => other }).replace("{n}", &l.int(n as i64))
        }
        (_, Counted::Items) => pick("{n} item", "{n} items"),
        (_, Counted::Windows) => pick("{n} window", "{n} windows"),
    }
}

/// "2 of 6": a position in a group.
pub fn position(l: &Locale, i: u64, n: u64) -> String {
    let (a, b) = (l.int(i as i64), l.int(n as i64));
    match l.tag.split('-').next().unwrap_or("en") {
        "de" => alloc::format!("{} von {}", a, b),
        "fr" => alloc::format!("{} sur {}", a, b),
        "ar" => alloc::format!("{} من {}", a, b),
        "he" => alloc::format!("{} מתוך {}", a, b),
        _ => alloc::format!("{} of {}", a, b),
    }
}

/// Every message in every catalog is present (none fall back silently): (locale tag, message index) pairs
/// that are empty.
pub fn missing() -> alloc::vec::Vec<(&'static str, usize)> {
    let mut v = alloc::vec::Vec::new();
    for l in crate::LOCALES.iter() {
        for (i, t) in table(l).iter().enumerate() { if t.is_empty() { v.push((l.tag, i)); } }
    }
    v
}

/// The message for an app's English name (`App::name`), if it is one the catalog translates.
pub fn app(l: &Locale, english: &str) -> Option<&'static str> {
    let m = match english {
        "Files" => Msg::Files, "Terminal" => Msg::Terminal, "Notes" => Msg::Notes, "Settings" => Msg::Settings,
        "Player" => Msg::Player, "Task Manager" => Msg::TaskManager, "Software" => Msg::Software, "Find" => Msg::Find,
        "Public folder" => Msg::PublicFolder,
        _ => return None,
    };
    Some(msg(l, m))
}
