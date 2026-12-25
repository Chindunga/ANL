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
