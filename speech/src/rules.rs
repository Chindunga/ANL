//! English text to phonemes: numbers to words, a short list of words the letter rules get wrong, and letter
//! rules for the rest. Words in other scripts are passed over (the caption still shows them).

use alloc::string::String;
use alloc::vec::Vec;

use crate::Ph;

/// Words the letter rules say wrongly, with their phonemes (ARPAbet-like, `AX` is the neutral vowel).
const WORDS: &[(&str, &str)] = &[
    ("a", "AX"), ("an", "AE N"), ("and", "AE N D"), ("are", "AA R"), ("as", "AE Z"), ("be", "B IY"),
    ("by", "B AY"), ("do", "D UW"), ("does", "D AH Z"), ("done", "D AH N"), ("for", "F AO R"),
    ("from", "F R AH M"), ("go", "G OW"), ("has", "HH AE Z"), ("have", "HH AE V"), ("he", "HH IY"),
    ("i", "AY"), ("is", "IH Z"), ("it", "IH T"), ("me", "M IY"), ("my", "M AY"), ("no", "N OW"),
    ("not", "N AA T"), ("of", "AH V"), ("off", "AO F"), ("on", "AA N"), ("one", "W AH N"), ("or", "AO R"),
    ("out", "AW T"), ("said", "S EH D"), ("she", "SH IY"), ("so", "S OW"), ("some", "S AH M"),
    ("the", "DH AX"), ("their", "DH EH R"), ("them", "DH EH M"), ("then", "DH EH N"), ("there", "DH EH R"),
    ("these", "DH IY Z"), ("they", "DH EY"), ("this", "DH IH S"), ("that", "DH AE T"), ("those", "DH OW Z"),
    ("to", "T UW"), ("two", "T UW"), ("was", "W AA Z"), ("we", "W IY"), ("were", "W ER"), ("what", "W AH T"),
    ("where", "W EH R"), ("who", "HH UW"), ("with", "W IH DH"), ("you", "Y UW"), ("your", "Y AO R"),
    ("all", "AO L"), ("any", "EH N IY"), ("many", "M EH N IY"), ("only", "OW N L IY"), ("open", "OW P AX N"),
    ("over", "OW V ER"), ("new", "N UW"), ("now", "N AW"), ("how", "HH AW"), ("show", "SH OW"),
    ("aurora", "AX R AO R AX"), ("button", "B AH T AX N"), ("menu", "M EH N Y UW"), ("window", "W IH N D OW"),
    ("welcome", "W EH L K AX M"), ("notification", "N OW T AX F AX K EY SH AX N"),
    ("notifications", "N OW T AX F AX K EY SH AX N Z"), ("terminal", "T ER M AX N AX L"),
    ("settings", "S EH T IH NG Z"), ("selected", "S AX L EH K T AX D"), ("checked", "CH EH K T"),
    ("unchecked", "AH N CH EH K T"), ("accessibility", "AE K S EH S AX B IH L AX T IY"),
    ("appearance", "AX P IH R AX N S"), ("password", "P AE S W ER D"), ("user", "Y UW Z ER"),
    ("screen", "S K R IY N"), ("reader", "R IY D ER"), ("player", "P L EY ER"), ("picture", "P IH K CH ER"),
    ("pictures", "P IH K CH ER Z"), ("music", "M Y UW Z IH K"), ("documents", "D AA K Y AX M AX N T S"),
    ("folder", "F OW L D ER"), ("desktop", "D EH S K T AA P"), ("software", "S AO F T W EH R"),
    ("update", "AH P D EY T"), ("updates", "AH P D EY T S"), ("network", "N EH T W ER K"),
    ("wifi", "W AY F AY"), ("sound", "S AW N D"), ("volume", "V AA L Y UW M"), ("display", "D IH S P L EY"),
    ("text", "T EH K S T"), ("size", "S AY Z"), ("contrast", "K AA N T R AE S T"), ("motion", "M OW SH AX N"),
    ("language", "L AE NG G W IH JH"), ("region", "R IY JH AX N"), ("system", "S IH S T AX M"),
    ("ok", "OW K EY"), ("cancel", "K AE N S AX L"), ("close", "K L OW Z"), ("quit", "K W IH T"),
    ("item", "AY T AX M"), ("items", "AY T AX M Z"), ("list", "L IH S T"), ("tab", "T AE B"),
    ("checkbox", "CH EH K B AA K S"), ("slider", "S L AY D ER"), ("percent", "P ER S EH N T"),
];

const ONES: [&str; 20] = ["Z IY R OW", "W AH N", "T UW", "TH R IY", "F AO R", "F AY V", "S IH K S", "S EH V AX N",
    "EY T", "N AY N", "T EH N", "IH L EH V AX N", "T W EH L V", "TH ER T IY N", "F AO R T IY N", "F IH F T IY N",
    "S IH K S T IY N", "S EH V AX N T IY N", "EY T IY N", "N AY N T IY N"];
const TENS: [&str; 10] = ["", "", "T W EH N T IY", "TH ER D IY", "F AO R T IY", "F IH F T IY", "S IH K S T IY",
    "S EH V AX N T IY", "EY T IY", "N AY N T IY"];

fn push_str(s: &str, out: &mut Vec<Ph>) {
    for p in s.split(' ') { if let Some(ph) = Ph::from_name(p) { out.push(ph); } }
}

/// A number: whole words up to 999, digit by digit beyond.
fn number(digits: &str, out: &mut Vec<Ph>) {
    let n: Option<u32> = if digits.len() <= 3 { digits.parse().ok() } else { None };
    match n {
        Some(n) if n < 20 => push_str(ONES[n as usize], out),
        Some(n) if n < 100 => {
            push_str(TENS[(n / 10) as usize], out);
            if n % 10 != 0 { push_str(ONES[(n % 10) as usize], out); }
        }
        Some(n) => {
            push_str(ONES[(n / 100) as usize], out);
            push_str("HH AH N D R AX D", out);
            if n % 100 != 0 { out.push(Ph::Pause(40)); number(&alloc::format!("{}", n % 100), out); }
        }
        None => for d in digits.bytes() { push_str(ONES[(d - b'0') as usize], out); out.push(Ph::Pause(60)); },
    }
}

fn vowel(c: u8) -> bool { matches!(c, b'a' | b'e' | b'i' | b'o' | b'u') }
fn voiced_end(p: Option<&Ph>) -> bool {
    match p {
        Some(Ph::P(i)) => crate::PHONES[*i as usize].voiced(),
        _ => false,
    }
}

/// One word of lower-case ASCII letters.
fn word(w: &str, out: &mut Vec<Ph>) {
    if let Some((_, p)) = WORDS.iter().find(|(k, _)| *k == w) { push_str(p, out); return; }
    // A plural or third-person "s": the stem by the rules (or the list), then S or Z.
    let b = w.as_bytes();
    if b.len() > 3 && b[b.len() - 1] == b's' && b[b.len() - 2] != b's' && b[b.len() - 2] != b'u' && b[b.len() - 2] != b'i' {
        let stem = &w[..w.len() - 1];
        let start = out.len();
        word(stem, out);
        let z = voiced_end(out[start..].last());
        out.push(Ph::P(crate::idx(if z { "Z" } else { "S" })));
        return;
    }
    letters(b, out);
}

/// The letter rules.
fn letters(b: &[u8], out: &mut Vec<Ph>) {
    let n = b.len();
    // A final silent e lengthens the vowel before the last consonant ("file", "note", "home").
    let mut long_at = usize::MAX;
    let silent_e = n >= 3 && b[n - 1] == b'e' && !vowel(b[n - 2]) && b[n - 2] != b'r' || (n >= 4 && &b[n - 2..] == b"re" && vowel(b[n - 3]));
    if silent_e {
        let k = n - 3;
        if vowel(b[k]) && (k == 0 || !vowel(b[k - 1])) { long_at = k; }
    }
    let at = |i: usize, s: &str| b.len() >= i + s.len() && &b[i..i + s.len()] == s.as_bytes();
    let next = |i: usize| b.get(i).copied().unwrap_or(0);
    let mut i = 0;
    let mut p = |s: &str| push_str(s, out);
    while i < n {
        let c = b[i];
        // Longest patterns first.
        let (len, ph): (usize, &str) = if at(i, "ation") { (5, "EY SH AX N") }
            else if at(i, "tion") { (4, "SH AX N") }
            else if at(i, "sion") { (4, "ZH AX N") }
            else if at(i, "ough") { (4, "AO") }
            else if at(i, "augh") { (4, "AO") }
            else if at(i, "igh") { (3, "AY") }
            else if at(i, "tch") { (3, "CH") }
            else if at(i, "dge") { (3, "JH") }
            else if at(i, "ind") && i + 3 == n { (3, "AY N D") }
            else if at(i, "ild") && i + 3 == n { (3, "AY L D") }
            else if at(i, "old") { (3, "OW L D") }
            else if at(i, "all") { (3, "AO L") }
            else if i == 0 && at(i, "kn") { (2, "N") }
            else if i == 0 && at(i, "wr") { (2, "R") }
            else if at(i, "th") { (2, "TH") }
            else if at(i, "sh") { (2, "SH") }
            else if at(i, "ch") { (2, "CH") }
            else if at(i, "ph") { (2, "F") }
            else if at(i, "wh") { (2, "W") }
            else if at(i, "ck") { (2, "K") }
            else if at(i, "ng") { (2, "NG") }
            else if at(i, "nk") { (2, "NG K") }
            else if at(i, "qu") { (2, "K W") }
            else if at(i, "gh") { (2, "") }
            else if at(i, "mb") && i + 2 == n { (2, "M") }
            else if at(i, "ee") { (2, "IY") }
            else if at(i, "ea") { (2, "IY") }
            else if at(i, "oo") { (2, "UW") }
            else if at(i, "ou") { (2, "AW") }
            else if at(i, "ow") { (2, "OW") }
            else if at(i, "oi") || at(i, "oy") { (2, "OY") }
            else if at(i, "ai") || at(i, "ay") { (2, "EY") }
            else if at(i, "au") || at(i, "aw") { (2, "AO") }
            else if at(i, "ei") || at(i, "ey") { (2, "EY") }
            else if at(i, "ie") { (2, if i + 2 == n { "AY" } else { "IY" }) }
            else if at(i, "ue") || at(i, "ew") { (2, "UW") }
            else if at(i, "oa") { (2, "OW") }
            else if at(i, "ar") { (2, "AA R") }
            else if at(i, "er") || at(i, "ir") || at(i, "ur") { (2, "ER") }
            else if at(i, "or") { (2, "AO R") }
            else if !vowel(c) && c != b'y' && next(i + 1) == c { (2, single(c, b, i + 1)) }
            else {
                let long = i == long_at;
                let s = match c {
                    b'a' => if long { "EY" } else { "AE" },
                    b'e' => if silent_e && i == n - 1 { "" } else if long || (i == n - 1 && n <= 3) { "IY" } else { "EH" },
                    b'i' => if long { "AY" } else { "IH" },
                    b'o' => if long || i == n - 1 { "OW" } else { "AA" },
                    b'u' => if long { "UW" } else { "AH" },
                    b'y' => if i == 0 { "Y" } else if i == n - 1 { if n <= 3 { "AY" } else { "IY" } } else { "IH" },
                    _ => single(c, b, i),
                };
                (1, s)
            };
        p(ph);
        i += len;
    }
}

/// A consonant on its own.
fn single(c: u8, b: &[u8], i: usize) -> &'static str {
    let next = b.get(i + 1).copied().unwrap_or(0);
    let soft = matches!(next, b'e' | b'i' | b'y');
    match c {
        b'b' => "B", b'c' => if soft { "S" } else { "K" }, b'd' => "D", b'f' => "F",
        b'g' => if soft && i > 0 { "JH" } else { "G" }, b'h' => "HH", b'j' => "JH", b'k' => "K", b'l' => "L",
        b'm' => "M", b'n' => "N", b'p' => "P", b'q' => "K", b'r' => "R",
        b's' => if i > 0 && i + 1 == b.len() && !matches!(b[i - 1], b'p' | b't' | b'k' | b'f' | b's') { "Z" }
                else if i > 0 && i + 1 < b.len() && vowel(b[i - 1]) && vowel(next) { "Z" } else { "S" },
        b't' => "T", b'v' => "V", b'w' => "W", b'x' => "K S", b'z' => "Z",
        _ => "",
    }
}

/// Text to phonemes: words, numbers, and pauses at punctuation.
pub fn to_phonemes(text: &str) -> Vec<Ph> {
    let mut out = Vec::new();
    let mut tok = String::new();
    let flush = |tok: &mut String, out: &mut Vec<Ph>| {
        if tok.is_empty() { return; }
        if tok.bytes().all(|c| c.is_ascii_digit()) { number(tok, out); }
        else if tok.bytes().all(|c| c.is_ascii_alphabetic()) {
            let lower = tok.to_ascii_lowercase();
            // Capitals in a short word are letters ("USB" says each one).
            if tok.len() <= 4 && tok.len() > 1 && tok.bytes().all(|c| c.is_ascii_uppercase()) && !WORDS.iter().any(|(k, _)| *k == lower) {
                for c in lower.bytes() { spell(c, out); }
            } else { word(&lower, out); }
        }
        out.push(Ph::Pause(30));
        tok.clear();
    };
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            // A change between letters and digits ends a word ("tab2" is "tab two").
            if tok.chars().last().is_some_and(|l| l.is_ascii_digit() != c.is_ascii_digit()) { flush(&mut tok, &mut out); }
            tok.push(c);
            continue;
        }
        flush(&mut tok, &mut out);
        match c {
            ',' | ';' | ':' => out.push(Ph::Pause(180)),
            '.' | '!' | '?' => out.push(Ph::Pause(320)),
            '%' => push_str("P ER S EH N T", &mut out),
            _ => {}
        }
    }
    flush(&mut tok, &mut out);
    // No leading or doubled pauses.
    let mut clean: Vec<Ph> = Vec::with_capacity(out.len());
    for p in out {
        match (clean.last_mut(), p) {
            (None, Ph::Pause(_)) => {}
            (Some(Ph::Pause(a)), Ph::Pause(b)) => *a = (*a).max(b),
            (_, p) => clean.push(p),
        }
    }
    while matches!(clean.last(), Some(Ph::Pause(_))) { clean.pop(); }
    clean
}

const LETTERS: [&str; 26] = ["EY", "B IY", "S IY", "D IY", "IY", "EH F", "JH IY", "EY CH", "AY", "JH EY", "K EY",
    "EH L", "EH M", "EH N", "OW", "P IY", "K Y UW", "AA R", "EH S", "T IY", "Y UW", "V IY", "D AH B AX L Y UW",
    "EH K S", "W AY", "Z IY"];
fn spell(c: u8, out: &mut Vec<Ph>) {
    if c.is_ascii_lowercase() { push_str(LETTERS[(c - b'a') as usize], out); out.push(Ph::Pause(20)); }
}
