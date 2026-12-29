use super::*;
use alloc::vec::Vec;
use crate::layout::{self, compose, lookup, usage_to_set1, Chosen, Composer, Layout, Out};

fn l(tag: &str) -> Locale { find(tag).unwrap() }

#[test] fn numbers_are_grouped_per_locale() {
    assert_eq!(l("en-US").int(1234567), "1,234,567");
    assert_eq!(l("de-DE").int(1234567), "1.234.567");
    assert_eq!(l("fr-FR").int(1234567), "1\u{202F}234\u{202F}567");
    assert_eq!(l("en-US").int(-1000), "-1,000");
    assert_eq!(l("en-US").int(999), "999");
    assert_eq!(l("de-DE").fixed(123456, 2), "1.234,56");
    assert_eq!(l("en-GB").fixed(-5, 2), "-0.05");
    assert_eq!(l("ar-EG").int(1234), "١٬٢٣٤");
}

#[test] fn fixed_precision_keeps_scale_and_output_width_in_sync() {
    let en = l("en-US");
    assert_eq!(en.fixed(12_345_678_901, 10), "1.2345678901");
    assert_eq!(en.fixed(i64::MIN, 18), "-9.223372036854775808");
    assert_eq!(en.fixed(i64::MIN, 19), "-0.9223372036854775808");
    assert_eq!(en.fixed(1, u32::MAX), "0.0000000000000000001");
    assert_eq!(en.fixed(i64::MIN, 0), "-9,223,372,036,854,775,808");
    assert_eq!(l("ar-EG").fixed(-1, 10), "-٠٫٠٠٠٠٠٠٠٠٠١");
}

#[test] fn dates_and_times_follow_the_locale() {
    assert_eq!(l("en-US").date(2026, 12, 3), "12/03/2026");
    assert_eq!(l("en-GB").date(2026, 12, 3), "03/12/2026");
    assert_eq!(l("de-DE").date(2026, 12, 3), "03.12.2026");
    assert_eq!(l("en-US").time(0, 5), "12:05 AM");
    assert_eq!(l("en-US").time(13, 30), "1:30 PM");
    assert_eq!(l("de-DE").time(13, 30), "13:30");
    assert_eq!(l("ar-EG").time(13, 30), "١:٣٠ م");
    assert_eq!(l("en-US").bar_clock(0, 21, 12, 9, 5), "Mon Dec 21  9:05 AM");
    assert_eq!(l("de-DE").bar_clock(0, 21, 12, 9, 5), "Mo. 21. Dez.  09:05");
}

#[test] fn tags_are_found_loosely() {
    assert_eq!(find("DE").unwrap().tag, "de-DE");
    assert_eq!(find("he-il").unwrap().tag, "he-IL");
    assert!(find("xx").is_none());
    assert!(find("ar").unwrap().rtl && !find("fr").unwrap().rtl);
}

#[test] fn plural_rules() {
    assert_eq!(plural(&l("en-US"), 1), Plural::One);
    assert_eq!(plural(&l("en-US"), 0), Plural::Other);
    assert_eq!(plural(&l("fr-FR"), 0), Plural::One);
    assert_eq!(plural(&l("ar-EG"), 2), Plural::Two);
    assert_eq!(plural(&l("ar-EG"), 105), Plural::Few);
    assert_eq!(plural(&l("ar-EG"), 111), Plural::Many);
    assert_eq!(plural(&l("ar-EG"), 100), Plural::Other);
    assert_eq!(msg_count(&l("en-US"), Counted::Items, 1), "1 item");
    assert_eq!(msg_count(&l("en-US"), Counted::Windows, 3), "3 windows");
    assert_eq!(msg_count(&l("fr-FR"), Counted::Items, 0), "0 élément");
    assert_eq!(msg_count(&l("ar-EG"), Counted::Items, 2), "عنصران");
    assert_eq!(msg_count(&l("ar-EG"), Counted::Items, 5), "٥ عناصر");
    assert_eq!(msg_count(&l("he-IL"), Counted::Windows, 2), "שני חלונות");
    assert_eq!(position(&l("de-DE"), 2, 6), "2 von 6");
}

#[test] fn every_catalog_is_complete() {
    assert!(catalog::missing().is_empty());
    assert_eq!(msg(&l("de-DE"), Msg::Settings), "Einstellungen");
    assert_eq!(msg(&l("ar-EG"), Msg::Files), "الملفات");
    assert_eq!(catalog::app(&l("fr-FR"), "Task Manager"), Some("Gestionnaire des tâches"));
    assert_eq!(catalog::app(&l("fr-FR"), "Unknown"), None);
}

#[test] fn layouts_map_positions() {
    let key = |l, code, shift, altgr| lookup(l, code, shift, altgr, false);
    // The key right of T: y on US, z on German.
    assert_eq!(key(Layout::Us, 0x15, false, false), Some('y'));
    assert_eq!(key(Layout::De, 0x15, false, false), Some('z'));
    assert_eq!(key(Layout::Fr, 0x10, false, false), Some('a'));
    assert_eq!(key(Layout::Fr, 0x02, false, false), Some('&'));
    assert_eq!(key(Layout::Fr, 0x02, true, false), Some('1'));
    assert_eq!(key(Layout::De, 0x10, false, true), Some('@'));
    assert_eq!(key(Layout::Gb, 0x04, true, false), Some('£'));
    assert_eq!(key(Layout::Dvorak, 0x10, false, false), Some('\''));
    assert_eq!(key(Layout::Dvorak, 0x1F, true, false), Some('O'));
    assert_eq!(key(Layout::Us, 0x10, false, true), None);
    assert_eq!((key(Layout::Es, 0x27, false, false), key(Layout::Pl, 0x1E, false, true), key(Layout::Pl, 0x1E, true, true)), (Some('ñ'), Some('ą'), Some('Ą')));
    assert_eq!((key(Layout::Br, 0x73, false, false), key(Layout::Us, 0x73, false, false), usage_to_set1(0x87)), (Some('/'), None, 0x73));
    assert_eq!((key(Layout::Ru, 0x10, false, false), key(Layout::Ar, 0x10, false, false), key(Layout::He, 0x12, false, false)), (Some('й'), Some('ض'), Some('ק')));
    for lay in Layout::all() {
        assert_eq!((Layout::from_name(lay.name()), Layout::from_id(lay.id())), (Some(lay), lay));
        assert!(!lay.label().is_empty() && !lay.english().is_empty());
        // Every letter of a layout is there, small and as a capital, and every digit.
        let all: Vec<char> = (1..0x74).flat_map(|c| [false, true].map(|s| key(lay, c, s, false))).flatten().collect();
        assert!(('0'..='9').all(|c| all.contains(&c)), "{lay:?}");
        assert_eq!(('a'..='z').all(|c| all.contains(&c) && all.contains(&c.to_ascii_uppercase())), lay.latin(), "{lay:?}");
    }
    assert_eq!(Layout::all().count(), layout::LAYOUTS);
}

#[test] fn caps_lock_is_for_letters() {
    let caps = |l, code, shift| lookup(l, code, shift, false, true);
    assert_eq!((caps(Layout::Us, 0x10, false), caps(Layout::Us, 0x10, true), caps(Layout::Us, 0x02, false), caps(Layout::Us, 0x02, true)), (Some('Q'), Some('q'), Some('1'), Some('!')));
    // é and ß are letters also where Shift gives something else.
    assert_eq!((caps(Layout::Fr, 0x03, false), caps(Layout::Fr, 0x03, true), caps(Layout::De, 0x0C, false), caps(Layout::Ch, 0x27, false), caps(Layout::Ch, 0x27, true)), (Some('É'), Some('2'), Some('ß'), Some('Ö'), Some('É')));
    assert_eq!((caps(Layout::Tr, 0x28, false), caps(Layout::Tr, 0x17, false), caps(Layout::Tr, 0x28, true)), (Some('İ'), Some('I'), Some('i')));
    assert_eq!((caps(Layout::Ru, 0x10, false), caps(Layout::He, 0x12, false)), (Some('Й'), Some('ק')));
    assert_eq!((lookup(Layout::Pl, 0x1E, false, true, true), lookup(Layout::Pl, 0x1E, true, true, true), lookup(Layout::De, 0x32, true, true, false)), (Some('Ą'), Some('ą'), Some('µ')));
}

#[test] fn dead_keys_compose() {
    let mut c = Composer::default();
    let dead = |l, code, shift| lookup(l, code, shift, false, false).unwrap();
    let (acute, circumflex) = (dead(Layout::De, 0x0D, false), dead(Layout::De, 0x29, false));
    assert_eq!(c.feed(acute), Out::None);
    assert_eq!(c.feed('e'), Out::One('é'));
    assert_eq!((c.feed(circumflex), c.feed(' ')), (Out::None, Out::One('^')));
    assert_eq!((c.feed(circumflex), c.feed('x')), (Out::None, Out::Two('^', 'x')));
    assert_eq!((c.feed(circumflex), c.feed(circumflex)), (Out::None, Out::One('^')));
    // Another dead key: the first is typed as it is, and the second waits.
    assert_eq!((c.feed(acute), c.feed(circumflex), c.feed('o')), (Out::None, Out::One('´'), Out::One('ô')));
    assert_eq!((c.feed(dead(Layout::Fr, 0x1A, true)), c.feed('u')), (Out::None, Out::One('ü')));
    assert_eq!((c.feed(dead(Layout::Gr, 0x27, false)), c.feed('α')), (Out::None, Out::One('ά')));
    assert_eq!((c.feed(dead(Layout::Cz, 0x0D, true)), c.feed('r')), (Out::None, Out::One('ř')));
    // On US the same character is an ordinary one.
    assert_eq!(c.feed(dead(Layout::Us, 0x07, true)), Out::One('^'));
    assert_eq!((c.feed('\u{303}'), c.feed('n')), (Out::None, Out::One('ñ')));
    // Lam and alef have a key together, and are two letters.
    assert_eq!(c.feed(dead(Layout::Ar, 0x30, false)), Out::Two('ل', 'ا'));
    // Every mark in the tables has a sign of its own, and makes something.
    for l in Layout::all() {
        for m in (1..0x74).flat_map(|c| [(false, false), (true, false), (false, true)].map(|(s, a)| lookup(l, c, s, a, false))).flatten().filter(|c| layout::is_dead(*c)) {
            assert!(('a'..='z').any(|b| compose(m, b).is_some()), "{l:?} {m:?}");
            let mut c = Composer::default();
            c.feed(m);
            assert!(matches!(c.feed(' '), Out::One(x) if x != m), "{l:?} {m:?}");
        }
    }
}

#[test] fn layouts_are_chosen() {
    let c = |t: &str| Chosen::parse(t);
    assert_eq!((c("de").unwrap().text(), c("he").unwrap().text(), c("us, he").unwrap().text(), c("he us").unwrap().now()), ("de".into(), "he,us".into(), "us,he".into(), Layout::He));
    // One that is not known, one twice, none, too many, and four without the letters a to z.
    for t in ["", ",", "xx", "us,us", "us,de,fr,es,it", "ru,ua,gr,he"] { assert_eq!(c(t), None, "{t}"); }
    let mut k = c("he,us,de").unwrap();
    k.turn(); assert_eq!(k.text(), "us,de,he");
    k.turn(); k.turn(); assert_eq!(k.text(), "he,us,de");
    let k = k.with(Layout::Fr, true).unwrap();
    assert_eq!((k.text().as_str(), k.with(Layout::Es, true), k.with(Layout::He, false).unwrap().text().as_str()), ("he,us,de,fr", None, "us,de,fr"));
    let two = c("he,us").unwrap();
    assert_eq!((two.with(Layout::Us, false), two.with(Layout::He, false).unwrap().text().as_str(), two.with(Layout::He, true).unwrap().text().as_str()), (None, "us", "us,he"));
    let mut one = Chosen::new();
    one.turn(); assert_eq!(one, Chosen::default());
}

#[test] fn usb_usages_match_ps2_positions() {
    assert_eq!(usage_to_set1(0x04), 0x1E); // a
    assert_eq!(usage_to_set1(0x1C), 0x15); // y
    assert_eq!(usage_to_set1(0x1E), 0x02); // 1
    assert_eq!(usage_to_set1(0x27), 0x0B); // 0
    assert_eq!(usage_to_set1(0x64), 0x56); // ISO extra key
    assert_eq!(usage_to_set1(0xE0), 0);
}
