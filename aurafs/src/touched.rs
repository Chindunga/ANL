//! What was changed since when, for whoever does something with a file or a folder in parts and has to know between two
//! of them whether it is still what it was.
//!
//! A volume counts its changes. This remembers, for the newest of them, the paths they were about. A change that nothing is
//! known of, or that is too long ago, counts as one of everything.
use alloc::{collections::VecDeque, string::String};
use crate::normalize;

const SPANS: usize = 512;
const BYTES: usize = 64 * 1024;

/// The changes after number `from`, up to `to`, were about these and nothing else.
struct Span { from: u64, to: u64, paths: [Option<String>; 2] }
impl Span {
    fn len(&self) -> usize { self.paths.iter().flatten().map(String::len).sum() }
}

#[derive(Default)]
pub struct Touched { spans: VecDeque<Span>, bytes: usize, folded: bool }

/// Whether one of the two is in the other, or they are the same. `folded`: capital and small letters are one, and a name with
/// a `~` may be the short form of any.
pub fn overlaps(a: &str, b: &str, folded: bool) -> bool {
    let (mut a, mut b) = (a.split('/').filter(|p| !p.is_empty()), b.split('/').filter(|p| !p.is_empty()));
    loop {
        let (Some(x), Some(y)) = (a.next(), b.next()) else { return true };
        let same = x == y || folded && (x.contains('~') || y.contains('~')
            || x.chars().flat_map(char::to_lowercase).eq(y.chars().flat_map(char::to_lowercase))
            || x.chars().flat_map(char::to_uppercase).eq(y.chars().flat_map(char::to_uppercase)));
        if !same { return false; }
    }
}

impl Touched {
    pub const fn new(folded: bool) -> Touched { Touched { spans: VecDeque::new(), bytes: 0, folded } }

    /// The changes after number `from`, up to `to`, were about `paths`: none of them about anything if there are none.
    pub fn note(&mut self, from: u64, to: u64, paths: &[&str]) {
        if to <= from { return; }
        let mut own = [None, None];
        if paths.len() > own.len() { return; }
        for (o, p) in own.iter_mut().zip(paths) { *o = Some(normalize("/", p)); }
        if let Some(l) = self.spans.back_mut().filter(|l| l.to == from && l.paths == own) {
            l.to = to;
            return;
        }
        let s = Span { from, to, paths: own };
        self.bytes += s.len();
        if self.spans.try_reserve(1).is_err() { self.clear(); return; }
        self.spans.push_back(s);
        while self.spans.len() > SPANS || self.bytes > BYTES {
            let Some(s) = self.spans.pop_front() else { break };
            self.bytes -= s.len();
        }
    }
    pub fn clear(&mut self) { self.spans.clear(); self.bytes = 0; }

    /// Whether nothing at `path`, below it or above it was changed after number `since`, up to `now`.
    pub fn untouched(&self, since: u64, now: u64, path: &str) -> bool {
        let mut at = since;
        for s in &self.spans {
            if at >= now { break; }
            if s.to <= at { continue; }
            if s.from > at || s.paths.iter().flatten().any(|p| overlaps(p, path, self.folded)) { return false; }
            at = s.to;
        }
        at == now
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn paths_overlap_above_and_below() {
        for (a, b, plain, folded) in [("/a/b", "/a/b", true, true), ("/a", "/a/b/c", true, true), ("/a/b/c", "/a", true, true), ("/", "/x", true, true),
            ("/a/b", "/a/bc", false, false), ("/a/B", "/A/b/c", false, true), ("/Straße", "/STRASSE", false, true), ("/LONGNA~1.TXT", "/Long name.txt", false, true), ("/a/x", "/b/x", false, false)] {
            assert_eq!((overlaps(a, b, false), overlaps(a, b, true)), (plain, folded), "{a} {b}");
            assert_eq!((overlaps(b, a, false), overlaps(b, a, true)), (plain, folded), "{b} {a}");
        }
    }

    #[test]
    fn a_change_that_nothing_is_known_of_is_one_of_everything() {
        let mut t = Touched::new(false);
        assert!(t.untouched(5, 5, "/x") && !t.untouched(4, 5, "/x"));
        t.note(5, 9, &["/var/log/a"]);
        t.note(9, 12, &[]);
        t.note(12, 13, &["/home/x", "/home/y"]);
        assert!(t.untouched(5, 13, "/home/z") && t.untouched(7, 13, "/home/z"));
        assert!(!t.untouched(5, 13, "/home") && !t.untouched(5, 13, "/home/y/deep") && !t.untouched(5, 13, "/var"));
        assert!(t.untouched(12, 13, "/var") && !t.untouched(4, 13, "/home/z") && !t.untouched(5, 14, "/home/z"));
        // 13 to 15 is not known.
        t.note(15, 16, &["/a"]);
        assert!(!t.untouched(12, 16, "/b") && t.untouched(15, 16, "/b"));
        // One of nothing does not make the one before it later than it was.
        t.note(16, 17, &[]);
        assert!(t.untouched(16, 17, "/a") && !t.untouched(15, 17, "/a"));
    }

    #[test]
    fn it_forgets_the_oldest() {
        let mut t = Touched::new(false);
        for i in 0..2000u64 { t.note(i, i + 1, &[&format!("/d/{i}")]); }
        assert!(t.spans.len() <= SPANS && t.bytes <= BYTES);
        assert!(!t.untouched(0, 2000, "/x") && t.untouched(1999 - 300, 2000, "/x"));
        for i in 2000..2040u64 { t.note(i, i + 1, &[&format!("/{}/{i}", "n".repeat(4000))]); }
        assert!(t.bytes <= BYTES && t.untouched(2039, 2040, "/x") && !t.untouched(2000, 2040, "/x"));
    }

    /// Every way to change a file says which, and what cannot say it counts as everything.
    #[test]
    fn a_volume_knows_what_was_changed() {
        use crate::*;
        type Op = fn(&mut AuraFs<RamDisk>);
        const K: &Cred = &Cred::KERNEL;
        // (What it is about; None: nothing that has a path.)
        let ops: [(&str, Option<&str>, Op); 21] = [
            ("write", Some("/d/f"), |v| v.write_file(K, "/d/f", b"new", false).unwrap()),
            ("add", Some("/d/f"), |v| v.write_file(K, "/d/f", b"more", true).unwrap()),
            ("log", Some("/d/f"), |v| v.log("/d/f", b"a line").unwrap()),
            ("fail", Some("/d/none/x"), |v| assert!(v.write_file(K, "/d/none/x", b"new", false).is_err())),
            ("folder", Some("/d/e"), |v| v.make_dir(K, "/d/e").unwrap()),
            ("touch", Some("/d/t"), |v| v.touch(K, "/d/t").unwrap()),
            ("remove", Some("/d/f"), |v| v.remove(K, "/d/f").unwrap()),
            ("rename from", Some("/d/f"), |v| v.rename(K, "/d/f", "/e").unwrap()),
            ("rename to", Some("/d/g"), |v| v.rename(K, "/a", "/d/g").unwrap()),
            ("copy", Some("/d/c"), |v| v.copy(K, "/a", "/d/c").unwrap()),
            ("owner", Some("/d/f"), |v| v.chown(K, "/d/f", 1001).unwrap()),
            ("give", Some("/d/f"), |v| v.give(K, "/d/f", 1001).unwrap()),
            ("sphere", Some("/d/f"), |v| v.set_sphere(K, "/d/f", Sphere::Private).unwrap()),
            ("access", Some("/d/f"), |v| v.set_acl(K, "/d/f", 1001, ACL_READ).unwrap()),
            ("tag", Some("/d/f"), |v| v.xattr_set(K, "/d/f", "a", Some(b"b")).unwrap()),
            ("shred", Some("/d/f"), |v| { v.shred(K, "/d/f").unwrap(); }),
            ("provide", Some("/d/p"), |v| v.provision_file("/d/p", 0, Sphere::System, NodeKind::File, b"x").unwrap()),
            ("in parts", Some("/d/f"), |v| { let id = v.begin(K, "/d/f", 0).unwrap(); v.put(id, &[1; 9000]).unwrap(); v.finish(K, id, "/d/f").unwrap(); }),
            ("given up", None, |v| { let id = v.begin(K, "/d/f", 0).unwrap(); v.put(id, &[1; 9000]).unwrap(); v.abandon(id); }),
            ("keys", None, |v| { v.unlock(1000, [1; 32]); v.lock(1000); }),
            ("sync", None, |v| v.sync().unwrap()),
        ];
        for (what, at, op) in ops {
            let mut v = AuraFs::format(RamDisk::new(512), "a", 1, 1).unwrap();
            v.make_dir(K, "/d").unwrap();
            v.provision_file("/d/f", 1000, Sphere::Public, NodeKind::File, b"text").unwrap();
            v.provision_file("/a", 1000, Sphere::Public, NodeKind::File, b"text").unwrap();
            let r = v.move_revision().unwrap();
            op(&mut v);
            assert!(v.untouched_since(r, "/elsewhere/x") && v.untouched_since(r, "/d/other"), "{what}");
            if let Some(p) = at { assert!(!v.untouched_since(r, p) && !v.untouched_since(r, "/d") && !v.untouched_since(r, &format!("{p}/below")), "{what}"); }
            else { assert!(v.untouched_since(r, "/"), "{what}"); }
            assert!(!v.untouched_since((r.0 + 1, r.1), "/elsewhere/x"), "{what}: another mount");
        }
        for (what, op) in [("the disk", (|v| { v.device(); }) as Op), ("quota", |v| v.set_quota(K, 1000, 5).unwrap()), ("scrub", |v| { v.scrub_free(K).unwrap(); })] {
            let mut v = AuraFs::format(RamDisk::new(512), "a", 1, 1).unwrap();
            let r = v.move_revision().unwrap();
            op(&mut v);
            assert!(!v.untouched_since(r, "/elsewhere/x"), "{what}");
        }
    }
}
