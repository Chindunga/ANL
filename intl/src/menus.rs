//! The words of the desktop's menus and of its list of keys, in each locale's language.

/// English, German, French, Arabic, Hebrew.
const WORDS: &[[&str; 5]] = &[
    ["File", "Datei", "Fichier", "ملف", "קובץ"],
    ["Edit", "Bearbeiten", "Édition", "تحرير", "עריכה"],
    ["View", "Ansicht", "Présentation", "عرض", "תצוגה"],
    ["Go", "Gehe zu", "Aller", "انتقال", "מעבר"],
    ["Window", "Fenster", "Fenêtre", "نافذة", "חלון"],
    ["Help", "Hilfe", "Aide", "مساعدة", "עזרה"],
    ["New Text Document", "Neues Textdokument", "Nouveau document texte", "مستند نصي جديد", "מסמך טקסט חדש"],
    ["Open", "Öffnen", "Ouvrir", "فتح", "פתיחה"],
    ["Edit in Text Editor", "Im Texteditor bearbeiten", "Modifier dans l’éditeur de texte", "تحرير في محرر النصوص", "עריכה בעורך הטקסט"],
    ["Print\u{2026}", "Drucken\u{2026}", "Imprimer\u{2026}", "طباعة\u{2026}", "הדפסה\u{2026}"],
    ["Copy", "Kopieren", "Copier", "نسخ", "העתקה"],
    ["Select All", "Alles auswählen", "Tout sélectionner", "تحديد الكل", "בחירת הכול"],
    ["Not copied", "Nicht kopiert", "Non copié", "لم يتم النسخ", "לא הועתק"],
    ["That is more than the clipboard holds.", "Das ist mehr, als die Zwischenablage fasst.", "C’est plus que ce que le presse-papiers peut contenir.", "هذا أكثر مما تتسع له الحافظة.", "זה יותר ממה שהלוח יכול להכיל."],
    ["Copy what is selected in the Terminal", "Auswahl im Terminal kopieren", "Copier la sélection du Terminal", "نسخ المحدد في الطرفية", "העתקת הבחירה במסוף"],
    ["Paste", "Einfügen", "Coller", "لصق", "הדבקה"],
    ["Copy Path", "Pfad kopieren", "Copier le chemin", "نسخ المسار", "העתקת הנתיב"],
    ["The menu for what is chosen, as with the right button", "Das Menü zum Ausgewählten, wie mit der rechten Maustaste", "Le menu de la sélection, comme avec le bouton droit", "قائمة ما تم تحديده، كما بالزر الأيمن", "התפריט של מה שנבחר, כמו בלחצן הימני"],
    ["Desktop", "Schreibtisch", "Bureau", "سطح المكتب", "שולחן העבודה"],
    ["Undo", "Rückgängig", "Annuler", "تراجع", "ביטול פעולה"],
    ["Redo", "Wiederholen", "Rétablir", "إعادة", "ביצוע חוזר"],
    ["Undo the last change in Files, or do it again", "Letzte Änderung in Dateien rückgängig machen oder wiederholen", "Annuler la dernière modification dans Fichiers, ou la rétablir", "التراجع عن آخر تغيير في الملفات أو إعادته", "ביטול השינוי האחרון בקבצים, או ביצועו מחדש"],
    ["Copy All", "Alles kopieren", "Tout copier", "نسخ الكل", "העתקת הכול"],
    ["New Folder", "Neuer Ordner", "Nouveau dossier", "مجلد جديد", "תיקייה חדשה"],
    ["New Folder\u{2026}", "Neuer Ordner\u{2026}", "Nouveau dossier\u{2026}", "مجلد جديد\u{2026}", "תיקייה חדשה\u{2026}"],
    ["Rename", "Umbenennen", "Renommer", "إعادة تسمية", "שינוי שם"],
    ["Rename\u{2026}", "Umbenennen\u{2026}", "Renommer\u{2026}", "إعادة تسمية\u{2026}", "שינוי שם\u{2026}"],
    ["Delete", "Löschen", "Supprimer", "حذف", "מחיקה"],
    ["Delete\u{2026}", "Löschen\u{2026}", "Supprimer\u{2026}", "حذف\u{2026}", "מחיקה\u{2026}"],
    ["Create", "Anlegen", "Créer", "إنشاء", "יצירה"],
    ["Cancel", "Abbrechen", "Annuler", "إلغاء", "ביטול"],
    ["Stop", "Stopp", "Arrêter", "إيقاف", "עצירה"],
    ["Name", "Name", "Nom", "الاسم", "שם"],
    ["Cut", "Ausschneiden", "Couper", "قص", "גזירה"],
    ["Delete “{}”?", "„{}“ löschen?", "Supprimer « {} » ?", "حذف “{}”؟", "למחוק את “{}”?"],
    ["Delete “{}” and everything in it?", "„{}“ mit allem darin löschen?", "Supprimer « {} » et tout son contenu ?", "حذف “{}” وكل ما فيه؟", "למחוק את “{}” ואת כל תוכנה?"],
    ["This can’t be undone.", "Das lässt sich nicht rückgängig machen.", "Cette action est irréversible.", "لا يمكن التراجع عن هذا.", "לא ניתן לבטל פעולה זו."],
    ["Type a name first.", "Bitte zuerst einen Namen eingeben.", "Saisissez d’abord un nom.", "اكتب اسمًا أولًا.", "יש להקליד שם תחילה."],
    ["That can’t be a name.", "Das kann kein Name sein.", "Ce nom n’est pas possible.", "لا يصلح هذا اسمًا.", "זה לא יכול להיות שם."],
    ["A folder can’t go into itself.", "Ein Ordner passt nicht in sich selbst.", "Un dossier ne peut pas aller dans lui-même.", "لا يمكن وضع مجلد داخل نفسه.", "תיקייה לא יכולה להיכנס לתוך עצמה."],
    ["Copying", "Kopieren:", "Copie de", "نسخ", "העתקה:"],
    ["Moving", "Verschieben:", "Déplacement de", "نقل", "העברה:"],
    ["Deleting", "Löschen:", "Suppression de", "حذف", "מחיקה:"],
    ["Copied", "Kopiert", "Copié", "تم النسخ", "הועתק"],
    ["Moved", "Verschoben", "Déplacé", "تم النقل", "הועבר"],
    ["Deleted", "Gelöscht", "Supprimé", "تم الحذف", "נמחק"],
    ["Not moved", "Nicht verschoben", "Non déplacé", "لم يتم النقل", "לא הועבר"],
    ["Not deleted", "Nicht gelöscht", "Non supprimé", "لم يتم الحذف", "לא נמחק"],
    ["Cut, copy and paste in Files", "In Dateien ausschneiden, kopieren, einfügen", "Couper, copier et coller dans Fichiers", "القص والنسخ واللصق في الملفات", "גזירה, העתקה והדבקה בקבצים"],
    ["Trash", "Papierkorb", "Corbeille", "سلة المهملات", "סל המחזור"],
    ["Move to Trash", "In den Papierkorb legen", "Mettre à la corbeille", "نقل إلى سلة المهملات", "העברה לסל המחזור"],
    ["Put Back", "Zurücklegen", "Remettre en place", "إعادة إلى مكانه", "החזרה למקום"],
    ["Empty Trash", "Papierkorb leeren", "Vider la corbeille", "إفراغ سلة المهملات", "ריקון סל המחזור"],
    ["Empty Trash\u{2026}", "Papierkorb leeren\u{2026}", "Vider la corbeille\u{2026}", "إفراغ سلة المهملات\u{2026}", "ריקון סל המחזור\u{2026}"],
    ["Empty", "Leeren", "Vider", "إفراغ", "ריקון"],
    ["Delete everything in the Trash?", "Alles im Papierkorb löschen?", "Supprimer tout le contenu de la corbeille ?", "حذف كل ما في سلة المهملات؟", "למחוק את כל תוכן סל המחזור?"],
    ["Delete {} items and everything in them?", "{} Objekte mit allem darin löschen?", "Supprimer {} éléments et tout leur contenu ?", "حذف {} من العناصر وكل ما فيها؟", "למחוק {} פריטים ואת כל תוכנם?"],
    ["The Trash is empty", "Der Papierkorb ist leer", "La corbeille est vide", "سلة المهملات فارغة", "סל המחזור ריק"],
    ["{} of {} items chosen", "{} von {} Objekten ausgewählt", "{} éléments sur {} sélectionnés", "تم تحديد {} من {} عناصر", "נבחרו {} מתוך {} פריטים"],
    ["{} items", "{} Objekte", "{} éléments", "{} من العناصر", "{} פריטים"],
    ["Putting back", "Zurücklegen:", "Remise en place de", "إعادة", "החזרה:"],
    ["Put back", "Zurückgelegt", "Remis en place", "تمت الإعادة", "הוחזר"],
    ["Not put back", "Nicht zurückgelegt", "Non remis en place", "لم تتم الإعادة", "לא הוחזר"],
    ["In the Trash", "Im Papierkorb", "Dans la corbeille", "في سلة المهملات", "בסל המחזור"],
    ["Files is still at something else.", "Dateien ist noch mit etwas anderem beschäftigt.", "Fichiers est encore occupé à autre chose.", "ما زال تطبيق الملفات مشغولًا بشيء آخر.", "קבצים עדיין עסוק במשהו אחר."],
    ["Delete for good in Files", "In Dateien endgültig löschen", "Supprimer définitivement dans Fichiers", "الحذف نهائيًا في الملفات", "מחיקה לצמיתות בקבצים"],
    ["Choose several in Files, or all", "In Dateien mehrere oder alle auswählen", "Sélectionner plusieurs éléments ou tout dans Fichiers", "تحديد عدة عناصر أو الكل في الملفات", "בחירת כמה פריטים או הכול בקבצים"],
    ["Rename or delete in Files", "In Dateien umbenennen oder löschen", "Renommer ou supprimer dans Fichiers", "إعادة التسمية أو الحذف في الملفات", "שינוי שם או מחיקה בקבצים"],
    ["New folder in Files", "Neuer Ordner in Dateien", "Nouveau dossier dans Fichiers", "مجلد جديد في الملفات", "תיקייה חדשה בקבצים"],
    ["Clear", "Leeren", "Effacer", "مسح", "ניקוי"],
    ["Windows", "Fenster", "Fenêtres", "النوافذ", "חלונות"],
    ["Processes", "Prozesse", "Processus", "العمليات", "תהליכים"],
    ["Performance", "Leistung", "Performances", "الأداء", "ביצועים"],
    ["Services", "Dienste", "Services", "الخدمات", "שירותים"],
    ["Dark Appearance", "Dunkle Darstellung", "Apparence sombre", "المظهر الداكن", "מראה כהה"],
    ["Zoom In", "Vergrößern", "Zoom avant", "تكبير", "הגדלה"],
    ["Zoom Out", "Verkleinern", "Zoom arrière", "تصغير", "הקטנה"],
    ["Actual Size", "Originalgröße", "Taille réelle", "الحجم الفعلي", "גודל מקורי"],
    ["Enclosing Folder", "Übergeordneter Ordner", "Dossier parent", "المجلد الأعلى", "תיקיית האב"],
    ["Home", "Benutzerordner", "Dossier personnel", "المجلد الرئيسي", "תיקיית הבית"],
    ["Documents", "Dokumente", "Documents", "المستندات", "מסמכים"],
    ["Downloads", "Downloads", "Téléchargements", "التنزيلات", "הורדות"],
    ["Projects", "Projekte", "Projets", "المشاريع", "פרויקטים"],
    ["Public", "Öffentlich", "Public", "عام", "ציבורי"],
    ["Team", "Team", "Équipe", "الفريق", "צוות"],
    ["Temporary", "Temporär", "Temporaire", "مؤقت", "זמני"],
    ["Applications", "Programme", "Applications", "التطبيقات", "יישומים"],
    ["Minimise", "Minimieren", "Réduire", "تصغير النافذة", "מזעור"],
    ["Maximise", "Maximieren", "Agrandir", "تكبير النافذة", "הגדלה למסך מלא"],
    ["Restore", "Wiederherstellen", "Restaurer", "استعادة", "שחזור"],
    ["Close Window", "Fenster schließen", "Fermer la fenêtre", "إغلاق النافذة", "סגירת החלון"],
    ["Next Window", "Nächstes Fenster", "Fenêtre suivante", "النافذة التالية", "החלון הבא"],
    ["Keyboard Shortcuts", "Tastenkürzel", "Raccourcis clavier", "اختصارات لوحة المفاتيح", "קיצורי מקלדת"],
    ["About AuroraOS", "Über AuroraOS", "À propos d’AuroraOS", "حول AuroraOS", "אודות AuroraOS"],
    ["Accessibility", "Bedienungshilfen", "Accessibilité", "إمكانية الوصول", "נגישות"],
    ["Find apps, files and folders", "Programme, Dateien und Ordner suchen", "Rechercher des apps, fichiers et dossiers", "البحث عن التطبيقات والملفات والمجلدات", "חיפוש יישומים, קבצים ותיקיות"],
    ["The menus on the bar", "Die Menüs in der Leiste", "Les menus de la barre", "القوائم في الشريط", "התפריטים בשורה"],
    ["The shelf", "Die Ablage", "L’étagère", "الرف", "המדף"],
    ["Switch between windows", "Zwischen Fenstern wechseln", "Passer d’une fenêtre à l’autre", "التبديل بين النوافذ", "מעבר בין חלונות"],
    ["Maximise or restore the window", "Fenster maximieren oder wiederherstellen", "Agrandir ou restaurer la fenêtre", "تكبير النافذة أو استعادتها", "הגדלת החלון או שחזורו"],
    ["Close the window", "Das Fenster schließen", "Fermer la fenêtre active", "إغلاق النافذة الحالية", "סגירת החלון הפעיל"],
    ["Left Half", "Linke Hälfte", "Moitié gauche", "النصف الأيسر", "החצי השמאלי"],
    ["Right Half", "Rechte Hälfte", "Moitié droite", "النصف الأيمن", "החצי הימני"],
    ["Move", "Verschieben", "Déplacer", "تحريك", "הזזה"],
    ["Size", "Größe ändern", "Redimensionner", "تغيير الحجم", "שינוי גודל"],
    ["Fill a half of the screen, then a quarter", "Eine Hälfte des Bildschirms füllen, dann ein Viertel", "Remplir la moitié de l’écran, puis un quart", "ملء نصف الشاشة، ثم ربعها", "מילוי חצי מסך, ואז רבע"],
    ["Restore or minimise the window", "Das Fenster wiederherstellen oder minimieren", "Restaurer ou réduire la fenêtre", "استعادة النافذة أو تصغيرها", "שחזור החלון או מזעורו"],
    ["Move the window to another display", "Das Fenster auf einen anderen Bildschirm verschieben", "Déplacer la fenêtre vers un autre écran", "نقل النافذة إلى شاشة أخرى", "העברת החלון לצג אחר"],
    ["Move or size the window with the arrow keys", "Fenster mit den Pfeiltasten verschieben oder vergrößern", "Déplacer ou redimensionner la fenêtre avec les flèches", "تحريك النافذة أو تغيير حجمها بمفاتيح الأسهم", "הזזת החלון או שינוי גודלו במקשי החצים"],
    ["Move the window with the arrow keys. Enter keeps it, Escape puts it back.", "Fenster mit den Pfeiltasten verschieben. Eingabe übernimmt, Esc setzt es zurück.", "Déplacez la fenêtre avec les flèches. Entrée la garde là, Échap la remet en place.", "حرّك النافذة بمفاتيح الأسهم. مفتاح الإدخال يثبّتها، وEscape يعيدها.", "הזיזו את החלון במקשי החצים. Enter משאיר אותו, Escape מחזיר אותו."],
    ["Size the window with the arrow keys. Enter keeps it, Escape puts it back.", "Fenstergröße mit den Pfeiltasten ändern. Eingabe übernimmt, Esc setzt sie zurück.", "Redimensionnez la fenêtre avec les flèches. Entrée garde la taille, Échap la rétablit.", "غيّر حجم النافذة بمفاتيح الأسهم. مفتاح الإدخال يثبّته، وEscape يعيده.", "שנו את גודל החלון במקשי החצים. Enter שומר אותו, Escape מחזיר אותו."],
    ["Lock the screen", "Bildschirm sperren", "Verrouiller l’écran", "قفل الشاشة", "נעילת המסך"],
    ["Magnify the screen: more, less, off", "Bildschirm vergrößern: mehr, weniger, aus", "Agrandir l’écran : plus, moins, arrêt", "تكبير الشاشة: أكثر، أقل، إيقاف", "הגדלת המסך: יותר, פחות, כבוי"],
    ["Print in Files and Notes", "Drucken in Dateien und Notizen", "Imprimer dans Fichiers et Notes", "الطباعة في الملفات والملاحظات", "הדפסה בקבצים ובפתקים"],
    ["Type a character by its code", "Ein Zeichen über seinen Code eingeben", "Saisir un caractère par son code", "كتابة حرف برمزه", "הקלדת תו לפי הקוד שלו"],
    ["Stop a program in the Terminal", "Ein Programm im Terminal abbrechen", "Arrêter un programme dans le Terminal", "إيقاف برنامج في الطرفية", "עצירת תוכנית במסוף"],
];

/// The word for `english` in the locale's language, if it is one of the menus'.
pub fn menu(l: &crate::Locale, english: &str) -> Option<&'static str> {
    let row = WORDS.iter().find(|r| r[0] == english)?;
    let i = match l.tag.split('-').next().unwrap_or("en") { "de" => 1, "fr" => 2, "ar" => 3, "he" => 4, _ => 0 };
    Some(if row[i].is_empty() { row[0] } else { row[i] })
}

/// Every word in the locale's language (for a test that the fonts can draw them).
pub fn all(l: &crate::Locale) -> impl Iterator<Item = &'static str> + use<> {
    let l = *l;
    WORDS.iter().filter_map(move |r| menu(&l, r[0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_once_in_every_language() {
        for (i, row) in WORDS.iter().enumerate() {
            assert!(row.iter().all(|w| !w.is_empty()), "{}", row[0]);
            assert!(!WORDS[..i].iter().any(|r| r[0] == row[0]), "{} twice", row[0]);
        }
        let l = |tag: &str| crate::LOCALES.iter().find(|l| l.tag.starts_with(tag)).unwrap();
        assert_eq!((menu(l("de"), "Paste"), menu(l("en"), "Paste"), menu(l("fr"), "Nothing")), (Some("Einfügen"), Some("Paste"), None));
    }
}
