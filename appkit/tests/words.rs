//! The apps that come with the system, in the languages the desktop has: every text they ask for with `tr`, `tf` or `menu` is in
//! their own table or in the SDK's, in every language and with the same places for names and numbers.
use appkit::words::COMMON;
use std::collections::BTreeMap;

const APPS: [&str; 9] = ["userland/sdk/src/bin/edit.rs", "userland/sdk/src/bin/pictures.rs", "userland/sdk/src/bin/pdfview.rs", "userland/sdk/template/app.rs",
    "apps/calculator/src/main.rs", "apps/archive/src/main.rs", "apps/clocks/src/main.rs", "apps/fractals/src/main.rs", "apps/models/src/main.rs"];
/// Texts that come from elsewhere and are translated by the app that shows them.
const FROM_ELSEWHERE: [(&str, &str, &str); 5] = [("userland/sdk/src/bin/edit.rs", "textedit/src/lib.rs", "impl Unfit"), ("userland/sdk/src/bin/pictures.rs", "pictures/src/lib.rs", "impl Why"),
    ("userland/sdk/src/bin/pdfview.rs", "userland/sdk/src/pdf.rs", "impl Why"), ("apps/calculator/src/main.rs", "apps/calculator/logic/src/expr.rs", "impl Why"), ("", "abi/syscall.rs", "pub const fn text(self) -> &'static str")];

fn source(path: &str) -> String { std::fs::read_to_string(format!("{}/../{path}", env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{path}: {e}")) }

/// The texts in quotes, as the program has them.
fn quoted(t: &str) -> Vec<String> {
    let (mut out, mut it) = (Vec::new(), t.chars().peekable());
    while let Some(c) = it.next() {
        if c == '/' && it.peek() == Some(&'/') { for c in it.by_ref() { if c == '\n' { break; } } continue; }
        if c == '\'' { // A character, or a lifetime.
            let rest: String = it.clone().take(3).collect();
            if rest.starts_with('\\') || rest.chars().nth(1) == Some('\'') { if it.next() == Some('\\') { it.next(); } for c in it.by_ref() { if c == '\'' { break; } } }
            continue;
        }
        if c != '"' { continue; }
        let mut s = String::new();
        while let Some(c) = it.next() {
            match c {
                '"' => break,
                '\\' => match it.next() {
                    Some('t') => s.push('\t'), Some('n') => s.push('\n'),
                    Some('u') => { let hex: String = it.by_ref().skip(1).take_while(|c| *c != '}').collect(); s.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap()); }
                    Some(c) => s.push(c), None => break,
                },
                c => s.push(c),
            }
        }
        out.push(s);
    }
    out
}

/// What stands between the bracket at `t`'s start and the one that closes it.
fn inside(t: &str) -> &str {
    let (mut deep, mut text, mut skip) = (0, false, false);
    for (i, c) in t.char_indices() {
        if skip { skip = false; continue; }
        match c {
            '\\' if text => skip = true,
            '"' => text = !text,
            '(' | '[' | '{' if !text => deep += 1,
            ')' | ']' | '}' if !text => { deep -= 1; if deep == 0 { return &t[..i]; } }
            _ => {}
        }
    }
    t
}

fn table(t: &str) -> BTreeMap<String, Vec<String>> {
    let Some(i) = t.find("static TEXTS: Words = Words {") else { return BTreeMap::new() };
    let t = &t[i..];
    let t = &t[..t.find("\n] };").expect("the end of the table")];
    assert!(t.contains(r#"languages: &["de", "fr", "ar", "he"]"#) || t.contains(r#"languages: &["de", "fr"]"#));
    let mut out = BTreeMap::new();
    for l in t.lines().filter(|l| l.trim_start().starts_with("&[\"")) { let q = quoted(l); assert!(out.insert(q[0].clone(), q[1..].to_vec()).is_none(), "twice: {}", q[0]); }
    out
}

#[test]
fn the_system_apps_are_whole_in_every_language() {
    let mut missing = Vec::new();
    for app in APPS {
        let t = source(app);
        let own = table(&t);
        for (text, row) in &own {
            assert!((2..=4).contains(&row.len()), "{app}: {text}");
            for w in row.iter().filter(|w| !w.is_empty()) { assert_eq!(w.matches("{}").count(), text.matches("{}").count(), "{app}: {text}: {w}"); }
            assert!(row.len() == 4 || text.starts_with("{} ") || app.contains("template"), "{app}: {text} is not in every language");
        }
        // What the desktop calls an app is what the app calls itself.
        for l in &gfx::intl::LOCALES {
            for name in ["Text Editor", "Pictures", "PDF Viewer", "Calculator", "Archive", "Clock", "Fractals", "Models"] {
                if let (Some(row), Some(k)) = (own.get(name), ["de", "fr", "ar", "he"].iter().position(|t| l.tag.starts_with(t))) { assert_eq!(gfx::intl::words::word(l, name), Some(row[k].as_str()), "{name} in {}", l.tag); }
            }
        }
        // The source without the table.
        let from = t.find("static TEXTS").unwrap_or(0);
        let code = &[&t[..from], &t[from + t[from..].find("\n] };").unwrap_or(0)..]].concat();
        let mut asked = Vec::new();
        for call in [".tr(", ".tf("] {
            for (i, _) in code.match_indices(call) {
                let args = inside(&code[i + call.len() - 1..]);
                // (Of a form, only the form itself: names are given as they are, and texts in it have a `tr` of their own.)
                let args = if call == ".tf(" { args.split(", &[").next().unwrap() } else { args };
                asked.extend(quoted(args));
            }
        }
        for (i, _) in code.match_indices("ui.menu(") { asked.extend(quoted(inside(&code[i + 7..])).into_iter().filter(|t| t != "-").map(|t| t.split('\t').next().unwrap().to_string())); }
        for (_, from, what) in FROM_ELSEWHERE.iter().filter(|f| f.0 == app || f.0.is_empty()) {
            let s = source(from);
            let from = &s[s.find(what).unwrap_or_else(|| panic!("{from}: {what}"))..];
            asked.extend(quoted(inside(&from[from.find('{').unwrap()..])));
        }
        assert!(app.contains("template") || asked.len() > 20, "{app}: {} texts", asked.len());
        for a in asked {
            let plain = a.replace("{}", "").chars().filter(|c| c.is_alphabetic()).count();
            // Names of kinds of files, and what only programs meet.
            let never = ["PNG", "JPEG", "BMP", "no such process", "interrupted by a signal", "bad address", "message too long", "no such handle"].contains(&a.as_str());
            if plain > 1 && !never && !own.contains_key(&a) && !COMMON.rows.iter().any(|r| r[0] == a) { missing.push(format!("{app}: {a}")); }
        }
        // And none is there for nothing.
        for text in own.keys().filter(|k| !k.is_empty()) {
            let used = quoted(code).iter().any(|q| q.split('\t').next() == Some(text)) || FROM_ELSEWHERE.iter().filter(|f| f.0 == app).any(|f| quoted(&source(f.1)).contains(text)) || text == "the same time";
            if !used { missing.push(format!("{app}: nobody asks for {text}")); }
        }
    }
    missing.sort(); missing.dedup();
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}
