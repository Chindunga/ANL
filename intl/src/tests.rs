use super::*;
use crate::layout::{compose, lookup, usage_to_set1, Composer, Layout, Out};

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
    // The key right of T: y on US, z on German.
    assert_eq!(lookup(Layout::Us, 0x15, false, false), Some('y'));
    assert_eq!(lookup(Layout::De, 0x15, false, false), Some('z'));
    assert_eq!(lookup(Layout::Fr, 0x10, false, false), Some('a'));
    assert_eq!(lookup(Layout::Fr, 0x02, false, false), Some('&'));
    assert_eq!(lookup(Layout::Fr, 0x02, true, false), Some('1'));
    assert_eq!(lookup(Layout::De, 0x10, false, true), Some('@'));
    assert_eq!(lookup(Layout::Gb, 0x04, true, false), Some('£'));
    assert_eq!(lookup(Layout::Dvorak, 0x10, false, false), Some('\''));
    assert_eq!(lookup(Layout::Dvorak, 0x1F, true, false), Some('O'));
    assert_eq!(lookup(Layout::Us, 0x10, false, true), None);
    for (lay, name, _) in layout::LAYOUTS { assert_eq!(Layout::from_name(name), Some(lay)); assert_eq!(Layout::from_id(lay.id()), lay); }
}

#[test] fn dead_keys_compose() {
    let mut c = Composer::default();
    let acute = lookup(Layout::De, 0x0D, false, false).unwrap();
    assert_eq!(c.feed(Layout::De, acute), Out::None);
    assert_eq!(c.feed(Layout::De, 'e'), Out::One('é'));
    assert_eq!(c.feed(Layout::De, '^'), Out::None);
    assert_eq!(c.feed(Layout::De, ' '), Out::One('^'));
    assert_eq!(c.feed(Layout::De, '^'), Out::None);
    assert_eq!(c.feed(Layout::De, 'x'), Out::Two('^', 'x'));
    assert_eq!(c.feed(Layout::Fr, '\u{A8}'), Out::None);
    assert_eq!(c.feed(Layout::Fr, 'u'), Out::One('ü'));
    // On US the same characters are ordinary.
    assert_eq!(c.feed(Layout::Us, '^'), Out::One('^'));
    assert_eq!(compose('~', 'n'), Some('ñ'));
}

#[test] fn usb_usages_match_ps2_positions() {
    assert_eq!(usage_to_set1(0x04), 0x1E); // a
    assert_eq!(usage_to_set1(0x1C), 0x15); // y
    assert_eq!(usage_to_set1(0x1E), 0x02); // 1
    assert_eq!(usage_to_set1(0x27), 0x0B); // 0
    assert_eq!(usage_to_set1(0x64), 0x56); // ISO extra key
    assert_eq!(usage_to_set1(0xE0), 0);
}
