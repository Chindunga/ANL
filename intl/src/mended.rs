//! What the administrator reads after damage was found on the system disk: when the computer started, or when it read
//! all files through.

pub struct Words {
    /// It was repaired; `{}` is the report's path.
    pub repaired: &'static str,
    pub repaired_text: &'static str,
    /// Parts of the disk cannot be read any more.
    pub failing: &'static str,
    pub failing_text: &'static str,
    /// What is in some files is not what was written there; `{}` is the report's path.
    pub damaged: &'static str,
    pub damaged_text: &'static str,
}

const EN: Words = Words {
    repaired: "The system disk was repaired",
    repaired_text: "Files or folders on it were damaged. What was put right or lost is in {}",
    failing: "The system disk is failing",
    failing_text: "Parts of it cannot be read. Make a backup of your files soon, and have the disk replaced.",
    damaged: "Damaged files were found",
    damaged_text: "The system disk no longer has all that was written to some files. Which ones, and what can be done, is in {}",
};
const DE: Words = Words {
    repaired: "Das Systemvolume wurde repariert",
    repaired_text: "Dateien oder Ordner darauf waren beschädigt. Was wiederhergestellt wurde oder verloren ist, steht in {}",
    failing: "Das Systemvolume fällt aus",
    failing_text: "Teile davon sind nicht mehr lesbar. Sichern Sie Ihre Dateien bald und lassen Sie das Laufwerk ersetzen.",
    damaged: "Beschädigte Dateien gefunden",
    damaged_text: "Vom Inhalt einiger Dateien auf dem Systemvolume ist etwas verloren. Welche es sind und was sich tun lässt, steht in {}",
};
const FR: Words = Words {
    repaired: "Le disque système a été réparé",
    repaired_text: "Des fichiers ou des dossiers y étaient endommagés. Ce qui a été rétabli ou perdu est indiqué dans {}",
    failing: "Le disque système est défaillant",
    failing_text: "Certaines parties ne sont plus lisibles. Sauvegardez vos fichiers rapidement et faites remplacer le disque.",
    damaged: "Des fichiers endommagés ont été trouvés",
    damaged_text: "Le disque système ne contient plus tout ce qui a été écrit dans certains fichiers. Lesquels, et que faire, est indiqué dans {}",
};
const AR: Words = Words {
    repaired: "تم إصلاح قرص النظام",
    repaired_text: "كانت عليه ملفات أو مجلدات تالفة. ما أُصلح وما فُقد مذكور في {}",
    failing: "قرص النظام على وشك التعطل",
    failing_text: "تعذرت قراءة أجزاء منه. انسخ ملفاتك احتياطيًا في أقرب وقت واستبدل القرص.",
    damaged: "عُثر على ملفات تالفة",
    damaged_text: "لم يعد قرص النظام يحوي كل ما كُتب في بعض الملفات. أسماؤها وما يمكن فعله مذكورة في {}",
};
const HE: Words = Words {
    repaired: "כונן המערכת תוקן",
    repaired_text: "היו בו קבצים או תיקיות פגומים. מה שתוקן ומה שאבד מפורט ב־{}",
    failing: "כונן המערכת עומד להתקלקל",
    failing_text: "לא ניתן לקרוא חלקים ממנו. מומלץ לגבות את הקבצים בהקדם ולהחליף את הכונן.",
    damaged: "נמצאו קבצים פגומים",
    damaged_text: "כונן המערכת כבר אינו מכיל את כל מה שנכתב בכמה קבצים. אילו מהם ומה ניתן לעשות מפורט ב־{}",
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
            for t in [w.repaired_text, w.damaged_text] { assert_eq!(t.matches("{}").count(), 1, "{}", w.repaired); }
            for s in [w.repaired, w.failing, w.failing_text, w.damaged] { assert!(!s.is_empty() && !s.contains('{')); }
            assert!(all[..i].iter().all(|o| o.repaired != w.repaired && o.failing != w.failing && o.damaged != w.damaged));
        }
        for l in crate::LOCALES.iter() { assert_eq!(l.rtl, words(l).failing.chars().any(|c| ('\u{590}'..'\u{700}').contains(&c)), "{}", l.tag); }
    }
}
