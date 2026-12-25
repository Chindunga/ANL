//! What a person reads when the system had to stop: on the screen it leaves, and once it has started again.

pub struct Words {
    pub title: &'static str,
    /// It starts again by itself.
    pub again: &'static str,
    /// It stays as it is: this happened several times in a row.
    pub stays: &'static str,
    /// The notice after the restart; `{}` is the report's path.
    pub notice: &'static str,
    pub notice_text: &'static str,
}

const EN: Words = Words {
    title: "The computer had to stop",
    again: "Something went wrong inside the system, so it stopped to keep your files safe. Changes that were not saved are lost. The computer starts again by itself in a moment.",
    stays: "Something went wrong inside the system several times in a row, so it does not start again by itself. Hold the power button until the computer is off, then turn it on again.",
    notice: "The computer had to start again",
    notice_text: "The system stopped because of a problem. A report is in {}",
};
const DE: Words = Words {
    title: "Der Computer musste anhalten",
    again: "Im System ist etwas schiefgegangen. Es wurde angehalten, um Ihre Dateien zu schützen. Nicht gesicherte Änderungen sind verloren. Der Computer startet gleich von selbst neu.",
    stays: "Im System ist mehrmals hintereinander etwas schiefgegangen, daher startet es nicht mehr von selbst neu. Halten Sie die Ein-/Aus-Taste gedrückt, bis der Computer aus ist, und schalten Sie ihn dann wieder ein.",
    notice: "Der Computer musste neu starten",
    notice_text: "Das System wurde wegen eines Problems angehalten. Ein Bericht liegt in {}",
};
const FR: Words = Words {
    title: "L’ordinateur a dû s’arrêter",
    again: "Un problème est survenu dans le système, qui s’est arrêté pour protéger vos fichiers. Les modifications non enregistrées sont perdues. L’ordinateur va redémarrer de lui-même dans un instant.",
    stays: "Un problème est survenu plusieurs fois de suite dans le système, qui ne redémarre donc plus de lui-même. Maintenez le bouton d’alimentation enfoncé jusqu’à l’arrêt de l’ordinateur, puis rallumez-le.",
    notice: "L’ordinateur a dû redémarrer",
    notice_text: "Le système s’est arrêté à cause d’un problème. Un rapport se trouve dans {}",
};
const AR: Words = Words {
    title: "اضطر الحاسوب إلى التوقف",
    again: "حدث خطأ داخل النظام فتوقف لحماية ملفاتك. فُقدت التغييرات التي لم تُحفظ. سيعاد تشغيل الحاسوب تلقائيًا بعد لحظات.",
    stays: "حدث خطأ داخل النظام عدة مرات متتالية، لذلك لن يعاد تشغيله تلقائيًا. اضغط مطولًا على زر التشغيل حتى ينطفئ الحاسوب، ثم شغّله من جديد.",
    notice: "اضطر الحاسوب إلى إعادة التشغيل",
    notice_text: "توقف النظام بسبب مشكلة. يوجد تقرير في {}",
};
const HE: Words = Words {
    title: "המחשב נאלץ לעצור",
    again: "משהו השתבש במערכת, והיא נעצרה כדי להגן על הקבצים שלך. שינויים שלא נשמרו אבדו. המחשב יופעל מחדש מעצמו בעוד רגע.",
    stays: "משהו השתבש במערכת כמה פעמים ברציפות, ולכן היא לא תופעל מחדש מעצמה. יש ללחוץ לחיצה ממושכת על לחצן ההפעלה עד שהמחשב נכבה, ואז להפעיל אותו שוב.",
    notice: "המחשב נאלץ להפעיל מחדש",
    notice_text: "המערכת נעצרה בגלל בעיה. דוח נמצא ב־{}",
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
            assert_eq!(w.notice_text.matches("{}").count(), 1, "{}", w.title);
            for s in [w.title, w.again, w.stays, w.notice] { assert!(!s.is_empty() && !s.contains('{')); }
            assert!(all[..i].iter().all(|o| o.title != w.title));
        }
        for l in crate::LOCALES.iter() { assert_eq!(l.rtl, words(l).title.chars().any(|c| ('\u{590}'..'\u{700}').contains(&c)), "{}", l.tag); }
    }
}
