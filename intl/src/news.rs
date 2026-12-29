//! What notifications say, in each locale's language. The programs that know the news say it in English (print service, updates,
//! the session layer); the desktop shows it in the language that was chosen. A text is found here by its English form, in
//! which `{}` stands for names, sizes and the like: they are kept as they are. What is not found stays English.
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

/// English, German, French, Arabic, Hebrew. The first row that fits is taken.
const TEXTS: &[[&str; 5]] = &[
    // Disks.
    ["Disk plugged in", "Laufwerk angeschlossen", "Disque branché", "تم توصيل قرص", "חובר כונן"],
    ["Disk plugged in: {}, can only be read", "Laufwerk angeschlossen: {}, nur lesbar", "Disque branché : {}, en lecture seule", "تم توصيل قرص: {}، للقراءة فقط", "חובר כונן: {}, לקריאה בלבד"],
    ["Disk plugged in: {}", "Laufwerk angeschlossen: {}", "Disque branché : {}", "تم توصيل قرص: {}", "חובר כונן: {}"],
    ["{} volumes: {} and {} more", "{} Volumes: {} und {} weitere", "{} volumes : {} et {} autres", "{} وحدات تخزين: {} و{} أخرى", "{} אמצעי אחסון: {} ועוד {}"],
    ["{} volumes: {}", "{} Volumes: {}", "{} volumes : {}", "{} وحدات تخزين: {}", "{} אמצעי אחסון: {}"],
    ["{}. Only an administrator can open it, or let you use it", "{}. Nur ein Administrator kann es öffnen oder für Sie freigeben", "{}. Seul un administrateur peut l’ouvrir ou vous y donner accès", "{}. لا يستطيع فتحه أو السماح لك باستخدامه إلا مسؤول", "{}. רק מנהל יכול לפתוח אותו או לאפשר לך להשתמש בו"],
    ["Encrypted disk plugged in", "Verschlüsseltes Laufwerk angeschlossen", "Disque chiffré branché", "تم توصيل قرص مشفّر", "חובר כונן מוצפן"],
    ["{}. In the Terminal, `volumes unlock {}` opens it", "{}. Im Terminal öffnet es `volumes unlock {}`", "{}. Dans le Terminal, `volumes unlock {}` l’ouvre", "{}. يفتحه الأمر `volumes unlock {}` في الطرفية", "{}. במסוף, הפקודה `volumes unlock {}` פותחת אותו"],
    ["{}. Only an administrator can unlock it", "{}. Nur ein Administrator kann es entsperren", "{}. Seul un administrateur peut le déverrouiller", "{}. لا يستطيع فك قفله إلا مسؤول", "{}. רק מנהל יכול לפתוח את הנעילה שלו"],
    ["Empty disk plugged in", "Leeres Laufwerk angeschlossen", "Disque vide branché", "تم توصيل قرص فارغ", "חובר כונן ריק"],
    ["{}. In the Terminal, `volumes encrypt {}` makes it an encrypted disk", "{}. Im Terminal macht `volumes encrypt {}` daraus ein verschlüsseltes Laufwerk", "{}. Dans le Terminal, `volumes encrypt {}` en fait un disque chiffré", "{}. يجعله الأمر `volumes encrypt {}` في الطرفية قرصًا مشفّرًا", "{}. במסוף, הפקודה `volumes encrypt {}` הופכת אותו לכונן מוצפן"],
    ["{}. It cannot be read here: {}", "{}. Es ist hier nicht lesbar: {}", "{}. Il ne peut pas être lu ici : {}", "{}. لا يمكن قراءته هنا: {}", "{}. לא ניתן לקרוא אותו כאן: {}"],
    ["{}. It cannot be read here", "{}. Es ist hier nicht lesbar", "{}. Il ne peut pas être lu ici", "{}. لا يمكن قراءته هنا", "{}. לא ניתן לקרוא אותו כאן"],
    // Printers, and what is printed.
    ["Printer", "Drucker", "Imprimante", "طابعة", "מדפסת"],
    ["Printer plugged in. Add it in Settings to print on it", "Drucker angeschlossen. In den Einstellungen lässt er sich hinzufügen", "Imprimante branchée. Ajoutez-la dans les Réglages pour l’utiliser", "تم توصيل طابعة. أضفها في الإعدادات للطباعة عليها", "חוברה מדפסת. כדי להדפיס בה יש להוסיף אותה בהגדרות"],
    ["Printer plugged in. An administrator can add it", "Drucker angeschlossen. Ein Administrator kann ihn hinzufügen", "Imprimante branchée. Un administrateur peut l’ajouter", "تم توصيل طابعة. يستطيع مسؤول إضافتها", "חוברה מדפסת. מנהל יכול להוסיף אותה"],
    ["Printing", "Druckauftrag", "Impression", "جارٍ الطباعة", "בהדפסה"],
    ["Printed", "Gedruckt", "Imprimé", "تمت الطباعة", "הודפס"],
    ["Not printed", "Nicht gedruckt", "Non imprimé", "لم تتم الطباعة", "לא הודפס"],
    ["Printing waits", "Der Druck wartet", "Impression en attente", "الطباعة في الانتظار", "ההדפסה ממתינה"],
    ["{}. The printer left out: {}", "{}. Der Drucker hat weggelassen: {}", "{}. L’imprimante a laissé de côté : {}", "{}. لم تطبّق الطابعة: {}", "{}. המדפסת השמיטה: {}"],
    ["the copies", "die Kopien", "les copies", "عدد النسخ", "מספר העותקים"],
    ["the sides", "die Seiten des Blatts", "le recto verso", "الطباعة على الوجهين", "הדפסה דו־צדדית"],
    ["the colour", "die Farbe", "la couleur", "اللون", "הצבע"],
    ["the paper", "das Papier", "le papier", "الورق", "הנייר"],
    ["the pages", "die Seitenauswahl", "le choix des pages", "تحديد الصفحات", "בחירת העמודים"],
    ["something else", "etwas anderes", "autre chose", "شيء آخر", "משהו אחר"],
    ["canceled", "abgebrochen", "annulé", "أُلغي", "בוטל"],
    ["the print service stopped", "der Druckdienst wurde beendet", "le service d’impression s’est arrêté", "توقفت خدمة الطباعة", "שירות ההדפסה נעצר"],
    ["the printer is out of paper", "der Drucker hat kein Papier", "l’imprimante n’a plus de papier", "نفد الورق من الطابعة", "נגמר הנייר במדפסת"],
    ["the printer reports an error", "der Drucker meldet einen Fehler", "l’imprimante signale une erreur", "تبلغ الطابعة عن خطأ", "המדפסת מדווחת על שגיאה"],
    ["the printer is not ready", "der Drucker ist nicht bereit", "l’imprimante n’est pas prête", "الطابعة غير جاهزة", "המדפסת אינה מוכנה"],
    ["the printer was unplugged or switched off", "der Drucker wurde getrennt oder ausgeschaltet", "l’imprimante a été débranchée ou éteinte", "فُصلت الطابعة أو أُطفئت", "המדפסת נותקה או כובתה"],
    ["it is not plugged in, or switched off", "er ist nicht angeschlossen oder ausgeschaltet", "elle n’est pas branchée, ou elle est éteinte", "الطابعة غير موصولة أو مطفأة", "היא אינה מחוברת, או שהיא כבויה"],
    ["the printer broke off", "der Drucker hat abgebrochen", "l’imprimante a interrompu l’impression", "قطعت الطابعة العملية", "המדפסת הפסיקה באמצע"],
    ["the printer is busy", "der Drucker ist beschäftigt", "l’imprimante est occupée", "الطابعة مشغولة", "המדפסת עסוקה"],
    ["the printer is not accepting jobs", "der Drucker nimmt keine Aufträge an", "l’imprimante n’accepte pas de travaux", "لا تقبل الطابعة مهام", "המדפסת אינה מקבלת עבודות"],
    ["the printer service is unavailable", "der Drucker ist nicht erreichbar", "l’imprimante n’est pas disponible", "الطابعة غير متاحة", "המדפסת אינה זמינה"],
    ["the printer does not take that document format", "der Drucker nimmt dieses Dokumentformat nicht an", "l’imprimante n’accepte pas ce format de document", "لا تقبل الطابعة صيغة هذا المستند", "המדפסת אינה מקבלת את סוג המסמך הזה"],
    ["the printer does not read that ({}), only {}", "der Drucker liest das nicht ({}), nur {}", "l’imprimante ne lit pas cela ({}), seulement {}", "لا تقرأ الطابعة هذا ({})، بل {} فقط", "המדפסת אינה קוראת את זה ({}), אלא רק {}"],
    ["the printer does not say what it reads", "der Drucker sagt nicht, was er lesen kann", "l’imprimante n’indique pas ce qu’elle sait lire", "لا تذكر الطابعة ما تستطيع قراءته", "המדפסת אינה מציינת מה היא יודעת לקרוא"],
    ["no answer within {} s", "keine Antwort innerhalb von {} s", "pas de réponse en {} s", "لا رد خلال {} ث", "אין תשובה בתוך {} שניות"],
    ["no machine on the network answers to {}", "kein Gerät im Netzwerk antwortet auf den Namen {}", "aucun appareil du réseau ne répond au nom {}", "لا يرد أي جهاز على الشبكة باسم {}", "אף מכשיר ברשת אינו עונה לשם {}"],
    ["no certificate is trusted for this printer", "für diesen Drucker ist kein Zertifikat bestätigt", "aucun certificat n’est approuvé pour cette imprimante", "لا توجد شهادة موثوقة لهذه الطابعة", "אין אישור מהימן למדפסת הזאת"],
    ["{} (after {} tries)", "{} (nach {} Versuchen)", "{} (après {} essais)", "{} (بعد {} محاولات)", "{} (אחרי {} ניסיונות)"],
    ["it is locked with a password", "es ist mit einem Passwort geschützt", "il est protégé par un mot de passe", "المستند محمي بكلمة مرور", "הוא נעול בסיסמה"],
    ["it is not a PDF document, or it is damaged", "es ist kein PDF-Dokument, oder es ist beschädigt", "ce n’est pas un document PDF, ou il est endommagé", "ليس مستند PDF، أو أنه تالف", "זה אינו מסמך PDF, או שהוא פגום"],
    // Updates.
    ["Updates are ready", "Updates sind bereit", "Des mises à jour sont prêtes", "التحديثات جاهزة", "עדכונים מוכנים"],
    ["{}. Software installs them.", "{}. Sie lassen sich in Software installieren.", "{}. Installez-les dans Logiciels.", "{}. يمكن تثبيتها من تطبيق البرامج.", "{}. אפשר להתקין אותם ביישום התוכנות."],
    ["Installed", "Installiert", "Installé", "تم التثبيت", "הותקן"],
    ["Updated", "Aktualisiert", "Mis à jour", "تم التحديث", "עודכן"],
    ["{} not installed", "{} nicht installiert", "{} non installé", "لم يتم تثبيت {}", "{} לא הותקן"],
    ["{} starts at the next restart, on trial first: if it does not run well, the computer goes back to {}", "{} startet beim nächsten Neustart, zuerst auf Probe: Läuft es nicht gut, kehrt der Computer zu {} zurück", "{} démarrera au prochain redémarrage, d’abord à l’essai : si tout ne va pas bien, l’ordinateur reviendra à {}", "يبدأ {} عند إعادة التشغيل التالية، على سبيل التجربة أولًا: إن لم يعمل جيدًا عاد الحاسوب إلى {}", "{} יופעל בהפעלה מחדש הבאה, תחילה לניסיון: אם לא יפעל כראוי, המחשב יחזור אל {}"],
    ["{} runs for the first time", "{} läuft zum ersten Mal", "{} fonctionne pour la première fois", "يعمل {} للمرة الأولى", "{} פועל בפעם הראשונה"],
    ["If it runs well, it is kept. Otherwise the computer goes back to the version before.", "Läuft es gut, bleibt es. Sonst kehrt der Computer zur vorigen Version zurück.", "S’il fonctionne bien, il est conservé. Sinon, l’ordinateur revient à la version précédente.", "إن عمل جيدًا بقي، وإلا عاد الحاسوب إلى الإصدار السابق.", "אם יפעל כראוי, הוא יישאר. אחרת המחשב יחזור לגרסה הקודמת."],
    ["{} was not renewed", "{} wurde nicht erneuert", "{} n’a pas été renouvelé", "لم يتم تجديد {}", "{} לא חודש"],
    ["Version {} did not run well, so {} was kept.", "Version {} lief nicht gut, deshalb blieb es bei {}.", "La version {} ne fonctionnait pas bien : {} a été conservée.", "لم يعمل الإصدار {} جيدًا، فبقي {}.", "הגרסה {} לא פעלה כראוי, ולכן {} נשארה."],
    // Programs and pictures.
    ["Untrusted program blocked", "Nicht vertrauenswürdiges Programm blockiert", "Programme non fiable bloqué", "تم حظر برنامج غير موثوق", "נחסמה תוכנית לא מהימנה"],
    ["{} is revoked", "{} wurde zurückgezogen", "{} a été révoqué", "أُلغيت الثقة في {}", "האישור של {} בוטל"],
    ["{} was altered after signing", "{} wurde nach dem Signieren verändert", "{} a été modifié après avoir été signé", "تغيّر {} بعد توقيعه", "{} שונה אחרי שנחתם"],
    ["{} is not signed by the AuroraOS build key", "{} ist nicht mit dem Schlüssel von AuroraOS signiert", "{} n’est pas signé avec la clé d’AuroraOS", "{} غير موقّع بمفتاح AuroraOS", "{} אינו חתום במפתח של AuroraOS"],
    ["{} did not start", "{} ist nicht gestartet", "{} n’a pas démarré", "لم يبدأ {}", "{} לא הופעל"],
    ["The wallpaper cannot be shown", "Das Hintergrundbild kann nicht gezeigt werden", "Le fond d’écran ne peut pas être affiché", "لا يمكن عرض الخلفية", "לא ניתן להציג את הטפט"],
];
/// A reason, and how often it was tried.
const TRIED: &str = "{} (after {} tries)";
/// What a printer went on without: a list of words that are known here.
const LEFT_OUT: &str = "{}. The printer left out: {}";
/// "report.pdf on Office": told by its parts, since a file's name may have such a word in it.
const ON: [&str; 5] = ["{} on {}", "{} auf {}", "{} sur {}", "{} على {}", "{} במדפסת {}"];

use crate::words::{column, fill};

/// What stands at the `{}` of `form` in `text`, if it has this form.
pub(crate) fn fits<'a>(form: &str, text: &'a str) -> Option<Vec<&'a str>> {
    let mut parts = form.split("{}");
    let mut left = text.strip_prefix(parts.next()?)?;
    let mut parts: Vec<&str> = parts.collect();
    let mut out = Vec::new();
    let Some(end) = parts.pop() else { return left.is_empty().then_some(out) };
    for p in parts { let (a, b) = left.split_once(p)?; out.push(a); left = b; }
    out.push(left.strip_suffix(end)?);
    out.iter().all(|p| !p.is_empty()).then_some(out)
}

fn whole(l: &crate::Locale, text: &str) -> Option<String> {
    let c = column(l);
    TEXTS.iter().find_map(|row| {
        let mut kept: Vec<Cow<str>> = fits(row[0], text)?.into_iter().map(Cow::Borrowed).collect();
        let known = match row[0] { TRIED => after_name(l, &kept[0]).map(|k| (0, k)), LEFT_OUT => words(c, &kept[1]).map(|k| (1, k)), _ => None };
        if let Some((i, k)) = known { kept[i] = Cow::Owned(k); }
        Some(fill(l, row[c], kept.iter().map(|k| &**k)))
    })
}

fn words(c: usize, text: &str) -> Option<String> {
    text.split(", ").map(|w| TEXTS.iter().find(|r| r[0] == w).map(|r| r[c])).collect::<Option<Vec<_>>>().map(|w| w.join(", "))
}

/// The whole text, or what follows a name in it ("report.pdf: the printer is out of paper") or a size ("64.0 MiB, 2 volumes: a, b").
fn after_name(l: &crate::Locale, text: &str) -> Option<String> {
    whole(l, text).or_else(|| text.match_indices([':', ',']).find_map(|(i, _)| {
        let t = whole(l, text[i + 1..].strip_prefix(' ')?)?;
        Some(fill(l, if text[i..].starts_with(':') { "{}: {}" } else { "{}, {}" }, [&text[..i], &t]))
    }))
}

/// `english` in the locale's language, as far as it is known here.
pub fn say(l: &crate::Locale, english: &str) -> String {
    let c = column(l);
    (if c == 0 { None } else { after_name(l, english) }).unwrap_or_else(|| String::from(english))
}

/// The text under `title` (in English): under "Printed" stands the name of a file, whatever it is called.
pub fn under(l: &crate::Locale, title: &str, english: &str) -> String {
    let c = column(l);
    if title != "Printed" { return say(l, english); }
    (if c != 0 && fits(LEFT_OUT, english).is_some() { whole(l, english) } else { None }).unwrap_or_else(|| String::from(english))
}

/// A document on its way to a printer.
pub fn on(l: &crate::Locale, name: &str, printer: &str) -> String {
    fill(l, ON[column(l)], [name, printer])
}

/// Every text in the locale's language (for a test that the fonts can draw them).
pub fn all(l: &crate::Locale) -> impl Iterator<Item = &'static str> + use<> { let c = column(l); TEXTS.iter().map(move |r| r[c]) }

#[cfg(test)]
mod tests {
    use super::*;
    fn l(tag: &str) -> crate::Locale { *crate::LOCALES.iter().find(|l| l.tag.starts_with(tag)).unwrap() }

    #[test]
    fn every_text_has_a_place_for_what_it_names() {
        for (i, row) in TEXTS.iter().enumerate() {
            let n = row[0].matches("{}").count();
            assert!(row.iter().all(|t| !t.is_empty() && t.matches("{}").count() == n), "{}", row[0]);
            // The first one that fits is this one: none before takes its text.
            let text = row[0].replace("{}", "x1");
            assert_eq!(TEXTS.iter().position(|r| fits(r[0], &text).is_some()), Some(i), "{text}");
            for (c, rtl) in [(3, true), (4, true), (1, false), (2, false)] { assert_eq!(row[c].chars().any(|c| ('\u{590}'..'\u{700}').contains(&c)), rtl, "{}", row[c]); }
        }
    }

    #[test]
    fn news_in_another_language() {
        let de = |t: &str| say(&l("de"), t);
        assert_eq!(de("Disk plugged in"), "Laufwerk angeschlossen");
        assert_eq!(de("Disk plugged in: 64.0 MiB, FAT12, can only be read"), "Laufwerk angeschlossen: 64.0 MiB, FAT12, nur lesbar");
        assert_eq!(de("64.0 MiB, 3 volumes: a, b and 1 more"), "64.0 MiB, 3 Volumes: a, b und 1 weitere");
        assert_eq!(de("64.0 MiB. In the Terminal, `volumes unlock usb0 <passphrase>` opens it"), "64.0 MiB. Im Terminal öffnet es `volumes unlock usb0 <passphrase>`");
        // The name of a file, which may have anything in it, and why.
        assert_eq!(de("a: b, c.txt: the printer is out of paper"), "a: b, c.txt: der Drucker hat kein Papier");
        assert_eq!(de("notes.txt: no answer within 60 s (after 4 tries)"), "notes.txt: keine Antwort innerhalb von 60 s (nach 4 Versuchen)");
        assert_eq!(de("notes.txt. The printer left out: the sides, the paper"), "notes.txt. Der Drucker hat weggelassen: die Seiten des Blatts, das Papier");
        assert_eq!((under(&l("de"), "Printed", "the paper"), under(&l("de"), "Not printed", "a.txt: the printer is busy")), ("the paper".into(), "a.txt: der Drucker ist beschäftigt".into()));
        assert_eq!((on(&l("fr"), "a on b.txt", "Office"), on(&l("en"), "a", "b")), ("a on b.txt sur Office".into(), "a on b".into()));
        // What is not known, and names, stay as they are.
        assert_eq!((de("report.pdf"), de("x: something unheard of"), de("")), ("report.pdf".into(), "x: something unheard of".into(), "".into()));
        assert_eq!(say(&l("en"), "Printed"), "Printed");
        assert_eq!((say(&l("fr"), "Calculator not installed"), say(&l("he"), "Printed"), say(&l("ar"), "Updated")), ("Calculator non installé".into(), "הודפס".into(), "تم التحديث".into()));
    }
}
