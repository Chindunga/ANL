//! File locks and change watches (ABI 1.7), the parts that need no hardware:
//! the lock table with its fair queue of waiters, and which watch sees which
//! change. The kernel's system service owns one `Locks` and one `Watches`;
//! requests arrive as `call`s, so a waiting lock is a call not answered yet.
//!
//! Locks are whole-file, by absolute path, held by a process: shared (many
//! readers) or exclusive (one). A process may hold one lock per path and may
//! convert it. On foreign mounts without stable identities, overlap is
//! conservatively the whole named volume, not just matching path strings.
//! Waiters are granted strictly in arrival order per lock domain, so a
//! waiting exclusive lock is not starved by later shared ones. An exclusive
//! lock is also mandatory for writes through the file service: other
//! processes cannot change, remove or move the file while it is held.
//! Writable file mappings and exclusive locks are mutually exclusive in the
//! same lock domain, including for the owner: an outstanding writable mapping
//! must drain before an exclusive lock can be granted. A queued exclusive lock
//! also prevents new writable mappings from postponing its grant indefinitely.
//! A process's locks go when it ends.

extern crate alloc;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

/// Most locks held at once, system-wide, and per process.
pub const LOCKS_MAX: usize = 256;
pub const LOCKS_PER_PROCESS: usize = 32;
/// Most watches at once, system-wide, and per process.
pub const WATCHES_MAX: usize = 256;
pub const WATCHES_PER_PROCESS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Held { path: String, pid: u32, exclusive: bool }

/// A lock request that has to wait, with what the caller needs answered.
pub struct Waiter<T> { pub req: T, pub path: String, pub pid: u32, pub exclusive: bool, pub deadline: u64 }

#[derive(Debug, PartialEq, Eq)]
pub enum Refused { Busy(u32), Mapped, TimedOut, Limit }

pub struct Locks<T> { held: Vec<Held>, waiting: VecDeque<Waiter<T>> }

impl<T> Default for Locks<T> { fn default() -> Self { Self { held: Vec::new(), waiting: VecDeque::new() } } }

impl<T> Locks<T> {
    /// The process holding a lock that keeps `pid` from taking this one.
    fn conflict(&self, path: &str, pid: u32, exclusive: bool) -> Option<u32> {
        self.held.iter().find(|h| same_lock_domain(&h.path, path) && h.pid != pid && (exclusive || h.exclusive)).map(|h| h.pid)
    }

    fn take(&mut self, path: &str, pid: u32, exclusive: bool) -> Result<(), Refused> {
        if let Some(h) = self.held.iter_mut().find(|h| h.path == path && h.pid == pid) { h.exclusive = exclusive; return Ok(()); }
        if self.held.len() >= LOCKS_MAX || self.held.iter().filter(|h| h.pid == pid).count() >= LOCKS_PER_PROCESS { return Err(Refused::Limit); }
        self.held.push(Held { path: String::from(path), pid, exclusive });
        Ok(())
    }

    /// Takes or converts a lock now, if nothing held or queued earlier is in the way.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn try_lock(&mut self, path: &str, pid: u32, exclusive: bool) -> Result<(), Refused> {
        self.try_lock_checked(path, pid, exclusive, &mut |_| false)
    }

    /// Also check whether the lock domain has a live or pending writable
    /// mapping. Only exclusive locks conflict; even their owner cannot have a
    /// shared writable mapping (which could outlive the owning process).
    /// Both checks and granting must run serialized with mapping admission.
    pub fn try_lock_checked(&mut self, path: &str, pid: u32, exclusive: bool, mapping_conflict: &mut dyn FnMut(&str) -> bool) -> Result<(), Refused> {
        if let Some(other) = self.conflict(path, pid, exclusive) { return Err(Refused::Busy(other)); }
        if let Some(w) = self.waiting.iter().find(|w| same_lock_domain(&w.path, path) && w.pid != pid && (exclusive || w.exclusive)) { return Err(Refused::Busy(w.pid)); }
        if exclusive && mapping_conflict(path) { return Err(Refused::Mapped); }
        self.take(path, pid, exclusive)
    }

    /// Forgets waiting requests nobody wants any more, so that they hold up no one behind them.
    pub fn drop_waiters(&mut self, wanted: &dyn Fn(&T) -> bool) { self.waiting.retain(|w| wanted(&w.req)); }

    pub fn wait(&mut self, w: Waiter<T>) { self.waiting.push_back(w); }

    pub fn unlock(&mut self, path: &str, pid: u32) -> bool {
        let n = self.held.len();
        self.held.retain(|h| !(h.path == path && h.pid == pid));
        n != self.held.len()
    }

    /// Drops everything `pid` holds or waits for (it ended). Returns its waiting requests.
    pub fn release(&mut self, pid: u32) -> Vec<T> {
        self.held.retain(|h| h.pid != pid);
        let (gone, keep): (Vec<_>, Vec<_>) = core::mem::take(&mut self.waiting).into_iter().partition(|w| w.pid == pid);
        self.waiting = keep.into();
        gone.into_iter().map(|w| w.req).collect()
    }

    /// The pids that hold or wait for locks, to check which have ended.
    pub fn pids(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.held.iter().map(|h| h.pid).chain(self.waiting.iter().map(|w| w.pid)).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Grants waiters in arrival order (a waiter is passed over only while
    /// an earlier one in the same lock domain is still waiting and would conflict),
    /// and gives up on those past their deadline. Returns (granted, timed out).
    /// `begin` is asked just before a lock is taken for a waiter: false means it is not to have it: the request was
    /// withdrawn, or its program may no longer use the file.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn service(&mut self, now: u64, begin: &mut dyn FnMut(&T, &str) -> bool) -> (Vec<T>, Vec<(T, Refused)>) {
        self.service_checked(now, &mut |_| false, begin)
    }

    /// As in service(), also retain an exclusive waiter while its lock domain
    /// contains a live or pending writable mapping. Don't invoke begin until
    /// the mapping has drained: begin may claim the waiting call for answering.
    pub fn service_checked(&mut self, now: u64, mapping_conflict: &mut dyn FnMut(&str) -> bool, begin: &mut dyn FnMut(&T, &str) -> bool) -> (Vec<T>, Vec<(T, Refused)>) {
        let mut granted = Vec::new();
        let mut expired = Vec::new();
        let mut still: VecDeque<Waiter<T>> = VecDeque::new();
        for w in core::mem::take(&mut self.waiting) {
            let queued_before = still.iter().any(|e: &Waiter<T>| same_lock_domain(&e.path, &w.path) && e.pid != w.pid && (w.exclusive || e.exclusive));
            let blocker = self.conflict(&w.path, w.pid, w.exclusive);
            let mapped = w.exclusive && mapping_conflict(&w.path);
            // The first pass after the deadline must not grant a timed-out
            // request, even if it also sees that its blocker has disappeared.
            if w.deadline != u64::MAX && now >= w.deadline {
                let why = match blocker { Some(pid) => Refused::Busy(pid), None if queued_before => Refused::Busy(0), None if mapped => Refused::Mapped, None => Refused::TimedOut };
                expired.push((w.req, why));
            } else if !queued_before && blocker.is_none() && !mapped {
                if !begin(&w.req, &w.path) { continue; }
                match self.take(&w.path, w.pid, w.exclusive) {
                    Ok(()) => granted.push(w.req),
                    Err(e) => expired.push((w.req, e)),
                }
            } else {
                still.push_back(w);
            }
        }
        self.waiting = still;
        (granted, expired)
    }

    /// A held exclusive lock forbids a writable mapping in its lock domain,
    /// even for the lock's owner. Existing writebacks must consult only this
    /// check, not queued requests, so that they can drain before a grant.
    pub fn has_exclusive(&self, path: &str) -> bool {
        self.held.iter().any(|h| h.exclusive && same_lock_domain(&h.path, path))
    }

    /// New writable mappings must also respect queued exclusive requests so
    /// a stream of admissions cannot keep an otherwise grantable lock waiting.
    pub fn blocks_mapping(&self, path: &str) -> bool {
        self.has_exclusive(path) || self.waiting.iter().any(|w| w.exclusive && same_lock_domain(&w.path, path))
    }

    /// Another process's exclusive lock refuses writes to this path.
    /// Foreign filesystems can expose aliases not explained by case folding
    /// (FAT short/long filenames and symlinks). Until VFS supplies resolved
    /// identity, refuse writes throughout the named mount instead of guessing.
    pub fn write_blocked(&self, path: &str, pid: u32) -> Option<u32> {
        self.held.iter().find(|h| h.exclusive && h.pid != pid && same_lock_domain(&h.path, path)).map(|h| h.pid)
    }

    /// Whole-tree mutation, including a same-volume rename. The supplied path
    /// may be a containing directory for an implicit destination filename.
    pub fn write_tree_blocked(&self, path: &str, pid: u32) -> Option<u32> {
        self.held.iter().find(|h| h.exclusive && h.pid != pid && (matches(path, true, &h.path) || same_media(path, &h.path))).map(|h| h.pid)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn held(&self) -> usize { self.held.len() }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn waiting(&self) -> usize { self.waiting.len() }
}

/// Names of volumes beneath the synthetic /media directory. Case-insensitive
/// comparison is intentionally conservative: real mount routing is exact.
fn media_name(path: &str) -> Option<&str> {
    path.strip_prefix("/media/").and_then(|s| s.split('/').next()).filter(|s| !s.is_empty())
}
fn same_media(a: &str, b: &str) -> bool {
    media_name(a).zip(media_name(b)).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
}
fn same_lock_domain(a: &str, b: &str) -> bool { a == b || same_media(a, b) }

/// Does a watch on `dir` (its direct entries, or with `recursive` everything
/// below) see a change to `path`? A watch also sees changes to `dir` itself.
pub fn matches(dir: &str, recursive: bool, path: &str) -> bool {
    if path == dir { return true; }
    match below(dir, path) { Some(r) => recursive || !r.contains('/'), None => false }
}
/// What comes after folder `dir` in `path`, if that is in it. On other disks (FAT, exFAT, NTFS) capitals don't count.
fn below<'a>(dir: &str, path: &'a str) -> Option<&'a str> {
    if dir == "/" { return path.strip_prefix('/').filter(|r| !r.is_empty()); }
    let (a, r) = (path.get(..dir.len())?, path.get(dir.len()..)?);
    if a != dir && !(dir.starts_with("/media/") && a.eq_ignore_ascii_case(dir)) { return None; }
    r.strip_prefix('/').filter(|r| !r.is_empty())
}

/// The folder the desktop shows (`Provider::watch_files`), and those it says the number of things in. It is told once that
/// something of that changed (`changed`), and asks again when it has read it.
#[derive(Default)]
pub struct Shown { pub at: String, pub counted: Vec<String>, pub waits: bool, pub changed: bool }

impl Shown {
    /// Whether a change to `path` shows there. `names`: something came, went or has another name.
    pub fn shows(&self, path: &str, names: bool) -> bool {
        // In it, one of the folders in it, itself or what it is in, or a disk (the list of them is beside it).
        let up = |p: &str| p.rsplit_once('/').map(|(p, _)| String::from(if p.is_empty() { "/" } else { p }));
        let dir = up(path);
        matches(&self.at, false, path) || path == "/" || below(path, &self.at).is_some() || below("/media", path).is_some_and(|r| !r.contains('/'))
            || names && (dir.as_deref().is_some_and(|d| matches(&self.at, false, d)) || self.counted.iter().any(|c| matches(c, false, path)))
    }
}

/// A change notice: kind (u8), three zero bytes, cookie (u32 LE, pairs the
/// two halves of a move), then the absolute path.
pub fn event(kind: u8, cookie: u32, path: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + path.len());
    v.extend_from_slice(&[kind, 0, 0, 0]);
    v.extend_from_slice(&cookie.to_le_bytes());
    v.extend_from_slice(path.as_bytes());
    v
}

/// One registered watch.
#[derive(Clone, Debug)]
pub struct Watch { pub pid: u32, pub group: u32, pub handle: u32, pub uid: u32, pub admin: bool, pub path: String, pub recursive: bool, pub overflow: bool }

#[derive(Default)]
pub struct Watches { pub list: Vec<Watch> }

impl Watches {
    pub fn add(&mut self, w: Watch) -> Result<(), Refused> {
        if let Some(e) = self.list.iter_mut().find(|e| e.pid == w.pid && e.handle == w.handle && e.path == w.path) { *e = w; return Ok(()); }
        if self.list.len() >= WATCHES_MAX || self.list.iter().filter(|e| e.pid == w.pid).count() >= WATCHES_PER_PROCESS { return Err(Refused::Limit); }
        self.list.push(w);
        Ok(())
    }
    /// Removes `pid`'s watches through `handle` (on `path`, or all of them).
    pub fn remove(&mut self, pid: u32, handle: u32, path: Option<&str>) -> usize {
        let n = self.list.len();
        self.list.retain(|w| !(w.pid == pid && w.handle == handle && path.is_none_or(|p| w.path == p)));
        n - self.list.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    #[test]
    fn shared_and_exclusive_locks_queue_fairly() {
        let mut l: Locks<u32> = Locks::default();
        l.try_lock("/f", 1, false).unwrap();
        l.try_lock("/f", 2, false).unwrap();
        assert_eq!(l.try_lock("/f", 3, true), Err(Refused::Busy(1)));
        l.wait(Waiter { req: 30, path: "/f".into(), pid: 3, exclusive: true, deadline: 100 });
        // A later reader does not jump the queued writer.
        assert_eq!(l.try_lock("/f", 4, false), Err(Refused::Busy(3)));
        l.wait(Waiter { req: 40, path: "/f".into(), pid: 4, exclusive: false, deadline: 100 });
        assert_eq!(l.service(10, &mut |_, _| true), (vec![], vec![]));
        assert_eq!(l.write_blocked("/f", 9), None, "shared locks do not stop writers");
        assert!(l.unlock("/f", 1) && l.unlock("/f", 2) && !l.unlock("/f", 2));
        assert_eq!(l.service(11, &mut |_, _| true).0, vec![30]);
        assert_eq!(l.write_blocked("/f", 9), Some(3));
        assert_eq!(l.write_blocked("/f", 3), None, "the holder writes");
        assert_eq!(l.service(12, &mut |_, _| true).0, vec![]);
        l.unlock("/f", 3);
        assert_eq!(l.service(13, &mut |_, _| true).0, vec![40]);
        // Conversion, then a deadline passes.
        l.try_lock("/f", 4, true).unwrap();
        l.wait(Waiter { req: 50, path: "/f".into(), pid: 5, exclusive: false, deadline: 20 });
        let (g, t) = l.service(20, &mut |_, _| true);
        assert!(g.is_empty() && t == vec![(50, Refused::Busy(4))]);
        // Other paths are independent; an ended process lets go of everything.
        l.try_lock("/g", 5, true).unwrap();
        l.wait(Waiter { req: 60, path: "/f".into(), pid: 6, exclusive: true, deadline: 99 });
        l.wait(Waiter { req: 61, path: "/g".into(), pid: 4, exclusive: false, deadline: 99 });
        assert_eq!(l.release(4), vec![61]);
        assert_eq!(l.service(21, &mut |_, _| true).0, vec![60]);
        assert_eq!(l.pids(), vec![5, 6]);
    }

    #[test]
    fn mandatory_tree_writes_cover_descendants_but_not_prefix_siblings() {
        let mut l: Locks<()> = Locks::default();
        l.try_lock("/a/dir/f", 1, true).unwrap();
        assert_eq!(l.write_tree_blocked("/a", 2), Some(1));
        assert_eq!(l.write_tree_blocked("/a/dir", 2), Some(1));
        assert_eq!(l.write_tree_blocked("/a/dir", 1), None);
        assert_eq!(l.write_tree_blocked("/a/d", 2), None);
        assert_eq!(l.write_tree_blocked("/ab", 2), None);
        assert_eq!(l.write_blocked("/a/dir/other", 2), None);
        l.try_lock("/b/f", 3, false).unwrap();
        assert_eq!(l.write_tree_blocked("/b", 2), None);
    }

    #[test]
    fn foreign_aliases_fail_closed_for_mandatory_writes() {
        let mut l: Locks<()> = Locks::default();
        l.try_lock("/media/USB/Photos/Long file name.txt", 1, true).unwrap();
        assert_eq!(l.write_blocked("/media/USB/PHOTOS/LONGFI~1.TXT", 2), Some(1));
        assert_eq!(l.write_tree_blocked("/media/usb/OTHER", 2), Some(1));
        assert_eq!(l.write_blocked("/media/USB/PHOTOS/LONGFI~1.TXT", 1), None);
        assert_eq!(l.write_blocked("/media/USB2/a", 2), None);
        assert_eq!(l.write_blocked("/home/USB/a", 2), None);
    }

    #[test]
    fn foreign_alias_lock_acquisition_and_waiting_are_consistent() {
        let mut l: Locks<u32> = Locks::default();
        let a = "/media/USB/Photos/long filename.txt";
        let b = "/media/USB/PHOTOS/LONGFI~1.TXT";
        let x = "/media/usb/X";
        let y = "/media/USB/Y";
        l.try_lock(a, 1, false).unwrap();
        l.try_lock(b, 2, false).unwrap();
        assert_eq!(l.try_lock(x, 3, true), Err(Refused::Busy(1)));
        l.wait(Waiter { req: 30, path: x.into(), pid: 3, exclusive: true, deadline: 100 });
        assert_eq!(l.try_lock(y, 4, false), Err(Refused::Busy(3)));
        l.wait(Waiter { req: 40, path: y.into(), pid: 4, exclusive: false, deadline: 100 });
        assert_eq!(l.service(1, &mut |_, _| true).0, vec![]);
        assert!(!l.unlock(b, 1)); // unlock remains per PID and exact path
        assert!(l.unlock(a, 1) && l.unlock(b, 2));
        assert_eq!(l.service(2, &mut |_, _| true).0, vec![30]);
        assert_eq!(l.try_lock(a, 5, true), Err(Refused::Busy(3)));
        assert_eq!(l.write_blocked(b, 3), None);
        assert_eq!(l.write_blocked(b, 5), Some(3));
        assert!(l.unlock(x, 3));
        assert_eq!(l.service(3, &mut |_, _| true).0, vec![40]);
        assert!(l.try_lock("/media/OTHER/Y", 5, true).is_ok());
    }

    #[test]
    fn checked_exclusive_admission_rejects_live_mappings_without_converting_shared_locks() {
        let mut l: Locks<()> = Locks::default();
        let mut mapped = |path: &str| path == "/f";
        assert_eq!(l.try_lock_checked("/f", 1, true, &mut mapped), Err(Refused::Mapped));
        assert!(!l.has_exclusive("/f") && !l.blocks_mapping("/f"));
        // Mapping and shared locks can coexist.
        l.try_lock_checked("/f", 1, false, &mut |_| panic!("shared lock queried mappings")).unwrap();
        assert_eq!(l.try_lock_checked("/f", 1, true, &mut mapped), Err(Refused::Mapped));
        l.try_lock_checked("/f", 2, false, &mut mapped).unwrap();
        assert_eq!(l.try_lock_checked("/f", 3, true, &mut mapped), Err(Refused::Busy(1)));
        assert!(!l.has_exclusive("/f"));
        assert!(l.unlock("/f", 1) && l.unlock("/f", 2));
        l.try_lock_checked("/f", 1, true, &mut |_| false).unwrap();
        assert!(l.has_exclusive("/f") && l.blocks_mapping("/f"));
        // Ordinary writes by the holder are allowed; new writable mappings
        // have no owner exemption and must still be refused.
        assert_eq!(l.write_blocked("/f", 1), None);
        assert!(l.unlock("/f", 1));
        assert!(!l.blocks_mapping("/f"));
    }

    #[test]
    fn queued_exclusive_waits_for_mappings_to_drain_and_blocks_new_admissions() {
        let mut l: Locks<u32> = Locks::default();
        l.wait(Waiter { req: 10, path: "/f".into(), pid: 1, exclusive: true, deadline: 100 });
        assert!(l.blocks_mapping("/f"));
        assert!(!l.has_exclusive("/f"), "existing writeback must be allowed to drain");
        assert!(!l.blocks_mapping("/foo"));
        assert_eq!(l.try_lock("/f", 2, false), Err(Refused::Busy(1)));
        l.wait(Waiter { req: 20, path: "/f".into(), pid: 2, exclusive: false, deadline: 100 });
        let denied = l.service_checked(10, &mut |p| p == "/f", &mut |_, _| panic!("mapping blocker or earlier exclusive waiter remains"));
        assert_eq!(denied, (vec![], vec![]));
        assert_eq!(l.waiting(), 2);
        assert_eq!(l.service_checked(11, &mut |_| false, &mut |_, _| true), (vec![10], vec![]));
        assert!(l.has_exclusive("/f") && l.blocks_mapping("/f"));
        assert!(l.unlock("/f", 1));
        // The shared waiter doesn't need to query mapping state.
        assert_eq!(l.service_checked(12, &mut |_| panic!("shared waiter queried mappings"), &mut |_, _| true), (vec![20], vec![]));
        assert!(!l.blocks_mapping("/f"));
    }

    #[test]
    fn mapping_blocked_waiter_times_out_without_claiming_call_or_starving_followers() {
        let mut l: Locks<u32> = Locks::default();
        l.wait(Waiter { req: 10, path: "/f".into(), pid: 1, exclusive: true, deadline: 20 });
        l.wait(Waiter { req: 20, path: "/f".into(), pid: 2, exclusive: false, deadline: 100 });
        assert_eq!(l.service_checked(19, &mut |_| true, &mut |_, _| panic!("cannot grant")), (vec![], vec![]));
        assert_eq!(l.service_checked(20, &mut |_| true, &mut |r, _| *r == 20), (vec![20], vec![(10, Refused::Mapped)]));
        assert!(!l.blocks_mapping("/f"), "expired exclusive waiter must not block mappings");
        assert_eq!(l.waiting(), 0);
        assert!(l.unlock("/f", 2));
        l.wait(Waiter { req: 30, path: "/f".into(), pid: 3, exclusive: true, deadline: 100 });
        assert!(l.blocks_mapping("/f"));
        l.drop_waiters(&|_| false);
        assert!(!l.blocks_mapping("/f"), "withdrawn waiter must not block mappings");
    }

    #[test]
    fn drained_mapping_does_not_grant_after_deadline() {
        let mut l = Locks::<u32>::default();
        l.wait(Waiter { req: 10, path: "/f".into(), pid: 1, exclusive: true, deadline: 20 });
        l.wait(Waiter { req: 20, path: "/f".into(), pid: 2, exclusive: false, deadline: 100 });
        assert_eq!(l.service_checked(19, &mut |_| true, &mut |_, _| panic!("cannot grant")), (vec![], vec![]));
        // No mapping remains when housekeeping next runs, but the writer
        // has already reached its deadline. Only the reader may be granted.
        assert_eq!(l.service_checked(21, &mut |_| false, &mut |r, _| { assert_eq!(*r, 20); true }),
            (vec![20], vec![(10, Refused::TimedOut)]));
        assert!(!l.has_exclusive("/f"));
        assert!(!l.blocks_mapping("/f"));
    }

    #[test]
    fn mapping_checks_use_the_foreign_alias_domain() {
        let mut l: Locks<u32> = Locks::default();
        let a = "/media/USB/Long file.txt";
        let b = "/media/usb/LONGFI~1.TXT";
        l.wait(Waiter { req: 10, path: a.into(), pid: 1, exclusive: true, deadline: 100 });
        assert!(l.blocks_mapping(b));
        assert!(!l.has_exclusive(b));
        assert!(!l.blocks_mapping("/media/USB2/a"));
        assert_eq!(l.service_checked(10, &mut |p| same_lock_domain(p, b), &mut |_, _| panic!("alias is mapped")), (vec![], vec![]));
        assert_eq!(l.service_checked(11, &mut |_| false, &mut |_, _| true), (vec![10], vec![]));
        assert!(l.has_exclusive(b) && l.blocks_mapping(b));
        assert!(l.unlock(a, 1));
        assert!(!l.blocks_mapping(b));
    }

    #[test]
    fn a_withdrawn_request_gets_no_lock_and_holds_up_no_one() {
        let mut l: Locks<u32> = Locks::default();
        l.try_lock("/f", 1, false).unwrap();
        l.wait(Waiter { req: 20, path: "/f".into(), pid: 2, exclusive: true, deadline: u64::MAX });
        l.wait(Waiter { req: 30, path: "/f".into(), pid: 3, exclusive: false, deadline: u64::MAX });
        assert_eq!(l.service(1, &mut |_, _| true).0, vec![], "the reader waits behind the writer");
        l.drop_waiters(&|r| *r != 20);
        assert_eq!(l.service(2, &mut |_, _| true).0, vec![30]);
        // Withdrawn between the look at the queue and the grant.
        l.wait(Waiter { req: 40, path: "/f".into(), pid: 4, exclusive: true, deadline: u64::MAX });
        l.unlock("/f", 1); l.unlock("/f", 3);
        assert_eq!(l.service(3, &mut |r, _| *r != 40), (vec![], vec![]));
        assert_eq!((l.held(), l.waiting()), (0, 0));
    }

    #[test]
    fn limits() {
        let mut l: Locks<()> = Locks::default();
        for i in 0..LOCKS_PER_PROCESS { l.try_lock(&std::format!("/f{}", i), 1, true).unwrap(); }
        assert_eq!(l.try_lock("/x", 1, true), Err(Refused::Limit));
        l.try_lock("/f0", 1, false).unwrap();
        assert_eq!(l.held(), LOCKS_PER_PROCESS);
        let mut w = Watches::default();
        let make = |pid, h| Watch { pid, group: pid, handle: h, uid: 1, admin: false, path: "/a".into(), recursive: false, overflow: false };
        for h in 0..WATCHES_PER_PROCESS as u32 { w.add(make(1, h)).unwrap(); }
        assert_eq!(w.add(make(1, 99)), Err(Refused::Limit));
        w.add(make(1, 0)).unwrap();
        assert_eq!(w.remove(1, 0, None), 1);
        assert_eq!(w.remove(1, 0, None), 0);
    }

    #[test]
    fn watch_scope() {
        assert!(matches("/home/a", false, "/home/a"));
        assert!(matches("/home/a", false, "/home/a/x"));
        assert!(!matches("/home/a", false, "/home/a/x/y"));
        assert!(matches("/home/a", true, "/home/a/x/y"));
        assert!(!matches("/home/a", true, "/home/ab"));
        assert!(!matches("/home/a", true, "/home"));
        assert!(matches("/", false, "/tmp"));
        assert!(!matches("/", false, "/tmp/x"));
        assert!(matches("/", true, "/tmp/x"));
        assert!(matches("/media/stick/Docs", false, "/media/STICK/docs/a") && !matches("/home/a", false, "/home/A/x") && !matches("/media/stick/é", false, "/media/stick/x"));
    }

    #[test]
    fn what_shows_in_the_folder_on_the_screen() {
        let s = Shown { at: "/home/a/Trip".into(), counted: std::vec!["/home/a".into(), "/public".into()], ..Default::default() };
        // What is in it, whatever happens to it; what comes and goes in its folders; itself and what it is in.
        assert!(s.shows("/home/a/Trip/x.txt", false) && s.shows("/home/a/Trip/in", true));
        assert!(s.shows("/home/a/Trip/in/y", true) && !s.shows("/home/a/Trip/in/y", false) && !s.shows("/home/a/Trip/in/deep/y", true));
        assert!(s.shows("/home/a/Trip", true) && s.shows("/home/a", false) && s.shows("/", true));
        // Beside it: how much is in the places, and the disks.
        assert!(s.shows("/public/new", true) && !s.shows("/public/new", false) && !s.shows("/public/in/new", true) && s.shows("/home/a/other", true));
        assert!(s.shows("/media/stick", true) && !s.shows("/media/stick/a", true) && !s.shows("/var/log/aurora.log", true) && !s.shows("/home/b/x", true));
        let root = Shown { at: "/".into(), ..Default::default() };
        assert!(root.shows("/tmp", false) && root.shows("/tmp/x", true) && !root.shows("/tmp/x", false) && !root.shows("/var/log/x", true));
        let e = event(5, 7, "/a/b");
        assert_eq!(&e[..8], &[5, 0, 0, 0, 7, 0, 0, 0]);
        assert_eq!(&e[8..], b"/a/b");
    }
}
