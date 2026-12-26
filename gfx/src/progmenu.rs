//! A program's menus for the bar at the top of the screen (`SURF_MENUS`, ABI 1.35; the format is in `abi/syscall.rs`):
//! read here for the desktop, and written here for the SDK.
use crate::sysabi::{SURF_MENUS_ITEMS, SURF_MENUS_MAX, SURF_MENUS_N, SURF_MENU_NAME, SURF_MENU_ON, SURF_MENU_PART, SURF_MENU_TICK};
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgItem {
    pub name: String,
    /// The keys that do the same. The program sees to them itself.
    pub keys: String,
    /// It can be chosen, it has a tick, it begins a new part of the menu.
    pub on: bool,
    pub tick: bool,
    pub part: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgMenu { pub title: String, pub items: Vec<ProgItem> }

/// Fit to show: something, no longer than a menu shows, and nothing that would break the lines.
fn word(t: &str, may_be_empty: bool) -> bool { (may_be_empty || !t.trim().is_empty()) && t.chars().count() <= SURF_MENU_NAME && !t.chars().any(char::is_control) }

fn fits(menus: &[ProgMenu]) -> bool {
    menus.len() <= SURF_MENUS_N && menus.iter().all(|m| word(&m.title, false) && !m.items.is_empty() && m.items.len() <= SURF_MENUS_ITEMS && m.items.iter().all(|i| word(&i.name, false) && word(&i.keys, true)))
}

/// `menus` as `SURF_MENUS` takes them. None: more than it takes.
pub fn encode(menus: &[ProgMenu]) -> Option<String> {
    if !fits(menus) { return None; }
    let mut out = String::new();
    for m in menus {
        out.push('='); out.push_str(&m.title); out.push('\n');
        for i in &m.items {
            let flags = if i.on { SURF_MENU_ON } else { 0 } | if i.tick { SURF_MENU_TICK } else { 0 } | if i.part { SURF_MENU_PART } else { 0 };
            out.push((b'0' + flags) as char); out.push('\t'); out.push_str(&i.name); out.push('\t'); out.push_str(&i.keys); out.push('\n');
        }
    }
    (out.len() <= SURF_MENUS_MAX).then_some(out)
}

/// The menus in `text`. None: that is no description of menus, or more than a window may have.
pub fn decode(text: &str) -> Option<Vec<ProgMenu>> {
    if text.len() > SURF_MENUS_MAX { return None; }
    let mut menus: Vec<ProgMenu> = Vec::new();
    for line in text.lines() {
        if let Some(title) = line.strip_prefix('=') {
            if menus.len() == SURF_MENUS_N { return None; }
            menus.push(ProgMenu { title: String::from(title), items: Vec::new() });
            continue;
        }
        let mut w = line.splitn(3, '\t');
        let (f, name, keys) = (w.next()?, w.next()?, w.next()?);
        let &[f @ b'0'..=b'7'] = f.as_bytes() else { return None };
        let (f, items) = (f - b'0', &mut menus.last_mut()?.items);
        if items.len() == SURF_MENUS_ITEMS { return None; }
        items.push(ProgItem { name: String::from(name), keys: String::from(keys), on: f & SURF_MENU_ON != 0, tick: f & SURF_MENU_TICK != 0, part: f & SURF_MENU_PART != 0 });
    }
    fits(&menus).then_some(menus)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{format, vec};

    fn item(name: &str) -> ProgItem { ProgItem { name: name.into(), keys: String::new(), on: true, tick: false, part: false } }

    #[test]
    fn menus_come_back_as_they_were_written() {
        let m = vec![
            ProgMenu { title: "File".into(), items: vec![ProgItem { keys: "Ctrl+N".into(), ..item("New") }, ProgItem { on: false, part: true, ..item("Save = as…") }] },
            ProgMenu { title: "=Édition".into(), items: vec![ProgItem { tick: true, ..item("0") }] }];
        let t = encode(&m).unwrap();
        assert_eq!(t, "=File\n1\tNew\tCtrl+N\n4\tSave = as…\t\n==Édition\n3\t0\t\n");
        assert_eq!(decode(&t), Some(m));
        assert_eq!(decode(""), Some(vec![]));
        assert_eq!(encode(&[]).as_deref(), Some(""));
    }

    #[test]
    fn what_is_no_menu_or_too_much_is_refused() {
        for t in ["File", "1\tNew\t", "=File", "=File\n", "=\n1\tNew\t", "=File\n1\t\t", "=File\n1\tNew", "=File\n8\tNew\t", "=File\n11\tNew\t", "=File\n\tNew\t", "=File\n1\tNew\ta\tb", "=File\n1\tN\u{7}w\t", "=File\r\n1\tN\t\r\n\n"] {
            assert_eq!(decode(t), None, "{t:?}");
        }
        let long = "x".repeat(SURF_MENU_NAME + 1);
        assert_eq!(decode(&format!("={long}\n1\tNew\t")), None);
        assert_eq!(encode(&[ProgMenu { title: "File".into(), items: vec![item(&long)] }]), None);
        assert_eq!(encode(&[ProgMenu { title: "File".into(), items: vec![item("a\nb")] }]), None);
        let many = |n: usize, k: usize| vec![ProgMenu { title: "M".into(), items: vec![item("i"); k] }; n];
        assert!(encode(&many(SURF_MENUS_N, SURF_MENUS_ITEMS)).is_some_and(|t| decode(&t).is_some()));
        assert_eq!(encode(&many(SURF_MENUS_N + 1, 1)), None);
        assert_eq!(encode(&many(1, SURF_MENUS_ITEMS + 1)), None);
        let line = "1\ti\t\n".repeat(SURF_MENUS_ITEMS + 1);
        assert_eq!(decode(&format!("=M\n{line}")), None);
        assert_eq!(decode(&"=M\n1\ti\t\n".repeat(SURF_MENUS_N + 1)), None);
    }
}
