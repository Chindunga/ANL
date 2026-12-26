//! What the administrator reads after damage was found on the system disk when the computer started.

pub struct Words {
    /// It was repaired; `{}` is the report's path.
    pub repaired: &'static str,
    pub repaired_text: &'static str,
    /// Parts of the disk cannot be read any more.
    pub failing: &'static str,
    pub failing_text: &'static str,
}

const EN: Words = Words {
    repaired: "The system disk was repaired",
    repaired_text: "Files or folders on it were damaged. What was put right or lost is in {}",
    failing: "The system disk is failing",
    failing_text: "Parts of it cannot be read. Make a backup of your files soon, and have the disk replaced.",
};
const DE: Words = Words {
    repaired: "Das Systemvolume wurde repariert",
    repaired_text: "Dateien oder Ordner darauf waren beschädigt. Was wiederhergestellt wurde oder verloren ist, steht in {}",
    failing: "Das Systemvolume fällt aus",
    failing_text: "Teile davon sind nicht mehr lesbar. Sichern Sie Ihre Dateien bald und lassen Sie das Laufwerk ersetzen.",
};
const FR: Words = Words {
    repaired: "Le disque système a été réparé",
    repaired_text: "Des fichiers ou des dossiers y étaient endommagés. Ce qui a été rétabli ou perdu est indiqué dans {}",
    failing: "Le disque système est défaillant",
    failing_text: "Certaines parties ne sont plus lisibles. Sauvegardez vos fichiers rapidement et faites remplacer le disque.",
};
const AR: Words = Words {
    repaired: "تم إصلاح قرص النظام",
    repaired_text: "كانت عليه ملفات أو مجلدات تالفة. ما أُصلح وما فُقد مذكور في {}",
    failing: "قرص النظام على وشك التعطل",
    failing_text: "تعذرت قراءة أجزاء منه. انسخ ملفاتك احتياطيًا في أقرب وقت واستبدل القرص.",
};
const HE: Words = Words {
    repaired: "כונן המערכת תוקן",
    repaired_text: "היו בו קבצים או תיקיות פגומים. מה שתוקן ומה שאבד מפורט ב־{}",
    failing: "כונן המערכת עומד להתקלקל",
    failing_text: "לא ניתן לקרוא חלקים ממנו. מומלץ לגבות את הקבצים בהקדם ולהחליף את הכונן.",
};

pub fn words(l: &crate::Locale) -> &'static Words {
    match l.tag.split('-').next().unwrap_or("en") { "de" => &DE, "fr" => &FR, "ar" => &AR, "he" => &HE, _ => &EN }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_language_has_its_own_words_and_a_place_for_the_path() {
        let all = [&EN, &DE, &FR, &AR, &HE];
        for (i, w) in all.iter().enumerate() {
            assert_eq!(w.repaired_text.matches("{}").count(), 1, "{}", w.repaired);
            for s in [w.repaired, w.failing, w.failing_text] { assert!(!s.is_empty() && !s.contains('{')); }
            assert!(all[..i].iter().all(|o| o.repaired != w.repaired && o.failing != w.failing));
        }
        for l in crate::LOCALES.iter() { assert_eq!(l.rtl, words(l).failing.chars().any(|c| ('\u{590}'..'\u{700}').contains(&c)), "{}", l.tag); }
    }
}
