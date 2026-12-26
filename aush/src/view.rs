//! What the file listing calls look like as data (ABI 1.12 `CALL_LIST`, `CALL_STAT`) and how the Aura Shell
//! turns that data into text.
//!
//! The kernel only encodes: a folder's entries, or one node's facts, as short tab-separated records. The
//! shell program in ring 3 decodes them and does all the layout (`look`, `info`, `tree`), so none of that text
//! formatting runs in the kernel. The same file is built into both, so the two ends cannot disagree.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const ACCENT: char = '\u{1}';
const DIM: char = '\u{2}';
const HEAD: char = '\u{5}';
const OK: char = '\u{4}';

/// One folder entry. `kind` is `d` (folder), `a` (app) or `f` (anything else).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry { pub kind: char, pub sphere: String, pub owner: String, pub size: u64, pub name: String }

/// One node's facts for `info`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub kind: String, pub sphere: String, pub owner: String, pub uid: u32,
    pub size: u64, pub blocks: u64, pub extents: u64, pub ino: u64,
    /// When it was last changed, in seconds since 1970, and as the machine's clocks showed it. 0 and empty: not known.
    pub mtime: u64, pub modified: String,
    /// Extra access: account name, and whether it may change the node as well as read it.
    pub allowed: Vec<(String, bool)>,
    pub tags: usize,
}

/// Tabs and line ends cannot appear in a record field; they become spaces.
fn clean(s: &str) -> String { s.chars().map(|c| if c == '\t' || c == '\n' || c == '\0' { ' ' } else { c }).collect() }

pub fn encode_entries(items: &[Entry]) -> Vec<u8> {
    let mut out = String::new();
    for e in items { out.push_str(&format!("{}\t{}\t{}\t{}\t{}\n", e.kind, clean(&e.sphere), clean(&e.owner), e.size, clean(&e.name))); }
    out.into_bytes()
}

/// Reads records back; malformed lines are skipped.
pub fn decode_entries(b: &[u8]) -> Vec<Entry> {
    let t = String::from_utf8_lossy(b);
    t.lines().filter_map(|l| {
        let mut f = l.splitn(5, '\t');
        let kind = f.next()?.chars().next()?;
        let (sphere, owner) = (String::from(f.next()?), String::from(f.next()?));
        let size = f.next()?.parse().ok()?;
        Some(Entry { kind, sphere, owner, size, name: String::from(f.next()?) })
    }).collect()
}

pub fn encode_facts(f: &Facts) -> Vec<u8> {
    let mut o = format!("kind\t{}\nsphere\t{}\nowner\t{}\nuid\t{}\nsize\t{}\nblocks\t{}\nextents\t{}\ninode\t{}\nmodified\t{}\nwhen\t{}\ntags\t{}\n",
        clean(&f.kind), clean(&f.sphere), clean(&f.owner), f.uid, f.size, f.blocks, f.extents, f.ino, f.mtime, clean(&f.modified), f.tags);
    for (who, w) in &f.allowed { o.push_str(&format!("allowed\t{}\t{}\n", clean(who), if *w { "rw" } else { "r" })); }
    o.into_bytes()
}

pub fn decode_facts(b: &[u8]) -> Facts {
    let mut f = Facts::default();
    let t = String::from_utf8_lossy(b);
    for l in t.lines() {
        let Some((k, v)) = l.split_once('\t') else { continue };
        let n = || v.parse::<u64>().unwrap_or(0);
        match k {
            "kind" => f.kind = String::from(v),
            "sphere" => f.sphere = String::from(v),
            "owner" => f.owner = String::from(v),
            "uid" => f.uid = n() as u32,
            "size" => f.size = n(),
            "blocks" => f.blocks = n(),
            "extents" => f.extents = n(),
            "inode" => f.ino = n(),
            "modified" => f.mtime = n(),
            "when" => f.modified = String::from(v),
            "tags" => f.tags = n() as usize,
            "allowed" => { let (who, r) = v.split_once('\t').unwrap_or((v, "r")); f.allowed.push((String::from(who), r == "rw")); }
            _ => {}
        }
    }
    f
}

/// Bytes as the shell shows them (whole numbers only, so ring-3 programs need no floating point).
/// How much of a file `read` shows in the Terminal, in bytes of text and in lines.
pub const SHOW_BYTES: usize = 1 << 20;
pub const SHOW_LINES: usize = 50_000;

/// A file that is shown as text. It comes in parts of any length; what goes out is whole letters and lines, up to a limit,
/// and at the end a line that says what was left out. What is no letter becomes the sign for that.
pub struct Shown {
    /// Still to be shown at most.
    bytes: usize, lines: usize,
    most_lines: usize,
    /// How much of the file has been shown.
    taken: u64,
    /// What cannot be told yet: the beginning of a letter, or of a line end.
    rest: Vec<u8>,
    /// Within a line.
    inside: bool,
}
impl Shown {
    pub fn new(bytes: usize, lines: usize) -> Shown { Shown { bytes, lines, most_lines: lines, taken: 0, rest: Vec::new(), inside: false } }
    /// Shows `t`, which is `of` bytes of the file. False: there is no room for all of it.
    fn show(&mut self, t: &str, of: usize, out: &mut String) -> bool {
        if self.lines == 0 || t.len() > self.bytes { return false; }
        out.push_str(t);
        self.bytes -= t.len();
        self.taken += of as u64;
        self.inside = !t.ends_with('\n');
        if !self.inside { self.lines -= 1; }
        true
    }
    /// The next part of the file. False: no more is shown.
    pub fn add(&mut self, part: &[u8], out: &mut String) -> bool {
        let mut all = core::mem::take(&mut self.rest);
        all.extend_from_slice(part);
        let mut b = &all[..];
        while !b.is_empty() {
            let (good, bad) = match core::str::from_utf8(b) { Ok(_) => (b.len(), Some(0)), Err(e) => (e.valid_up_to(), e.error_len()) };
            for l in core::str::from_utf8(&b[..good]).unwrap_or("").split_inclusive('\n') {
                let (body, end) = if let Some(x) = l.strip_suffix("\r\n") { (x, 2) } else if let Some(x) = l.strip_suffix('\n') { (x, 1) } else { (l, 0) };
                // (The other half of a line end comes with the next part.)
                let cr = end == 0 && good == b.len() && body.ends_with('\r');
                let mut body = if cr { &body[..body.len() - 1] } else { body };
                let fits = body.len() <= self.bytes;
                if !fits { body = &body[..body.floor_char_boundary(self.bytes)]; }
                if (!body.is_empty() && !self.show(body, body.len(), out)) || !fits || (end > 0 && !self.show("\n", end, out)) { return false; }
                if cr { self.rest.push(b'\r'); return true; }
            }
            b = &b[good..];
            match bad {
                Some(n) if n > 0 => { if !self.show("\u{FFFD}", n, out) { return false; } b = &b[n..]; }
                Some(_) => {}
                None => { self.rest.extend_from_slice(b); return true; }
            }
        }
        true
    }
    /// The file, of `size` bytes, ends here or is not read further.
    pub fn end(mut self, size: u64, out: &mut String) {
        let rest = core::mem::take(&mut self.rest);
        if self.taken + rest.len() as u64 == size && !rest.is_empty() { self.show(if rest == b"\r" { "\r" } else { "\u{FFFD}" }, rest.len(), out); }
        if self.inside { out.push('\n'); }
        if self.taken < size {
            let first = if self.lines == 0 { format!("{} lines", self.most_lines) } else { human(self.taken) };
            out.push_str(&format!("{DIM}... and more: only the first {first} are shown of {}\n", human(size)));
        }
    }
}

pub fn human(bytes: u64) -> String {
    if bytes < 1024 { return format!("{} B", bytes); }
    let units = ["KiB", "MiB", "GiB", "TiB"];
    let mut u = 0;
    let mut d: u64 = 1024;
    while u < units.len() - 1 && bytes / d >= 1024 { d *= 1024; u += 1; }
    format!("{}.{} {}", bytes / d, (bytes % d) as u128 * 10 / d as u128, units[u])
}

/// `look`: one line per entry.
pub fn look(items: &[Entry]) -> Vec<String> {
    if items.is_empty() { return alloc::vec![format!("{}  (empty)", DIM)]; }
    items.iter().map(|it| {
        let dir = it.kind == 'd';
        let size = if dir { String::from("-") } else { human(it.size) };
        let st = if dir { format!("{}", ACCENT) } else if it.kind == 'a' { format!("{}", OK) } else { String::new() };
        let nm = if dir { format!("{}/", it.name) } else { it.name.clone() };
        format!("{}{:<8} {:<6} {:>9}  {}", st, it.sphere, it.owner, size, nm)
    }).collect()
}

/// `info`: `shown` is the path as the shell prints it (`~` for home).
pub fn info(shown: &str, f: &Facts) -> Vec<String> {
    let mut out = alloc::vec![
        format!("{}{}", HEAD, shown),
        format!("  kind      {}", f.kind),
        format!("  sphere    {}", f.sphere),
        format!("  owner     {} (uid {})", f.owner, f.uid),
        format!("  size      {}  ({} blocks, {} extents)", human(f.size), f.blocks, f.extents),
        format!("  inode     {}", f.ino),
        format!("  modified  {}", if f.modified.is_empty() { "-" } else { &f.modified }),
    ];
    for (who, w) in &f.allowed { out.push(format!("  allowed   {} ({})", who, if *w { "read and change" } else { "read" })); }
    if f.tags > 0 { out.push(format!("  tags      {}", f.tags)); }
    out
}

/// Rows `tree` shows at most.
pub const TREE_ROWS: usize = 200;

/// `tree`: rows are depth (0 for the folder's own entries), name and whether it is a folder.
pub fn tree(shown: &str, rows: &[(usize, String, bool)]) -> Vec<String> {
    let mut out = alloc::vec![format!("{}{}", ACCENT, shown)];
    for (d, n, dir) in rows.iter().take(TREE_ROWS) {
        let pad: String = core::iter::repeat_n("  ", *d + 1).collect();
        out.push(format!("{}{}{}{}", if *dir { format!("{}", ACCENT) } else { String::new() }, pad, n, if *dir { "/" } else { "" }));
    }
    out
}

/// `syscalls [class]`: the kernel's system call table, which the ABI file carries; None for an unknown class.
pub fn syscalls(want: Option<&str>) -> Option<Vec<String>> {
    use crate::sysabi;
    let mut out = alloc::vec![
        format!("{}Kernel system calls  -  ABI 1.{}  (int 0x80, number in rax, arguments in rdi rsi rdx r10)", HEAD, sysabi::ABI_MINOR),
        format!("{}  No.   Name        Arguments              Class    Who     What", DIM),
    ];
    let mut n = 0;
    for c in sysabi::TABLE.iter().filter(|c| want.is_none_or(|w| c.class.label() == w)) {
        let who = match c.who { sysabi::Who::Any => "any", sysabi::Who::Driver => "driver", sysabi::Who::Kernel => "kernel" };
        out.push(format!("  {:#04x}  {:<11} {:<22} {:<8} {:<7} {}", c.nr, c.name, c.args, c.class.label(), who, c.about));
        n += 1;
    }
    if n == 0 { return None; }
    out.push(format!("{}  Calls added in ABI 1.1 return a negative errno on failure (up to -4095); older calls return -1.", DIM));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn shown(d: &[u8], parts: &mut dyn FnMut() -> usize, most: (usize, usize)) -> String {
        let (mut v, mut out, mut at) = (Shown::new(most.0, most.1), String::new(), 0);
        while at < d.len() {
            let n = parts().clamp(1, d.len() - at);
            at += n;
            if !v.add(&d[at - n..at], &mut out) { break; }
        }
        v.end(d.len() as u64, &mut out);
        out
    }

    #[test]
    fn a_file_is_shown_alike_however_it_comes() {
        let mut x = 0x2545_F491u32;
        let mut roll = move |n: usize| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x as usize % n };
        let bits: [&[u8]; 12] = [b"a", b"line", b"\n", b"\r\n", b"\r", "\u{e9}".as_bytes(), "\u{20ac}".as_bytes(), "\u{1F600}".as_bytes(), b"\xC3", b"\xE2\x82", b"\xFF", b"\xF0\x9F\x98"];
        for _ in 0..3000 {
            let mut d = Vec::new();
            for _ in 0..roll(40) { d.extend_from_slice(bits[roll(12)]); }
            // All of it: every letter, and at the end a line's end.
            let mut want = String::from_utf8_lossy(&d).replace("\r\n", "\n");
            if !want.is_empty() && !want.ends_with('\n') { want.push('\n'); }
            assert_eq!(shown(&d, &mut || roll(6) + 1, (1000, 1000)), want, "{d:?}");
            // Only the beginning.
            let most = (roll(30) + 1, roll(6) + 1);
            let whole = shown(&d, &mut || 1000, most);
            assert_eq!(shown(&d, &mut || roll(6) + 1, most), whole, "{d:?} {most:?}");
            if whole != want {
                let (first, note) = whole.split_once('\u{2}').unwrap();
                assert!(note.starts_with("... and more: only the first ") && first.len() <= most.0 + 1 && first.lines().count() <= most.1, "{whole:?} {most:?}");
                assert!(want.starts_with(first.strip_suffix('\n').unwrap_or(first)), "{whole:?} of {want:?}");
            }
        }
        assert_eq!(shown(b"", &mut || 1, (5, 5)), "");
        assert_eq!(shown(b"1\n2\n3\n", &mut || 2, (90, 2)), "1\n2\n\u{2}... and more: only the first 2 lines are shown of 6 B\n");
        assert_eq!(shown(b"1\n2\n", &mut || 2, (90, 2)), "1\n2\n");
        assert_eq!(shown("\u{e9}\u{e9}\u{e9}".as_bytes(), &mut || 1, (5, 9)), "\u{e9}\u{e9}\n\u{2}... and more: only the first 4 B are shown of 6 B\n");
    }

    #[test]
    fn records_survive_the_trip_and_odd_names_stay_on_one_line() {
        let e = vec![
            Entry { kind: 'd', sphere: "private".into(), owner: "alice".into(), size: 0, name: "Shared".into() },
            Entry { kind: 'f', sphere: "public".into(), owner: "bob".into(), size: 5000, name: "a\tb\nc.txt".into() },
        ];
        let back = decode_entries(&encode_entries(&e));
        assert_eq!(back.len(), 2);
        assert_eq!(back[0], e[0]);
        assert_eq!(back[1].name, "a b c.txt");
        let l = look(&back);
        assert!(l[0].ends_with("Shared/") && l[1].contains("4.8 KiB"), "{:?}", l);
        assert!(look(&[])[0].contains("(empty)"));
    }

    #[test]
    fn facts_and_sizes() {
        let f = Facts { kind: "folder".into(), sphere: "private".into(), owner: "alice".into(), uid: 1000, size: 3 << 20, blocks: 768, extents: 1, ino: 9, mtime: 77, modified: "1970-01-01 00:01".into(), allowed: vec![("bob".into(), true)], tags: 2 };
        let g = decode_facts(&encode_facts(&f));
        assert_eq!(f, g);
        let t = info("~/Shared", &g).join("\n");
        assert!(t.contains("allowed   bob (read and change)") && t.contains("3.0 MiB") && t.contains("tags      2") && t.contains("modified  1970-01-01 00:01"), "{}", t);
        assert_eq!(human(1023), "1023 B");
        assert_eq!(human(1536), "1.5 KiB");
        let t = tree("~", &[(0, "a".into(), true), (1, "b.txt".into(), false)]);
        assert_eq!(t[2], "    b.txt");
    }
}
