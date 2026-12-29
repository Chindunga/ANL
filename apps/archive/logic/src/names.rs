//! Names in archives, and where they may go.
use alloc::string::String;
use alloc::vec::Vec;

/// The longest name of one file or folder, in bytes, and the most folders in each other.
const LONGEST: usize = 200;
const DEEPEST: usize = 32;

/// Code page 437, 128 to 255: names without the UTF-8 mark are in it.
const OLD: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{A0}";

/// A name as it stands in an archive. Without the mark for UTF-8 it may still be that, as many programs write it.
pub(crate) fn read(raw: &[u8]) -> String {
    match core::str::from_utf8(raw) {
        Ok(t) => String::from(t),
        Err(_) => raw.iter().map(|&b| if b < 128 { b as char } else { OLD.chars().nth(b as usize - 128).unwrap_or('?') }).collect(),
    }
}

/// Where in the chosen folder a name leads: its parts with `/` between, or None if it may not be made. A path from the
/// root counts from the chosen folder, and one with `..` leads nowhere.
pub fn place(name: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for p in name.split(['/', '\\']) {
        if p.is_empty() || p == "." { continue; }
        // (A name of dots and blanks, or with a sign that isn't seen, would only deceive.)
        let bad = |c: char| c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}');
        if p.len() > LONGEST || p.contains(bad) || p.trim_matches(|c: char| c == '.' || c.is_whitespace()).is_empty() { return None; }
        // (Every kind of blank goes here, so none of them may have hidden a `..` above.)
        parts.push(p.trim());
    }
    (!parts.is_empty() && parts.len() <= DEEPEST).then(|| parts.join("/"))
}

/// The one folder that everything is in, if there is one: it need not be put into another.
pub fn common_top<'a>(places: impl Iterator<Item = (&'a str, bool)>) -> Option<&'a str> {
    let mut top = None;
    for (p, dir) in places {
        let first = p.split('/').next()?;
        if !dir && first.len() == p.len() || top.is_some_and(|t| t != first) { return None; }
        top = Some(first);
    }
    top
}

/// The last part of a path.
pub fn base(path: &str) -> &str { path.trim_end_matches('/').rsplit('/').next().unwrap_or(path) }

/// `name` in the folder `dir`.
pub fn joined(dir: &str, name: &str) -> String { alloc::format!("{}/{}", dir.trim_end_matches('/'), name) }

/// `Letters.txt`, or `Letters 2.txt`, `Letters 3.txt` and so on: the first that is not taken. A folder's name has no ending.
pub fn new_name(name: &str, folder: bool, mut taken: impl FnMut(&str) -> bool) -> Option<String> {
    if !taken(name) { return Some(String::from(name)); }
    let (stem, end) = match name.rfind('.') { Some(i) if i > 0 && !folder => name.split_at(i), _ => (name, "") };
    (2..1000).map(|n| alloc::format!("{} {}{}", stem, n, end)).find(|n| !taken(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_leads_out() {
        for bad in ["", "/", ".", "..", "../x", "a/../../x", "a/..", "a\\..\\..\\x", "...", "a/ /b", "\u{A0}../\u{A0}../x", "a/..\u{2003}/x", "\u{3000}./x", ".\u{A0}.", "a\0b", "a/b\nc", "gpj.\u{202E}exe", "\u{FEFF}a", &"x".repeat(201), &"a/".repeat(40)] {
            assert_eq!(place(bad), None, "{bad:?}");
        }
        for (name, at) in [("a", "a"), ("a/b.txt", "a/b.txt"), ("/etc/passwd", "etc/passwd"), ("./a//b/", "a/b"), ("dir\\sub\\f.txt", "dir/sub/f.txt"), ("C:\\x", "C:/x"), (".hidden", ".hidden"), ("a..b", "a..b"), (" x ", "x")] {
            assert_eq!(place(name).as_deref(), Some(at), "{name:?}");
        }
    }

    #[test]
    fn old_names() {
        assert_eq!(read(b"M\x81ller \xE1 \xFF"), "Müller ß \u{A0}");
        assert_eq!(read("Müller".as_bytes()), "Müller");
        assert_eq!(OLD.chars().count(), 128);
    }

    #[test]
    fn one_folder_for_all() {
        let top = |v: &[(&'static str, bool)]| common_top(v.to_vec().into_iter());
        assert_eq!(top(&[("a", true), ("a/x", false), ("a/b/y", false)]), Some("a"));
        assert_eq!(top(&[("a/x", false)]), Some("a"));
        assert_eq!(top(&[("a", false)]), None);
        assert_eq!(top(&[("a/x", false), ("b/x", false)]), None);
        assert_eq!(top(&[("a/x", false), ("a", false)]), None);
        assert_eq!(top(&[]), None);
    }

    #[test]
    fn names_that_are_free() {
        let have = ["a.txt", "a 2.txt", "b", ".x", "v1.2"];
        let new = |n: &str, dir| new_name(n, dir, |t| have.contains(&t)).unwrap();
        assert_eq!((new("a.txt", false), new("b", true), new("c", false), new(".x", false), new("v1.2", true)), ("a 3.txt".into(), "b 2".into(), "c".into(), ".x 2".into(), "v1.2 2".into()));
        assert_eq!(new_name("a", false, |_| true), None);
        assert_eq!((base("/a/b.zip"), base("/a/b/"), base("x"), joined("/", "a"), joined("/b", "a")), ("b.zip", "b", "x", "/a".into(), "/b/a".into()));
    }
}
